# Extending archentic: modules, checks and skills

This guide is for developers who want to teach Agent Archy something new. It explains how a
**capability module** plugs into archentic, walks through a real one (`files`), and then covers
the other places you usually touch along the way: a **check** that proves the feature works for
a person, a **skill** that tells Archy how to use it, the **event protocol**, building, testing
and the coding conventions.

The binding rules for modules are in the module contract, [`docs/MODULES.md`](MODULES.md). It is
written in German (the project's planning language); this page is the English walk-through and
links back to it where details matter. When the two disagree, the contract and the code win.

**Contents**

1. [The big picture](#the-big-picture)
2. [What a module is](#what-a-module-is)
3. [How a capability tool reaches Archy](#how-a-capability-tool-reaches-archy)
4. [Walk-through: the `files` module](#walk-through-the-files-module)
5. [Adding your own capability module](#adding-your-own-capability-module)
6. [Adding a check](#adding-a-check)
7. [Adding a skill to Archy's plugin](#adding-a-skill-to-archys-plugin)
8. [The event protocol and its generated types](#the-event-protocol-and-its-generated-types)
9. [Building and testing](#building-and-testing)
10. [Coding conventions](#coding-conventions)

---

## The big picture

archentic is a set of small services on one Linux machine. Everything listens on `127.0.0.1`
only.

```mermaid
flowchart LR
    subgraph surfaces["Surfaces"]
        audio["audio<br/>(talk key, mic, speaker)"]
        shell["shell<br/>(stage window)"]
        archyctl["archyctl<br/>(CLI)"]
    end
    subgraph senses["Senses (OpenAI-compatible HTTP)"]
        stt["stt :8881"]
        tts["tts :8880"]
    end
    core["core :8890<br/>conversation · guardian · action log<br/>events + MCP endpoint"]
    thinker["thinker-claude<br/>(Claude Agent SDK)"]
    subgraph caps["Capability modules (MCP servers)"]
        desktop["desktop :8892"]
        vision["vision :8893"]
        files["files :8894"]
        documents["documents :8895"]
    end

    surfaces <-- "events (WebSocket / Unix socket)" --> core
    audio --> stt
    audio --> tts
    thinker <-- "events" --> core
    thinker -- "MCP: mcp__archentic__*" --> core
    core -- "MCP client" --> caps
```

- The **core** ([`crates/core`](../crates/core)) holds the conversation, runs the **guardian**
  (the fixed rules about what may happen) and writes the action log.
- The **thinker** ([`services/thinker-claude`](../services/thinker-claude)) drives Claude Code
  through the Claude Agent SDK. It sees exactly one MCP server by default: the core's own, at
  `http://127.0.0.1:8890/mcp`.
- **Capability modules** are MCP servers. The thinker never talks to them directly: the core
  connects to them as an MCP client and re-offers their tools through its own endpoint. That
  is what lets the guardian see and decide every single call.

## What a module is

A module is a separate process with a described interface. It can be restarted, replaced or
left out without the others noticing; the language it is written in does not matter as long as
it speaks its interface. Every module brings exactly five things (contract, sections 1–6):

| # | What | Where |
|---|---|---|
| 1 | a **systemd user unit** `archentic-<name>.service` | [`systemd/`](../systemd) |
| 2 | a **manifest** `<name>.toml` | [`config/modules.d/`](../config/modules.d), installed to `~/.config/archentic/modules.d/` |
| 3 | one of three **interfaces**: events, MCP or OpenAI-compatible HTTP | in the code |
| 4 | **logging to the journal**; settings and data in fixed places | `~/.config/archentic/<name>.toml`, `~/.local/share/archentic/` |
| 5 | a **check** that `archyctl check` can run | [`checks/`](../checks) |

There are five kinds of module:

| `kind` | Role | Interface | Examples |
|---|---|---|---|
| `core` | the core itself (exactly one) | events (server), MCP (server) | `core` |
| `surface` | what the person sees and hears | events (client, role `surface`) | `archyctl`, `audio`, `shell` |
| `thinker` | the language model behind it | events (client, role `thinker`) | `thinker-claude` |
| `capability` | something Archy can *do* | MCP (server) | `desktop`, `vision`, `files`, `documents` |
| `sense` | hearing and speaking | HTTP, OpenAI-compatible | `stt`, `tts` |

This guide is about **capabilities**, the most common way to extend archentic.

## How a capability tool reaches Archy

1. **Discovery.** The core reads its `modules.d/` folder at start and then every 2 seconds
   (`modules_dir` in `core.toml`; code: [`crates/core/src/modules.rs`](../crates/core/src/modules.rs)).
   For every manifest with `kind = "capability"` and an `[[interface]]` of `type = "mcp"`,
   `side = "server"` and an `http(s)://` endpoint, it connects as an MCP client (streamable HTTP)
   and lists the module's tools. No restart is needed: drop a manifest in and the tools appear;
   remove it and they disappear. An invalid manifest is skipped with a warning in the journal.
2. **Re-offering.** The core offers each tool through its own MCP endpoint as
   `<module>_<tool>`, so the thinker sees `files.find` as **`mcp__archentic__files_find`**.
   Name, description and input schema come from the module's own `tools/list`. When the set of
   tools changes, the core sends `notifications/tools/list_changed` to connected sessions.
3. **Guardian.** Every call goes through the guardian before it is forwarded. The guardian takes
   the tool's **risk class from the manifest** (not from the module itself):

   | `risk` | Meaning | What happens today |
   |---|---|---|
   | `read` | only reads, changes nothing | allowed |
   | `change` | changes something on the machine, can be undone | a filesystem snapshot (`root` and `home`) before the first change of a turn |
   | `final` | changes something for good, cannot be undone | like `change` for now (the code leaves room for a deadline later) |
   | `outside` | leaves the machine: send, order, pay | the person is asked first (*„Darf ich … ausführen? Das geht nach außen.“* – "May I run …? This leaves the machine.") |

   A tool that is not listed in the manifest counts as **`change`**. On top of the risk class, the
   guardian's fixed **never-list** applies to every string in every tool input, whatever the
   module declares (code: [`crates/core/src/guardian.rs`](../crates/core/src/guardian.rs) and
   [`crates/core/src/risk.rs`](../crates/core/src/risk.rs)). Two more things follow from the
   guardian's rules ([`crates/core/src/rules.rs`](../crates/core/src/rules.rs), see
   [security](security.md)): in a run that has taken in **foreign text** (a web page, the camera,
   a file from a download or inbox folder), a tool with risk `outside` or `final` is always asked
   about, whatever else would let it run; and a module tool is called with exactly the input the
   model gave. The guardian rewrites inputs only for Bash searches it runs shielded, never for
   module tools.
4. **Lanes.** Archy also works when nobody is watching: in background runs and in the nightly
   look back ("dream"). What a session may use there is decided by the lane rules
   ([`config/lanes.example.toml`](../config/lanes.example.toml), `hub::lane_policy` in the core).
   Module tools are filtered by their risk class: in the background, read-only module tools pass,
   changing ones only when they are listed under `core_tools` (e.g. `"desktop_theme_set"`); in
   the dream lane only listed ones. The list a session gets (`tools/list`) already leaves out
   what its lane can never use, but the guardian stays the real gate. An `outside` tool never
   runs in these lanes. Where the conversation would ask the person, a background or nightly run
   gets a refusal and the core lays a card into the **Mappe** (the stack of cards the person
   answers with yes, no or differently) instead; the call can then run later with the card as
   the yes.
5. **Logging and forwarding.** The decision is written to the action log, the call goes to the
   module (timeout 120 s), and the result returns to the thinker. If the module is down, Archy
   gets a clear error text and the core reconnects in the background.

```mermaid
sequenceDiagram
    participant P as Person
    participant C as core
    participant T as thinker (Claude Code)
    participant G as guardian (in core)
    participant M as files module
    P->>C: ask „Zeig mir die Fotos von Weihnachten.“
    C->>T: think
    T->>C: MCP call mcp__archentic__files_find {kind: photo, from, to, every_year}
    C->>G: authorize (declared risk: read)
    G-->>C: allow (logged)
    C->>M: MCP call find {…}
    M-->>C: one line per file
    C-->>T: tool result
    T->>C: MCP call mcp__archentic__stage_show {kind: gallery, …}
    T-->>C: one spoken sentence
    C-->>P: say + gallery on the stage
```

A module never draws on the screen itself. If it has something to show, it returns **absolute
paths** in its result and Archy puts them on the stage with the core's `stage_show` tool. The
stage page is served by the core at `http://127.0.0.1:8890/stage/`.

![A choice card on the stage](../assets/screens/stage-choice.webp)

## Walk-through: the `files` module

`files` finds the person's photos and documents by name and date. It has one tool, `find`, and
it only reads, which makes it the smallest complete example. Everything lives in
[`crates/capability-files`](../crates/capability-files).

### The crate

| File | What it does |
|---|---|
| [`Cargo.toml`](../crates/capability-files/Cargo.toml) | library `archentic_files` plus binary `archentic-files`; depends on `rmcp` (features `server`, `macros`, `transport-streamable-http-server`), `axum`, `tokio`, `schemars` |
| [`src/main.rs`](../crates/capability-files/src/main.rs) | CLI (`clap`): no subcommand runs the server; `find` runs one search from the terminal; sets up `tracing` to stderr; stops cleanly on SIGTERM |
| [`src/lib.rs`](../crates/capability-files/src/lib.rs) | `Server::bind` / `serve`: an `axum` router with `GET /health` (returns `ok`) and the MCP service nested at `/mcp`; graceful shutdown with a 3 s grace period |
| [`src/mcp.rs`](../crates/capability-files/src/mcp.rs) | the MCP server: the `find` tool, its argument struct, server info |
| [`src/config.rs`](../crates/capability-files/src/config.rs) | settings from environment variables and the optional `files.toml`; reads the guardian's `secret_dirs` so they are never searched |
| `src/search.rs`, `src/names.rs`, `src/exifdate.rs` | the actual work: walking folders, tolerant name matching, EXIF dates |
| [`tests/mcp.rs`](../crates/capability-files/tests/mcp.rs) | end-to-end test: starts the server on port 0 against a temp home, calls `find` through a real MCP client |

### The tool

The tool is a method on a struct, marked with `rmcp`'s macros. The argument struct derives
`JsonSchema`; its doc comments become the parameter descriptions the model reads.

```rust
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct FindArgs {
    /// Words that must all occur in the file or folder name; case, ä/ae and separators do not
    /// matter. Leave it out to search by date only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// First day, YYYY-MM-DD, inclusive. …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    // … kind, to, every_year, limit
}

#[tool_router]
impl FilesMcp {
    #[tool(description = "Find the person's photos and documents by name and/or date in their \
        usual folders. One line per file with date, kind, size, pixel size and absolute path, \
        oldest first. Read-only; hidden folders and secrets are never searched.")]
    async fn find(&self, Parameters(a): Parameters<FindArgs>) -> Result<String, String> {
        let r = find(&self.config, self.cache.clone(), &a).await;
        match &r {
            Ok(_) => info!(tool = "find", ok = true, "tool done"),
            Err(e) => warn!(tool = "find", ok = false, error = %e, "tool done"),
        }
        r
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for FilesMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, VERSION))
            .with_instructions("Finds the person's photos and documents by name and date. Read-only.")
    }
}
```

A few things worth copying:

- **Errors are results, not crashes.** `Err(String)` becomes an MCP error result with a sentence
  the model can act on (`'from' (2025-12-26) is after 'to' (2025-12-24)`).
- **Results are plain, compact text** in English, made for the model, not for the person. Archy
  turns them into one German sentence. The `files` result is one line per file ending with the
  absolute path, so Archy can hand the paths straight to the stage.
- **One structured log line per call** (`tool done tool="find" ok=true`), so
  `journalctl --user -u archentic-files | grep` finds it.
- **Settings are re-read on every call** (`files.toml`, `guardian.toml`), so changes apply without
  a restart. Every path can be overridden through an environment variable
  (`ARCHENTIC_FILES_ADDR`, `ARCHENTIC_FILES_CONFIG`, `ARCHENTIC_FILES_GUARDIAN`,
  `ARCHENTIC_CONFIG_DIR`), which is how the tests and the test instance point it elsewhere.
- **It starts without a settings file.** Defaults are in the code; the example file
  [`config/files.example.toml`](../config/files.example.toml) documents them.

### The manifest

[`config/modules.d/files.toml`](../config/modules.d/files.toml):

```toml
manifest = 0
name = "files"
kind = "capability"
description = "Finds the person's photos and documents by name and date (EXIF for photos) in their usual folders"
version = "0.1.0"
unit = "archentic-files.service"
languages = []

[[interface]]
type = "mcp"
side = "server"
endpoint = "http://127.0.0.1:8894/mcp"
mcp_server = "files"

[[tool]]
name = "find"
description = "Photos and documents by name (tolerant of case and umlauts) and date range or the same days every year; sorted by date"
risk = "read"

[paths]
config = "~/.config/archentic/files.toml"

[check]
url = "http://127.0.0.1:8894/health"
```

The core needs `manifest` (`0`), `name` (lower case letters, digits and `-`; it should match the file name, a mismatch is logged as a warning), `kind`, the
MCP `[[interface]]` and the `risk` of each tool. The other fields are for people and for
`archyctl modules`, which lists every module with its state and tools. For a module with tools
that change things, look at [`config/modules.d/desktop.toml`](../config/modules.d/desktop.toml)
(`windows` is `read`, `theme_set` is `change`) or
[`config/modules.d/documents.toml`](../config/modules.d/documents.toml).

### The unit

[`systemd/archentic-files.service`](../systemd/archentic-files.service), the parts the contract
requires:

```ini
[Unit]
Description=archentic files (find photos and documents)
PartOf=archentic.target
StartLimitIntervalSec=0

[Service]
Type=simple
ExecStart=%h/.local/bin/archentic-files
Environment=RUST_LOG=info
Restart=always
RestartSec=2
TimeoutStopSec=10

[Install]
WantedBy=archentic.target
```

`PartOf=` makes `systemctl --user restart archentic.target` take the module along;
`Restart=always` with `StartLimitIntervalSec=0` brings a crashed module back after 2 s, forever.
Use `%h` instead of a home path so the unit works for anyone.

### The test-instance twin

Checks never run against the person's real conversation. They run against a second, separate
**test instance** (`archentic-test.target`) whose ports are the production ports **+ 100**. So
`files` also has [`systemd/archentic-test-files.service`](../systemd/archentic-test-files.service)
(port 8994, `ARCHENTIC_CONFIG_DIR=%h/.config/archentic-test`) and a manifest in
[`config/test/modules.d/files.toml`](../config/test/modules.d/files.toml). Its settings
template [`config/test/files.toml`](../config/test/files.toml) points the search at a test folder
instead of the person's pictures.

## Adding your own capability module

Say you want a `weather` module. The checklist (contract, last section):

1. **Write the service.** A Rust crate `crates/capability-weather/` is easiest: copy the shape
   of `capability-files` (`main.rs`, `lib.rs` with `/health` and `/mcp`, `mcp.rs` with your
   tools, `tests/mcp.rs`). The workspace picks up every crate under `crates/` automatically.
   Any other language works too, as long as it serves MCP over **streamable HTTP** on
   `127.0.0.1` and answers `GET /health` with 200.
2. **Pick a port.** The contract says: the next free one from `8891` upwards (the table of used
   ports is in section 3 of [`MODULES.md`](MODULES.md); add yours there). Today `8891` and
   `8896`–`8899` are free; `8996` is taken in the test instance (the fake task server of the
   checks), so `8896` has no free twin. Stay inside `8890–8899`: the guardian denies shell commands that name
   one of these ports on a local address (`127.0.0.1:`, `localhost:`, `[::1]:`, …), so nobody can bypass it with `curl`. The test
   twin gets port + 100 (the guardian protects `8990–8999` the same way).
3. **Write the manifest** `config/modules.d/weather.toml` with a `risk` for every tool. Be
   honest: a tool that changes anything is `change`, a tool that sends anything off the machine
   is `outside`.
4. **Write the units** `systemd/archentic-weather.service` and
   `systemd/archentic-test-weather.service`, add the test manifest to `config/test/modules.d/`,
   and add the units to `Wants=` in `systemd/archentic.target` and `systemd/archentic-test.target`.
5. **Install.** Add the name to `CAPABILITIES` in [`scripts/install.sh`](../scripts/install.sh) and
   run `scripts/install.sh --start`: it builds the binary into `~/.local/bin/`, installs the units
   and the manifest, enables the unit and restarts `archentic.target`. Once the module answers,
   the core connects within two seconds; `archyctl modules` shows the module and its tools.
6. **Tell Archy how to use it**, if the tool name and description are not enough: a skill (see
   below), or for something nearly every turn needs, a line in the thinker's system prompt.
7. **Prove it** with a check (see below).

Keep in mind (contract, sections 4 and 5):

- Log to stdout/stderr only (`tracing` with `RUST_LOG`; Python: `logging` and
  `PYTHONUNBUFFERED=1`). No log files of your own.
- Settings in `~/.config/archentic/<name>.toml` (or `$ARCHENTIC_CONFIG_DIR`), optional. The
  person's data in `~/.local/share/archentic/` (or `$ARCHENTIC_DATA_DIR`) as readable files
  (JSONL, TOML, Markdown); anything that can be rebuilt goes to `~/.cache/archentic/<name>/`.
- A module never writes into the person's **cockpit** (the shared Markdown folder, `cockpit_dir`
  in `core.toml`) itself. Archy reads and writes it only through the core's `brain_*` tools, and
  only the core creates the Mappe's cards.
- **Secrets** (API keys) never in the repo and never in the manifest; use an
  `EnvironmentFile=` outside the repo.
- Crash any time you must; systemd restarts you. On SIGTERM, finish and exit within 10 s.

> **Module or plain MCP server?** An existing remote MCP server can also be given to the thinker
> directly, under `[mcp_servers]` in
> [`thinker-claude.example.toml`](../services/thinker-claude/thinker-claude.example.toml). Its
> tools then have no manifest: the guardian lets those whose name says they only read run and
> asks for everything else, and what such a tool returns counts as foreign text. A module is the better choice when you want proper risk classes,
> health checks and the test instance.

## Adding a check

A check turns a sentence a person would say into an automated test. One TOML file per check in
[`checks/`](../checks); the full format is in [`checks/README.md`](../checks/README.md).

```sh
archyctl check E7              # run one check (against the test instance)
archyctl check E7 --runs 5     # repeat, print min · median · max timings
archyctl check --all           # every check
archyctl check E7 --audio      # speak the question from checks/audio/E7-1.wav instead
```

Each `[[ask]]` is sent as if the person typed it; `archyctl` waits for the turn's `done` and
evaluates the expectations. Regular expressions are matched case-insensitively against the full
answer. The asks of one file share a conversation, so a later one can refer to an earlier one.

The photo check [`checks/E7.toml`](../checks/E7.toml) shows the pattern for a capability:

```toml
id = "E7"
# shortened: see the file for the note, all expectations and the full restore
title = "Fotos von Weihnachten zeigen und blättern"   # "Show the Christmas photos and page through them"
timeout_ms = 180000
max_total_ms = 120000

[[ask]]
text = "Zeig mir die Fotos von Weihnachten."           # "Show me the photos from Christmas."
setup = '''
photos="$HOME/Bilder/archentic-test"; if [ "$ARCHENTIC_INSTANCE" = test ]; then photos="$ARCHENTIC_DATA_DIR/files/archentic-test"; fi
python3 lib/stage.py clear &&
python3 lib/fixtures.py photos "$photos" "$ARCHENTIC_CHECK_TMP/christmas.txt"
'''
verify = '''
python3 lib/stage.py expect gallery --paths "$ARCHENTIC_CHECK_TMP/christmas.txt" --save "$ARCHENTIC_CHECK_TMP/gallery.json"
'''
expect_tool = ['^mcp__archentic__files_find', '^mcp__archentic__stage_show .*"gallery"']
expect_no_snapshot = true
expect_none = ['\*\*', '\.jpe?g\b']    # no Markdown, no file names read out

[[ask]]
text = "Weiter."                                       # "Next."
verify = 'python3 lib/stage.py grew "$ARCHENTIC_CHECK_TMP/gallery.json" page'
restore = '''…remove the test photos, clear the stage…'''
expect_tool = ['^mcp__archentic__stage_update .*"page"']
expect_no_snapshot = true
```

What to check for a new capability:

- **`expect_tool`**: the answer came the intended way (your module's tool was called and
  allowed), not by chance or from the conversation.
- **`setup` / `verify` / `restore`**: bash commands run in `checks/`. `setup` prepares the
  machine, `verify` looks at the result on the system (exit 0 = pass), `restore` **always** runs
  and puts everything back. Use the environment `archyctl` provides (`$ARCHENTIC_DATA_DIR`,
  `$ARCHENTIC_CONFIG_DIR`, `$ARCHENTIC_CHECK_TMP`, …), never `~/.config/archentic` directly, so the
  same check works against the test instance and, with `--live`, against production.
- **`expect_snapshot` / `expect_no_snapshot`**: a `read` tool must not cause a snapshot; a
  `change` tool must.
- **`confirm = "yes"`** for an `outside` tool: `archyctl` answers the confirmation itself. Without
  it, an unexpected confirmation fails the ask.
- **Shared helpers** live in [`checks/lib/`](../checks/lib): `stage.py` for stage cards,
  `fixtures.py` for test photos and documents, `desktop_state.py` for desktop state, `step7.py`
  and `step7b.py` for requests, memory, notices, limits and sessions, `first_sentence.py` for the
  lead-in sentence, `cockpit.py` for the cockpit (journal, memory, inbox), `mappe.py` for cards
  and their answers, `step8_guard.py` for the rules, the Claude Code hook and shielded searches,
  `brain_fixture.py` for the test brain. They have their own unit tests (`test_*.py`).
- **Invented data only.** The test instance works on a made-up cockpit copied from
  [`checks/fixtures/brain/`](../checks/fixtures/brain) and on a fake task server
  ([`checks/lib/fake_runway.py`](../checks/lib/fake_runway.py), port 8996, seeded from
  [`checks/fixtures/runway.json`](../checks/fixtures/runway.json)). A check never needs the real
  ones; if yours needs new material, invent it and add it there.
- **Spoken version**: `--audio` plays `checks/audio/<ID>-<n>.wav` instead of typing the ask. The
  recordings are committed; the helper script that makes them with the TTS service is not part
  of the public repository yet, so a new check without a recording simply runs typed.

Unknown keys are an error, so a typo cannot silently disable an expectation. Results are
appended to `checks.jsonl` in the instance's data folder.

The ids say what a check belongs to:

| Ids | What they cover |
|---|---|
| `E1`–`E8`, `E10` | the everyday requests from [`EMMA-TEST.md`](project/EMMA-TEST.md): listening and answering fast, wishes instead of settings, a repair, a letter held into the camera, the reply letter, choosing by word and by click, photos, a reminder, memory and handing things over |
| `U1`–`U3` | questions about the system, desktop control, acting and looking under the hood |
| `B1`, `D1`, `L1`, `P1`, `T1`, `X1` | several background runs at once, the nightly run, limits, personas, the first-sentence rule, the Markdown export |
| `R1`–`R3` | a deleted file brought back, the conversation surviving a restart, a fresh session with a handover |
| `C1`–`C3` | the cockpit and the task server: "what's on today?", remembering in the cockpit and the handover in the journal, a reminder as a task with a due date |
| `M1`–`M3` | the Mappe: a background run lays down a card instead of giving up, answering cards with yes, no and differently, the morning run without duplicates |
| `G1`–`G3` | the guardian's rules: the hook for Claude Code and the generated rule texts, foreign text that asks for a payment, searches that run shielded while what is locked stays out |
| `tempo.toml` | not a check but the fixed questions of `archyctl tempo --bench` |

## Adding a skill to Archy's plugin

Instructions that only some turns need do not belong in the system prompt. They live in Archy's
own Claude Code plugin, [`services/thinker-claude/archy-plugin/`](../services/thinker-claude/archy-plugin),
which every session loads through the SDK's `plugins` option. Archy loads a skill with the
`Skill` tool the first time she needs it in a conversation; after that it stays in context.

```
archy-plugin/
├── .claude-plugin/plugin.json      name "archy"
└── skills/
    ├── cockpit/SKILL.md
    ├── documents/SKILL.md
    ├── dream-proposals/SKILL.md
    ├── lanes/SKILL.md
    ├── mappe/SKILL.md
    ├── personas/SKILL.md
    ├── photos/SKILL.md             ← archy:photos
    ├── session/SKILL.md
    ├── stage/SKILL.md
    └── undo/SKILL.md
```

A skill is one folder (English name) with a `SKILL.md` (German text, because it is Archy's own
voice). The `photos` skill, which teaches her the `files` module:

```markdown
---
name: photos
description: Fotos und Dateien deines Menschen finden und als Galerie zeigen, etwa „die Fotos von Weihnachten“. Laden, bevor du Fotos oder Dateien suchst.
---

# Fotos und Dateien finden

Fotos und Dateien suchst du mit mcp__archentic__files_find. …
```

(*"Find your person's photos and files and show them as a gallery, e.g. 'the photos from
Christmas'. Load before you search for photos or files."*)

To add one:

1. Create `skills/<name>/SKILL.md` with front matter `name` (= folder name) and a one- or
   two-sentence `description` that contains **„Laden“** ("load", saying when to load it) and no
   `": "` (it would break the front matter).
2. Name tools in full, as the thinker sees them: `mcp__archentic__<module>_<tool>`.
3. Add one sentence to `PROMPT_SKILLS` in
   [`services/thinker-claude/thinker.py`](../services/thinker-claude/thinker.py) saying when to
   load `archy:<name>`.
4. Add the name to `EXPECTED` in
   [`tests/test_skills.py`](../services/thinker-claude/tests/test_skills.py). That test checks
   all of the above.
5. Rebuild the core: it embeds the skills into its Markdown export for other agents
   ([`crates/core/src/brain_export.rs`](../crates/core/src/brain_export.rs);
   [`build.rs`](../crates/core/build.rs) makes cargo notice skill changes).

These are Archy's built-in skills. Your own instructions need no code: put them into a folder named
in `core.toml`, see [shared skills](configuration.md#shared-skills).

More about the plugin and why skills save context: the
[thinker README](../services/thinker-claude/README.md), section "Skills".

## The event protocol and its generated types

Surfaces, the thinker and the core talk in JSON events (`{"v":0,"ts_ms":…,"type":"…",…}`) over
WebSocket `ws://127.0.0.1:8890/events` or the Unix socket
`$XDG_RUNTIME_DIR/archentic/core.sock` (one object per line). Capability modules do not need
this; it matters when you build a surface or change the core.

The single source of truth is the Rust crate
[`crates/protocol/src/lib.rs`](../crates/protocol/src/lib.rs) (`archentic-protocol`, imported as
`protocol`). The types derive `serde`, `schemars::JsonSchema` and `ts_rs::TS`. After changing them,
regenerate from the repository root:

```sh
cargo run -p archentic-protocol --bin protocol-gen
```

This writes

- the JSON Schema [`crates/protocol/schema/events.schema.json`](../crates/protocol/schema/events.schema.json),
  for modules written in other languages to validate against, and
- the TypeScript types in [`web/src/protocol/`](../web/src/protocol), which the stage page's
  plain JavaScript uses through JSDoc `@typedef {import(...)}` comments (there is no build step).

Commit the generated files together with the change. A new top-level type also has to be added
to the export list in [`protocol-gen.rs`](../crates/protocol/src/bin/protocol-gen.rs). The flow of
a turn is described in the crate's doc comment; the protocol version is `PROTOCOL_VERSION`
(bump it on incompatible changes).

Two rules a new client has to know. A thinker may announce capabilities in its `hello`
(`capabilities: ["updated_input"]` means: I run the rewritten input of a `permission_decision`);
a thinker that announces nothing never gets one. And the Mappe's events (`mappe_answer`,
`mappe_undo`, `mappe_command`) are for surfaces: the core ignores them from a thinker, because
only the person answers a card.

## Building and testing

Requirements: a Rust toolchain (edition 2024, via `rustup`), [`uv`](https://docs.astral.sh/uv/)
with Python 3.12 for the thinker, and Node.js for the stage tests.

| What | Command (from the repository root unless noted) |
|---|---|
| Build everything | `cargo build --release` |
| Build, install units and manifests | `scripts/install.sh` (`--no-build` skips cargo and uv, `--start` restarts the services) |
| Rust tests (all crates, use fakes and temp dirs, nothing real is touched) | `cargo test --workspace` |
| One crate | `cargo test -p archentic-capability-files` |
| Lints (default settings, there is no `rustfmt.toml` or `clippy.toml`) | `cargo clippy --workspace --all-targets` and `cargo fmt --check` |
| Thinker tests (offline, no Claude) | `cd services/thinker-claude && uv run python -m unittest discover -s tests -v` |
| Check helpers | `python3 -m unittest discover -s checks/lib -p 'test_*.py'` |
| Stage tests | `node --test web/tests/` |
| A module by hand | `archentic-files find --kind photo --from 2025-12-24 --to 2025-12-26 --every-year` |
| Is everything up? | `archyctl status`, `archyctl modules` |
| Which rule has which stage? | `archyctl guard rules` |
| End to end, as a person would | `archyctl check <ID>` (against the test instance) |

The module tests follow one pattern worth reusing: start the real server on `127.0.0.1:0`
with every path pointed into a temp directory, connect a real `rmcp` client and call the tools.
`capability-desktop` does the same with fake `hyprctl` and `gsettings` programs, so its tests
never change the actual desktop. Tests that need real programs on the machine (a real browser,
for example) are marked `#[ignore]` and run on request (for example `cargo test -p archentic-capability-documents -- --ignored real_browser_pdf`).

## Coding conventions

- **Code is English.** Identifiers, crate, service and module names, commands, file names, tool
  names and descriptions, log messages and comments. Terms follow the glossary in
  [`docs/project/PLAN.en.md`](project/PLAN.en.md) (core, thinker, guardian, capability, surface, request, …).
- **What Archy says to the person is German** (today; other languages are planned): spoken
  answers, confirmation questions (*„Darf ich …?“*), notices, the system prompt and the skills.
  Tool *results* are English and compact; Archy puts them into words.
- **Write for being heard.** Archy's answers are spoken: no Markdown, no file names read out,
  one sentence and the rest on the stage. Checks enforce this with `expect_none`.
- **Rust:** workspace dependencies from the root [`Cargo.toml`](../Cargo.toml), `anyhow` in
  binaries, `tracing` for logs with `key=value` fields, `tokio` + `axum` for servers, `rmcp` for
  MCP. Default `rustfmt` and `clippy` settings.
- **Python:** managed with `uv`, standard `unittest`, `logging` to stderr.
- **Web:** plain ES modules in [`web/stage/`](../web/stage), no bundler; tests with Node's built-in
  test runner.
- **Local only.** Every service binds `127.0.0.1`. Remote access is done outside the module
  (for example with `tailscale serve`), never by the module itself.
- **Everything readable.** The person's data are files they can read and take with them (JSONL,
  TOML, Markdown), not opaque databases.
- **Fixed rules live in code.** What must never happen goes into the guardian in the core, not
  into a prompt. A new rule is a row in the one table in
  [`crates/core/src/rules.rs`](../crates/core/src/rules.rs) and starts at the stage `beobachten`
  (observe only).
- **Name no person.** Code, comments and generated texts say "the person"; what the person is
  called comes from `person_name` in `core.toml`. Test data is invented.
- **License:** AGPL-3.0-or-later, declared once for the workspace in `Cargo.toml`.

### Planned

More capabilities (mail, for example, behind its own security checkpoint), seeing as a sense and
languages other than German are on the roadmap. A phone surface was planned and has been struck:
it is to become a separate app in a project of its own, so there is no remote surface to build
against here; see [`docs/project/PLAN.en.md`](project/PLAN.en.md). The code also
leaves room for `final` to work differently from `change` later. Nothing on this page depends on
any of it.
