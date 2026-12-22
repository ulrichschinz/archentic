# thinker-claude

Agent Archy's thinking: a small Python service that keeps **one** Claude Code session open for the
conversation (Claude Agent SDK, `ClaudeSDKClient`; since step 7 more sessions for work in the
background, see below) and talks to the archentic core over WebSocket. Decision 8 in
`docs/project/PLAN.md`: Claude Code as backend, as in harnorb. Since tempo (2026-12-04) Agent Archy has a
lean setup of her own: nothing of the person's Claude Code setup (`setting_sources = []`,
`strict_mcp = true`: no skills, plugins, CLAUDE.md or MCP servers of `~/.claude`, no claude.ai
connectors), other MCP servers only from `[mcp_servers]` in her settings, and the Claude Code
tools she does not need switched off (see "Lean setup" below).

Events: `crates/protocol/src/lib.rs`. Contract between the parts: `docs/project/contracts/step3-contract.md`.

## Running

```sh
cd services/thinker-claude
uv sync
uv run thinker-claude                 # connects to ws://127.0.0.1:8890/events, retries every 2 s
ARCHENTIC_CORE_WS=ws://127.0.0.1:8899/events uv run thinker-claude   # other core
THINKER_LOG=debug uv run thinker-claude                              # also Claude Code's stderr
uv run ask-once "Wie spät ist es in New York?"   # one-shot, no core, no tools (former kern/frage.py)
```

Settings: `~/.config/archentic/thinker-claude.toml`, all keys optional, example with every key in
`thinker-claude.example.toml`. Environment `ARCHENTIC_CORE_WS` and `ARCHENTIC_MCP_URL` override the file.
Another settings file: `ARCHENTIC_THINKER_CONFIG` (a path), else `thinker-claude.toml` in
`$ARCHENTIC_CONFIG_DIR`; the test instance (`archentic-test-thinker-claude.service`) uses
`~/.config/archentic-test/thinker-claude.toml` this way and never bends `XDG_CONFIG_HOME`, which
Claude Code reads too.

Logs go to stderr (the journal under systemd), one line per turn:

```
turn done turn_id=… first_text_ms=904 total_ms=922 cost_usd=0.0066 session_cost_usd=0.2458 tools=0 cancelled=False chars=4 cache_read=29694 cache_write=68
```

`first_text_ms` here is measured inside the thinker (from `think` to the first text delta); the
core measures its own from `ask`.

## What it does with each event

| from the core | the thinker |
|---|---|
| `welcome` | logs it; checks the MCP server `archentic` and reconnects it if the core answers now |
| `think` | queues the turn; sends `"[Kontext: jetzt <now>, Zeitzone <tz>, Eingabe <source>[, Wohnort <location>][; Auf dem Bildschirm: <context.stage>]]\n[<persona>…</persona>\n][<memory>…</memory>\n]<text>"` into the session of its lane (see step 7 below); streams `think_delta`, `think_tool` per tool-use block, `think_done` with cost **of this turn**, usage and session id |
| `interrupt` | `client.interrupt()`, pending permission requests are denied, then `think_done {cancelled:true}`. A queued turn is dropped. If the session does not stop within 15 s it is restarted (resuming the same session id) |
| `permission_decision` | answers the waiting `can_use_tool` call |
| `tools_changed` | between turns: checks with `get_mcp_status()` that the `archentic` server lists tools `<module>_…` for every announced module (and none of a module that went away). Claude Code re-reads the list by itself on the MCP notification `tools/list_changed` (measured 2026-12-01, Claude Code 2.1.333, with a small streamable-HTTP test server: new tool listed after < 1 s, also used by the model in the next turn), so normally nothing else happens; the thinker polls up to 2 s for that. Otherwise it reconnects the MCP server (`reconnect_mcp_server`, the session stays), and as a last resort restarts the Claude session with the same session id (WARN in the journal). A turn that arrives during the check waits for it; a `tools_changed` during a turn is handled after it |

Errors in a turn become `think_error` (followed by `think_done` if the SDK still delivers a result);
the service stays up and opens a fresh Claude session that resumes the old session id. If the
WebSocket drops during a turn, the turn is interrupted (the core has lost it anyway).

`ResultMessage.total_cost_usd` is the total of the Claude **session** and goes on after a resume
(see step 7b below); the thinker reports the difference per turn.

One task reads the session's message stream for the whole life of the Claude Code process and
routes each message to the running turn. Every prompt is sent with its own `uuid`; the CLI echoes
it (`--replay-user-messages`) when it starts working on it and lists it in the `ResultMessage`
that answers it. Output before that echo, and whole turns the CLI starts on its own (e.g. when a
`run_in_background` Bash command finishes), are logged and dropped instead of being taken for the
next answer; tool calls outside a question are denied. If the Claude Code process dies while idle,
the next question opens a new one that resumes the session (also when a `query` fails with
`CLIConnectionError`).

## Lanes, persona, memory and restart (step 7)

Contract: `docs/project/contracts/step7-contract.md`, section „Denker“.

- **Lanes:** `think.lane` is `main` (default), `background` or `dream`. Each lane has its own queue
  and runs one turn at a time (`background`: several since step 7b, see below); the lanes run next
  to each other. `main` is the long-lived session
  described above. A `background` or `dream` turn gets a Claude Code process of its own, opened for
  the turn and closed after `think_done`, so `main` is never disturbed: `background` resumes
  `think.resume_session` if the core sends it (one session per request; the core keeps
  `think_done.session_id` in the request), otherwise a new session; `dream` is always new.
  `interrupt` finds the turn by `turn_id` in whichever lane it runs or waits (without a turn id: the
  `main` turn). Permission requests carry the turn id of their own lane's turn.
- **Budget:** `think.budget_usd` goes to the CLI as `--max-budget-usd` (`ClaudeAgentOptions.max_budget_usd`).
  It counts what that CLI process spends; since background and dream processes live for one turn,
  that is the turn's cost. The CLI stops after the API call that crosses the limit (measured: limit
  0.001 USD, stopped at 0.023 USD after the first call), with result subtype `error_max_budget_usd`.
  The thinker reports that as `think_done {cancelled: true}` **with** cost and session id (not as
  `think_error`, after which the core ignores the `think_done`), and logs a WARNING. Not enforced on
  `main` (the core sends none there).
- **Restart:** the `main` session id is kept in `thinker-sessions.json` in the data directory
  (`$ARCHENTIC_DATA_DIR`, else `$XDG_DATA_HOME/archentic`, else `~/.local/share/archentic`) and
  resumed at start. If resuming fails (`No conversation found with session ID`, e.g. the session file
  is gone), the thinker opens a new session and says so in the journal (WARNING `could not resume
  claude session …`); the same holds for a `background` resume.
- **Persona and memory:** the core sends `ThinkContext.persona`/`memory` with every turn. They go
  into the turn (as `<persona>…</persona>` and `<memory>…</memory>` after the context line) only when
  `persona_rev`/`memory_rev` or the content changed since the last turn **of that session**; a
  session's first turn always gets them. What each session has seen is kept per session id in
  `thinker-sessions.json` (the last 64), so a resumed session (main after a restart, a background
  request continued later) does not get them again. After Claude Code compacts a session
  (`compact_boundary`) they are sent again. The journal says per turn `with persona and memory` or
  `persona and memory unchanged`.
- **Prompt:** the system prompt is built from sections (`system_prompt(lane)`): the fixed part
  (alien intelligence, honest, the guardian, the voice rules of steps 4–6, memory, requests,
  personas) and the persona part. The old tone section is now the default persona
  (`DEFAULT_PERSONA_PROMPT`, Agent Archy), which a `<persona>` block replaces. `background` adds
  the background rules (nobody listens, nothing leaves the computer, questions go into
  `request_update(state="waiting")`, the whole answer is one sentence for the person); `dream` gets
  only identity, limits, the context line and its own rules. `system_prompt_file` replaces the
  fixed and persona parts; the lane rules are added to it.

Measured 2026-12-02 with `claude-haiku-4-5` and no core (scratch script, 0.16 USD in total): a main
and a background turn sent at the same moment ran side by side in two processes (both prompts out
at 0.83 s, main done at 2.9 s, background at 4.5 s); the background session resumed with its id
answered „Paris.“ about its own earlier turn, without persona and memory blocks; a dream turn with
0.001 USD stopped as `cancelled` at 0.023 USD; after a restart the main session was resumed from
`thinker-sessions.json` and answered „4711“ (said before the restart), without the blocks.

## Several background runs, fresh session, cost after resume (step 7b)

Contract: `docs/project/contracts/step7b-contract.md`.

- **Several background runs:** the `background` lane works on several turns at once, each in a
  Claude Code process of its own (one per `request_id`). How many the core sends at once is its
  business (`background_parallel` in `core.toml`, 1–8); `background_parallel` in
  `thinker-claude.toml` (default 8) is only the thinker's own upper bound. Two turns of the same
  request never run at once (they would resume the same session): the second waits for the first.
  `interrupt` hits only the addressed run (and denies only that run's open permission requests);
  a turn that still waits is dropped and reported as `think_done {cancelled: true}`.
  `think_done`/`think_error` come per run, with that run's session id and cost. `main` and `dream`
  stay one turn at a time. The MCP URL of a lane run's session names its run, so the core knows
  which run a call of its own tools belongs to: `…/mcp?lane=background&request_id=r12&turn_id=<id>`
  (`dream`: `?lane=dream&turn_id=<id>`; `main` stays `?lane=main`).
- **Fresh session:** a `main` turn with `think.fresh_session = true` (optional, missing = false)
  closes the main session and opens a new one **without** resume. The old id is kept in
  `thinker-sessions.json` as `"previous": {"session_id", "replaced"}`; the new id becomes `main`
  once the turn's result names it. The new session's first turn gets persona and memory as every
  first turn and, after them, `ThinkContext.handover` (her own note plus the last exchanges, put
  together by the core) as `<handover>…</handover>`. A session that goes on never gets the
  handover (it has the conversation itself). `fresh_session` on another lane is ignored (WARNING).
- **Prompt:** the main prompt says how to write the handover note in the hidden turn
  (`handover_write`, German, at most ~1500 words, what we work on, open threads, what was agreed,
  tone of the last days, what she is unsure about, invent nothing), to look things up with
  `conversation_search` instead of guessing (and say so), „Fang frisch an“ → `session_fresh`,
  „Noch nicht“/„Behalte das Gespräch“ → `session_keep(days)`, „An welche Grenzen bist du
  gestoßen?“ → `limits`, „Lass den Nachtlauf auch im Netz nachsehen“ → `lanes_set(dream, web,
  true)` (`lanes_get` reads). Background and dream rules say that what they may use is set by the
  person and a denied tool is no reason for a detour.
- **Cost after resume:** measured 2026-12-03 with Claude Code 2.1.335, SDK 0.2.189,
  `claude-haiku-4-5` (scratch script, about 0.01 USD): `ResultMessage.total_cost_usd` is the
  session's total and carries over a resume (two turns 0.00080 → 0.00166, new process with
  `resume` → 0.00260 → 0.00362). `--max-budget-usd` on the other hand counts only what the process
  spends (resumed with a limit of 0.0015 below the session's total: the first turn went through,
  the second stopped with `error_max_budget_usd`). So the thinker reports a turn's cost as the
  difference to the total known before and keeps the known total per session id in
  `thinker-sessions.json` (`"cost"`, the last 64): the first turn after a restart of the thinker,
  or of a background request resumed later, counts only itself. A resumed session whose total is
  not known (file from before step 7b) reports no cost for its first turn rather than the whole
  session's; a total smaller than the known one is taken as the turn's cost.

## Tempo (part A): what comes before the first word

Per turn of a session the thinker counts the model calls (`message_start` stream events, not
those of sub-agents) and the tools called before the first text goes out (name and time from
the complete tool call to its result, guardian included), and the context of the first and the
last model call (input + cache_creation + cache_read). It sends that as `think_done.tempo`
(protocol `TurnTempo`) and the last call's size as `usage.context_tokens`; the core writes the
tempo of every main turn to `timings.jsonl` (`archyctl tempo`). When the main session opens and
on its `init` the thinker also writes `thinker-context.json` to the data folder: Archy's prompt
per section, the settings sources, Claude Code's own tools, the MCP servers with their tool
counts, the skills with the length of their descriptions and the sizes of the persona, memory and
handover blocks of the last turn that brought any (names and sizes only, nothing secret;
`archyctl tempo --context`).

## Permissions: what reaches `can_use_tool`

`can_use_tool` is the SDK's replacement for Claude Code's interactive permission prompt. It is
only called when Claude Code's permission rules end in **ask**. Things that skip it:

- `permission_mode` `bypassPermissions` (all) or `acceptEdits` (file edits). The thinker uses `default`.
- `allowed_tools` entries. The thinker sets none.
- `permissions.allow` rules in `~/.claude/settings.json`, `<cwd>/.claude/settings.json` (and
  `settings.local.json`, not loaded here). On `machine` there are none today (checked 2026-12-01);
  the SDK cannot see them and does not warn.
- Claude Code's own auto-approvals: read-only tools (Read, Glob, Grep, ToolSearch …) inside the
  working directory and Bash commands it classifies as read-only (`ls`, `wc` …). **Measured
  2026-12-01 without the hook below:** `Read ~/.zshrc` and `ls /home/<user> | wc -l` ran without a
  `permission_request`; `Read /etc/hostname` and `df -h /; findmnt …` did ask.
- A `PreToolUse` hook (ours, or one from user/project settings) that returns `allow`.

Because decision 9 wants *every* action to pass the core, `gate_all_tools = true` (default) adds a
`PreToolUse` hook for all tools that answers `permissionDecision: "ask"`. Measured: with it, every
tool call above (also Read inside `~`, `ToolSearch` and `mcp__archentic__now`) produced a
`permission_request`. What still bypasses it: **deny** rules in settings (they should win before
asking, which is fine; not tested) and other `PreToolUse` hooks from `~/.claude/settings.json` that return `allow` (hook
results are combined; none exist on `machine` today).

**Trial d, against the real core (2026-12-01).** `~/.claude/settings.json` has no `permissions`
block and no hooks (only model, status line, theme), so nothing shadows `can_use_tool`; the
read-only auto-approvals of Claude Code are the only bypass, and `gate_all_tools` closes it.
Decision: keep `permission_mode = "default"` and Claude Code's tools as in the terminal, and keep
the `ask` hook, so the core's guardian sees and logs every call. In the action log each call shows
up twice: `kind:"tool"` (from `think_tool`, decision `info`) and `kind:"permission"` (the guardian's
allow/deny); core MCP tools add a third line `kind:"mcp"`. Measured: "Wie viel Platz ist auf der
Festplatte noch frei?" → Bash `df -h / /home` → `permission_request` → allow → logged and visible
in `archyctl watch`; `fdisk -l /dev/sda`, `stat …/secrets/wlan.txt` and `ls secrets` (relative)
were denied by the guardian (tested with a prompt *without* the never-list sentence, so the model
really tried; with the normal prompt Agent Archy refuses on her own before asking).

`can_use_tool` needs the streaming-input mode of the SDK; `ClaudeSDKClient` always uses it, so
nothing extra is needed. The SDK sets `permission_prompt_tool_name="stdio"` by itself.

If the core does not answer within `permission_timeout_s` (90 s) or is not connected, the tool is
denied. A denial's `message` is shown to the model; the system prompt tells Agent Archy not to look
for a way around it.

`AskUserQuestion`, `EnterPlanMode` and `ExitPlanMode` are switched off: they wait for an answer in
a terminal that nobody can give. Agent Archy asks in plain words instead.

## Lean setup (tempo, 2026-12-04)

- `setting_sources = []` (default): none of Claude Code's own settings apply. `cwd` is `~`, so
  `"project"` would read `~/.claude` just like `"user"`. Settable in `thinker-claude.toml`.
- `strict_mcp = true` (default): only the core's server and the `[mcp_servers]` tables.
- `disallowed_tools`: the Claude Code tools she does not need (`DISALLOWED_TOOLS` in `thinker.py`,
  with the reason per tool). She keeps Bash, Read, Write, Edit, Glob, Grep, WebFetch, WebSearch,
  Task/Agent, Skill, ToolSearch, TaskStop and McpTaskCheck.
- Measured with a bare SDK probe (no Archy prompt, no core tools; tokens of the first call =
  input + cache_creation + cache_read; Claude Code 2.1.336):

  | setup | tools | skills | tokens |
  |---|---|---|---|
  | before (`["user","project"]`, `strict_mcp = false`, 3 tools off) | 25 | 47 | 25 913 |
  | `setting_sources = []`, `strict_mcp = true` | 25 | 20 (bundled) | 18 813 |
  | plus the new `disallowed_tools` | 10 | 20 (bundled) | 13 399 |

  So a fresh main session is about 12 500 tokens smaller. The 20 bundled skills of Claude Code
  stay (a `Skill(name)` deny rule does not remove them from the list, measured).

Bench on the test instance (`archyctl tempo --bench`, 11 fixed questions, 2026-12-04, two runs
each): before parts B to D the first word came after 2.42 to 2.56 s in the median for questions with
a tool, 2 of 11 turns spoke at once, a fresh session had 56.3k tokens; after: 1.08 to 1.18 s,
11 of 11 at once, 33.6k tokens. Final run after the merge and the review: first word 2.5 → 1.1 s
(median, with and without a tool), at once 18 % → 100 %, fresh session 56.3k → 33.7k tokens, core
tools in the conversation about 20k → 11.8k tokens (background lane 21 tools, dream lane 13),
Claude Code's own tools 27 → 12, skills 48 → 29. Still slow: the first turn of a fresh session
(2.7 to 3.2 s, spoken `E1#1`/`T1#1`).

### Other MCP servers

```toml
[mcp_servers.runway]
type = "http"
url = "https://runway.example.com/api/mcp"
headers_env = { "X-Api-Key" = "RUNWAY_API_KEY" }
```

Header values come only from `~/.config/archentic/secrets.env` (one `VAR=value` per line,
`chmod 600`, never in the repo or its mirror; the test instance has none and no other servers).
`headers_env` only names the variable. The thinker gives Claude Code a `headersHelper` command
(`mcp_headers.py --file <secrets.env> X-Api-Key=RUNWAY_API_KEY`, run with `python -I`), which
reads the file each time the CLI connects and prints the headers as JSON (checked 2026-12-04 with
Claude Code 2.1.336 against a fake server). The unit does **not** load the file
(`EnvironmentFile`): a variable in the thinker's environment would be inherited by the CLI and by
every Bash command Agent Archy runs, so a bare `env` or `printenv` would show the key. Should one
of these variables still be in the thinker's environment, it removes it at the start (warning in
the journal, name only). The thinker itself reads the file only to know which variables are set;
a missing or empty one leaves the server out, with one warning naming the header, never what is
written in `headers_env` (someone might have put the key itself there) and never a value. The
guardian denies everything that names `secrets.env` or reaches the file (also by glob or recursive
work on a folder above it). Their tools are `mcp__<name>__<tool>`; the guardian treats them like
any other server's (reading by name without a question: the name starts with a read verb or,
for names generated from an HTTP API like runway's `summary_gtd_summary_get`, ends in `get`; the
rest asks; lanes: `mcp_read`). They are found through ToolSearch (`always_load = true` puts them
into the prompt).

## MCP

`mcp_servers = {"archentic": {"type": "http", "url": "http://127.0.0.1:8890/mcp"}}`. If the core's
MCP endpoint is not reachable, the session still works (status `failed`, measured); the thinker
retries `reconnect_mcp_server` after each (re)connect to the core, but only if the MCP port answers,
because every change of the tool list invalidates the prompt cache (about 0.10 USD).

Claude Code loads MCP tools lazily (through `ToolSearch`). The server entry therefore sets
`"alwaysLoad": true` (a per-server option of Claude Code's MCP config): the core's two tools are in
the prompt from the start. Measured on the first time question of a fresh session: with ToolSearch
3.2 to 4.5 s to the first word (0.13 to 0.16 USD), with `alwaysLoad` 2.0 to 2.8 s (0.12 USD).
`ENABLE_TOOL_SEARCH = "false"` in `[claude_env]` would load *all* tools up front: 2.3 s but
0.39 to 0.41 USD for the first turn (also with `strict_mcp = true`), so it is not used.

## Skills (tempo part D)

Instructions that only some turns need live in Agent Archy's own skills, not in the system prompt:
a local Claude Code plugin in `archy-plugin/` (`.claude-plugin/plugin.json`, name `archy`;
`skills/<name>/SKILL.md`, folder names English, text German). Every session gets it through the
SDK's `plugins` option (`--plugin-dir`), which works with any `setting_sources`, also `[]`
(checked 2026-12-04 with a real session: `archy:*` listed in `init.skills`, `archy:undo` loaded
with the `Skill` tool). Setting `plugin_dir`: another folder, or `"off"`.

| skill | what |
|---|---|
| `archy:stage` | the stage in detail: card kinds, choices, paging photos, no screen |
| `archy:photos` | finding photos and files (`files_find`), the gallery |
| `archy:documents` | letters: write, change visibly, PDF, print, set up a printer |
| `archy:personas` | list, create and change personas (switching stays in the prompt) |
| `archy:undo` | snapshots and `restore_from_snapshot` |
| `archy:session` | fresh session, keep the session, the handover note, looking things up |
| `archy:lanes` | limits, what the background and dream lanes may do |
| `archy:dream-proposals` | show, accept, reject the proposals of the night |

The prompt keeps what nearly every turn needs and one sentence per skill saying when to load it
(`PROMPT_SKILLS`). Loading a skill costs one model call the first time in a session; after that its
text stays in the conversation. Measured 2026-12-04: `system_prompt("main")` 19 079 → 14 506
characters (15 425 after the review put the rule on choices with an injection back into the prompt); the eight skills add about 200 tokens to the skill listing; a fresh main session
(`claude-opus-5-5`, `setting_sources=[]`, core tools of this branch, modules of the old build)
46 684 → 40 104 tokens. No `skills=[…]` filter: it makes the SDK add `Skill(<name>)` allow rules,
and a fresh session grew by about 3 400 tokens with it.

The core puts the same files into the Markdown export (`archentic-export/skills/`, built into the
core binary, `crates/core/src/brain_export.rs`); the core is rebuilt when a skill changes
(`crates/core/build.rs`).

The person's own **shared skills** (the cockpit's `skills/`, `extra_skill_dirs` in `core.toml`) are
not part of the plugin. The core sends their overview as `context.skills`; the thinker puts it into
a turn as a `<skills>` block when it is new to the session or changed, and Archy loads one with
`mcp__archentic__skill_read`. Nothing of those folders is given to Claude Code, whose skill front
matter can carry hooks and allow rules.

## Costs and latency (measured 2026-12-01, `claude-opus-5-5`, subscription login)

- Session open: 0.3 s (0.8 s on the very first start)
- First two turns of a new session cost about 0.10 USD each (the prompt cache is written; Claude
  Code changes its prompt once after the first turn, also with `strict_mcp = true`), after that a
  short answer costs 0.006 to 0.03 USD
- First text: short answers 0.6 to 0.9 s; "Wie spät ist es in New York?" 2.6 to 3.5 s (with
  `mcp__archentic__now` or Bash `date`), 1.5 s with `effort = "low"`; "Wie viel Speicher ist auf /
  frei?" (one Bash call, permission round trip) 2.6 to 3.7 s

- Streaming after a tool call: the text that follows a tool result arrives from the Claude Code
  CLI as one burst (all `text_delta` events within a few ms, measured 2026-12-01 with a bare SDK
  probe, no thinker involved), while text without a preceding tool streams in pieces every
  ~50 ms. So for tool questions "first word" ≈ "whole answer". Upstream behaviour, not fixed here.

## Tests

```sh
uv run python -m unittest discover -s tests -v          # offline, no Claude
uv run python tests/fake_core.py --spawn "Wie spät ist es in New York?" "Wie viel Speicher ist auf / frei?"
uv run python tests/fake_core.py --spawn --mcp-port 8892 "Wie spät ist es in Tokio?"   # with a fake `now` tool
uv run python tests/fake_core.py --spawn --interrupt-after 3 "Erzähl ausführlich die Geschichte von Unix."
uv run python tests/fake_core.py --spawn --deny hostname "Lies bitte /etc/hostname."
```

`tests/fake_core.py` stands in for the core (default port 8899): it sends `think`, allows every
permission request (or denies those matching `--deny`), prints all events with times and ends with
a `SUMMARY` JSON line. The real questions cost money (see above).
