# Configuration

archentic works without a single settings file: every service has defaults and starts
without its file. You add a file when you want to change something. This page lists every file
you can edit, where it lives, what each key means and when a change takes effect.

All files are [TOML](https://toml.io). Paths may start with `~`, which means your home folder.

## Where the files live

Everything sits in one settings folder:

| Folder | When |
|---|---|
| `$ARCHENTIC_CONFIG_DIR` | if set (the test instance uses `~/.config/archentic-test`) |
| `$XDG_CONFIG_HOME/archentic` | otherwise, if `XDG_CONFIG_HOME` is set |
| `~/.config/archentic` | otherwise (the usual case) |

In the rest of this page, `~/.config/archentic/` stands for that folder. One exception: the
strip (`archentic-shell`) ignores `ARCHENTIC_CONFIG_DIR` and always reads `shell.toml` from
`$XDG_CONFIG_HOME/archentic` or `~/.config/archentic`.

How the pieces fit together is in [architecture](architecture.md); what the guardian protects and
why is in [security](security.md); installing and running is in [operations](operations.md).

```text
~/.config/archentic/
├── core.toml              archentic-core: addresses, folders, budgets, quiet hours, cockpit, runway
├── guardian.toml          the guardian: your secrets folders, the stage of each rule
├── lanes.toml             what Agent Archy may use when nobody is watching
├── persona.toml           which persona is active
├── personas/<id>.toml     the personas (Agent Archy and her colleagues), unless a cockpit holds them
├── thinker-claude.toml    the thinker: model, Claude Code setup, other MCP servers
├── secrets.env            keys for other MCP servers and runway (chmod 600, never in any other file)
├── audio.toml             voice, speed, microphone, speaker, recording thresholds
├── shell.toml             text size of the strip at the bottom of the screen
├── desktop.toml           desktop module: how text size reaches ghostty and Brave
├── vision.toml            vision module: the webcam
├── files.toml             files module: which folders are searched
├── documents.toml         documents module: where letters are kept, PDF browser
└── modules.d/<name>.toml  module manifests (what the core connects to)
```

`scripts/install.sh` creates `guardian.toml`, `audio.toml`, `shell.toml`, `lanes.toml`,
`persona.toml` and the shipped personas in `personas/` when they are missing, and never overwrites
them. The manifests in `modules.d/` are different: `install.sh` copies them from the repo on every
run and overwrites your copies (see [Module manifests](#module-manifests-modulesdtoml)). The other files you create yourself, starting from the templates in
[`config/`](../config/) and
[`services/thinker-claude/thinker-claude.example.toml`](../services/thinker-claude/thinker-claude.example.toml).

```mermaid
flowchart LR
    subgraph cfg["~/.config/archentic/"]
        core[core.toml]
        guardian[guardian.toml]
        lanes[lanes.toml]
        personas["persona.toml<br/>personas/*.toml"]
        modules["modules.d/*.toml"]
        thinker[thinker-claude.toml]
        secrets[secrets.env]
        audio[audio.toml]
        shell[shell.toml]
        caps["desktop / vision /<br/>files / documents .toml"]
    end
    core --> C(archentic-core)
    guardian --> C
    lanes --> C
    personas --> C
    modules --> C
    thinker --> T(thinker-claude)
    secrets -. "read only by the<br/>header helper" .-> T
    secrets -. "runway key, read<br/>when connecting" .-> C
    audio --> A(archentic-audio)
    shell --> S(archentic-shell)
    caps --> M(capability modules)
    C -- "writes voice and speed" --> audio
    M -- "desktop writes text_scale" --> shell
    guardian -- "secret_dirs" --> M
```

## When a change takes effect

| File | Takes effect | How |
|---|---|---|
| `core.toml` | after a restart | `systemctl --user restart archentic-core` |
| `guardian.toml` | at once | read at every guardian decision (`secret_dirs` and the stages) |
| `lanes.toml` | at once | re-read when it changes |
| `persona.toml`, `personas/*.toml` (or `personas/*.md` in a cockpit) | next turn | read for every turn |
| `modules.d/*.toml` | within 2 seconds | the core re-reads the folder every 2 s |
| `thinker-claude.toml` | after a restart | `systemctl --user restart archentic-thinker-claude` |
| `secrets.env` | partly at once | a changed key value is read at the next connection (thinker and core); adding or removing a server needs a thinker restart |
| `audio.toml` | within a second | a file that cannot be read keeps the current settings (warning in the journal); except `input`, `output`, `latency`, `preroll_ms` and `gain`, which need `systemctl --user restart archentic-audio` (the service logs which ones changed) |
| `shell.toml` | within a second | |
| `vision.toml` | next picture | read on every `look` |
| `files.toml` | next search | read on every search |
| `documents.toml` | after a restart | `systemctl --user restart archentic-documents` |
| `desktop.toml` | after a restart | `systemctl --user restart archentic-desktop` |

**Unknown keys.** `core.toml` rejects unknown keys (also inside `[runway]`) and the core does not
start; check `journalctl --user -u archentic-core`. `audio.toml`, `vision.toml`, `files.toml`,
`documents.toml` and `desktop.toml` reject them too: the desktop and documents modules do not
start, a `look` or a search fails with the error, and the audio service falls back to its
defaults at start (or keeps its current settings while running) and logs the error. `thinker-claude.toml` and `lanes.toml` skip unknown keys with a
warning in the journal. `shell.toml`, `guardian.toml` and persona files ignore them; in
`guardian.toml` an unknown rule or stage under `[stages]` is skipped, and `archyctl guard rules`
says so.

---

## `core.toml`

Settings of `archentic-core`, the hub that holds the conversation, runs the guardian, keeps the
action log and connects everything. Every key is optional. Source:
[`crates/core/src/config.rs`](../crates/core/src/config.rs).

| Key | Default | Meaning |
|---|---|---|
| `addr` | `"127.0.0.1:8890"` | TCP address for the WebSocket (`/events`), the MCP endpoint (`/mcp`) and the stage page. |
| `socket` | `$XDG_RUNTIME_DIR/archentic/core.sock` | Unix socket for local clients (`archyctl`, the audio service). `$VAR` and `~` are expanded. |
| `data_dir` | `~/.local/share/archentic` | Your data: action log, conversation, requests, memory, state. `$VAR` and `~` are expanded. |
| `cache_dir` | `~/.cache/archentic/core` | Things that can be rebuilt, e.g. stage thumbnails. |
| `modules_dir` | `~/.config/archentic/modules.d` | Folder of the module manifests. |
| `timezone` | from `/etc/localtime` | IANA time zone, e.g. `"Europe/Berlin"`. An unknown name is an error. |
| `allowed_origins` | `[]` | Extra browser origins allowed to open `/events`, e.g. `["https://stage.example.net"]` if you put a reverse proxy of your own in front of the stage page. Pages on `127.0.0.1`, `localhost` and `[::1]` are always allowed. The core itself listens on the address in `addr` only and has no login; see [security](security.md#who-can-talk-to-the-core) before you open it to anything. |
| `speak_text_turns` | `false` | Also speak the answer aloud for typed questions. By default only spoken questions get a spoken answer. |
| `snapshots` | `true` | Take snapper snapshots of `root` and `home` before Agent Archy changes something. Only switch this off for a test instance; every change is then logged with a warning. |
| `snapshot_keep_all_hours` | `48` | Agent Archy's own snapshots younger than this are all kept (at least 1). |
| `snapshot_keep_daily_days` | `14` | After that, the newest snapshot per day is kept for this many days. |
| `background_budget_usd` | `0.5` | Cost limit of one background run (a request Agent Archy works on by herself), above 0 and at most 20. |
| `background_daily_usd` | `2.0` | Cost limit of all background runs of one day together, the morning run of the Mappe included, above 0 and at most 100. When it is used up, no new background run starts that day and you get a notice. |
| `background_parallel` | `3` | How many background runs work at the same time, 1 to 8. More wait for a free place. |
| `quiet_hours` | `"22:00-07:00"` | `HH:MM-HH:MM` during which Agent Archy does not speak up by herself, except for reminders with a set time. `""` = no quiet hours. |
| `session_fresh_tokens` | `150000` | From this conversation size (input tokens including cache) on, the main Claude session is due for a fresh start with a handover note. 1 000 to 2 000 000. |
| `brain_dir` | none | Folder for Agent Archy's readable files that other agents may share: `memory/`, `lessons.md`, `requests/`, `dreams/`, `handover/`, `personas/` and a Markdown export. Empty or missing: these stay in `data_dir` (personas in the settings folder). The core moves nothing by itself; `archyctl brain move <target>` copies the files. Takes effect at the next start of the core. |
| `cockpit_dir` | none | Step 8: a folder of Markdown files with its own conventions that several agents share (a "cockpit": `AGENTS.md`, `USER.md`, `STATUS.md`, `journal/`, `inbox/`, …). When set, Agent Archy reads and writes it with the `brain_*` tools, her memory lives in `memory/archy/`, the handover of a fresh session is a journal entry, the dream report goes to `memory/archy/dreaming/`, personas live in `personas/<id>.md`, and the cards of the Mappe in `proposals/`. Requests, lessons and the Markdown export stay where `brain_dir` (else `data_dir`) puts them. Empty or missing: no cockpit; cards then go to `proposals/` in the data folder and the cockpit actions of cards are refused. `~` is expanded. |
| `use_cockpit_skills` | `true` | Also use the shared skills in `<cockpit_dir>/skills/`. Without a cockpit it has no effect. See [below](#shared-skills). |
| `extra_skill_dirs` | `[]` | More folders with shared skills, absolute or starting with `~`. Works with and without a cockpit. |
| `mappe_morning_budget_usd` | `1.0` | Step 8: cost limit of the morning run that lays down cards (above 0, at most 5). It counts towards `background_daily_usd`: if less is left that day, the run gets only that; if background runs hold the rest, it waits for them; if nothing is left (under 0.05 USD), it is left out. You get a notice when it is left out or ends before it is done because of the money. |
| `mappe_expiry_days` | `7` | Step 8: an unanswered card expires after this many days unless it names its own `expires` (1 to 90). |
| `person_name` | empty | Step 8e: how the generated rule texts (`skills/waechter/SKILL.md`, the guardian section in the cockpit's `AGENTS.md`) name the person, e.g. `"Max"`. Empty = "dein Mensch" (*"your person"*). The code itself names nobody. |
| `[runway]` | none | Step 8: the person's task list, see [below](#runway-the-task-list). Missing: requests and reminders are local files only. |
| `[trains]` | on | Train connections from an outside timetable service, **not for commercial use**, see [below](#trains-train-connections). |
| `[device_check]` | on | The nightly security look, see [below](#device_check-the-nightly-security-look). |

Example:

```toml
timezone = "Europe/Berlin"
quiet_hours = "23:00-06:30"
background_daily_usd = 1.0
cockpit_dir = "~/cockpit"
person_name = "Max"
```

`addr`, `socket`, `data_dir`, `cache_dir`, `modules_dir`, `brain_dir` and `cockpit_dir` can also
be given on the command line of `archentic-core` or through environment variables, which win over
the file (see [Environment variables](#environment-variables)).

### Shared skills

Instructions of your own that Agent Archy uses from where they lie, next to her built-in ones:

```toml
cockpit_dir = "~/cockpit"
use_cockpit_skills = true                              # the default: ~/cockpit/skills/
extra_skill_dirs = ["~/team/skills", "/srv/skills"]    # the default: none
```

Each folder holds `<id>/SKILL.md` with front matter that has `name` and `description` (what it is
for and when to use it; she chooses by it). Only the direct subfolders are looked at. `<id>` may
have letters, digits, `-`, `_` and `.`. `data_class` counts as in the cockpit; every other key is
ignored. The two settings take effect at the next start of the core; new, changed and removed
skills count from the next sentence on, without a restart or a fresh session.

A skill is addressed by its source: `cockpit:<id>`, `extra-1:<id>`, `extra-2:<id>` (in the order of
the list). The same folder named twice counts once. Skipped, with a warning in the core's log and
the reason in the tool `skills_list`: a missing or relative folder, a folder with a component like
`Downloads` or `inbox` (foreign files arrive there), a `SKILL.md` without valid front matter, sync
conflict copies, links that lead out of the folder, and what the guardian protects. Source:
[`crates/core/src/skills.rs`](../crates/core/src/skills.rs).

### `[trains]`: train connections

```toml
[trains]
enabled = true                          # the default
url = "https://api.transitous.org"      # the default; any server with the MOTIS API
```

The tool `train_connections` asks [Transitous](https://transitous.org), a service run by volunteers
on open timetable data ([sources](https://transitous.org/sources/), station search with data from
[OpenStreetMap](https://www.openstreetmap.org/copyright)). It gets the two station names, the time
and, as its [usage policy](https://transitous.org/api/) asks, the name and version of archentic with
the address of this repository; nothing about you.

> **Transitous does not allow commercial use.** If you use archentic commercially, set
> `enabled = false` or name a MOTIS server of your own. More than 720 connection requests a day
> need an arrangement with them.

Both settings take effect at the next start of the core. Background runs use the tool only while
`web` is on in `lanes.toml`. Source: [`crates/core/src/trains.rs`](../crates/core/src/trains.rs).

### `[device_check]`: the nightly security look

`archyctl guard device` (run every night before the dream with `--cards`, see
[security](security.md#the-nightly-security-look)) looks at the device with fixed code. Every key
is optional. Source: [`crates/core/src/device_check.rs`](../crates/core/src/device_check.rs).

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | `false`: the look finds nothing and lays no card. |
| `update_days` | `7` | A finding when the last full system upgrade (`pacman.log`) is more than this many days ago (1 to 365). |
| `allow_ports` | `[546, 5353, 41641]` | Ports that are fine on every network even without a firewall (DHCPv6 client, mDNS, Tailscale). A list given here replaces the default. |

```toml
[device_check]
update_days = 14
allow_ports = [546, 5353, 41641, 22000]
```

### `[runway]`: the task list

runway is a GTD task server (Taskwarrior underneath) that the core speaks to over MCP (streamable
HTTP). With this table, a request the person has to do becomes an action in the task list's inbox,
a request Agent Archy takes over a task waiting for her, and a reminder a task with a due date;
what is completed or deleted there closes the request here. The local request files stay, so
reminders and background runs keep working while the server is down. Source:
[`crates/core/src/runway.rs`](../crates/core/src/runway.rs).

| Key | Default | Meaning |
|---|---|---|
| `url` | empty | The MCP endpoint, `http://` or `https://`, e.g. `"https://runway.example.com/api/mcp"`. Empty = off. |
| `key_env` | empty | **Name** of the variable in `secrets.env` that holds the API key, e.g. `"RUNWAY_API_KEY"`. The key itself never goes into `core.toml`. Empty = no key. |
| `key_header` | `"X-Api-Key"` | HTTP header that carries the key. |
| `secrets_file` | `secrets.env` in the settings folder | Another secrets file (`~` and `$VAR` expanded). |
| `project` | empty | Project for Agent Archy's own tasks (reminders, "waiting for Archy"). Empty = none. |
| `tag` | `"archy"` | Tag of her own tasks. `""` = none. |
| `poll_s` | `120` | How often linked tasks are looked at, in seconds (at least 15). |
| `mail_markers` | `[]` | Words that mark an inbox entry of the task list as coming from mail: as a tag, as the value of a field `source`, `origin`, `via`, `from` or `channel`, or as a word of its description or annotations (case ignored). Such entries are foreign text for the guardian; everything else in the task list is trusted. **Empty: every inbox entry counts as foreign.** See [security](security.md#foreign-text-and-prompt-injection). |
| `[runway.tools]` | guessed | Tool names of the server where the core's guess is wrong: any of `create`, `modify`, `annotate`, `done`, `delete`, `get`, `list` = the tool's name. |

```toml
[runway]
url = "https://runway.example.com/api/mcp"
key_env = "RUNWAY_API_KEY"
mail_markers = ["mail", "e-mail", "email"]
```

If Agent Archy should also use the task list's tools herself in a conversation, add the same
server under `[mcp_servers.runway]` in `thinker-claude.toml` (see
[below](#other-mcp-servers-and-secretsenv)); name it `runway`, because the guardian recognises
the task list by that name.

## `guardian.toml`

The guardian checks every tool call Agent Archy makes. Its rules are in the code
([`crates/core/src/guardian.rs`](../crates/core/src/guardian.rs),
[`crates/core/src/rules.rs`](../crates/core/src/rules.rs)); this file tells it where your secrets
are and how hard each rule acts. `install.sh` creates it pointing at the `secrets/` folder of
your checkout. The file is looked up at `guardian.toml` in `$ARCHENTIC_CONFIG_DIR`, else in
`$XDG_CONFIG_HOME/archentic` or `~/.config/archentic`.

| Key | Default | Meaning |
|---|---|---|
| `secret_dirs` | `[]` | Folders whose contents must never be read or touched. `~` and `$HOME` are expanded. Reading inside them, globs that reach into them, and packing or copying a folder that contains them are denied. A search over a folder that contains them (`grep -r … ~`, `find ~ …`) runs shielded: in a sandbox in which these folders are empty (needs bubblewrap, see [security](security.md#searches-run-shielded)). |
| `[stages]` | each rule's default | Step 8d: the stage of a rule, `<rule> = "<stage>"`. Rules: `secrets`, `never_list`, `grey_zone`, `outside`, `unattended`, `own_rules`, `foreign_text`, `cockpit_protected`, `sudo`. Stages: `beobachten` (observe: runs, only written down), `hinweisen` (hint: runs, the agent gets a hint), `fragen` (ask the person first), `sperren` (block); the English words `observe`, `hint`, `ask`, `block` work too. The first seven rules are fixed and cannot be set lower than their default; such an entry is ignored. Defaults and meaning: [security](security.md#one-table-of-rules-four-stages-three-degrees-of-hardness). |
| `[hook]` `stage` | `"beobachten"` | The most the hook for Claude Code (`archyctl guard --hook claude-code`) does, whatever the stage of a rule is. With the default it only writes down what a rule would have done. |

```toml
secret_dirs = ["~/projects/archentic/secrets"]

[stages]
sudo = "fragen"              # default: beobachten
cockpit_protected = "fragen" # the default

[hook]
stage = "beobachten"
```

`archyctl guard rules` shows every rule with its stage in the core and in the hook, and what in
the file was ignored. Without a readable `guardian.toml` the shielded searches do not run at all
(there would be nothing to hide but `secrets.env`).

Protected whatever this file says: any `secrets.env` in the settings folder, and the generic
rules for anything called `secrets` (outside the listed folders they ask you first instead of
denying). The files module never searches the `secret_dirs` or any folder named `secrets`
either.

## `lanes.toml`

What Agent Archy may use when nobody is watching: in **background runs** (requests she works on
by herself) and in the **nightly look back** ("dream", started by `archentic-dream.timer`). The
conversation itself is not limited by this file. Template:
[`config/lanes.example.toml`](../config/lanes.example.toml); source:
[`crates/core/src/lanes.rs`](../crates/core/src/lanes.rs).

You can also ask Agent Archy to change it in a conversation ("let the night run look things
up on the web"); she uses the `lanes_set` tool, takes a snapshot first, and cannot do so from a
background or dream run.

Two tables, `[background]` and `[dream]`, with the same keys:

| Key | `[background]` default | `[dream]` default | Meaning |
|---|---|---|---|
| `web` | `true` | `false` | WebSearch, WebFetch, and `curl`/`wget` as long as they only read. |
| `write_files` | `true` | `false` | Write/Edit and simple file commands (`mkdir`, `cp`, `mv`, `touch`, `ln`, `rm`, `rmdir`, `chmod`, `tee`, `unzip`, `gzip`, `gunzip`, `trash-put`). |
| `commands` | `[]` | `[]` | More shell commands by name (no path, no arguments), e.g. `["pandoc", "magick"]`. |
| `core_tools` | `[]` | `[]` | More of the core's tools beyond the fixed list of the lane (`BACKGROUND_CORE_TOOLS`, `DREAM_CORE_TOOLS` in [`hub/agenda.rs`](../crates/core/src/hub/agenda.rs); since step 8 both include the reading cockpit tools `brain_read`, `brain_search`, `brain_list`, `brain_status`, the background lane also `mappe_list`, `mappe_show`, `mappe_propose`, `skills_list`, `skill_read`), e.g. `["memory_add"]`. Tools of capability modules can be named too (e.g. `"desktop_theme_set"`). |
| `mcp_read` | `true` | `false` | Tools of other MCP servers that only read (judged by name, see [below](#other-mcp-servers-and-secretsenv)). |
| `agents` | `true` | `false` | Claude Code's sub-agents. Their tool calls follow the same rules. |

Fixed in the code, whatever this file says:

- nothing that leaves the machine or needs your yes runs there. It is never asked; a call that
  fits a card (a tool of the task list or of a module) is laid down as a card in the Mappe for you
  to answer later, everything else is denied;
- with a cockpit: the cockpit is read only through the `brain_*` tools (they respect the data
  classes: background runs see at most `confidential`, the dream sees `pii` only while `web` is
  off) and written only through `brain_journal_append` and `brain_file`;
- the guardian's never-list, no `sudo`, no `archyctl`, no access to the core's socket or port;
- `commands` can never list privilege tools (`sudo`, `doas`, `su`, `pkexec`, `run0`), `archyctl`,
  `archentic-core`, or programs that run other code (shells, interpreters such as `python` or
  `node`, build tools, `find`, `xargs`, `env`, `ssh`, `rsync` and similar);
- `core_tools` can never unlock `dream_accept`, `dream_reject`, `persona_switch`,
  `persona_create`, `persona_update`, `lanes_set`, `mappe_open`, `mappe_revise`,
  `brain_user_rule` or `request_open` with `background = true`;
- the dream never accepts or rejects its own proposals and never writes lessons.

Invalid entries are skipped with a warning in `journalctl --user -u archentic-core`. Every denial
is recorded as a limit; `archyctl limits` shows them.

## Personas: `persona.toml` and `personas/`

A persona is a colleague with her or his own name, voice, speaking speed, tone and way of
addressing you. Agent Archy is the first one and the default. A persona never changes what the
agent can do, the guardian, or the fixed rules; memory, requests and the conversation stay the
same. Source: [`crates/core/src/persona.rs`](../crates/core/src/persona.rs).

**`persona.toml`** names the active persona:

| Key | Default | Meaning |
|---|---|---|
| `active` | `"archy"` | Id of the active persona (file name in `personas/` without `.toml`). If it is missing or broken, Agent Archy is used. |

To switch, say so ("Ich möchte mit Greta arbeiten", *"I'd like to work with Greta"*) or run
`archyctl persona <name>`: that also sets the voice and speed in `audio.toml` at once. Editing
`persona.toml` by hand changes only who answers, from the next turn on; the voice stays as it is
in `audio.toml`.

**`personas/<id>.toml`**, one file per persona. The id is lower case letters, digits, `-` and
`_`, at most 40 characters. Only `name` is required:

| Key | Meaning |
|---|---|
| `name` | Display name, e.g. `"Agent Archy"`. Required. |
| `spoken_name` | How the voice should say the name (default: `name`). |
| `description` | One sentence about the character (used when you ask who is there). |
| `kind` | Label only: `default`, `cheeky`, `serious`, `relaxed`, `motivated`, `simple`. The character itself is in `tone`. |
| `voice` | TTS voice (see `GET http://127.0.0.1:8880/v1/audio/voices`). |
| `speed` | Speaking rate, 0.5 to 2.0. |
| `address` | `"du"` (informal) or `"Sie"` (formal) German address. |
| `person_name` | What the persona calls you (optional). |
| `tone` | Free text describing how the persona talks (at most 1000 characters; the shipped ones are in German). |
| `verbosity` | `short` (one or two sentences, the default), `normal` (two to four sentences) or `detailed`. |
| `figure` | Folder with one picture per state for the strip; empty: Agent Archy's own pictures for `archy`, a circle with the initial in `color` for the others. |
| `color` | Colour of that circle, e.g. `"#7c5cff"`. |

Shipped personas ([`config/personas/`](../config/personas/)): `archy` (Agent Archy), `bruno`
(relaxed), `greta` (serious, formal address), `kalle` (cheeky), `mia` (highly motivated) and
`emma` (a persona called Anna who explains everything simply, for people without computer
experience). While the folder holds no persona at all, the built-in copies are used; `archy` is
always available. You can also ask Agent Archy to create or change a persona.

**Personas in a cockpit (step 8).** With `cockpit_dir` set (or a `brain_dir` that has a
`personas/` folder), personas are Markdown files `personas/<id>.md` there, so every agent can read
them: flat YAML front matter with `type: persona`, `title` (the name), `data_class: internal`,
`date` and the keys of the table above except `tone` (plus `default: true` for the standard
persona), and the tone as the text below a `# <name>` heading. As soon as that folder holds one
persona, only those count; otherwise the TOML files (or the built-in ones) are used as before.
`archyctl persona migrate` copies the TOML personas over once (the TOML files stay; `--to <DIR>`
names another folder), and so does the first persona Agent Archy creates or changes. `persona.toml`
stays in the settings folder; without it, the persona with `default: true` is active. In a cockpit
`personas/` is a protected path: it changes only in a conversation with you.

## `thinker-claude.toml`

Settings of the thinker, the Python service that drives Claude Code through the Claude Agent SDK.
Every key is optional; a missing file means all defaults. Template:
[`services/thinker-claude/thinker-claude.example.toml`](../services/thinker-claude/thinker-claude.example.toml);
source: `Settings` in
[`services/thinker-claude/thinker.py`](../services/thinker-claude/thinker.py); background in the
[thinker README](../services/thinker-claude/README.md).

The file is looked up at `$ARCHENTIC_THINKER_CONFIG`, else `thinker-claude.toml` in
`$ARCHENTIC_CONFIG_DIR`, else `~/.config/archentic/thinker-claude.toml`.

| Key | Default | Meaning |
|---|---|---|
| `model` | `"claude-opus-5-5"` | Claude model for Agent Archy. |
| `effort` | `""` | Thinking depth: `low`, `medium`, `high`, `xhigh`, `max`; empty = the model's default. `low` answers simple questions noticeably faster. |
| `cwd` | `"~"` | Working folder of the Claude Code session. |
| `core_ws` | `"ws://127.0.0.1:8890/events"` | The core's event WebSocket. `ARCHENTIC_CORE_WS` wins. |
| `mcp_url` | `"http://127.0.0.1:8890/mcp"` | The core's MCP endpoint. `ARCHENTIC_MCP_URL` wins. |
| `strict_mcp` | `true` | `true`: only the core's MCP server and those under `[mcp_servers]`. `false`: also the MCP servers from your own `~/.claude` setup and claude.ai connectors. |
| `setting_sources` | `[]` | Which of Claude Code's own settings apply: `"user"` (`~/.claude`: skills, plugins, `CLAUDE.md`, MCP servers), `"project"` (`.claude/` and `CLAUDE.md` in `cwd`; with `cwd = "~"` that is `~/.claude` again), `"local"`. Empty: none, so Agent Archy has a lean setup of her own (about 12 500 tokens less per session) and your own Claude Code configuration stays out of her context. Unknown entries are dropped with a warning. |
| `system_prompt_file` | none | Use this file as Agent Archy's prompt instead of the built-in (German) one. The rules for background and dream runs are still added. |
| `prompt_mode` | `"append"` | `"append"`: Claude Code's own system prompt (tool guidance) plus Agent Archy's. `"replace"`: only Agent Archy's. |
| `gate_all_tools` | `true` | Send every tool call to the core's guardian, also those Claude Code would approve by itself. |
| `location` | `""` | Where you live, free text, for questions like "Wie wird das Wetter morgen?" (*"What's the weather tomorrow?"*). Empty: she works out the approximate location herself. |
| `permission_timeout_s` | `90.0` | Seconds to wait for the guardian's decision before denying. |
| `background_parallel` | `8` | The thinker's own upper bound of background runs at once; the core decides how many it actually sends (`background_parallel` in `core.toml`). |
| `reconnect_s` | `2.0` | Seconds between attempts to reach the core. |
| `plugin_dir` | `""` | Agent Archy's skills: a local Claude Code plugin named `archy` (skills appear as `archy:<name>`). Empty: [`archy-plugin/`](../services/thinker-claude/archy-plugin/) next to `thinker.py`. `"off"`: no skills. The folder needs `.claude-plugin/plugin.json`. Works with any `setting_sources`, also `[]`. |
| `disallowed_tools` | see below | Claude Code tools Agent Archy does not get. Setting this key replaces the whole list. |
| `[claude_env]` | empty | Extra environment variables for the Claude Code CLI, e.g. `ENABLE_TOOL_SEARCH = "false"` to load all MCP tools up front instead of through ToolSearch. |
| `[mcp_servers.<name>]` | none | Other MCP servers, see below. |

**Default `disallowed_tools`** (the reasons are next to `DISALLOWED_TOOLS` in `thinker.py`):
`AskUserQuestion`, `ExitPlanMode`, `EnterPlanMode` (they wait for an answer in a terminal nobody
looks at; she asks in plain words), `NotebookEdit`, `EnterWorktree`, `ExitWorktree`,
`CronCreate`, `CronDelete`, `CronList`, `ScheduleWakeup` (her reminders and later work are
requests the core keeps), `RemoteTrigger`, `PushNotification`, `SendMessage`, `ListAgents` (they
would leave the machine around the core), `Workflow`, `Monitor`, `DesignSync`,
`ReportFindings`.

### Other MCP servers and `secrets.env`

Each `[mcp_servers.<name>]` table adds one remote MCP server. Its tools appear as
`mcp__<name>__<tool>`. The guardian lets tools run that only read, judged by name: the name
starts with a reading verb (`get`, `list`, `search`, `read`, `fetch`, `query`, `find`, …) or ends
in `_get`, and contains no word like `create`, `update`, `delete` or `send`. It asks you for
everything else; for background and dream runs
`mcp_read` in `lanes.toml` decides. What a reading tool of such a server returns counts as
foreign text for the guardian (see [security](security.md#foreign-text-and-prompt-injection)),
except for a server named `runway`, the person's own task list (see
[`[runway]`](#runway-the-task-list) above).

| Key | Default | Meaning |
|---|---|---|
| `type` | `"http"` | `"http"` or `"sse"`. Local (stdio) servers are not supported: they would run commands outside the guardian's view. |
| `url` | required | The server's `http://` or `https://` address. |
| `headers_env` | `{}` | HTTP header name → name of a variable in `secrets.env` that holds its value. |
| `always_load` | `false` | `true`: the server's tools are in the prompt from the start instead of being found through ToolSearch. |

The `<name>` must be lower case letters, digits, `-` or `_`, and not `archentic` (the core's own
server). A table with a problem (unknown type, missing url, a variable that is not set) is left
out with one warning in the journal; warnings name servers and headers, never values.

```toml
[mcp_servers.tasks]
type = "http"
url = "https://tasks.example.com/api/mcp"
headers_env = { "X-Api-Key" = "TASKS_API_KEY" }
```

**`~/.config/archentic/secrets.env`** holds the values, one `VAR=value` per line (`#` comments,
an optional `export ` prefix and one pair of quotes around the value are allowed):

```sh
TASKS_API_KEY=…
```

Keep it `chmod 600` (the thinker warns otherwise). **Secrets never go into
`thinker-claude.toml`.** The file is not loaded into any environment: a small header helper
([`mcp_headers.py`](../services/thinker-claude/mcp_headers.py)) reads it each time Claude Code
connects and hands over the header. So the key is not in the environment of the commands Agent
Archy runs, not in `ps` and not in any log. If such a variable is found in the thinker's own
environment anyway (e.g. an old unit that still loads the file), the thinker removes it and
warns. The guardian denies any tool call that names `secrets.env`, and in a shielded search the
file is empty. Another location: `ARCHENTIC_SECRETS_FILE` (for the thinker's servers) and
`secrets_file` in `[runway]` (for the core). The core reads the runway key from the same file
itself when it connects.

## `audio.toml`

Settings of `archentic-audio`: push-to-talk recording through PipeWire, speech to text, and the
spoken answer. Template: [`config/audio.example.toml`](../config/audio.example.toml); source:
[`crates/audio/src/config.rs`](../crates/audio/src/config.rs).

The core writes `voice` and `speed` into this file when you ask Agent Archy to talk slower
("Sprich langsamer", *"speak more slowly"*) or switch personas, so expect those two keys to change.

| Key | Default | Meaning |
|---|---|---|
| `stt_url` | `"http://127.0.0.1:8881"` | Speech-to-text service (OpenAI-compatible; `/v1` is added if missing). |
| `tts_url` | `"http://127.0.0.1:8880"` | Text-to-speech service (OpenAI-compatible). |
| `voice` | `"serena"` | TTS voice. |
| `speed` | `1.0` | Speaking rate, clamped to 0.5–2.0. |
| `language` | `"german"` | Language TTS speaks (`german`, `english`, `auto`, …). |
| `stt_language` | `"de"` | Language hint for STT (ISO 639-1). |
| `instructions` | none | Optional speaking instructions for TTS (the small model may ignore them). |
| `input` | default source | PipeWire node to record from (`node.name`, see `wpctl status`). *Restart.* |
| `output` | default sink | PipeWire node to play to. *Restart.* |
| `max_record_s` | `60` | Longest recording in seconds (1–600). |
| `preroll_ms` | `300` | Audio kept from just before the talk key went down (at most 2000). *Restart.* |
| `tail_ms` | `40` | Audio still recorded after the key is released (at most 1000). |
| `min_record_ms` | `300` | Shorter key presses count as "nothing understood". |
| `silence_dbfs` | `-45.0` | A recording whose loudest 20 ms stay below this level counts as silence. |
| `min_snr_db` | `12.0` | … and so does one whose loudest 20 ms are less than this many dB above the room noise (unless louder than −30 dBFS). |
| `gain` | `1.0` | Gain for the spoken answer. *Restart.* |
| `latency` | graph default | PipeWire node latency, e.g. `"512/48000"`. *Restart.* |
| `[pronounce]` | `Archy = "Artschi"` | How TTS should spell words so they sound right (whole words, case-sensitive). If you add this table, it replaces the default, so keep the `Archy` line. |

Another file: `--config` or `ARCHENTIC_AUDIO_CONFIG`.

## `shell.toml`

Settings of `archentic-shell`, the strip at the bottom of the screen. Template:
[`config/shell.example.toml`](../config/shell.example.toml); source:
[`crates/shell/src/config.rs`](../crates/shell/src/config.rs).

| Key | Default | Meaning |
|---|---|---|
| `text_scale` | `1.0` | Size of the text in the strip, 0.5 to 3.0. The desktop module changes it together with the rest of the desktop ("Mach die Schrift größer", *"make the text bigger"*). |

Another file: `--config` or `ARCHENTIC_SHELL_CONFIG`.

## Capability modules

### `desktop.toml`

The desktop module arranges windows, switches themes and scales text everywhere. Source:
[`crates/capability-desktop/src/config.rs`](../crates/capability-desktop/src/config.rs).

| Key | Default | Meaning |
|---|---|---|
| `ghostty_scaling` | `"gtk"` | How the ghostty terminal follows a text size change. `"gtk"`: ghostty already follows GTK's text scaling. `"font-size"`: write `font-size = base × factor` into the ghostty config and reload open windows (only for a ghostty that ignores GTK scaling). |
| `ghostty_nudge` | `false` | Briefly maximize and restore open ghostty windows so they pick up the new size. |
| `brave` | `true` | Change Brave's default zoom too. |
| `brave_poll_s` | `5` | How often (seconds) to check whether a waiting Brave zoom change can be written. |

### `vision.toml`

The vision module takes one picture with the webcam on request. Template:
[`config/vision.example.toml`](../config/vision.example.toml); source:
[`crates/capability-vision/src/config.rs`](../crates/capability-vision/src/config.rs).

| Key | Default | Meaning |
|---|---|---|
| `device` | `"/dev/video0"` | The camera (`v4l2-ctl --list-devices`). |
| `warmup_s` | `1.0` | Seconds the camera runs before the picture is taken, so exposure and focus settle (0–10). |
| `max_side` | `1600` | Longest side of the stored JPEG in pixels (64–4096; smaller pictures are not enlarged). |
| `input_format` | `"mjpeg"` | What the camera delivers; `""` = camera default. If the camera refuses, the module retries with its defaults. |
| `video_size` | `"1920x1080"` | Capture size; `""` = camera default. |
| `test_image` | none | For checks: return this picture instead of one from the camera. |

Pictures go to `~/.cache/archentic/vision/`; the newest 50 are kept.

### `files.toml`

The files module finds your photos and documents by name and date. Template:
[`config/files.example.toml`](../config/files.example.toml); source:
[`crates/capability-files/src/config.rs`](../crates/capability-files/src/config.rs).

| Key | Default | Meaning |
|---|---|---|
| `roots` | `["~/Bilder", "~/Dokumente", "~/Downloads", "~/Schreibtisch", "~/Pictures", "~/Documents"]` | Folders to search (those that exist). Setting it replaces the defaults. |
| `exclude` | `[]` | Folders inside those never to search. |

Never searched, whatever is listed: hidden folders, folders named `secrets`, the `secret_dirs`
of `guardian.toml`. Symbolic links are not followed.

### `documents.toml`

The documents module keeps your letters and texts as Markdown with an HTML page for the stage,
makes PDFs and prints. Source:
[`crates/capability-documents/src/config.rs`](../crates/capability-documents/src/config.rs).

| Key | Default | Meaning |
|---|---|---|
| `dir` | `~/.local/share/archentic/documents` | Where `<id>.md`, `<id>.html` and `<id>.pdf` are kept. |
| `pdf_browser` | first found | Browser for PDFs (name or path). Default: the first of `chromium`, `google-chrome-stable`, `google-chrome`, `brave`, `brave-browser` that is installed. |
| `pdf_timeout_s` | `60` | Longest wait for one PDF in seconds (at least 5). |

## Module manifests: `modules.d/*.toml`

One file per module tells the core what exists: its kind, systemd unit, interfaces, tools with
their risk class, and how to check that it is alive. The core re-reads the folder every 2 seconds;
a new capability with an MCP interface is connected without a restart and its tools are offered
to the thinker as `<module>_<tool>`. Invalid manifests are skipped with a warning.
`archyctl modules` lists all modules with state and tools.

`install.sh` copies the manifests from [`config/modules.d/`](../config/modules.d/) on every run
and overwrites the installed copies, so a change you want to keep belongs in the repo's
`config/modules.d/`. A manifest for a module of your own, under a new file name, stays. The full
format is in the module contract, [MODULES.md](MODULES.md) (German); a walk-through in English is
in [extending](extending.md). In short:

| Field | Meaning |
|---|---|
| `manifest` | Format version, currently `0`. |
| `name` | Unique name, equal to the file name. |
| `kind` | `core`, `surface`, `thinker`, `capability` or `sense`. |
| `description`, `version`, `unit`, `languages` | What it does, its version, its systemd user unit, the languages it speaks with the person. |
| `[[interface]]` | `type` (`events`, `mcp`, `http`), `side` (`server`/`client`), `endpoint` (`$VAR` allowed); `mcp_server` for MCP, `role` for event clients, `api`/`paths` for HTTP; optional `remote` address. |
| `[[tool]]` | `name`, `description`, `risk`: `read` (just happens), `change` (snapshot first), `final` (cannot be undone), `outside` (leaves the machine, asks first). Without `risk`: `change`. |
| `[paths]` | `config`, `data`, `cache` of the module, if any. |
| `[check]` | `url` (HTTP GET, expects 200) or `command`. |

## Environment variables

Mostly used by the systemd units and the test instance; you rarely need them. Where a command line
flag exists, the flag wins over the variable, and both win over the file.

**Folders and instance**

| Variable | Used by | Meaning |
|---|---|---|
| `ARCHENTIC_CONFIG_DIR` | all except the shell | The settings folder (see [above](#where-the-files-live)), including which `guardian.toml` and `secrets.env` the guardian uses and protects. `XDG_CONFIG_HOME` is never bent for a test instance, because Claude Code reads its own settings from there. |
| `ARCHENTIC_DATA_DIR` | core, thinker, `archyctl`, desktop, documents | Data folder (default `~/.local/share/archentic`). |
| `ARCHENTIC_CACHE_DIR` | core | Cache folder. |
| `ARCHENTIC_MODULES_DIR` | core, `archyctl` | Manifest folder. |
| `ARCHENTIC_BRAIN_DIR` | core, `archyctl` | `brain_dir`; empty = none (wins over the file). |
| `ARCHENTIC_COCKPIT_DIR` | core, `archyctl` | `cockpit_dir`; empty = none (wins over the file). Also the default folder of `archyctl brain export --cockpit`. |
| `ARCHENTIC_WEB_DIR` | core | Serve the stage page from `<DIR>/stage/` instead of the built-in copy (development). |

**Core and its clients**

| Variable | Used by | Meaning |
|---|---|---|
| `ARCHENTIC_CORE_CONFIG` | core | Path of `core.toml` (an explicitly named file must exist). |
| `ARCHENTIC_CORE_ADDR` | core | `addr`. |
| `ARCHENTIC_CORE_SOCKET` | core | `socket`. |
| `ARCHENTIC_CORE` | `archyctl`, audio, shell | Where to reach the core: a socket path (`unix:` optional) or a `ws://…/events` URL. |
| `ARCHENTIC_CORE_WS`, `ARCHENTIC_MCP_URL` | thinker | Override `core_ws` and `mcp_url`. |
| `ARCHENTIC_STAGE_URL` | shell | The stage page (default: `/stage/` on the core). |

**Per-service settings files and addresses**

| Variable | Meaning |
|---|---|
| `ARCHENTIC_THINKER_CONFIG` | Path of `thinker-claude.toml`. |
| `ARCHENTIC_SECRETS_FILE` | Path of `secrets.env`. |
| `ARCHENTIC_AUDIO_CONFIG` | Path of `audio.toml`. |
| `ARCHENTIC_SHELL_CONFIG` | Path of `shell.toml`. |
| `ARCHENTIC_DESKTOP_CONFIG`, `ARCHENTIC_DESKTOP_ADDR` | Path of `desktop.toml`; address (default `127.0.0.1:8892`). |
| `ARCHENTIC_VISION_CONFIG`, `ARCHENTIC_VISION_ADDR` | Path of `vision.toml`; address (default `127.0.0.1:8893`). |
| `ARCHENTIC_VISION_CACHE_DIR`, `ARCHENTIC_VISION_KEEP` | Where pictures go; how many are kept (default 50). |
| `ARCHENTIC_FILES_CONFIG`, `ARCHENTIC_FILES_ADDR`, `ARCHENTIC_FILES_GUARDIAN` | Path of `files.toml`; address (default `127.0.0.1:8894`); which `guardian.toml` to take `secret_dirs` from. |
| `ARCHENTIC_DOCUMENTS_CONFIG`, `ARCHENTIC_DOCUMENTS_ADDR` | Path of `documents.toml`; address (default `127.0.0.1:8895`). |
| `ARCHENTIC_DOCUMENTS_DIR`, `ARCHENTIC_DOCUMENTS_BROWSER` | Override `dir` and `pdf_browser`. |

**Diagnostics**

| Variable | Meaning |
|---|---|
| `RUST_LOG` | Log level of the Rust services (the units set `info`). |
| `THINKER_LOG` | Log level of the thinker (default `INFO`). |
| `ARCHENTIC_AUDIO_DUMP` | A folder: every recording is also written there as WAV, for tuning the thresholds. |

Further variables exist for tests only: program paths that tests replace with fakes
(`ARCHENTIC_DESKTOP_HYPRCTL`, `…_THEME`, `…_GSETTINGS`, `…_KILL`, `…_GHOSTTY_CONFIG`,
`…_BRAVE_DIR`, `…_SHELL_CONFIG`, `…_BASE_FILE`, `…_PROC`, `ARCHENTIC_VISION_FFMPEG`,
`ARCHENTIC_DOCUMENTS_PATH`, `ARCHENTIC_DOCUMENTS_SBIN`), `ARCHENTIC_CHECKS` (where `archyctl
check` finds the check files), `ARCHENTIC_TEST_*` (other places for the test instance), and the
`ARCHENTIC_CHECK_*`, `ARCHENTIC_INSTANCE` and `ARCHENTIC_UNIT_PREFIX` variables that
`archyctl check` sets for the commands of a check. See [`checks/README.md`](../checks/README.md).

## The test instance

`scripts/install.sh` also sets up a second, separate instance for checks
(`archentic-test.target`): settings in `~/.config/archentic-test/`, data in
`~/.local/share/archentic-test/`, core on `127.0.0.1:8990`, its own socket, no snapper
snapshots, no camera and no other MCP servers except a **fake runway** with invented tasks
(`checks/lib/fake_runway.py`, `archentic-test-runway.service` on `127.0.0.1:8996`, no key), which
both its `core.toml` (`[runway]`) and its `thinker-claude.toml` (`[mcp_servers.runway]`) point at.
Its `cockpit_dir` is a cockpit with made-up data, copied from
[`checks/fixtures/brain/`](../checks/fixtures/brain/) to `~/.local/share/archentic-test/brain` on
every reset. Its templates are in [`config/test/`](../config/test/) (`core.toml`, `guardian.toml`,
`thinker-claude.toml`, `files.toml`, `vision.toml`, `modules.d/`); `scripts/make-test-config.sh`
installs them, and its `guardian.toml` is a copy of the real one if there is one, so the same
secrets are protected. `archyctl --test …` talks to it; `archyctl check` uses it by default and
resets it to a clean state first. Leave it alone unless you work on archentic itself.
