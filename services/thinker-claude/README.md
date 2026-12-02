# thinker-claude

Agent Archy's thinking: a small Python service that keeps **one** Claude Code session open (Claude
Agent SDK, `ClaudeSDKClient`) and talks to the archentic core over WebSocket. Decision 8 in
`docs/PLAN.md`: Claude Code as backend, as in harnorb. Claude Code's own tools stay on; hooks,
skills, CLAUDE.md and MCP servers apply as in the terminal (`setting_sources = ["user", "project"]`).

Events: `crates/protocol/src/lib.rs`. Contract between the parts: `docs/plans/step3-contract.md`.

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
| `think` | queues the turn; sends `"[Kontext: jetzt <now>, Zeitzone <tz>, Eingabe <source>[, Wohnort <location>][; Auf dem Bildschirm: <context.stage>]]\n<text>"` into the open session; streams `think_delta`, `think_tool` per tool-use block, `think_done` with cost **of this turn**, usage and session id |
| `interrupt` | `client.interrupt()`, pending permission requests are denied, then `think_done {cancelled:true}`. A queued turn is dropped. If the session does not stop within 15 s it is restarted (resuming the same session id) |
| `permission_decision` | answers the waiting `can_use_tool` call |
| `tools_changed` | between turns: checks with `get_mcp_status()` that the `archentic` server lists tools `<module>_…` for every announced module (and none of a module that went away). Claude Code re-reads the list by itself on the MCP notification `tools/list_changed` (measured 2026-12-01, Claude Code 2.1.333, with a small streamable-HTTP test server: new tool listed after < 1 s, also used by the model in the next turn), so normally nothing else happens; the thinker polls up to 2 s for that. Otherwise it reconnects the MCP server (`reconnect_mcp_server`, the session stays), and as a last resort restarts the Claude session with the same session id (WARN in the journal). A turn that arrives during the check waits for it; a `tools_changed` during a turn is handled after it |

Errors in a turn become `think_error` (followed by `think_done` if the SDK still delivers a result);
the service stays up and opens a fresh Claude session that resumes the old session id. If the
WebSocket drops during a turn, the turn is interrupted (the core has lost it anyway).

`ResultMessage.total_cost_usd` adds up over the life of the Claude Code process; the thinker
reports the difference per turn.

One task reads the session's message stream for the whole life of the Claude Code process and
routes each message to the running turn. Every prompt is sent with its own `uuid`; the CLI echoes
it (`--replay-user-messages`) when it starts working on it and lists it in the `ResultMessage`
that answers it. Output before that echo, and whole turns the CLI starts on its own (e.g. when a
`run_in_background` Bash command finishes), are logged and dropped instead of being taken for the
next answer; tool calls outside a question are denied. If the Claude Code process dies while idle,
the next question opens a new one that resumes the session (also when a `query` fails with
`CLIConnectionError`).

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
  2026-12-01 without the hook below:** `Read ~/.zshrc` and `ls /home/uli | wc -l` ran without a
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

If the core does not answer within `permission_timeout_s` (60 s) or is not connected, the tool is
denied. A denial's `message` is shown to the model; the system prompt tells Agent Archy not to look
for a way around it.

`AskUserQuestion`, `EnterPlanMode` and `ExitPlanMode` are switched off: they wait for an answer in
a terminal that nobody can give. Agent Archy asks in plain words instead.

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
