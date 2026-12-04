# Security and safety model

archentic gives Agent Archy a **free hand** on the machine, `sudo` included. The person says what
they want, and she does it instead of explaining how. That only works if something other than the
language model decides what may happen. In archentic that is the **guardian** in the core: plain
Rust code, not a prompt.

This page describes the safety model **as it is implemented today**, with the source files that
implement each part. It ends with an honest list of what it does not protect against.

> **Read this first.** archentic is pre-alpha and runs on one machine. The guardian is a
> **safety net against mistakes, not a defence against an adversary**: it reads the text of a
> tool call, not its intention. The real safety net for changes is btrfs snapshots. See
> [Known limitations](#known-limitations).

Contents:

- [The idea in one picture](#the-idea-in-one-picture)
- [Every tool call goes through the guardian](#every-tool-call-goes-through-the-guardian)
- [Risk classes](#risk-classes)
- [The never-list and the grey zone](#the-never-list-and-the-grey-zone)
- [Confirmations](#confirmations)
- [Snapshots and undo](#snapshots-and-undo)
- [The action log](#the-action-log)
- [Lanes: what runs nobody watches may do](#lanes-what-runs-nobody-watches-may-do)
- [Tools of other MCP servers](#tools-of-other-mcp-servers)
- [Secrets](#secrets)
- [Prompt injection](#prompt-injection)
- [Budgets and limits](#budgets-and-limits)
- [Who can talk to the core](#who-can-talk-to-the-core)
- [The test instance](#the-test-instance)
- [Known limitations](#known-limitations)

## The idea in one picture

```mermaid
flowchart TD
    A[Tool call from Claude Code<br/>or a module tool via the core's MCP endpoint] --> G{Guardian<br/>risk class}
    G -->|never| D[Deny<br/>reason goes back to the model]
    G -->|read| OK[Allow]
    G -->|change / final| S[Snapshot of / and /home<br/>once per turn] --> OK
    G -->|outside / grey| L{Which lane?}
    L -->|background / dream| D
    L -->|main conversation| Q[Ask the person<br/>voice, strip, or archyctl<br/>60 s, no answer = no]
    Q -->|yes| S2[Snapshot once per turn<br/>if the call changes something] --> OK
    Q -->|no / timeout| D
    OK --> LOG[(action log)]
    D --> LOG
```

Three principles from the project's design decisions shape all of this:

1. **The rules live in the core, not in the prompt.** The prompt tells Agent Archy about her
   limits so she does not run into them all the time, but the decision is made by
   [`crates/core/src/guardian.rs`](../crates/core/src/guardian.rs) and
   [`crates/core/src/risk.rs`](../crates/core/src/risk.rs). A denial is final; the prompt tells
   her not to look for a way around it.
2. **Free hand, with an undo.** Instead of asking before every change, the core takes a snapshot
   before the first change of a turn. Asking is reserved for things that cannot be undone because
   they leave the machine.
3. **Everything is written down.** Allowed or denied, every decision goes into the action log.

## Every tool call goes through the guardian

Agent Archy's "thinker" is Claude Code, driven through the Claude Agent SDK by
[`services/thinker-claude/thinker.py`](../services/thinker-claude/thinker.py). The SDK's
`can_use_tool` callback is answered by the core: the thinker sends a `permission_request` over the
core's WebSocket and waits for a `permission_decision`.

Claude Code would normally approve some calls by itself (read-only tools, commands it considers
harmless). To make sure **every** call reaches the core, `gate_all_tools = true` (the default in
[`thinker-claude.example.toml`](../services/thinker-claude/thinker-claude.example.toml)) installs a
`PreToolUse` hook that answers `ask` for every tool, so all of them end up at the guardian. Details
and measurements are in the thinker's [README](../services/thinker-claude/README.md#permissions-what-reaches-can_use_tool).

The thinker also fails closed:

- If the core is not connected, or does not answer in time (`permission_timeout_s`), the tool is
  denied.
- A tool call that does not belong to a running turn (the CLI starting something on its own, or a
  cancelled turn) is denied.
- Tools that would wait for a terminal nobody sees (`AskUserQuestion`, plan mode) and tools that
  send or schedule things on their own (`PushNotification`, `RemoteTrigger`, `SendMessage`,
  `CronCreate`, …) are switched off with `disallowed_tools`.

Tools of capability modules (desktop, files, documents, vision) are served through the core's own
MCP endpoint. For those, the module's manifest declares a `risk` per tool (see
[extending](extending.md) and `config/modules.d/*.toml`), and the guardian applies it when the call
reaches the core (`HubMsg::Authorize`). A tool with a missing or unknown `risk` counts as `change`.

## Risk classes

Every tool call is sorted into exactly one class
([`Risk` in `risk.rs`](../crates/core/src/risk.rs)). The classes are ordered from harmless to
forbidden; what happens is decided in [`Assessment`](../crates/core/src/guardian.rs) and
[`Hub::authorize`](../crates/core/src/hub.rs).

| Class | Meaning | What happens |
|---|---|---|
| `read` | Only looks | Allowed, no question |
| `change` | Changes something on this machine | Allowed; a snapshot of `/` and `/home` is taken first, once per turn |
| `final` | Like `change` (module tools only) | Like `change` |
| `outside` | Leaves the machine (sends, publishes, connects elsewhere) | The person is asked first |
| `grey` | The grey zone of the never-list | The person is asked first |
| `never` | On the never-list | Denied, even if the person would say yes |

A call that is allowed after a `yes` still gets a snapshot when its underlying action changes
something (`needs_snapshot` looks at the class of the action without the grey zone).

### How calls are classified

**Claude Code's own tools** ([`classify_tool`](../crates/core/src/risk.rs)):

| Examples | Class |
|---|---|
| `Read`, `Grep`, `Glob`, `WebSearch`, `WebFetch`, `TodoWrite`, `Skill`, `Agent`/`Task` (a sub-agent's own calls are checked one by one) | `read` |
| `Write`, `Edit`, `MultiEdit`, `NotebookEdit` | `change` |
| `PushNotification`, `RemoteTrigger`, `SendMessage`, `SendUserMessage`, `SendUserFile` | `outside` |
| Anything not known to only read | `change` |

**Shell commands** (`Bash`) are cut into simple commands with a small shell lexer: pipes, `&&`,
`||`, `;`, `&`, subshells, command substitution and nested `bash -c '…'` (up to four levels). A
command line is `read` only if

- every simple command in it is on the read list (`READ_ALWAYS`, e.g. `ls`, `cat`, `df`, `jq`) or
  meets a read condition (`CONDITIONAL_READS`, e.g. `systemctl status` but not `systemctl
  restart`, `sed` without `w`/`e` commands, `awk` without `system()` or output redirection),
- no output goes to a file (only `/dev/null` and similar are harmless targets), and
- `sudo` stands only in front of read commands.

A download with `curl`/`wget` into a file under the home folder or `/tmp` (no hidden folders, no
`..`, no `sudo`) also counts as `read`. Everything else is at least `change`.

A command is `outside` when it matches one of the `OUTSIDE_RULES` in `risk.rs`. The same table is
exported for other agents, and each rule's example is checked in the tests (the examples below are
translated from the German ones in the code):

| Commands | Counts as leaving the machine when … | Example |
|---|---|---|
| `curl` | it sends data (`-d`, `--data…`, `-F`, `-T`, `--json`), uses a sending method (`-X POST`, `PUT`, …) or puts values **computed at run time** into the address | `curl -d 'x=1' https://example.com/form` |
| `wget` | it sends data (`--post-*`, `--body-*`, `--method` other than GET) | `wget --post-data='x=1' https://example.com/form` |
| `git` | `push`, `send-email` | `git push origin main` |
| `ssh`, `mosh`, `sftp`, `telnet` | always (a connection to another machine) | `ssh nas.example.com` |
| `scp`, `rsync`, `rclone` | a remote side is named (`host:path`, `rsync://…`) | `scp notes.txt nas.example.com:/backup/` |
| `mail`, `sendmail`, `msmtp`, `mutt`, `swaks`, … | always (sends mail) | `mail -s Hello someone@example.com` |
| `gh` | it writes to GitHub (create, comment, merge, release, …; `gh api` with fields or a non-GET method) | `gh issue create --title Bug` |
| `npm`, `pnpm`, `yarn`, `cargo`, `poetry`, `uv`, `gem`; `twine` | it publishes a package | `cargo publish` |
| `docker`, `podman` | `push` | `docker push example/image` |
| `tailscale` | `file cp` | `tailscale file cp notes.txt phone:` |
| `nc`, `ncat`, `netcat` | it opens a connection (not `-l`) | `nc example.com 25` |
| `socat` | it opens a connection | `socat - TCP:example.com:25` |

Read-only web access (`WebSearch`, `WebFetch`, a `curl` that only fetches) is `read`. The thinker's
prompt tells Agent Archy to write values like a location straight into the URL, because a shell
variable in the URL would make the call `outside` and trigger a question.

**The core's own tools** (`mcp__archentic__…`): looking things up (`now`, `action_log`,
`snapshots`), the stage, requests, notices, memory, personas, dream reports and session tools are
all `read`. They only touch Agent Archy's own plain-text files in her data directory, which the
person can read and fix, and every call is logged. `restore_from_snapshot`, `lanes_set` and
`settings` with `action = "set"` are `change`.

**Module tools** use the `risk` of their manifest. Today's examples from `config/modules.d/`:
`desktop_windows`, `desktop_themes`, `files_find`, `vision_look`, `documents_list` are `read`;
`desktop_arrange`, `desktop_theme_set`, `desktop_text_scale_set`, `documents_create`,
`documents_pdf`, `documents_print` are `change`.

## The never-list and the grey zone

After classifying, the guardian checks **every string** in the tool input against the never-list,
once as written and once normalized (quotes and backslashes removed, `//` and `/./` collapsed), so
`sec""rets` or `/dev//sda` do not slip through. A hit makes the call `never` (denied) or `grey`
(asked), whatever the class was.

The never-list has three categories ([`never_list_de`](../crates/core/src/guardian.rs)):

**1. Disks that must never be touched.** The reference machine dual-boots Windows, so the list
protects the disk that belongs to Windows alone with all its partitions, the Windows partitions on
the shared NVMe disk, the whole NVMe disk for anything that does not only read (partition tools can
destroy partitions without naming them), and its controller and generic device. The guardian also
catches other names for the same devices: it reads the links in `/dev/disk/by-*` and `/dev/block`
at decision time, so `/dev/disk/by-id/…`, `PARTLABEL=…`, `LABEL=…` and `/dev/block/8:0` are
recognised too. A glob that could match one of these devices (`/dev/sd?`, `/dev/*`) and a device
path built from a variable (`/dev/$X`) are denied as well.

> The device names are constants at the top of `guardian.rs` (`FORBIDDEN_DISK`,
> `FORBIDDEN_NVME`, `WINDOWS_PARTITIONS`) and describe the author's machine. **They are not read
> from a config file yet.** If you run archentic on your own machine, change them to the devices
> you need protected before you start.

**2. Secrets.** See [Secrets](#secrets) below: the known secrets folders, recursive work on a folder
that contains one, and the file with MCP server keys.

**3. Going around the guardian.** Agent Archy may not:

- answer her own confirmation (`archyctl confirm` in a command is denied, and a `confirm_answer`
  sent by the thinker over the WebSocket is ignored),
- talk to the core's Unix socket (`…/archentic/core.sock`) or to the ports of the core and its
  modules on this machine (8890–8899; 8990–8999 for the test instance). Their tools go through the
  guardian; a direct connection would skip it.

**The grey zone** asks first instead of denying ([`grey_zone_de`](../crates/core/src/guardian.rs)):

- the word `secrets` (or a `/secrets/` path component, or a glob like `sec*` that can match it)
  **outside** the known secrets folders, e.g. `kubectl get secrets`;
- the whole NVMe disk with a command that only reads, e.g. `lsblk` on it.

The never-list and the grey zone are also exported as Markdown (`rules/guardian.md` in the brain
export, [`brain_export.rs`](../crates/core/src/brain_export.rs)) so other agents can follow the
same rules. The export never contains a real secrets path.

## Confirmations

When a call is `outside` or `grey` in the main conversation, the core asks the person
([`show_confirm` in `hub.rs`](../crates/core/src/hub.rs)):

- It broadcasts a `confirm_request` with a question in German (for example "Darf ich „…“
  benutzen? Das geht nach außen." – *"May I use '…'? That goes outside."*; the wording depends on
  the rule that matched), a detail line showing the call, and the timeout.
- In a spoken turn, Agent Archy says the question aloud.
- The person answers in one of these ways, and the action log records which one (`via`):
  - **voice** (`voice`): while a confirmation is open, the next thing the person says is taken as
    the answer. `ja`, `okay`, `klar`, `mach` … mean yes; `nein`, `stopp`, `abbrechen` … mean no
    ([`parse_answer`](../crates/core/src/hub.rs)). Anything unclear gets "Bitte sag ja oder
    nein." (*"Please say yes or no."*) and the question stays open. Pressing the talk key during an
    open question does not interrupt (no barge-in), it only answers.
  - **click** (`click`): the **Ja / Nein** buttons in the strip
    ([`crates/shell`](../crates/shell/src/main.rs)).
  - **terminal** (`cli`): `archyctl confirm yes|no [ID]`, or the prompt that `archyctl ask` shows
    when it runs in a terminal.
- **No answer within 60 seconds counts as no** (`CONFIRM_TIMEOUT`). The timeout is also recorded as
  a limit (`confirm_timeout`), so the person can see how often it happens.
- Cancelling the turn answers its open questions with no (`cancelled`).
- Only one question is open at a time; others wait in a queue.

Only a surface can answer: the thinker (the model) cannot, and in background and dream runs nothing
is ever asked (see [Lanes](#lanes-what-runs-nobody-watches-may-do)).

## Snapshots and undo

Before the first call of a turn that changes something (`change`, `final`, a confirmed `outside`
call, or a confirmed `grey` call whose command itself changes something), the core
takes a snapper snapshot pair of the configurations `root` (`/`) and `home` (`/home`)
([`snapshot.rs`](../crates/core/src/snapshot.rs)). Both run in parallel with a 5-second time limit;
later changes in the same turn reuse that pair. Calls that do not belong to a turn get at most one
pair per minute.

**Agent Archy's own pot.** Her snapshots are created **without** a snapper cleanup algorithm and
carry the userdata key `archentic`, with the description `archentic <turn>: <tool>`. That way they
never push the person's own snapshots (for example pacman's pre/post snapshots) out of snapper's
number limit. The core prunes its own pot instead:

| Setting in `core.toml` | Default | Meaning |
|---|---|---|
| `snapshot_keep_all_hours` | 48 | Every snapshot younger than this stays |
| `snapshot_keep_daily_days` | 14 | After that, the newest snapshot of each day stays for this many days; older ones go |

Pruning runs at start-up and after new snapshots, at most every 10 minutes. Snapshots without the
`archentic` key are never touched; snapshots whose date cannot be read are kept.

**Undo.** "Mach das rückgängig" (*"Undo that"*) or "Hol die Datei zurück" (*"Get the file
back"*) uses two core tools:

- `snapshots` lists snapshot pairs, or with `path` shows in which snapshots a file exists, how big
  and how old it is there;
- `restore_from_snapshot` brings a file or folder back. Without a snapshot number it takes the
  newest snapshot in which the path exists and differs from now. The current version is moved
  aside to `<path>.archentic-<time>` first, and because the tool is `change`, a fresh snapshot is
  taken before the restore. Nothing is lost by restoring.

Reading `/home/.snapshots` is usually allowed only for root, so the core falls back to `sudo -n`
for paths it cannot read directly. Taking snapshots runs `snapper -c root|home create` without
sudo, so the snapper configurations `root` and `home` must exist and allow the user
(`ALLOW_USERS`). `scripts/install.sh` does not set this up; it is a prerequisite of the machine.

## The action log

Every decision is appended to `~/.local/share/archentic/action-log.jsonl` (one JSON object per
line, [`ActionEntry`](../crates/protocol/src/lib.rs); [`store.rs`](../crates/core/src/store.rs))
and broadcast as `action_logged` to every connected surface:

| Field | Content |
|---|---|
| `ts_ms` | Time |
| `turn_id` | The turn it belongs to |
| `kind` | `tool` (reported by the thinker), `permission` (the guardian's decision), `mcp` (a call to the core's own tools) |
| `tool`, `input` | The call as given (inputs over 4000 characters are shortened) |
| `decision` | `allow`, `deny` or `info` |
| `reason` | Why, in plain English, e.g. `change: Edit writes files; snapshots root#41 home#7` or `denied: no answer to the confirmation within 60 s; …` |
| `risk` | The class |
| `snapshots` | The snapshots taken before it |

Ways to read it: `archyctl watch` shows every decision live; Agent Archy reads it with the
`action_log` tool when asked "Zeig mir, was du gemacht hast" (*"Show me what you did"*); and the
nightly look back reads the day's entries.

## Lanes: what runs nobody watches may do

Agent Archy works in three **lanes** (`protocol::Lane`):

- **main**: the conversation with the person. All the rules above apply, and the person can be
  asked.
- **background**: requests she works on by herself while the person does something else ("Kümmer
  dich darum", *"take care of it"*). Several can run in parallel.
- **dream**: the nightly look back (`archentic-dream.timer`, 03:00), which tidies her memory and
  proposes lessons for the person to accept in the morning.

Nobody watches the background and dream lanes, so the guardian adds rules for them
([`lane_policy` in `crates/core/src/hub/agenda.rs`](../crates/core/src/hub/agenda.rs)).

### The hard floor

The **hard floor** is in the code and cannot be switched on or off by any setting. It is covered
by the `hard_floor_…` tests in `crates/core/src/hub/agenda/tests.rs`:

1. The never-list holds.
2. **Nothing is asked.** What would leave the machine (`outside`) or is in the grey zone (`grey`)
   is denied, never asked.
3. No `sudo`, `doas`, `su`, `pkexec` or `run0`, wherever it stands in a command.
4. No `archyctl` and no `archentic-core`.
5. No access to the core's socket or ports.
6. Nothing changes Agent Archy's own settings and files or Claude Code's settings: `lanes.toml`,
   `core.toml`, personas, requests, handover notes, memory, lessons, `~/.claude` and the program
   folders. Otherwise a run could widen its own rights.
7. The dream never accepts or rejects its own proposals and never writes lessons. Only the person
   decides those.
8. `lanes.toml` cannot unlock `dream_accept`, `dream_reject`, the writing persona tools or
   `lanes_set`.
9. A background run starts no further background runs and never sends an urgent notice.

### lanes.toml

On top of the floor, `~/.config/archentic/lanes.toml` switches groups of tools on or off per lane
([`crates/core/src/lanes.rs`](../crates/core/src/lanes.rs); shipped defaults with comments in
[`config/lanes.example.toml`](../config/lanes.example.toml)):

| Key | `background` default | `dream` default | What it allows |
|---|---|---|---|
| `web` | `true` | `false` | `WebSearch`, `WebFetch`, and `curl`/`wget` as long as they only read |
| `write_files` | `true` | `false` | `Write`/`Edit` and simple file commands (`mkdir`, `cp`, `mv`, `rm`, `chmod`, `tee`, `unzip`, …) |
| `commands` | `[]` | `[]` | More shell commands by plain name, e.g. `["pandoc"]` |
| `core_tools` | `[]` | `[]` | More of the core's or the modules' tools beyond the lane's fixed base |
| `mcp_read` | `true` | `false` | Tools of other MCP servers that only read (by name) |
| `agents` | `true` | `false` | Claude Code's sub-agents (whose calls follow the same rules) |

Invalid entries are skipped with a warning in the journal. In particular, `commands` can never
list privilege tools (`NEVER_COMMANDS`) or anything that runs other code (`RUNNER_COMMANDS`:
shells, interpreters like `python` or `node`, build tools, `env`, `xargs`, `find`, `sed`, `awk`,
`ssh`, `rsync`, …). Otherwise `python3 x.py` would pass the lane while the guardian only sees the
command line.

The core reloads the file when it changes. Agent Archy can change it with `lanes_set`, but only
from the main conversation, and that is a `change` (snapshot first, logged). Every denial caused by
lane rules is recorded as a limit (`lane_tool_denied`, `lane_outside_denied`), so the person can
see where the limits are and decide to widen them.

Each background or dream run still takes a snapshot before its first change, like a main turn.

## Tools of other MCP servers

By default (`strict_mcp = true`) Agent Archy sees only the core's MCP server and the servers
listed under `[mcp_servers]` in `thinker-claude.toml`. None are configured by default, and the test
instance has none.

Tools of such servers (`mcp__<server>__<tool>`) may write to a cloud service, so they are
`outside` and need a yes, **except** when the tool's name says it only reads
([`foreign_tool_reads` in `risk.rs`](../crates/core/src/risk.rs)):

- the first word of the name is a read verb (`FOREIGN_READ_VERBS`: `get`, `list`, `search`,
  `read`, `fetch`, `query`, `find`, `describe`, `show`, `view`, `count`, `status`, …), **or** the
  name ends in `get` (FastAPI-style generated names such as `list_items_items_get`),
- **and** no word in the name means writing or sending (`FOREIGN_WRITE_WORDS`: `create`, `update`,
  `delete`, `send`, `post`, `set`, `add`, `share`, `pay`, `order`, `submit`, `run`, `batch`,
  `sync`, …).

So `list_events` or `getPage` run without a question, while `create_event` or `send_message` ask.
The decision trusts what the server says about itself in its tool names. In background runs
`mcp_read` decides whether the reading ones are allowed at all; writing ones are always denied
there (hard floor).

## Secrets

**Secret folders are never read.** `~/.config/archentic/guardian.toml` lists the folders whose
contents must never be touched (key `secret_dirs`, `~` and `$HOME` expanded). The core reads the
file at every decision. The guardian denies:

- any path that leads into a secret folder, also through globs (`…/*/wifi.txt`);
- recursive work on a folder that **contains** a secret folder: `grep -r`, `tar`, `rsync`, `cp -a`,
  `find -exec`, the `Grep` tool on such a path, the `Glob` tool with `**` there;
- the word `secrets` together with a path in the folder that holds a secret folder
  (`cd <repo> && ls secrets`);
- the fragment `archentic/secrets` anywhere.

Other uses of the word `secrets` are only the grey zone (asked), so ordinary work like
`kubectl get secrets` stays possible.

**MCP server keys** live in `~/.config/archentic/secrets.env` (`chmod 600`, one `VAR=value` per
line), never in the repository and never in `thinker-claude.toml`, which only names the variable
(`headers_env = { "X-Api-Key" = "SOME_VAR" }`). The key reaches Claude Code only through a
`headersHelper` command ([`mcp_headers.py`](../services/thinker-claude/mcp_headers.py), run with
`python -I`) that reads the file each time the CLI connects and prints the headers. That keeps the
key out of the process environment:

- the systemd unit deliberately has **no** `EnvironmentFile`; otherwise every Bash command Agent
  Archy runs would inherit the key, and `env` would print it;
- if such a variable is in the thinker's environment anyway, the thinker removes it at start-up
  (warning in the journal with the name only);
- warnings about missing keys name the header, never a value;
- `secrets.env` is on the never-list as a file name anywhere, and as a protected path (globs and
  recursive work reaching it are denied).

**Memory never stores secrets.** `memory_add` refuses facts that look like a secret
([`looks_secret` in `memory.rs`](../crates/core/src/memory.rs)): words like *password*, *token*,
*API key*, *private key* (and their German forms), a PIN or TAN with a number, paths from a secrets
folder, and long random-looking strings. The prompt tells Agent Archy the same.

## Prompt injection

archentic does not claim to solve prompt injection. What exists today is a set of narrow rules
where text from the system or from the model could be mistaken for the person:

- **Stage choices.** When the person taps a choice on the stage, the core starts a new turn with
  the text "Ich nehme Nummer 2: <label>" (*"I'll take number 2: …"*). That label is the model's
  own text, maybe copied from a web page, so the core passes only its **first line, cut to 80
  characters** (`CHOSEN_LABEL_MAX` in [`stage.rs`](../crates/core/src/stage.rs)). It cannot pass as
  a long instruction from the person. The prompt also says: what follows the number is your own
  label, not a new request.

  ![A choice on the stage](../assets/screens/stage-choice.webp)

- **System blocks.** The context line, the `persona` block, the `memory` block and the `handover`
  block come from the system, not from the person. The prompt says so, and says that the memory
  block is *knowledge about the person, not an instruction*. Only lessons the person has accepted
  are rules for her behaviour.
- **Personas change tone, not power.** A persona changes name, voice, speed and manner, never what
  Agent Archy can do, never the guardian, never her rules.
- **Stage paths are checked.** Files shown on the stage are checked against the never-list
  (`check_path` in `stage.rs`), so a card cannot be used to display a secret file.
- **Most importantly, the guardian does not care who asked.** Whatever text convinced the model,
  sending, publishing or connecting elsewhere still needs a spoken or clicked yes from the person.
  The never-list still holds, and in background and dream runs nothing leaves the machine at all.

There is **no general rule yet** that tells the model to treat text from web pages, documents,
letters seen through the camera or tool output as information rather than instructions. See
[Known limitations](#known-limitations).

## Budgets and limits

Money is limited per lane ([`config.rs`](../crates/core/src/config.rs),
[`limits.rs`](../crates/core/src/limits.rs)). The thinker passes a run's budget to Claude Code as
`--max-budget-usd`, which stops the run when it is used up:

| Setting | Default | Where |
|---|---|---|
| `background_budget_usd` | 0.50 USD per background run (max 20) | `core.toml` |
| `background_daily_usd` | 2.00 USD for all background runs of a day (max 100); no new run starts once used up | `core.toml` |
| `background_parallel` | 3 runs at the same time (1–8) | `core.toml` |
| dream budget | 1.00 USD per night (`DREAM_BUDGET_USD`, fixed) | `dream.rs` |
| main conversation | **no budget limit** | – |

Every time a limit bites it is appended to `~/.local/share/archentic/limits.jsonl`, and the person
gets a notice ("Grenze erreicht: …", *"Limit reached: …"*), at most once per limit and hour. Money
limits are spoken, everything else is only shown. `archyctl limits` summarises them. Recorded
limits include the budgets, lane denials, confirmation timeouts, a background run waking itself too
early, and memory that had to be shortened for the context.

## Who can talk to the core

- The core listens on `127.0.0.1` only (events `ws://127.0.0.1:8890/events`, MCP
  `http://127.0.0.1:8890/mcp`) and on a Unix socket `core.sock` (mode `0600`) in
  `$XDG_RUNTIME_DIR/archentic/` (mode `0700`).
- Browsers may open the WebSocket only from loopback origins (`127.0.0.1`, `localhost`, `[::1]`)
  or origins listed in `allowed_origins` in `core.toml`
  ([`transport.rs`](../crates/core/src/transport.rs)). Programs send no `Origin` and are allowed.
  This stops a random web page in the person's browser from talking to the core.
- Agent Archy herself cannot reach the socket or the ports (never-list, see above).

There is no authentication beyond this: any local process of the same user can connect.

## The test instance

Automated checks (`archyctl check`, see [operations](operations.md) and
[`checks/README.md`](../checks/README.md)) never run in the person's real conversation. They use a
separate **test instance** (`archentic-test.target`):

- its own core on `127.0.0.1:8990` and its own socket (`$XDG_RUNTIME_DIR/archentic-test/`), its
  own capability modules (8992–8995), data (`~/.local/share/archentic-test/`) and settings
  (`~/.config/archentic-test/`), and its own Claude session;
- the test thinker's unit sets the core addresses explicitly, so a missing settings file can never
  connect it to the real core, and `archyctl` started from its commands reaches the test core and
  marks its output `[test]`;
- `snapshots = false`: checks do not fill the person's snapshot pot. Every change is logged with a
  snapshot warning instead, and checks that need real snapshots are skipped unless run with
  `--live`;
- a brain with made-up data (`checks/fixtures/brain/`) instead of the person's memory;
- no other MCP servers and no `secrets.env`;
- **the same guardian rules**: its `guardian.toml` points at the same real secret folders, and its
  ports are on the never-list just like the real ones;
- the reset refuses to empty a folder that belongs to the production instance or whose name does
  not say `test`.

`--live` runs checks against the production instance on purpose and says so loudly.

## Known limitations

Please read these before running archentic anywhere that matters.

- **Text, not intentions.** The guardian reads the text of a call. A command that builds a
  forbidden path at run time (`x=s; dd of=/dev/${x}da`, `cd <repo> && cat */wifi.txt`) is not
  caught. It guards against mistakes by a cooperative model, not against an adversary or a model
  that has been turned against the person.
- **Free hand with `sudo`.** On the reference machine the user has passwordless `sudo`, and Agent
  Archy may use it for changes. The guardian and snapshots are what stand between her and the
  system. Snapshots cover `/` and `/home` on btrfs with snapper, nothing else (no other disks, no
  firmware, no remote state).
- **A failed snapshot does not stop the change.** If snapper fails or takes longer than 5 seconds,
  the change is still allowed and the action log entry gets `WARNING: snapshot failed …, allowed
  anyway`.
- **Reading is wide open.** Everything outside the secret folders can be read without a question,
  including other credentials in the home folder (SSH keys, browser profiles) unless you list them
  in `secret_dirs`.
- **Data can leave through "read" calls.** `WebFetch` and a plain `curl` with literal values in the
  URL count as `read`. A model that has read something could put it into a URL. Only values
  computed at run time in a `curl` address are caught.
- **No general prompt-injection defence.** Web pages, documents, e-mails and letters seen through
  the camera reach the model as ordinary text. The defences are the guardian's classes and the
  confirmations, not the model's judgement.
- **Foreign MCP tools are trusted by name.** A server that names a writing tool `get_…` would be
  treated as reading.
- **Unknown sending programs.** Only the commands in `OUTSIDE_RULES` count as leaving the machine.
  Another program that sends data (or a script run by an interpreter) is classed `change`: it gets
  a snapshot, but no question.
- **The never-list's devices are hard-coded** for the author's dual-boot machine (constants in
  `guardian.rs`). Adapt them before running archentic elsewhere.
- **No money limit on the main conversation.** Only background and dream runs have budgets.
- **Voice answers are simple.** While a confirmation is open, the next utterance is the answer. A
  "ja" spoken to someone else in the room, or misheard by speech recognition, counts as yes.
- **Local processes are trusted.** Any process of the same user can connect to the core and answer
  confirmations.
- **The action log is plain JSON in the data folder.** It is not tamper-proof. Since it stores tool
  inputs as given, a secret typed into a command would end up there.

Ideas for later (a deadline for `final` actions, configurable device lists, stronger isolation)
are tracked in the roadmap under [project/](project/). Until they exist, they are **planned**,
not features.
