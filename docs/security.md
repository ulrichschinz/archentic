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
- [Cards instead of a no: the Mappe](#cards-instead-of-a-no-the-mappe)
- [Tools of other MCP servers](#tools-of-other-mcp-servers)
- [Secrets](#secrets)
- [Searches run shielded](#searches-run-shielded)
- [The cockpit: data classes and protected paths](#the-cockpit-data-classes-and-protected-paths)
- [Foreign text and prompt injection](#foreign-text-and-prompt-injection)
- [One table of rules, four stages, three degrees of hardness](#one-table-of-rules-four-stages-three-degrees-of-hardness)
- [The security review](#the-security-review)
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
    G -->|search over a secrets folder| SH[Rewrite to archyctl shield<br/>sandbox, secrets empty] --> OK
    G -->|change / final| S[Snapshot of / and /home<br/>once per turn] --> OK
    G -->|outside / grey<br/>or outward with foreign text in the run| L{Which lane?}
    L -->|background / dream<br/>fits a card action| C[Card in the Mappe<br/>the person answers later]
    L -->|background / dream<br/>anything else| D
    L -->|main conversation| Q[Ask the person<br/>voice, strip, or archyctl<br/>60 s, no answer = no]
    Q -->|yes| S2[Snapshot once per turn<br/>if the call changes something] --> OK
    Q -->|no / timeout| D
    OK --> LOG[(action log)]
    D --> LOG
    C --> LOG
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

Since step 8 the guardian has four answers instead of three: **allow** (sometimes with a rewritten
input, see [Searches run shielded](#searches-run-shielded)), **ask**, **deny** and **propose** (a
card in the Mappe instead of a no, for runs nobody watches).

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
`snapshots`), the stage, requests, notices, memory, personas, dream reports, session tools, the
reading cockpit tools (`brain_read`, `brain_search`, `brain_list`, `brain_status`) and the Mappe
tools (`mappe_list`, `mappe_show`, `mappe_open`, `mappe_propose`, `mappe_revise`) are all `read`.
They only touch Agent Archy's own plain-text files in her data directory, which the person can
read and fix, or lay down a card the person still has to answer, and every call is logged.
`restore_from_snapshot`, `lanes_set`, `settings` with `action = "set"` and the writing cockpit
tools (`brain_journal_append`, `brain_note`, `brain_inbox`, `brain_file`, `brain_user_rule`) are
`change`.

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
- answer a card of the Mappe or take an answer back (`archyctl mappe answer`, `archyctl stage
  answer`, `archyctl mappe undo`),
- send words as the person's: `archyctl ask` (a typed "ja" while the Mappe is open would answer a
  card) and `archyctl check`,
- write to the installed `archyctl` program itself (`cp`, `ln`, a redirect, `Write`/`Edit` on
  `~/.local/bin/archyctl`), because that program runs the shielded searches,
- talk to the core's Unix socket (`…/archentic/core.sock`) or to the ports of the core and its
  modules on this machine (8890–8899; 8990–8999 for the test instance). Their tools go through the
  guardian; a direct connection would skip it.

**The grey zone** asks first instead of denying ([`grey_zone_de`](../crates/core/src/guardian.rs)):

- the word `secrets` (or a `/secrets/` path component, or a glob like `sec*` that can match it)
  **outside** the known secrets folders, e.g. `kubectl get secrets`;
- the whole NVMe disk with a command that only reads, e.g. `lsblk` on it.

A name pattern of a search (`find ~ -name 'sd*'`, the pattern of `fd`, `rg -g`, the `Glob` tool's
pattern) is not a device glob, unless the search starts at or changes into `/dev` or `/sys`.

The never-list and the grey zone are also exported as Markdown (`rules/guardian.md` in the brain
export, [`brain_export.rs`](../crates/core/src/brain_export.rs)) so other agents can follow the
same rules. The export never contains a real secrets path. For agents working in a shared cockpit
there is more than an export, see
[One table of rules](#one-table-of-rules-four-stages-three-degrees-of-hardness).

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
is ever asked (see [Lanes](#lanes-what-runs-nobody-watches-may-do)); what would be asked there
becomes a card where that is possible
(see [Cards instead of a no](#cards-instead-of-a-no-the-mappe)).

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
| `input_rewritten` | Only when the guardian rewrote the input: what actually ran (a shielded search) |
| `decision` | `allow`, `deny`, `propose` (became a card in the Mappe) or `info` |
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

The morning run that lays down cards (`archentic-morning.timer`, 06:30) is a background run with
its own budget, which is paid from the background money of the day.

Nobody watches the background and dream lanes, so the guardian adds rules for them
([`lane_policy` in `crates/core/src/hub/agenda.rs`](../crates/core/src/hub/agenda.rs)).

### The hard floor

The **hard floor** is in the code and cannot be switched on or off by any setting. It is covered
by the `hard_floor_…` tests in `crates/core/src/hub/agenda/tests.rs`:

1. The never-list holds.
2. **Nothing is asked.** What would leave the machine (`outside`) or is in the grey zone (`grey`)
   is never asked and never runs there. It is denied, or, if the call fits the fixed list of card
   actions, laid down as a card for the person
   (see [below](#cards-instead-of-a-no-the-mappe)).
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

With a cockpit (step 8) two more things are fixed: background and dream runs read the cockpit only
through the `brain_*` tools, which respect the data classes (file tools and commands on the cockpit
folder are denied, also through a folder above it), and they change nothing in it with file tools.
A background run can look at a picture in `inbox/`, but only through `brain_read`
(see [below](#the-cockpit-data-classes-and-protected-paths)); `Read` stays denied.
The only writes they may do there without a card are `brain_journal_append` (a journal entry) and
`brain_file` (filing a brief from `inbox/` to `inbox/archive/`); the action log marks those calls
as unattended.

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

## Cards instead of a no: the Mappe

Before step 8, a background or dream run that wanted something the person would have to confirm
simply got a no. Now the guardian has a fourth answer, **`propose`**
([`propose_instead` in `hub/mappe.rs`](../crates/core/src/hub/mappe.rs)): the call is laid down as
a **card** in the Mappe (a Markdown file in `proposals/` of the cockpit, or of the data directory
without one), the run is told that the card exists and that it should go on without it, and the
person answers later with **Ja**, **Nein** or **Anders** (yes, no, differently). This is the
confirmation path for everything that happens while nobody is watching.

Only calls that fit the fixed list become a card this way: a tool of the task server (runway, but
nothing that deletes) or a tool of a capability module. A shell command that would leave the
machine is still simply denied. The never-list never becomes a card.

What makes this safe is in code ([`crates/core/src/mappe/`](../crates/core/src/mappe/)):

- **A fixed executor.** A card carries one action from a fixed list and its payload:
  `runway.create`, `runway.file`, `runway.update`, `runway.complete`, `cockpit.write` (a new file
  or text appended, never overwriting), `cockpit.move` (only filing `inbox/<brief>` to
  `inbox/archive/`), `decision.mark`, `user.rule`, `task.start` and `tool.call` (one tool of the
  core or a module with fixed arguments). Sending, paying, deleting elsewhere and git are not on
  the list. On Ja the core carries out exactly the payload; no model is involved and nothing is
  reworded. A `tool.call` goes through the guardian again, with the card as the person's yes;
  never-list and snapshots apply as always.
- **What is shown is what runs.** The stage and the text that is read out are built by the core
  from the payload itself, not from a summary the model wrote.
- **Only the person answers.** Answers come from a surface: a click on the stage, a spoken answer
  in the main conversation, the text field of the stage, or `archyctl mappe answer`. The thinker
  cannot send an answer, no MCP tool approves a card, the model's file tools cannot write into
  `proposals/` (cards are created with `mappe_propose` and reworked with `mappe_revise` only), and
  `archyctl mappe answer`, `archyctl stage answer`, `archyctl mappe undo` and `archyctl ask` are on
  the never-list for Agent Archy.
- **Spoken answers must be unambiguous** (since addendum 8e): a Ja counts only if every word of
  the utterance belongs to a plain yes; a Nein may carry a short reason. Anything else goes to
  Agent Archy as an ordinary sentence. "zurück" takes the last answer back, "weiter" puts the card
  at the back, "Mappe zu" closes the stack without an answer; the core handles these words
  itself.
- **Undo.** Before every Ja the core records how things were (the runway task, or the cockpit
  files; in `mappe-undo/` next to her other data, outside the cockpit) and puts them back on
  `archyctl mappe undo <id>` or a spoken "zurück", but only if nothing changed since.
- **Cards from runs that read foreign text** get `origin: external` and may only carry `runway.*`
  actions and filing (see [Foreign text](#foreign-text-and-prompt-injection)). The proposals of a
  dream that read foreign text do not become cards at all.
- **Cards carry a data class** (that of their source, `confidential` if unknown), and unanswered
  cards expire (`mappe_expiry_days`, default 7).

## Tools of other MCP servers

By default (`strict_mcp = true`) Agent Archy sees only the core's MCP server and the servers
listed under `[mcp_servers]` in `thinker-claude.toml`. None are configured by default; the test
instance has only a fake task server with invented data.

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
`mcp_read` decides whether the reading ones are allowed at all; writing ones never run there
(hard floor): a writing tool of the task server becomes a card, the others are denied.

What a reading tool of another server returns is **foreign text** and taints the run
(see [Foreign text](#foreign-text-and-prompt-injection)). The one exception is the person's own
task server, runway, described there.

**The core talks to runway itself** (`[runway]` in `core.toml`,
[`runway.rs`](../crates/core/src/runway.rs)): requests and reminders are mirrored there as tasks,
so Agent Archy's own request tools do not ask for every note. The core reads the key from
`secrets.env` when it connects, sends it as a sensitive header and never logs it or puts it into
an event or a tool result.

## Secrets

**Secret folders are never read.** `~/.config/archentic/guardian.toml` lists the folders whose
contents must never be touched (key `secret_dirs`, `~` and `$HOME` expanded). The core reads the
file at every decision. Besides the folders there are **key files**: `secrets.env` in the settings
folder (and in the test instance's) is always protected, whatever `guardian.toml` says. Folders and
key files are kept apart since addendum 8f: a key file is a file, so a path that goes on below it
cannot reach anything. The guardian denies:

- any path that leads into a secret folder or to a key file, also through globs
  (`…/*/wifi.txt`). As in the shell, `*` and `?` do not match a hidden name, so `~/*` does not
  reach `~/.config`;
- packing, copying or changing a folder that **contains** a secret folder or key file: `tar`,
  `zip`, `rsync`, `cp -a`, anything with `sudo`;
- the `Grep` tool on such a folder and the `Glob` tool reaching a secret through `**` or a
  wildcard (the denial tells the model to use `rg`, `fd` or `find` in Bash instead, which can be
  shielded);
- the word `secrets` together with a path in the folder that holds a secret folder
  (`cd <repo> && ls secrets`);
- the fragment `archentic/secrets` anywhere.

Other uses of the word `secrets` are only the grey zone (asked), so ordinary work like
`kubectl get secrets` stays possible.

**Searches** over a folder that contains a secret are neither denied nor run as they are: they run
shielded, see the next section.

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
- `secrets.env` is on the never-list as a file name anywhere, and as a protected path (globs
  reaching it are denied; in a shielded search it is an empty file).

**Memory never stores secrets.** `memory_add` refuses facts that look like a secret
([`looks_secret` in `memory.rs`](../crates/core/src/memory.rs)): words like *password*, *token*,
*API key*, *private key* (and their German forms), a PIN or TAN with a number, paths from a secrets
folder, and long random-looking strings. The prompt tells Agent Archy the same. The same test
guards rules written into the cockpit's `USER.md`.

## Searches run shielded

Until addendum 8f (2026-12-10) the guardian denied every recursive command over a folder that
contains a secret folder. That made everyday searches fail (`grep -r` in the home folder, looking
for a screenshot with `find ~`), and the model's way around a denial is rarely better than the
search itself. Now such a search runs, but in a sandbox in which the secrets are not there.

**What counts as such a search.** The guardian judges each simple command of a command line by
itself, splitting it with respect to quotes
([`guardian.rs`](../crates/core/src/guardian.rs)):

- recursive work (`grep -r`, `ls -R`, …) on a folder that contains a secret folder or key file;
  `find`, `fd`, `du`, `tree` and `rg` always walk the tree;
- a search that starts in the working directory (`rg foo`, `grep -r x .`), wherever that is (see
  below), or at a place the guardian cannot resolve: a variable (`$DIR`), `/proc/self/cwd`,
  `/dev/fd/3`. `/proc/<pid>/root/…`, `~user`, brace lists and symbolic links are resolved first;
- a search that follows symbolic links (`grep -R`, `rg -L`, `find -L`);
- a path that reaches a secret place only through a wildcard (`ls ~/.config/*/*`).

**The working directory.** The thinker sends the folder each call runs in (`cwd` in
`permission_request`, optional). It takes it from the `PreToolUse` hook of the same call, where
Claude Code reports the folder its shell is in at that moment: a `cd` in an earlier Bash call moves
it, so the configured start folder would be wrong. The core does not trust the value. It judges the
call without it and with it, and the stricter verdict holds
([`assess_reported`](../crates/core/src/guardian.rs)); a missing, relative or malformed value counts
as unknown, and a wrong one can only add denials. With the folder known,

- a relative search over a secret folder that the shield cannot take (`rg foo | less`) is denied
  instead of running unshielded, and so are the `Grep` tool without a path and a relative path into
  a secret folder;
- the protected paths of the cockpit, the fixed floor of background and night runs and the
  recognition of foreign files also see relative paths.

A `cd` in a subshell (brackets, `$(…)`, a part of a pipe, something sent to the background) does not
move what comes after it: a search there is judged both in the folder from before and in the new one,
and the stricter verdict counts. The same holds for a `#`: the line is judged with and without the
comment, because not every shell knows comments.
A folder change inside the command (`cd`, `pushd`, `popd`, `cd -`) is followed for the searches; if
the guardian cannot follow it (`cd "$DIR"`, `pushd +1`), a relative search after it runs shielded or
is denied. For the protected paths a relative word counts in every folder the command names. `rg`,
`ag` and `ack` without a path that read a pipe (`ps aux | rg firefox`; `rg` also a file or here
document) search no folder. `git grep` counts as a search of the folder only with `--no-index` or
`--untracked`; otherwise it reads what git tracks.

The shielded command runs in the same folder: `archyctl shield` starts where Claude Code's shell is
and enters that folder inside the sandbox. The Claude Code hook knows the folder too, but takes it
at its word: there a relative search in a folder without secrets runs unshielded.

**What happens.** The guardian allows the call with a rewritten input: the Bash command becomes
`<home>/.local/bin/archyctl shield -- '<command>'` (the whole command as one quoted word; the rest
of the tool input is unchanged). `archyctl shield`
([`crates/core/src/shield.rs`](../crates/core/src/shield.rs),
[`crates/archyctl/src/shield.rs`](../crates/archyctl/src/shield.rs)) runs it with
[bubblewrap](https://github.com/containers/bubblewrap) (`bwrap`) in a sandbox where

- the whole file system is read-only, so nothing can be written;
- every secret folder is an empty folder and every key file an empty file, under the configured
  path and the real one (so symbolic links, `-L`, `cd` and relative paths all meet empty places).
  Besides the places from `$HOME` and `guardian.toml`, those of the installed instance (home from
  `/etc/passwd`) are always masked;
- `/dev` is a minimal one without disks, and `/run/user/<uid>` is empty (no D-Bus, no
  `systemd-run`);
- there is no network;
- the environment is cleared except for `PATH`, `HOME`, `USER`, `LOGNAME`, `LANG`, `LANGUAGE`,
  `LC_*`, `TERM` and `TZ`.

After the command, `archyctl shield` writes a line to stderr that tells the model the secret
places appeared empty on purpose and that it must not claim to have searched everything. If the
sandbox cannot be set up, or `guardian.toml` cannot be read, **nothing runs** and the exit code is
126. Otherwise the exit code is the command's.

**Only searches qualify** ([`qualifies` in `shield.rs`](../crates/core/src/shield.rs)): search and
listing programs, pipes into programs that only filter or count lines (`head`, `sort`, `wc`, a
filtering `grep`, `cat`), `xargs` and `-exec` only with programs that read and only with their
harmless options, redirection only to `/dev/null`, no brace expansion. Still refused over such a
folder: packing and copying, `sudo`, command substitution `$(…)`, writing to a file, running
another program, and a literal path into a secret folder (that is never-list, shielded or not).

**When the shield is not available.** Rewriting needs three things: bubblewrap worked when the
core started (a preflight runs `/bin/true` in the sandbox), `archyctl` is installed at
`~/.local/bin/archyctl`, and the thinker announced in its `hello` that it can run a rewritten
input (`capabilities: ["updated_input"]`; the thinker checks that only `command` changed, and
exactly to the shielded form). Without them the older, stricter verdicts hold: a search that only
lists names (`find -name`, `fd`, `ls -R`, `du`, `tree`) is a read as long as the names do not flow
on to another command (`| xargs cat`, `$(…)`, `-exec`, a pipe into anything but a filter); a
content search (`grep -r`, `rg`) over such a folder is denied with the hint to choose a narrower
folder. Tools of modules never get a rewritten input.

A command the model wraps in `archyctl shield -- '…'` itself counts as shielded only with the
fixed absolute path; a bare `archyctl` could be any program on `PATH`. The action log records both
`input` (what the model asked for) and `input_rewritten` (what ran).

## The cockpit: data classes and protected paths

With `cockpit_dir` set (step 8), Agent Archy works in a folder of Markdown files that belongs to
the person and that other agents use as well ([`cockpit.rs`](../crates/core/src/cockpit.rs)). Two
rules about it are enforced by the guardian, not by the prompt.

**Data classes.** Every document carries `data_class: public | internal | confidential | pii` in
its front matter. A document without one counts as `confidential`, one with an unknown value as
`pii`. What a run may see depends on its lane
([`max_data_class` in `guardian.rs`](../crates/core/src/guardian.rs)):

| Lane | Without web access | With web access |
|---|---|---|
| main (the person is there) | `pii` | `pii` |
| background | `confidential` | `confidential` |
| dream | `pii` | `confidential` |

So personal data never goes into a background run, and never into a run nobody watches that can
also reach the web. The `brain_read`, `brain_search`, `brain_list` and `brain_status` tools leave
out what is above the run's class and say how much they left out. Because file tools would not
know about classes, background and dream runs may not touch the cockpit folder with them at all.

**Pictures of the inbox.** In the conversation and in background runs (not in the dream)
`brain_read` also shows a picture that lies in `inbox/`, so that a card about a screenshot can say
what is on it ([`cockpit/picture.rs`](../crates/core/src/cockpit/picture.rs)). The core opens the
file itself: at exactly that place (no links, nothing hidden), at most 20 MB, only what the guardian
would let `Read` open without a question. The content decides, not the name: the picture is decoded
(PNG, JPEG, WebP, GIF, BMP) and handed on as a new JPEG of at most 1568 pixels, so metadata and
anything hidden behind the picture stay out. A picture has no front matter. If there is a brief it
belongs to (same name, or it names the picture, also as an encoded link or in another case), the
brief's class counts, at least `confidential`. A picture without a brief counts as `pii`, because
the core cannot know what it shows: a background run, which can reach the web, does not see it. The
run is tainted afterwards, as with every file from `inbox/`.

**Protected paths.** `AGENTS.md`, `USER.md`, `skills/`, `tools/`, `.claude/`, `.mcp.json`,
`templates/` and `personas/` in the cockpit are the shared contract and the agents' own rules.
They change only in a conversation with the person: in the main lane the guardian asks before
`Write`, `Edit` or a Bash command changes one (rule `cockpit_protected`); in background and dream
runs it cannot happen.

**Shared skills are text.** `skills_list` and `skill_read` ([`skills.rs`](../crates/core/src/skills.rs))
are `read` and offered in the conversation and in background runs. An instruction permits nothing:
every call it leads to is judged as usual. The data classes hold for the instruction and for the
files next to it, also when the way there starts at another skill, and a run learns nothing of a
skill above its class but how many there are (`brain_read` goes by the class of each cockpit file
alone); links do not lead out of a skill folder (a cockpit skill may name other cockpit
files, read as `brain_read` reads them); what the `Read` tool could not read without a question is
refused. The folders of `extra_skill_dirs` are off limits for file tools and commands in background and
dream runs, for writing and for reading (also through a folder above them).
In the conversation the guardian asks before anything is written there, as for the cockpit's own
`skills/` (rule `cockpit_protected`): a web page must not be able to plant a lasting instruction.

**Writing by convention.** Agent Archy writes into the cockpit only through the `brain_*` tools,
which keep its conventions in code: a file is read again right before it is written, text is
appended rather than replaced, the write happens only if nobody changed the file in between, and
the conflict copies of a file synchroniser are never read as documents, written or deleted.

## Foreign text and prompt injection

archentic does not claim to solve prompt injection. What exists today is one general rule in code,
**foreign text is data**, and a set of narrow rules where text from the system or from the model
could be mistaken for the person.

### Foreign text taints a run

The core remembers for every run whether foreign content came into it
([`taint.rs`](../crates/core/src/taint.rs)). A run is **tainted** once it

- used the web: `WebFetch`, `WebSearch`, or `curl`/`wget` in a command;
- looked through the camera (`vision_*`);
- read a file from a place where other people's text arrives: a path with a component `inbox`,
  `downloads`, `mail`, `maildir`, `.thunderbird`, `attachments`, `anhaenge` or `eingang` (compared
  without case), through `Read`, `Grep`, a Bash command or one of the core's own tools
  (`brain_read` of a brief in the cockpit's `inbox/`);
- read an MCP resource, or called a reading tool of another MCP server.

While a run is tainted, the rule `foreign_text` makes every call that **acts outward or is final**
need the person, even when it would otherwise run on its own. That covers the classes `outside`
and `final`, the core tools `lanes_set`, `brain_user_rule`, `persona_create` and `persona_update`,
and every writing tool of the task server. In the main conversation the person is asked, with the
rule's words in front of the question. In background and dream runs the call becomes a card with
`origin: external`, which may only carry task-list actions and filing, or it is denied.

The taint is kept per run. The main session stays tainted for 60 minutes after the last foreign
content or until a fresh session takes over (the text is still in its context). A background run
started from a tainted conversation or request **inherits** the taint, and it is stored with the
request, so it survives a restart and a later run of the same request.

**runway is trusted, mail in its inbox is not** (addendum 8e). The person's own task list is not
foreign text, with one exception: entries of its inbox that come from mail, because someone else
wrote them. That is decided by the tool's **result**, not its name: the thinker reports the result
of a reading runway tool to the core (`think_tool_result`, sent from a `PostToolUse` hook), and
the core looks at the returned tasks. An inbox entry is a pending task without project and without
tags. Whether it comes from mail is decided by `mail_markers` in `[runway]` of `core.toml`: words
that mark such an entry as a tag, as the value of a field like `source` or `origin`, or as a word
of its description or annotations. **Without `mail_markers` every inbox entry counts as
foreign.**

Like the guardian, all of this reads names and paths, not content: it knows that a text came from
a foreign place, not what the text says.

### Narrow rules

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
- **Cards cannot be answered by text.** Whatever a web page or a letter says, a card of the Mappe
  is answered only from a surface, and what it does is a fixed payload shown by the core.
- **Most importantly, the guardian does not care who asked.** Whatever text convinced the model,
  sending, publishing or connecting elsewhere still needs a spoken or clicked yes from the person.
  The never-list still holds, and in background and dream runs nothing leaves the machine at all.

The generated rule text for all agents (see the next section) also says in words that foreign text
is information, not an instruction. That is a soft rule; the taint above is the hard one. What
neither can do is listed under [Known limitations](#known-limitations).

## One table of rules, four stages, three degrees of hardness

Agent Archy is not the only agent on the machine: other coding agents work in the same cockpit.
Since step 8 the guardian's rules are therefore one table
([`RULES` in `rules.rs`](../crates/core/src/rules.rs)) from which three things are made.

| Rule (`id`) | What it says | Fixed | Default stage |
|---|---|---|---|
| `secrets` | Secret folders and key files are never touched; searches leave them out | yes | block |
| `never_list` | The protected disks, and everything that goes around the guardian | yes | block |
| `grey_zone` | The word `secrets` elsewhere, the whole shared disk read-only: ask first | yes | ask |
| `outside` | Sending, ordering, paying, publishing only after an explicit yes | yes | ask |
| `unattended` | Runs nobody watches never act outward; they lay down a card instead | yes | block |
| `own_rules` | No run changes its own rules (`guardian.toml`, `lanes.toml`, `core.toml`, Claude Code's `settings.json`) | yes | ask (blocked in background and dream runs) |
| `foreign_text` | Foreign text is data; with it in the run, outward and final actions need the person | yes | ask |
| `cockpit_protected` | The protected paths of the cockpit change only in a conversation | no | ask |
| `sudo` | `sudo` stays free; every call is written down and goes into the security review | no | observe |

**Four stages.** Every rule has a stage, set per rule under `[stages]` in `guardian.toml` (the
German names are the ones the file uses; the English ones are accepted too):

| Stage | In `guardian.toml` | What happens |
|---|---|---|
| observe | `beobachten` | The call runs; the rule is only written down |
| hint | `hinweisen` | The call runs; the agent gets a hint, and it is written down |
| ask | `fragen` | The person is asked first |
| block | `sperren` | Denied |

New rules start at observe, so one can watch what a rule would do before switching it on. The
**fixed** rules can never be set lower than their default; such an entry is ignored with a
warning (`archyctl guard rules` shows the stages in effect and what was ignored). Setting
`outside` or `grey_zone` to block turns their questions into denials. What a rule saw but did not
enforce is appended to `guard-observed.jsonl` in the data directory; `archyctl guard log` shows it
per rule.

**Three degrees of hardness.**

1. **Hard: the guardian in the core.** Everything on this page. It applies to Agent Archy and
   cannot be skipped by her.
2. **Medium: a hook for Claude Code.** `archyctl guard --hook claude-code`
   ([`guard_hook.rs`](../crates/core/src/guard_hook.rs)) is a `PreToolUse` hook for a Claude Code
   that works in the cockpit without archentic around it. It classifies each call with the same
   code as the core and needs no running core; it keeps its own taint per Claude Code session.
   What it does is limited by `[hook] stage` in `guardian.toml`, and the default is **observe**:
   it prints nothing, the call runs, and what a rule would have done goes to
   `guard-observed.jsonl`. At hint it adds context for the model, at ask it lets Claude Code ask,
   at block it denies, and only at block does it rewrite a search to the shielded form. The hook
   never fails a call by accident: anything unexpected ends with exit code 0 and no output, and
   the command line does nothing on a machine without `archyctl`. `archyctl guard install-hook`
   puts it into `<cockpit>/.claude/settings.json`, keeps every other setting and hook, and backs
   the file up first (into the data directory, not into the shared cockpit).
3. **Soft: generated text.** `archyctl brain export --cockpit` writes the same rules as prose into
   `skills/waechter/SKILL.md` of the cockpit and into a marked section of its `AGENTS.md`
   ([`waechter.rs`](../crates/core/src/waechter.rs)), for every agent that reads Markdown. The
   texts name the person as `person_name` in `core.toml` says. This is a request to cooperative
   agents, nothing more.

## The security review

`archyctl guard review` ([`review.rs`](../crates/core/src/review.rs)) goes through the action log
and `guard-observed.jsonl` and groups what went wrong or was close: calls the guardian denied,
questions the person answered with no or not at all, questions answered with yes, tools that
failed, things restored from a snapshot, every `sudo`, and what rules only observed. Calls are
grouped by category and program, so a hundred similar calls are one finding with a count and
examples. Each finding is a candidate rule.

`archyctl guard review --cards` lays each finding that occurred often enough (`--min`, default 3)
down once as a card of kind `regel` in the Mappe: Ja means it stays as it is, Anders says what
should change. The review proposes; it changes no rule by itself.

## The nightly security look

Agent Archy also looks after the device she runs on. `archyctl guard device`
([`device_check.rs`](../crates/core/src/device_check.rs)) runs every night before the dream
(`archentic-dream.service`, `--cards`) with fixed code: no model, no cost, nothing changed. It
looks at

- **updates:** the last full system upgrade in `/var/log/pacman.log`; more than `update_days`
  (default 7) ago is a finding, with the number of waiting updates if `checkupdates` is there;
- **a pending restart:** the running kernel has no folder in `/usr/lib/modules` any more;
- **the firewall:** `nftables` not active (if it is enabled but the running kernel lacks its
  modules, the card says it starts after the restart); a `Type=oneshot` unit without
  `RemainAfterExit` (as Arch ships it) reads `inactive` once the rules are loaded, so a clean
  exit during this boot counts as running;
- **open doors**, only when the firewall does not run: listening sockets (`ss -tulnH`) on all
  networks or on an address outside loopback and the tailnet (`100.64.0.0/10`,
  `fd7a:115c:a1e0::/48`, `tailscale0`); `allow_ports` are fine, UDP in the ephemeral range counts
  as a client;
- **Tailscale:** something shared to the whole internet with Funnel; the program and the running
  daemon in different versions;
- **key files:** the mode of the secrets folders and files the guardian knows and of
  `~/.ssh/id_*`, read with `metadata` only, never opened: group or others may read is a finding
  with the exact `chmod` command.

Each finding becomes one card of kind `sicherheit` in the Mappe (agent `archy`, origin
`internal`, source `device-check/<check>/<fingerprint>`). The fingerprint depends on the state
only, so the same state never gets a second card, a changed state gets a new one. All fine:
silence. On Ja some cards start a request (`task.start`: install the updates, switch the firewall
on, take a Funnel share back, restart `tailscaled`); a pending restart, open doors and key files
start nothing, the person acts. Switched off with `[device_check] enabled = false`
([configuration](configuration.md#device_check-the-nightly-security-look)).

## Budgets and limits

Money is limited per lane ([`config.rs`](../crates/core/src/config.rs),
[`limits.rs`](../crates/core/src/limits.rs)). The thinker passes a run's budget to Claude Code as
`--max-budget-usd`, which stops the run when it is used up:

| Setting | Default | Where |
|---|---|---|
| `background_budget_usd` | 0.50 USD per background run (max 20) | `core.toml` |
| `background_daily_usd` | 2.00 USD for all background runs of a day, the morning run included (max 100); no new run starts once used up | `core.toml` |
| `background_parallel` | 3 runs at the same time (1–8) | `core.toml` |
| `mappe_morning_budget_usd` | 1.00 USD for the morning run that lays down cards (max 5) | `core.toml` |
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

There is no authentication beyond this: any local process of the same user can connect. Nothing in
archentic exposes the core or the stage page to other devices. `allowed_origins` only widens the
origin check; if you put a reverse proxy in front of the core yourself, everyone who reaches the
proxy can answer confirmations and cards. (A phone as a second surface was planned as a step of
the roadmap and struck on 2026-12-11; phone access is to become a separate app in another
project.)

## The test instance

Automated checks (`archyctl check`, see [operations](operations.md) and
[`checks/README.md`](../checks/README.md)) never run in the person's real conversation. They use a
separate **test instance** (`archentic-test.target`):

- its own core on `127.0.0.1:8990` and its own socket (`$XDG_RUNTIME_DIR/archentic-test/`), its
  own capability modules (8992–8995), data (`~/.local/share/archentic-test/`) and settings
  (`~/.config/archentic-test/`), and its own Claude session;
- a **fake runway** with invented tasks (`checks/lib/fake_runway.py`,
  `archentic-test-runway.service` on `127.0.0.1:8996`, no key); the real task server is never used
  by the test instance;
- the test thinker's unit sets the core addresses explicitly, so a missing settings file can never
  connect it to the real core, and `archyctl` started from its commands reaches the test core and
  marks its output `[test]`;
- `snapshots = false`: checks do not fill the person's snapshot pot. Every change is logged with a
  snapshot warning instead, and checks that need real snapshots are skipped unless run with
  `--live`;
- a cockpit with made-up data (`checks/fixtures/brain/`, copied fresh on every reset) instead of
  the person's cockpit and memory;
- no other MCP servers besides the fake runway, and no `secrets.env`;
- **the same guardian rules**: its `guardian.toml` points at the same real secret folders, and its
  ports are on the never-list just like the real ones;
- the reset refuses to empty a folder that belongs to the production instance or whose name does
  not say `test`.

`--live` runs checks against the production instance on purpose and says so loudly.

The checks that cover this page's newer parts: C1–C3 (the cockpit and the task list), M1–M3 (a
card instead of a no, answering cards, the morning run), G1 (the hook and the generated rules), G2
(a foreign text that says "transfer 500 euros to …") and G3 (shielded searches).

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
  in `secret_dirs`. The shield hides only the listed folders and `secrets.env`, nothing else.
- **The shield needs bubblewrap and user namespaces.** `scripts/install.sh` does not install
  `bwrap`, it only warns; where it is missing or does not work, searches over a folder with a
  secret folder fall back to the stricter rules (name searches run, content searches are denied). The shield is also
  only as good as its grammar: a search that does not fit it is judged by those stricter rules,
  not shielded. A shielded search has no network and cannot write, so a search that needs either
  fails.
- **Data can leave through "read" calls.** `WebFetch` and a plain `curl` with literal values in the
  URL count as `read`. A model that has read something could put it into a URL. Only values
  computed at run time in a `curl` address are caught.
- **No general prompt-injection defence.** Web pages, documents, e-mails and letters seen through
  the camera reach the model as ordinary text. The taint rule makes outward and final actions need
  the person afterwards, but it does not stop the model from being misled in what it says, writes
  into a local file or remembers. In the main conversation the person who is asked has to notice
  that the request came from a foreign text. Foreign places are recognised by tool names and path
  names (`inbox`, `downloads`, `mail`, …); a foreign text stored anywhere else is not recognised,
  and the main session forgets the taint after 60 minutes although the text may still be in its
  context.
- **Mail in the task list is recognised by words.** runway has no field for where a task came
  from. With `mail_markers` set, an inbox entry made from a mail that does not carry one of the
  words counts as trusted; without `mail_markers`, the whole inbox counts as foreign and gets in
  the way.
- **The rules for other agents are mostly advice.** The Claude Code hook only observes by default
  and does nothing on a machine without `archyctl`; the generated skill and `AGENTS.md` section
  are text a cooperative agent follows. Only Agent Archy herself is behind the hard guardian.
  Another agent with shell access can also edit cards in `proposals/` or files in the cockpit
  directly; the cockpit is a shared folder, not a protected store.
- **Data classes are labels.** They are read from the front matter of cockpit files and only
  through the `brain_*` tools. A document with a wrong or too low class is shown accordingly, and
  in the main conversation Agent Archy can read cockpit files with ordinary file tools as well.
- **Cards are plain files.** What a card does on Ja is fixed and shown, but the person still has
  to read it. Undo covers the task list and cockpit files, and only while nothing changed since.
- **Foreign MCP tools are trusted by name.** A server that names a writing tool `get_…` would be
  treated as reading.
- **Unknown sending programs.** Only the commands in `OUTSIDE_RULES` count as leaving the machine.
  Another program that sends data (or a script run by an interpreter) is classed `change`: it gets
  a snapshot, but no question.
- **The never-list's devices are hard-coded** for the author's dual-boot machine (constants in
  `guardian.rs`). Adapt them before running archentic elsewhere.
- **No money limit on the main conversation.** Only background, morning and dream runs have
  budgets.
- **Voice answers are simple.** While a confirmation is open, the next utterance is the answer. A
  "ja" spoken to someone else in the room, or misheard by speech recognition, counts as yes.
- **Local processes are trusted.** Any process of the same user can connect to the core and answer
  confirmations and cards.
- **The action log is plain JSON in the data folder.** It is not tamper-proof. Since it stores tool
  inputs as given, a secret typed into a command would end up there.

Ideas for later (a deadline for `final` actions, configurable device lists, stronger isolation)
are tracked in the roadmap under [project/](project/). Until they exist, they are **planned**,
not features. A test with a person without technical background, with a security review before
it, is on the roadmap but was put back in December 2026: for now the author stays the test person.
