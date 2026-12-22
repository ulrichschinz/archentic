# Architecture

archentic is a set of small services on top of an ordinary Linux desktop (Arch Linux, Hyprland,
PipeWire, systemd, btrfs). Kernel, drivers, compositor and init stay as they are; archentic only
adds the layer the person talks to. This page describes how the pieces fit together **as the code
works today**. For the rules a module has to follow, see [extending](extending.md); for the guardian in
depth, see [security](security.md); for settings, see [configuration](configuration.md).

- [The components at a glance](#the-components-at-a-glance)
- [Components](#components)
- [Anatomy of a turn](#anatomy-of-a-turn)
- [Data and configuration locations](#data-and-configuration-locations)
- [The protocol crate](#the-protocol-crate)
- [Ports](#ports)
- [The test instance](#the-test-instance)
- [Design decisions](#design-decisions)
- [Planned](#planned)

## The components at a glance

Every box except `archyctl` (a command) is its own process with its own systemd user unit. The
core, the thinker, audio and the capability modules have `PartOf=archentic.target`; the target
also pulls in the two senses, `stt.service` and `tts.service`. The shell belongs to
`graphical-session.target` instead. Two timers start `archyctl` on a schedule: `archentic-dream.timer`
(03:00, the nightly look back) and `archentic-morning.timer` (06:30, the morning run of the
Mappe).

```mermaid
flowchart LR
    person(["Person<br/>speaks · clicks · types"])

    subgraph surfaces["Surfaces"]
        audio["audio<br/><sub>Rust · PipeWire<br/>talk key, STT/TTS client</sub>"]
        shell["shell<br/><sub>Rust · GTK4 layer-shell<br/>strip + WebKit stage</sub>"]
        ctl["archyctl<br/><sub>Rust · command line</sub>"]
    end

    subgraph corebox["core (Rust) · 127.0.0.1:8890"]
        hub["hub<br/><sub>turns, lanes, sessions</sub>"]
        guardian["guardian<br/><sub>risk classes, never-list,<br/>rules, foreign text, shield</sub>"]
        mcp["MCP server /mcp<br/><sub>own tools + module tools</sub>"]
        stage["/stage/<br/><sub>stage page + files</sub>"]
        mappe["Mappe<br/><sub>cards, fixed executor</sub>"]
    end

    thinker["thinker-claude<br/><sub>Python · Claude Agent SDK<br/>drives Claude Code</sub>"]

    subgraph caps["Capabilities (MCP servers)"]
        desktop["desktop :8892"]
        vision["vision :8893"]
        files["files :8894"]
        documents["documents :8895"]
    end

    subgraph senses["Senses (OpenAI-compatible HTTP)"]
        stt["stt :8881<br/><sub>whisper.cpp</sub>"]
        tts["tts :8880<br/><sub>Qwen3-TTS</sub>"]
    end

    files_md[("Markdown + JSONL files<br/><sub>~/.local/share/archentic</sub>")]
    cockpit[("cockpit (optional)<br/><sub>shared Markdown folder:<br/>journal, memory, proposals</sub>")]
    runway[("runway (optional)<br/><sub>the person's task list,<br/>MCP over HTTPS</sub>")]
    snapper[("snapper<br/><sub>btrfs snapshots</sub>")]

    person <--> surfaces
    audio <-- "events (Unix socket)" --> hub
    shell <-- "events (WebSocket)" --> hub
    ctl <-- "events (Unix socket)" --> hub
    shell -- "HTTP" --> stage
    hub <-- "events (WebSocket)" --> thinker
    thinker -- "MCP over HTTP" --> mcp
    mcp -- "MCP client, per manifest in modules.d" --> caps
    audio -- "HTTP" --> stt
    audio -- "HTTP" --> tts
    hub --- guardian
    guardian --> snapper
    hub --- files_md
    hub --- cockpit
    mappe --- cockpit
    hub -- "MCP client" --> runway
```

Three kinds of interfaces, and only three:

| Interface | Who speaks it | Transport |
|---|---|---|
| **Events** | core ↔ surfaces and thinker | JSON over WebSocket (`ws://127.0.0.1:8890/events`, one object per text frame) or the Unix socket `$XDG_RUNTIME_DIR/archentic/core.sock` (one object per line) |
| **MCP** | thinker → core; core → capabilities; core → runway (optional, the one connection that leaves the machine besides the model itself) | streamable HTTP on `127.0.0.1`; HTTPS to runway |
| **OpenAI-compatible HTTP** | audio → senses | `/v1/audio/transcriptions`, `/v1/audio/speech`, `GET /health` |

Note that the thinker never talks to a capability module directly. The core connects to every
module as an MCP client and re-offers its tools through its own MCP endpoint, so every call passes
the guardian and lands in the action log.

All services listen on `127.0.0.1` only.

Two things in the picture are optional and switched on in `core.toml`: the **cockpit**
(`cockpit_dir`), a folder of Markdown files that belongs to the person and that several agents
work in, and **runway** (`[runway]`), the person's task list on a server of their own. Without
them the core keeps everything in its data folder, as before.

## Components

### core (`crates/core`)

The core is a single Rust binary, `archentic-core`
([`crates/core/src/lib.rs`](../crates/core/src/lib.rs)). It holds **the one conversation** and
everything that has to be decided in fixed code rather than in a prompt.

| Part | Source | What it does |
|---|---|---|
| **Hub** | [`hub.rs`](../crates/core/src/hub.rs), [`hub/`](../crates/core/src/hub/) | One task owns all state and routes events between clients. Opens a turn per `ask`, queues turns, sends `think` to the thinker, turns `think_delta` into `say`, handles barge-in, measures timings. |
| **Transports** | [`transport.rs`](../crates/core/src/transport.rs) | WebSocket `/events` and the Unix socket carry exactly the same envelopes. Every client starts with `hello {role, name}`; the core answers `welcome`. Browser origins other than localhost must be listed in `allowed_origins`. |
| **MCP server** | [`mcp.rs`](../crates/core/src/mcp.rs) | Streamable HTTP at `/mcp`, seen by the thinker as server `archentic`. 52 own tools (`now`, `action_log`, `snapshots`, `restore_from_snapshot`, `settings`, `stage_*`, `requests_list`/`request_*`, `notices_pending`/`notice_add`, `memory_*`, `personas_list`/`persona_*`, `dream_*`, `limits`, `lanes_*`, `session_*`, `handover_write`, `conversation_search`, `brain_*`, `mappe_*`, `skills_list`, `skill_read`), plus the tools of every capability module. The tool list a session sees depends on its lane (`?lane=` in the MCP URL): with the four modules that ship, 69 tools in the conversation, 32 in a background run and 19 in the nightly run. |
| **Modules** | [`modules.rs`](../crates/core/src/modules.rs) | Reads `~/.config/archentic/modules.d/*.toml` at start and every 2 s. Connects to each `capability` with an MCP interface and offers its tools as `<module>_<tool>` (the thinker sees e.g. `mcp__archentic__desktop_theme_set`). New or removed modules are picked up without a restart; connected sessions get `notifications/tools/list_changed` and the thinker gets `tools_changed`. |
| **Guardian and risk** | [`guardian.rs`](../crates/core/src/guardian.rs), [`risk.rs`](../crates/core/src/risk.rs) | Sorts every tool call into a risk class: `read` runs; `change` and `final` get a snapshot first; `outside` (leaves the machine) and `grey` (the grey zone of the never-list) ask the person; `never` is denied. Bash commands are parsed with a small shell lexer. Module tools bring their class in their manifest. Besides allow, ask and deny there is a fourth answer, `propose`: a background or nightly run that wants something the guardian would ask about gets a card in the Mappe instead of a no. Details: [security](security.md). |
| **Rules and stages** | [`rules.rs`](../crates/core/src/rules.rs) | One table of rules (secrets, never-list, grey zone, outward only with consent, unattended runs never act outward, no run changes its own rules, foreign text, protected cockpit paths, `sudo`). Each rule has a stage, `beobachten → hinweisen → fragen → sperren` (observe, hint, ask, block), set per rule under `[stages]` in `guardian.toml`; the fixed rules cannot be set lower than their default. What a rule only observed goes to `guard-observed.jsonl`. |
| **Foreign text** | [`taint.rs`](../crates/core/src/taint.rs) | A run is *tainted* once foreign content came into it (a web page, the camera, a file from `Downloads` or the cockpit's `inbox/`, a reading tool of another MCP server). From then on everything that acts outward or is final asks the person (conversation) or becomes a card with origin `external` (background, nightly run). runway is trusted except inbox entries that come from mail; that is decided by the tool's result, which the thinker reports as `think_tool_result`. |
| **Shield** | [`shield.rs`](../crates/core/src/shield.rs) | A search over a folder that holds a secrets folder (`grep -r … ~`) is not denied but rewritten to `archyctl shield -- '<command>'`, which runs it in a [bubblewrap](https://github.com/containers/bubblewrap) sandbox: file system read-only, the secrets folders and the secrets file empty, no disks under `/dev`, no network, a cleared environment. The rewritten input travels in `permission_decision.updated_input` and only to a thinker that announced the capability `updated_input` in its `hello`; without it, or without a working `bwrap`, the stricter old verdict applies. |
| **Rules for other agents** | [`guard_hook.rs`](../crates/core/src/guard_hook.rs), [`waechter.rs`](../crates/core/src/waechter.rs), [`review.rs`](../crates/core/src/review.rs) | The same tables in two softer forms: a `PreToolUse` hook for Claude Code (`archyctl guard --hook claude-code`, needs no running core, does at most `[hook] stage`, by default it only observes), and generated Markdown for every agent that reads it (a skill `skills/waechter/SKILL.md` and a marked section in the cockpit's `AGENTS.md`). The security review groups what went wrong or was close in the action log into candidate rules (`archyctl guard review`). |
| **Snapshots** | [`snapshot.rs`](../crates/core/src/snapshot.rs) | Before the first change of a turn: `snapper` snapshots of the `root` and `home` configs. Archy's snapshots are kept apart from the system's own (no snapper cleanup algorithm) and pruned by the core: all for 48 h, then one per day for 14 days. Can read files back out of a snapshot (`restore_from_snapshot`). |
| **Stage** | [`stage.rs`](../crates/core/src/stage.rs) | The cards shown large in the middle of the screen (`text`, `image`, `gallery`, `document`, `choice`, and `proposal` for the Mappe's stack, which only the core puts there). Serves the stage page at `/stage/` (built into the binary from `web/stage/`) and, under `/stage/file/<token>`, only the files that are on the stage right now. Looks at document files every 500 ms so a letter changes while you watch. |
| **Requests** | [`requests.rs`](../crates/core/src/requests.rs), [`hub/agenda.rs`](../crates/core/src/hub/agenda.rs) | Things that are not done in one turn: a reminder with a time, something Archy works on in the background, a question waiting for the person. One Markdown file with a TOML header per request. With runway configured, each request is mirrored there (see below). |
| **Cockpit** | [`cockpit.rs`](../crates/core/src/cockpit.rs) | Optional (`cockpit_dir`): the person's shared folder of Markdown files with front matter (`type`, `title`, `data_class`, …). Archy reads it with `brain_read`, `brain_search`, `brain_list`, `brain_status` and writes only through `brain_journal_append`, `brain_note`, `brain_inbox`, `brain_file`, `brain_user_rule`, which keep the folder's conventions in code: re-read right before writing, append only, never touch sync conflict copies. What a run may see follows the data class (`pii` only in the conversation and in a nightly run without web; background at most `confidential`); protected paths (the folder's contract, profile, skills, tools, templates, personas) change only in the conversation, after a question. |
| **Shared skills** | [`skills.rs`](../crates/core/src/skills.rs) | Optional: the person's own instructions (`<id>/SKILL.md`) in the cockpit's `skills/` and in `extra_skill_dirs`. Their names and descriptions go to the thinker with a turn (`context.skills`, conversation and background); the text is loaded with `skill_read` when needed. Read as text by the core and not loaded as a Claude Code plugin, because a plugin's hooks, allow rules and MCP servers would come with it. |
| **runway** | [`runway.rs`](../crates/core/src/runway.rs) | Optional (`[runway]`): an MCP client inside the core (streamable HTTP with TLS) to the person's task server. A request the person has to do becomes an inbox action, one Archy takes over a waiting task with her tag, a reminder a task with a due date; history lines become annotations. The local request file stays the source for run state, so reminders and background runs work when the server is down; a sync task retries every minute and polls linked tasks (default every 120 s), so a task completed elsewhere closes the request here. The key is read from the secrets file when connecting and never logged. |
| **Mappe** | [`mappe/`](../crates/core/src/mappe/), [`hub/mappe.rs`](../crates/core/src/hub/mappe.rs) | Agents lay down cards, the person answers Ja, Nein or Anders (yes, no, differently). A card is a file `proposals/YYYY-MM-DD-slug.md` in the cockpit (without a cockpit: `<data_dir>/proposals/`). On yes the core carries out exactly the card's payload with a **fixed executor** ([`exec.rs`](../crates/core/src/mappe/exec.rs): `runway.*`, `cockpit.write`, `cockpit.move`, `decision.mark`, `user.rule`, `task.start`, `tool.call`), never a model. Only a surface can answer (a click on the stage, an unambiguous spoken answer, `archyctl mappe answer`); no tool of the model can. Before every yes the core keeps a picture of how things were (`mappe-undo/<card>.json`) so the answer can be taken back ([`undo.rs`](../crates/core/src/mappe/undo.rs)). A morning run (`archentic-morning.timer`, 06:30, background lane, default budget 1.00 USD) lays down cards from runway and the cockpit ([`morning.rs`](../crates/core/src/mappe/morning.rs)); proposals of the nightly run become cards too. |
| **Notices** | [`notices.rs`](../crates/core/src/notices.rs) | Archy speaking up by herself, with rules of tact: never into a recording or an open question; `urgent` soon, `normal` after 5 s of calm, `low` collected; quiet hours (default 22:00–07:00). |
| **Memory** | [`memory.rs`](../crates/core/src/memory.rs) | What Archy knows about her person: `memory/<topic>.md`, one fact per line, plus `lessons.md`. Sent to the thinker with every turn (at most 8000 characters), with a revision number so the thinker only re-sends it when it changed. Things that look like secrets are never stored. With a cockpit, memory lives in `memory/archy/` there and is re-read before every write. |
| **Personas** | [`persona.rs`](../crates/core/src/persona.rs) | Colleagues to choose from, each with name, voice, speed, tone, form of address, verbosity, figure and colour (`personas/<id>.toml`, six ship in [`config/personas/`](../config/personas/); with a cockpit `personas/<id>.md` there, the TOML files stay as a fallback). Switching changes the voice in `audio.toml` and the persona part of the prompt; the fixed rules stay. |
| **Lanes** | [`lanes.rs`](../crates/core/src/lanes.rs), [`hub/agenda.rs`](../crates/core/src/hub/agenda.rs) (`lane_policy`) | Three lines of work: `main` (the conversation), `background` (requests worked on alone, up to 3 at once by default) and `dream` (the nightly look back). What background and dream runs may use is a plain file, `lanes.toml`; a fixed floor in code (nothing leaves the machine, no `sudo`, no access to the core's own socket, port or settings) cannot be switched off there. |
| **Limits** | [`limits.rs`](../crates/core/src/limits.rs) | Every time a limit bites (budget, waiting for a free background slot, a tool denied in a lane, memory too large, a confirmation timing out …) it is appended to `limits.jsonl` and shown to the person. |
| **Sessions** | [`session.rs`](../crates/core/src/session.rs), [`hub/session.rs`](../crates/core/src/hub/session.rs) | Tracks the size of the main Claude session. From `session_fresh_tokens` (default 150 000) on, the session is due for a fresh start instead of compaction: the old session writes a handover note in a hidden turn, the new one gets the note plus the last exchanges word for word (with a cockpit the note is a journal entry there). Older things can be looked up with `conversation_search`. |
| **Dreaming** | [`dream.rs`](../crates/core/src/dream.rs) | Once a night (`archentic-dream.timer`, 03:00) a `dream` turn tidies memory and writes `dreams/<date>.md` (with a cockpit: `memory/archy/dreaming/`) with proposed lessons and capabilities, which also become cards in the Mappe. Nothing is adopted until the person says yes. |
| **Brain and export** | [`brain.rs`](../crates/core/src/brain.rs), [`brain_export.rs`](../crates/core/src/brain_export.rs) | The person-owned files (memory, lessons, requests, dreams, handovers, personas) can live in a separate folder (`brain_dir`), for example a shared Markdown knowledge base that several agents use. The core exports personas, the guardian's rules, the lane rules and Archy's skills as Markdown into `archentic-export/`, so other agents (e.g. Claude Code in a terminal) can read and follow them. `archyctl brain export --cockpit` writes the guardian's rules into the cockpit instead (the skill and the `AGENTS.md` section above). |
| **Speech splitter** | [`speech.rs`](../crates/core/src/speech.rs) | Cuts the streamed answer into sentences for TTS (German-aware: ordinals, dates, abbreviations). A long first sentence is cut early at a comma so the first sound comes sooner. |

Every action decision is one line in the action log (`action-log.jsonl`), broadcast as
`action_logged` so `archyctl watch` sees it live.

### thinker-claude (`services/thinker-claude`)

The thinker is a Python service ([`thinker.py`](../services/thinker-claude/thinker.py)) that
drives **Claude Code** through the **Claude Agent SDK** (`ClaudeSDKClient`). It connects to the
core over WebSocket as role `thinker` and to the core's MCP endpoint as server `archentic`.
Details: [`services/thinker-claude/README.md`](../services/thinker-claude/README.md).

- **Lanes and sessions.** The `main` lane keeps one long-lived Claude Code session; its id is kept
  in `thinker-sessions.json` and resumed after a restart. Each `background` run gets a Claude Code
  process of its own (one session per request, resumed when the request continues later; several
  in parallel). Each `dream` run starts a fresh session. Background and dream runs carry a cost
  budget (`--max-budget-usd`): by default 0.50 USD per background run and 2.00 USD per day for all
  background runs together (`background_budget_usd`, `background_daily_usd` in `core.toml`), and a
  fixed 1.00 USD per dream. The morning run of the Mappe is a background run with its own limit
  (`mappe_morning_budget_usd`, default 1.00 USD), paid from the same money of the day.
- **System prompt in sections.** The prompt is German and assembled from sections (identity,
  answers, speaking, how to work, time, tools, stage, vision, limits, memory, requests, personas,
  session, skills, context line). Background runs add background rules (nobody listens, nothing
  leaves the machine, end with one sentence for the person); the dream lane gets only identity,
  limits, the context line and its own rules. `archyctl tempo --context` shows the sections and
  their sizes.
- **Skills plugin.** Instructions only some turns need live in a local Claude Code plugin,
  [`archy-plugin/`](../services/thinker-claude/archy-plugin/) (`archy:stage`, `archy:photos`,
  `archy:documents`, `archy:personas`, `archy:undo`, `archy:session`, `archy:lanes`,
  `archy:dream-proposals`, `archy:cockpit`, `archy:mappe`), loaded with the SDK's `plugins` option. The prompt holds one sentence
  per skill saying when to load it.
- **First-sentence rule.** In the `main` lane only: when Archy needs a tool, she first writes one
  short sentence with content ("I'll switch the theme to light.") and only then calls the tool.
  That sentence is spoken while the tool runs, so the person hears something within about a
  second even for tool questions. Short English notes the model writes to itself between tools are
  held back and dropped, so they are never read aloud.
- **Lean setup.** None of the person's own Claude Code settings, skills, `CLAUDE.md` or MCP servers
  apply (`setting_sources = []`, `strict_mcp = true`), and Claude Code tools Archy does not need
  are switched off (`disallowed_tools`). This keeps a fresh session small.
- **Permission callback to the guardian.** The SDK's `can_use_tool` callback turns every tool call
  into a `permission_request` event; the core's guardian answers with `permission_decision`. A
  `PreToolUse` hook answering "ask" for every tool (`gate_all_tools = true`) makes sure even the
  calls Claude Code would approve by itself (read-only tools, harmless Bash) reach the guardian.
  A confirmation the person does not answer within 60 s counts as no; the thinker itself gives up
  waiting for a decision after 90 s (`permission_timeout_s`). The thinker announces the capability
  `updated_input` in its `hello`: a decision may then carry a rewritten input (a search to run
  shielded), which the thinker accepts only if nothing but the Bash `command` changed, and exactly
  to the shield call.
- **Tool results for the core.** A `PostToolUse` hook hands the result of every runway tool to the
  core as `think_tool_result` before the model goes on, so the core decides from what came back
  whether foreign text entered the run.
- **Context per turn.** Each `think` carries a context line (time, time zone, how the person
  asked, what is on the stage) and, only when they changed for that session, the persona and
  memory blocks; the first turn of a fresh session also gets the handover.
- **Tempo.** With `think_done` the thinker reports model calls and tools before the first text,
  and context sizes (`TurnTempo`), which the core writes to `timings.jsonl`.

### audio (`crates/audio`)

`archentic-audio` is the ears and voice of Agent Archy
([`crates/audio/src/lib.rs`](../crates/audio/src/lib.rs)). It connects to the core as surface
`audio` over the Unix socket.

- **PipeWire engine** ([`engine.rs`](../crates/audio/src/engine.rs)): capture at 16 kHz is
  always on and feeds a short pre-roll ring, so the first syllable is never cut and starting a
  recording costs nothing. Playback runs at 24 kHz (the PCM rate of `tts`) from a queue.
- **Talk key.** A key bound in Hyprland runs `archyctl talk start` on press and
  `archyctl talk stop` on release (the author uses the Menu key). The core turns that into
  `listen {active}` for all surfaces; audio records while it is active.
- **STT and TTS clients** ([`speech.rs`](../crates/audio/src/speech.rs)): after release (plus a
  40 ms tail) the recording goes to `stt`; the text becomes `ask {source: voice}` with
  `VoiceInfo` (release time, audio length, STT time). For every `speak` sentence it requests PCM
  from `tts`, streams it into playback from the first chunk and reports `sounding` when the first
  sample reaches PipeWire.
- **Barge-in.** Pressing the talk key while Archy speaks clears the playback queue at once, drops
  queued sentences and ignores the rest of that turn; the core interrupts the running turn (unless
  a confirmation is open, then the next spoken words are the answer).
- Settings in `audio.toml` (voice, speed, pronunciation table, STT settings) are re-read once a
  second and apply from the next sentence on.

### stt and tts services (`services/stt`, `services/tts`)

Both are independent services with an OpenAI-compatible HTTP API, so either can be replaced by
another provider or used by other devices.

- **stt** ([`services/stt/stt.service`](../services/stt/stt.service)): `whisper-server` from
  whisper.cpp with the `large-v3-turbo` model on the GPU (Vulkan), German, on port 8881.
  Measured about 0.21 s for a short sentence.
- **tts** ([`services/tts/server.py`](../services/tts/server.py)): a FastAPI server around
  Qwen3-TTS on the GPU, on port 8880. One synthesis at a time; audio is streamed while it is
  generated (first chunk after about 0.4 s).

They keep no state, so the test instance shares them with the production instance.

### shell (`crates/shell`)

`archentic-shell` is the desktop surface ([`crates/shell/src/main.rs`](../crates/shell/src/main.rs)),
GTK4 with `gtk4-layer-shell` under Hyprland. It connects to the core over WebSocket and mostly
listens.

- **The strip** at the bottom of the screen: a layer-shell overlay that never takes keyboard
  focus and never moves windows. It shows Archy's figure in her current state, what she heard,
  her answer as it arrives, short "working" lines, confirmations with Yes/No buttons, and on a
  click "what's behind it" (the actions of the turn). It hides when nothing is going on. The
  display logic is a pure, unit-tested state machine
  ([`display.rs`](../crates/shell/src/display.rs)).
- **The stage** in the middle: a second layer-shell window with one WebKitGTK web view that loads
  the core's `/stage/` page. It appears when the stage has cards and disappears when it is empty.
  The page reports where its cards are, so clicks next to them go through to the windows below.

<div align="center">
<img src="../assets/screens/stage-choice.webp" width="640" alt="The stage: a numbered choice and a recipe card">
<br><sub>The stage: three choices, number 2 picked by voice, a recipe card next to it.</sub>
</div>

### web/stage (`web/stage`)

The stage page: plain ES modules without a build step
([`web/stage/stage.js`](../web/stage/stage.js), `cards.js`, `conn.js`, …). It connects to the
core's event stream, renders the `stage` event (always the whole state, with a sequence number),
and sends `stage_choose`, `stage_nav` and `stage_dismiss` when the person clicks. The Mappe's
stack ([`mappe.js`](../web/stage/mappe.js)) has the buttons Nein / Anders / Ja and the arrow keys
← ↑ →, and sends `mappe_answer`. The core embeds
the folder into its binary; `ARCHENTIC_WEB_DIR` serves it from disk during development. The same
page works in an ordinary browser on the same machine, at `http://127.0.0.1:8890/stage/`.

### Capability modules (`crates/capability-*`)

Each capability is a small Rust MCP server (streamable HTTP) on its own port, with its own unit
and a manifest in [`config/modules.d/`](../config/modules.d/) that lists its tools with a risk
class:

| Module | Port | Tools |
|---|---|---|
| [`desktop`](../crates/capability-desktop/src/lib.rs) | 8892 | windows, workspaces, arrange, focus, move to workspace, switch workspace, themes, text size (through Hyprland) |
| [`vision`](../crates/capability-vision/src/lib.rs) | 8893 | `look`: one picture from the webcam |
| [`files`](../crates/capability-files/src/lib.rs) | 8894 | `find`: photos and documents by name and date (EXIF) |
| [`documents`](../crates/capability-documents/src/lib.rs) | 8895 | letters as Markdown with an HTML rendering for the stage, PDF, printing with `lp` |

Adding a module means: a service, a unit, a manifest in `modules.d`. The core picks it up within
two seconds. See [extending](extending.md).

### archyctl (`crates/archyctl`)

The command-line surface ([`crates/archyctl/src/main.rs`](../crates/archyctl/src/main.rs)).
It talks to the core over the Unix socket (or `--ws`) like any other surface:

| Command | What it does |
|---|---|
| `status`, `watch` | state of the core (thinker, clients, persona, and the cockpit and runway if set); follow every event, tool call and decision |
| `ask`, `confirm`, `talk` | ask something, answer a confirmation, press/release the talk key |
| `modules`, `stage` | modules with state and tools; what is on the stage (`choose`, `clear`, `answer` for the Mappe's card) |
| `mappe` | the open cards; `list`, `show`, `answer`, `undo`, `stats`, `open`, `close`, `morning` |
| `guard` | every rule with its stage; `rules`, `log`, `review [--cards]`, `install-hook`; `--hook claude-code` is the hook itself |
| `shield -- '<command>'` | run a search in the guardian's sandbox (what the guardian rewrites searches to); exit code 126 if the sandbox cannot be set up |
| `requests`, `notices`, `memory`, `persona`, `limits` | the person's readable state |
| `dream`, `session`, `brain` | nightly run, the main session, the shared brain and its export |
| `timings`, `tempo` | voice timings and what comes before the first word |
| `check` | run test requests from `checks/*.toml` (against the test instance by default) |

`--test` points any command at the test instance.

## Anatomy of a turn

From pressing the talk key to the first sound. All voice timings are measured from **releasing
the key**.

```mermaid
sequenceDiagram
    autonumber
    actor P as Person
    participant H as Hyprland
    participant A as audio
    participant S as stt
    participant C as core
    participant T as thinker-claude
    participant CC as Claude Code
    participant V as tts

    P->>H: presses talk key
    H->>C: archyctl talk start → talk {start}
    C->>A: listen {active: true}
    Note over C,A: barge-in: running turn interrupted,<br/>playback cleared
    P->>H: releases key
    H->>C: talk {stop}
    C->>A: listen {active: false}
    A->>S: POST /v1/audio/transcriptions
    S-->>A: text  (stt_ms)
    A->>C: ask {source: voice, voice: VoiceInfo}
    Note right of C: to_text_ms
    C-->>P: understood (shell shows the words)
    C->>T: think {turn_id, text, context, lane: main}
    T->>CC: prompt into the main session
    CC-->>T: first text delta ("I'll look that up.")
    T->>C: think_delta
    Note right of C: to_first_text_ms
    C->>A: speak {seq: 0, text}
    A->>V: POST /v1/audio/speech (pcm, streamed)
    V-->>A: first chunk  (tts_first_chunk_ms)
    A->>C: sounding {seq: 0}
    Note right of C: to_first_sound_ms → timed, timings.jsonl
    CC->>T: tool call
    T->>C: permission_request
    C->>C: guardian: class, rules, snapshot / confirm / deny / card
    C->>T: permission_decision (allow, deny, or allow with a rewritten input)
    CC-->>T: rest of the answer
    T->>C: think_delta …, think_done {cost, usage, tempo}
    C-->>P: say …, done
```

Step by step:

1. **Talk key pressed.** Hyprland runs `archyctl talk start`, which sends `talk` and exits. The
   core cancels a running spoken turn (barge-in) and broadcasts `listen {active: true}`. audio
   starts the recording from its pre-roll; the shell shows "Ich höre …" ("I'm listening …").
2. **Released.** `talk stop` → `listen {active: false}`. audio sends the recording to `stt` and
   then `ask {source: voice}` with the release time, the recording length and the STT time.
3. **Understood.** The core opens a turn, broadcasts `understood` and sends `think` to the
   thinker with the context (time, time zone, stage summary, memory and persona with revisions).
4. **Thinking.** The thinker prompts the main Claude Code session. Following the first-sentence
   rule, a tool question starts with one short sentence before the tool call. Text comes back as
   `think_delta`; the core forwards it as `say` and cuts it into sentences.
5. **Speaking.** Each finished sentence goes to audio as `speak {seq}`. audio fetches PCM from
   `tts` sentence by sentence (at most one ahead of what is sounding) and plays it from the
   first chunk. When the first sample of sentence 0 reaches PipeWire, audio sends `sounding`.
6. **Tools.** Each tool call becomes a `permission_request`; the guardian decides, takes a
   snapshot before the first change of the turn or asks the person, and logs the decision. On the
   wire the answer is `permission_decision` with `allow` true or false; behind it are four
   verdicts: allow, ask (a `confirm_request` to the surfaces first), deny, and in runs nobody
   watches *propose* (the call is refused, and a card in the Mappe asks the person later). A
   search that would cross a secrets folder is allowed with `updated_input`: the same command
   wrapped in `archyctl shield`; the action log then holds both `input` and `input_rewritten`.
   After a runway tool the thinker sends `think_tool_result`, so the next call is decided knowing
   whether foreign text came in. Tools of the core and of modules run behind the core's MCP
   endpoint.
7. **Done.** `think_done` carries cost, token usage, the session id and the tempo. The core
   broadcasts `done` and, once the first sound is known, `timed`.

### `timings.jsonl`

The core appends one line per spoken turn to `~/.local/share/archentic/timings.jsonl`
(`archyctl timings`, `archyctl tempo`):

| Field | Meaning |
|---|---|
| `ts_ms`, `turn_id`, `source`, `text` | when, which turn, how it was asked (`voice` or `check` for spoken turns), the question |
| `timings.stt_ms` | duration of the STT request alone (as reported by audio) |
| `timings.to_text_ms` | release → the core received the recognised text |
| `timings.to_first_text_ms` | release → first text of the answer from the thinker |
| `timings.to_first_sound_ms` | release → first sound handed to the speaker |
| `timings.tts_first_chunk_ms` | TTS latency of the first sentence: `speak` → first audio chunk |
| `turn.to_thinker_ms`, `turn.first_text_ms`, `turn.total_ms` | the core's own timings, measured from receiving `ask` |
| `tempo.model_calls_before_text`, `tempo.model_calls` | model calls up to the first text, and in the whole turn |
| `tempo.tools_before_text[]`, `tempo.tools` | tools called before the first text (name, ms), and in total |
| `tempo.first_text_ms`, `tempo.total_ms` | the thinker's own clock, from `think` |
| `tempo.context_tokens`, `tempo.first_call_tokens` | context size of the last and the first model call |
| `session_id`, `cancelled` | Claude session, and whether the turn was cut off |

Typed turns get a line without `timings` (only `turn`, `tempo` and the fields around them). If no sound comes, the line is written 30 s
after `done` without `to_first_sound_ms`. Measured on the author's machine (median): first word
about 1.1 s, first sound about 1.8 s after release.

## Data and configuration locations

archentic follows the XDG base directories. Every service starts without its settings file
(sensible defaults); `ARCHENTIC_CONFIG_DIR` and `ARCHENTIC_DATA_DIR` override the folders (the
test instance uses that; `XDG_CONFIG_HOME` is never bent, because Claude Code reads it too).

| What | Where |
|---|---|
| Settings | `~/.config/archentic/`: `core.toml`, `thinker-claude.toml`, `audio.toml`, `shell.toml`, `lanes.toml`, `guardian.toml`, `persona.toml`, `personas/`, `modules.d/`, one `<module>.toml` per capability. Examples in [`config/`](../config/) and [`services/thinker-claude/thinker-claude.example.toml`](../services/thinker-claude/thinker-claude.example.toml) |
| Data that stays on the machine | `~/.local/share/archentic/`: `conversation.jsonl`, `action-log.jsonl`, `notices.jsonl`, `limits.jsonl`, `timings.jsonl`, `checks.jsonl`, `state.json`, `session.json`, `thinker-sessions.json`, `thinker-context.json`, `documents/`; from the guardian's rules `guard-observed.jsonl` (what rules only observed), `guard-hook-taint.json` (foreign text per Claude Code session) and `guard-hook-backups/` (the `settings.json` as it was before `archyctl guard install-hook`); from the Mappe `mappe-undo/<card>.json` (how things were before a yes) |
| The person's readable files ("brain") | `memory/`, `lessons.md`, `requests/`, `dreams/`, `handover/`, `archentic-export/`: in the data folder, or in `brain_dir` if set in `core.toml` (personas then from `brain_dir/personas/`) |
| The cockpit, if `cockpit_dir` is set | a folder of the person's own with its conventions (`AGENTS.md`, `USER.md`, `STATUS.md`, `journal/`, `inbox/`, `decisions/`, `templates/`, …). archentic uses in it: `memory/archy/<topic>.md` (memory), `memory/archy/dreaming/` (nightly reports), `journal/<year>/<date>.md` (journal entries, the handover of a fresh session), `proposals/` (the Mappe's cards), `personas/<id>.md`, and the generated `skills/waechter/SKILL.md` plus a marked section of `AGENTS.md`. Requests, lessons and the Markdown export stay in the data folder (or `brain_dir`) |
| Cache (rebuildable) | `~/.cache/archentic/<name>/`, e.g. stage thumbnails in `core/thumbs/` |
| Runtime | `$XDG_RUNTIME_DIR/archentic/core.sock` |
| Logs | the systemd journal only: `journalctl --user -u archentic-core` (one `key=value` line per important event) |
| Units | `~/.config/systemd/user/`, installed from [`systemd/`](../systemd/) by [`scripts/install.sh`](../scripts/install.sh) |

API keys for additional MCP servers go into a separate `chmod 600` file in the settings folder
(`secrets.env`) that a small header helper of the thinker reads, and the core itself for runway; it
is deliberately not loaded into any environment, so the commands Agent Archy runs cannot see it.

## The protocol crate

[`crates/protocol/src/lib.rs`](../crates/protocol/src/lib.rs) (`archentic-protocol`) is the
**single source of truth** for the events. Every message is one envelope:

```json
{"v":0,"ts_ms":1796070559000,"type":"ask","text":"Wie spät ist es in New York?","source":"text"}
```

(The question means "What time is it in New York?")

The event types, grouped by direction:

| Direction | Events |
|---|---|
| any client → core | `hello` (with optional `capabilities`), `status_request` |
| surface → core | `ask`, `talk`, `listen_file`, `cancel`, `confirm_answer`, `stage_choose`, `stage_nav`, `stage_dismiss`, `mappe_answer`, `mappe_undo`, `mappe_command`, `persona_switch`, `dream_start`, `session_command` |
| core → clients | `welcome`, `understood`, `working`, `say`, `done`, `error`, `status`, `action_logged`, `listen`, `speak`, `timed`, `confirm_request`, `confirm_resolved`, `stage`, `mappe_reply`, `notice`, `dream_reply`, `session_reply` |
| audio → core | `audio_state`, `sounding` |
| core → thinker | `think`, `interrupt`, `permission_decision`, `tools_changed` |
| thinker → core | `think_delta`, `think_tool`, `think_tool_result`, `permission_request`, `think_done`, `think_error` |

From these Rust types, `cargo run -p archentic-protocol --bin protocol-gen` generates

- the JSON Schema [`crates/protocol/schema/events.schema.json`](../crates/protocol/schema/events.schema.json)
  for modules in other languages, and
- the TypeScript types in [`web/src/protocol/`](../web/src/protocol/), used as JSDoc types by
  the stage page.

The three `mappe_*` events come from surfaces only; the core does not accept them from the thinker.
`status` also reports the cockpit (reachable, last write) and runway (host, connected, last call)
when they are configured.

The protocol version is `0`; clients reconnect every 2 s when the core is away and announce
themselves with `hello` again.

## Ports

| Port | Service | Test instance |
|---|---|---|
| 8880 | `tts` (OpenAI-compatible) | shared |
| 8881 | `stt` (OpenAI-compatible) | shared |
| 8890 | `core`: `/events` (WebSocket), `/mcp`, `/stage/` | 8990 |
| 8892 | `desktop` (MCP) | 8992 |
| 8893 | `vision` (MCP) | 8993 |
| 8894 | `files` (MCP) | 8994 |
| 8895 | `documents` (MCP) | 8995 |
| — | runway (a remote server, set in `core.toml`) | 8996: a fake runway with invented tasks ([`checks/lib/fake_runway.py`](../checks/lib/fake_runway.py)) |

New modules take the next free port from 8891 on; the test instance uses the production port plus
100. Anything that should be reachable from other devices is published separately (for example
with `tailscale serve`), never by the module itself. The author does that for the two senses
only; the core and its stage page are not published.

## The test instance

A second, complete Agent Archy runs next to the real one for automated checks, so that tests never
touch the person's conversation, memory or settings
([`crates/archyctl/src/instance.rs`](../crates/archyctl/src/instance.rs),
[`checks/README.md`](../checks/README.md)).

| | Production | Test instance |
|---|---|---|
| Target | `archentic.target` (starts with the session) | `archentic-test.target` (never enabled; started and stopped by `archyctl check`) |
| Units | `archentic-*.service` | `archentic-test-*.service` |
| Core | `127.0.0.1:8890`, `$XDG_RUNTIME_DIR/archentic/core.sock` | `127.0.0.1:8990`, `$XDG_RUNTIME_DIR/archentic-test/core.sock` |
| Settings | `~/.config/archentic/` | `~/.config/archentic-test/` (templates in [`config/test/`](../config/test/)) |
| Data | `~/.local/share/archentic/` | `~/.local/share/archentic-test/` |
| Cache | `~/.cache/archentic/` | `~/.cache/archentic-test/` |
| Brain and cockpit | the person's | made-up data from [`checks/fixtures/brain/`](../checks/fixtures/brain/), copied fresh at every reset |
| runway | the person's server | `archentic-test-runway.service`: a fake on `127.0.0.1:8996`, seeded from [`checks/fixtures/runway.json`](../checks/fixtures/runway.json), no key |
| Snapshots | yes | off (`snapshots = false`) |
| Audio | PipeWire, talk key | `--no-pipewire`: only injected WAV files (`listen_file`) |
| Shell, dream and morning timers | yes | no |

`archyctl check` resets the test instance to a clean state before a run (keeping only the
result archives, `checks.jsonl` and `tempo-bench.jsonl`), starts it if needed and stops it afterwards. The guardian's
fixed floor protects the production folders from a test instance's background runs too.

## Design decisions

| Decision | Why |
|---|---|
| **Core in Rust** (also audio, shell, capabilities) | These services run all the time and are meant to take over the whole system up to the lock screen; the compiler catches many mistakes, also in AI-written code, and each service is a single binary. |
| **Claude Code as the brain**, through the Agent SDK | Archy can do everything Claude Code can on day one (tools, sub-agents, skills, MCP, persistent sessions); only the thinker depends on the provider, so another one can be added as another thinker service. |
| **MCP for capabilities** | One open standard any thinker can use; a capability is just another service with a manifest, added at run time without a rebuild. |
| **Every module its own service** | Replace it, restart it or leave it out without the others noticing; the language per module is free. |
| **Guardian in code, not in the prompt** | A prompt can be talked around; a fixed rule in the core cannot, and every decision is logged. |
| **Markdown and JSONL files as memory and state** | The person can read, correct, move and back up what Archy knows; other agents can share it; everything else can be rebuilt from it. |
| **snapper snapshots before changes** | Archy acts with a free hand; a btrfs snapshot of `/` and `/home` (≈ 150 ms) makes almost any change undoable ("undo that"). |
| **Content as web, desk surface native** | Only a native layer-shell program can draw above all windows without stealing focus; web is the best tool for letters, photos and documents, and the same page works in a browser. |
| **Hearing and speaking local, OpenAI-compatible** | Speech stays on the machine and each sense can be swapped for another provider. |

## Planned

archentic is pre-alpha and built step by step. Not there yet, among other things: a second
thinker for another model provider, mail and other outside capabilities, deadlines instead of
confirmations for final actions, an append-only backup on a second machine, and replacing
notifications, launcher, bar, lock screen and login. A phone surface was on the roadmap and has
been struck: access from a phone is to become a separate app in a project of its own, and nothing
for it is built here; the stage page is served on `127.0.0.1` only.
Agent Archy speaks German today; other languages, English first, are planned. See the roadmap in
[`PLAN.en.md`](project/PLAN.en.md) and the material in [project/](project/).
