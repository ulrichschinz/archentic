# Operations: install, run, check, measure

This page is for the person who runs archentic: what it needs, how to install and remove it, which
systemd units it consists of, how to use `archyctl` day to day, how to run the automated checks,
how to measure speed, where the logs are, and what to do when something does not work.

> [!WARNING]
> **Pre-alpha.** archentic runs on one machine today. Agent Archy acts with a free hand on your
> computer, `sudo` included, with btrfs snapshots as the safety net. Read [security](security.md)
> before you install it anywhere you care about.

Agent Archy speaks German today. German phrases on this page come with an English translation.

## Contents

- [Requirements](#requirements)
- [Installation](#installation)
- [Uninstalling](#uninstalling)
- [The systemd units](#the-systemd-units)
- [Where things live](#where-things-live)
- [The test instance](#the-test-instance)
- [Everyday `archyctl`](#everyday-archyctl)
- [Running checks](#running-checks)
- [Measuring speed](#measuring-speed)
- [Logs](#logs)
- [Troubleshooting](#troubleshooting)

## Requirements

archentic is developed and tested on a single setup. Other setups may work, but nobody has tried.

| What | Why | Notes |
|---|---|---|
| **Arch Linux** | the target system | other distributions untested |
| **Hyprland** | the desktop the `desktop` capability controls; provides `graphical-session.target` for the strip | the talk key is a Hyprland key binding |
| **PipeWire** | `archentic-audio` records and plays through it | a microphone and a speaker or headset |
| **systemd user services** | every part is a user unit | enable lingering so they start at boot: `loginctl enable-linger $USER` |
| **btrfs + snapper** | snapshots before every change Agent Archy makes, and undo | snapper configs named `root` (for `/`) and `home` (for `/home`), see below |
| **Rust** (via `rustup`) | builds the core, `archyctl`, audio, shell and the capability modules | edition 2024; `install.sh` finds `cargo` in `~/.cargo/bin` |
| **uv** | runs the Python thinker (`/usr/bin/uv`, as installed by pacman) | Python 3.12 or newer |
| **Claude Code**, logged in | the thinker drives the `claude` CLI through the Claude Agent SDK | the thinker unit's `PATH` is `~/.local/bin`, `/usr/local/bin`, `/usr/bin`; log in once by running `claude` yourself |
| **GTK4, gtk4-layer-shell, WebKitGTK 6** | the strip and the stage surface (`archentic-shell`) | build and run time |
| **whisper.cpp** (`whisper-cpp` with the `ggml-vulkan` backend) | speech to text (`stt.service`) | model file `ggml-large-v3-turbo.bin` |
| **an NVIDIA GPU with CUDA** | text to speech (Qwen3-TTS through `faster-qwen3-tts`, `TTS_DEVICE=cuda` by default) | speech to text runs on the GPU through Vulkan; a CPU-only setup has not been tried |
| **ffmpeg** | camera pictures (`vision`), audio conversion in `tts` | |
| **bubblewrap** (`bwrap`, Arch package `bubblewrap`) | the guardian's search shield (`archyctl shield`): searches over a folder that contains a secrets folder run in a sandbox instead of being refused | unprivileged user namespaces must be allowed. The core tries it once at start; without it name searches still run and content searches over such folders are denied. `install.sh` warns if it is missing or does not work, but does not install it (on Arch it usually comes along with WebKitGTK) |
| **python3** | the fake task-list server of the test instance (standard library only) | only for `archyctl check` |
| optional: Chromium or Google Chrome | PDF export of letters (`documents`) | tried in this order: `chromium`, `google-chrome-stable`, `google-chrome`, `brave`, `brave-browser` |
| optional: CUPS (`lp`) | printing letters | Agent Archy can set up a printer when asked |
| optional: a webcam | "look at this letter" (`vision`) | `/dev/video0` by default |
| optional: a cockpit folder and a task-list server | the shared cockpit, the Mappe's home, requests mirrored as tasks | `cockpit_dir` and `[runway]` in `core.toml`, see [configuration](configuration.md); both off by default |

**GPU memory.** On the author's 8 GB card, `stt` (whisper `large-v3-turbo`) takes about 1.8 GB
and `tts` (Qwen3-TTS 0.6B) about 2.7 GB, next to the desktop and a browser.

### Snapper

The core creates snapshots with `snapper -c root create` and `snapper -c home create` **without
sudo**, so both configs must allow your user (`ALLOW_USERS="<you>"` in
`/etc/snapper/configs/root` and `.../home`). To bring a file back, the core reads it out of
`/.snapshots` or `/home/.snapshots`; where a snapshot directory is not readable for your user it
falls back to `sudo -n` (see [`crates/core/src/snapshot.rs`](../crates/core/src/snapshot.rs)).
Agent Archy's snapshots have no snapper cleanup algorithm, so they never push out pacman's
snapshots; the core prunes its own (all for 48 h, then one per day for 14 days, settable with
`snapshot_keep_all_hours` and `snapshot_keep_daily_days` in `core.toml`).

### sudo

Agent Archy runs commands through Claude Code's Bash tool, without a terminal. A `sudo` there
cannot ask for a password, so tasks that need root (installing a package, setting up a printer)
only work with passwordless `sudo`. Whether you want that is your decision; the guardian
classifies every `sudo` command (see [security](security.md)).

## Installation

```sh
git clone https://github.com/ulrichschinz/archentic.git
cd archentic
scripts/install.sh --start
```

[`scripts/install.sh`](../scripts/install.sh) is idempotent: run it again after every change
(`git pull`, a changed setting in `config/`). Options:

| Command | What it does |
|---|---|
| `scripts/install.sh` | build, install binaries, units and manifests, enable `archentic.target` |
| `scripts/install.sh --start` | the same, then restart `archentic.target` (and the strip, inside a graphical session) |
| `scripts/install.sh --no-build` | skip `cargo` and `uv`; only units, settings and manifests |

What it does, step by step:

1. `cargo build --release` for `archentic-core`, `archyctl`, `archentic-audio`,
   `archentic-shell` and the capability modules `archentic-desktop`, `archentic-vision`,
   `archentic-files`, `archentic-documents`; installs them to `~/.local/bin`.
2. `uv sync` in `services/thinker-claude`.
3. Renders the units from `systemd/` and `services/stt/stt.service` into
   `~/.config/systemd/user/` (the placeholder `@REPO@` becomes the path of your checkout; the
   thinker and `stt` run straight from it, so **keep the checkout where it is**).
4. Creates settings in `~/.config/archentic/` **only if they are missing**: `guardian.toml`
   (folders Agent Archy must never touch), `audio.toml`, `shell.toml`, `lanes.toml` (from
   `config/*.example.toml`), the personas in `personas/` and `persona.toml`
   (`active = "archy"`). Your own changes are never overwritten.
5. Copies the module manifests from `config/modules.d/` to `~/.config/archentic/modules.d/`
   (these are refreshed on every run; the running core picks them up by itself).
6. `systemctl --user daemon-reload`, enables `archentic.target`, the capability units and
   `archentic-shell.service`; enables and starts `archentic-dream.timer` (03:00) and
   `archentic-morning.timer` (06:30, the morning run of the Mappe).
7. Installs the [test instance](#the-test-instance): its units (never enabled), its settings
   folder `~/.config/archentic-test/` (via `scripts/make-test-config.sh`) and the test "brain"
   with made-up data in `~/.local/share/archentic-test/brain/`.

Settings are described in [configuration](configuration.md).

### As an Arch package (new, not yet used every day)

```sh
packaging/arch/build.sh                 # builds the last commit into ~/.cache/archentic-package
sudo pacman -U ~/.cache/archentic-package/archentic-*.pkg.tar.zst
```

The package holds the programs (`/usr/bin`), the user units (`/usr/lib/systemd/user`), the thinker
with a finished Python environment and Claude Code (`/usr/lib/archentic`), templates
(`/usr/share/archentic`) and these docs. It needs no checkout. Before every start of the core,
`/usr/lib/archentic/init-home` creates missing settings in `~/.config/archentic/` and refreshes the
module manifests; your own changes stay. The commands that switch the units on are printed after
the installation.

- **One or the other:** units and programs in your home folder win over the package's. Run
  `scripts/uninstall.sh` in the checkout first (it keeps settings and data; it also leaves
  `~/.config/systemd/user/stt.service`, which still points to the checkout).
- **Not in it:** the text-to-speech server, the speech models, the test instance (`archyctl check`
  needs a checkout).
- After a new minor version of Python the package has to be built again.

Its scripts are tested with `python3 -m unittest discover -s packaging/arch`.

### What `install.sh` does not do

- **Text to speech.** The repository has the server ([`services/tts/server.py`](../services/tts/server.py))
  but no unit for it. `archentic.target` wants a user unit named `tts.service` that serves the
  OpenAI-compatible speech API on `127.0.0.1:8880`. A minimal unit could look like this (adapt the
  path; run `uv sync` in `services/tts` once, the first start downloads the model):

  ```ini
  # ~/.config/systemd/user/tts.service
  [Unit]
  Description=TTS server (Qwen3-TTS, OpenAI-compatible, 127.0.0.1:8880)

  [Service]
  WorkingDirectory=/path/to/archentic/services/tts
  ExecStart=/usr/bin/uv run --no-sync python server.py
  Restart=on-failure
  RestartSec=10

  [Install]
  WantedBy=default.target
  ```

  The server reads its settings from environment variables (`TTS_MODEL`, `TTS_DEVICE`,
  `TTS_PORT`, `TTS_DEFAULT_VOICE`, …; see the top of `server.py`).
- **The speech-to-text model.** `stt.service` expects
  `~/.local/share/voxtype/models/ggml-large-v3-turbo.bin` (the whisper.cpp model of that name) and
  speaks German (`--language de`). For another path, use a drop-in
  (`systemctl --user edit stt`) rather than editing the installed unit, which `install.sh`
  rewrites.
- **The talk key.** Bind a key in Hyprland so that pressing it runs `archyctl talk start` and
  releasing it runs `archyctl talk stop`. In `hyprland.conf` syntax, for the Menu key:

  ```ini
  bind  = , Menu, exec, ~/.local/bin/archyctl talk start
  bindr = , Menu, exec, ~/.local/bin/archyctl talk stop
  ```

  `archyctl talk` only sends one event to the core and exits at once. Pressing the key while she
  speaks interrupts her (except while she waits for a yes or no).
- **Snapper configs, lingering, Claude Code login, bubblewrap.** See [requirements](#requirements).
- **The cockpit and the task list.** `core.toml` is not created; `cockpit_dir`, `[runway]` and
  `person_name` are yours to set ([configuration](configuration.md)). The key of the task-list
  server goes into `~/.config/archentic/secrets.env` (mode 600), never into `core.toml`. With a
  cockpit, three more things are done by hand, once:

  ```sh
  archyctl persona migrate                  # copy the TOML personas into <cockpit>/personas/
  archyctl brain export --cockpit           # write skills/waechter/SKILL.md and the guardian's section of AGENTS.md
  archyctl guard install-hook ~/cockpit     # the hook for Claude Code in <cockpit>/.claude/settings.json (--print only shows it)
  ```

  `install-hook` keeps every other setting and hook and backs the old file up to
  `guard-hook-backups/` in the data folder first. Run `brain export --cockpit` again after
  changing stages in `guardian.toml` or `person_name`.

## Uninstalling

```sh
scripts/uninstall.sh
```

[`scripts/uninstall.sh`](../scripts/uninstall.sh) stops and disables `archentic.target`, all
`archentic-*` units (also the dream timer, the morning timer and the test instance), removes
their unit files, the binaries in `~/.local/bin` and the manifests it installed.

It **keeps** on purpose:

- `stt.service` and `tts.service` (other programs may use them),
- your settings in `~/.config/archentic/` (including personas and `lanes.toml`),
- your data in `~/.local/share/archentic/` (conversation, memory, requests, dreams, notices, logs),
- everything in your cockpit, including the hook in its `.claude/settings.json` (it stays silent
  when `archyctl` is gone; remove the entry by hand) and the generated `skills/waechter/SKILL.md`,
- the test instance's folders `~/.config/archentic-test/`, `~/.local/share/archentic-test/` and
  `~/.cache/archentic-test/` (remove them by hand; nothing in them is yours).

## The systemd units

Everything is a **user** unit. `archentic.target` is enabled and pulls in the rest; the strip
belongs to the graphical session instead.

```mermaid
flowchart LR
    default["default.target"] --> T["archentic.target"]
    T --> core["archentic-core<br/><sub>:8890 · core.sock</sub>"]
    T --> thinker["archentic-thinker-claude"]
    T --> audio["archentic-audio"]
    T --> caps["archentic-desktop :8892<br/>archentic-vision :8893<br/>archentic-files :8894<br/>archentic-documents :8895"]
    T --> stt["stt.service<br/><sub>:8881</sub>"]
    T --> tts["tts.service<br/><sub>:8880</sub>"]
    gs["graphical-session.target"] --> shell["archentic-shell<br/><sub>strip + stage</sub>"]
    timers["timers.target"] --> dt["archentic-dream.timer<br/><sub>03:00</sub>"] --> ds["archentic-dream.service<br/><sub>archyctl guard device --cards<br/>archyctl dream</sub>"]
    timers --> mt["archentic-morning.timer<br/><sub>06:30</sub>"] --> ms["archentic-morning.service<br/><sub>archyctl mappe morning</sub>"]
```

| Unit | What it is | Listens on |
|---|---|---|
| `archentic.target` | everything Agent Archy needs; `WantedBy=default.target` | |
| `archentic-core.service` | conversation, guardian, action log, requests, memory, stage, the Mappe; reads and writes the cockpit, talks to the task-list server | `ws://127.0.0.1:8890/events`, `http://127.0.0.1:8890/mcp`, `http://127.0.0.1:8890/stage/`, `$XDG_RUNTIME_DIR/archentic/core.sock` |
| `archentic-thinker-claude.service` | Claude Code through the Claude Agent SDK; runs `uv run --frozen thinker-claude` in `services/thinker-claude` | connects to the core |
| `archentic-audio.service` | talk-key recording, speech to text, spoken answers through PipeWire | connects to the core |
| `archentic-desktop.service` | capability: windows, workspaces, themes, text size | `127.0.0.1:8892/mcp` |
| `archentic-vision.service` | capability: one picture from the webcam | `127.0.0.1:8893/mcp` |
| `archentic-files.service` | capability: find photos and documents (read-only) | `127.0.0.1:8894/mcp` |
| `archentic-documents.service` | capability: letters as Markdown, PDF, printing | `127.0.0.1:8895/mcp` |
| `stt.service` | whisper.cpp server, OpenAI-compatible | `127.0.0.1:8881` |
| `tts.service` | Qwen3-TTS server, OpenAI-compatible (not shipped, see above) | `127.0.0.1:8880` |
| `archentic-shell.service` | the strip at the bottom of the screen and the stage in the middle; `WantedBy=graphical-session.target` | connects to the core |
| `archentic-dream.timer` / `.service` | the nightly look back at 03:00 (`archyctl dream`), before it the security look (`archyctl guard device --cards`, whose failure does not stop the dream); a missed night is caught up after the next start | |
| `archentic-morning.timer` / `.service` | the morning run of the Mappe at 06:30 (`archyctl mappe morning`): a background run lays down cards; a missed morning is caught up after the next start. Another time: `systemctl --user edit archentic-morning.timer` (an empty `OnCalendar=`, then the new one) | |
| `archentic-test.target`, `archentic-test-*.service` | the [test instance](#the-test-instance), never enabled; includes `archentic-test-runway.service`, a fake task-list server with invented tasks | `127.0.0.1:8990`, `8992`–`8996` |

All long-running `archentic-*` units use `Restart=always` every 2 s and never give up (`stt.service` restarts on failure only); clients reconnect to the
core every 2 s. The units are in [`systemd/`](../systemd/).

```sh
systemctl --user status archentic.target            # the whole thing
systemctl --user restart archentic.target           # restart core, thinker, audio and the modules
systemctl --user restart archentic-thinker-claude   # just one part
systemctl --user stop archentic.target              # stop everything (the strip stays; stop it separately)
systemctl --user list-timers 'archentic-*'           # when the next dream and the next morning run start
```

## Where things live

| Place | What |
|---|---|
| `~/.local/bin/` | `archentic-core`, `archyctl`, `archentic-audio`, `archentic-shell`, `archentic-{desktop,vision,files,documents}` |
| `~/.config/systemd/user/` | the rendered units |
| `~/.config/archentic/` | settings: `core.toml`, `thinker-claude.toml`, `audio.toml`, `shell.toml`, `lanes.toml`, `guardian.toml`, `persona.toml`, `personas/`, `desktop.toml`, `vision.toml`, `files.toml`, `documents.toml`, `modules.d/`; all optional except what `install.sh` creates ([configuration](configuration.md)) |
| `~/.local/share/archentic/` | your data, all readable files: `conversation.jsonl`, `action-log.jsonl` (every tool call and decision), `timings.jsonl`, `limits.jsonl`, `notices.jsonl`, `memory/<topic>.md`, `lessons.md`, `requests/<id>.md`, `dreams/<date>.md`, `handover/`, `documents/`, `thinker-sessions.json`, `thinker-context.json`, `archentic-export/` (Markdown for other agents), `guard-observed.jsonl` (what the guardian's rules only observed, also from the Claude Code hook), `guard-hook-backups/` (the cockpit's `settings.json` before `install-hook`), `mappe-undo/<card>.json` (how things were before a card's Ja), `proposals/` (the Mappe's cards, when there is no cockpit) |
| your cockpit (`cockpit_dir`, optional) | Markdown shared with other agents: with it, memory is in `memory/archy/`, nightly reports in `memory/archy/dreaming/`, handover notes in the journal, personas in `personas/<id>.md`, the Mappe's cards in `proposals/`; generated: `skills/waechter/SKILL.md` and a marked section of `AGENTS.md` |
| `~/.config/archentic/secrets.env` | keys of other servers (mode 600); the guardian denies every access to it |
| `~/.cache/archentic/` | what can be rebuilt: stage thumbnails, camera pictures |
| `$XDG_RUNTIME_DIR/archentic/core.sock` | the core's Unix socket (`archyctl` uses it by default) |

The core, the modules and the thinker honour `ARCHENTIC_CONFIG_DIR`, `ARCHENTIC_DATA_DIR` and
(core) `ARCHENTIC_CACHE_DIR`; the test instance uses these to get folders of its own.

## The test instance

The test instance is a second Agent Archy next to the real one, so that checks and experiments
never touch your conversation, memory or settings.

| | Real instance | Test instance |
|---|---|---|
| Target | `archentic.target` (enabled) | `archentic-test.target` (never enabled, never at boot) |
| Core | `127.0.0.1:8890`, `$XDG_RUNTIME_DIR/archentic/core.sock` | `127.0.0.1:8990`, `$XDG_RUNTIME_DIR/archentic-test/core.sock` |
| Modules | 8892–8895 | 8992–8995 |
| Cockpit, task list | yours, if configured | an invented cockpit (the test brain) and a fake task-list server on `127.0.0.1:8996`; the real ones are never used |
| Morning run | 06:30 by timer | only when a check asks for it |
| Thinker | its Claude session | a Claude session of its own |
| Audio | PipeWire, talk key | no PipeWire: only recorded files (`listen_file`), no sound in the room |
| Strip, nightly dream | yes | no |
| Snapshots | yes | no (`snapshots = false`; checks look at the guardian's decision instead) |
| Data / settings / cache | `~/.local/share/archentic`, `~/.config/archentic`, `~/.cache/archentic` | `~/.local/share/archentic-test`, `~/.config/archentic-test`, `~/.cache/archentic-test` |

Shared with the real instance: only `stt` and `tts` (they keep no state), and the desktop
itself, since there is only one. Checks that change the desktop put it back afterwards.

`archyctl check` starts, resets and stops the test instance by itself. By hand:

```sh
systemctl --user start archentic-test.target
archyctl --test status
archyctl --test ask "Was weißt du über mich?"     # "What do you know about me?"
systemctl --user stop archentic-test.target
```

Every `archyctl` command takes `--test`. Its output then starts with a line `[test]` (on stderr
with `--json`, so the JSON stays parseable). Settings come from the templates in
[`config/test/`](../config/test/); `scripts/make-test-config.sh --reset` rebuilds the folder, and
refuses any folder whose name does not contain `test`.

## Everyday `archyctl`

`archyctl` is the command-line surface: it talks to the core over its Unix socket (or WebSocket),
like the strip and the audio service do. Every command accepts these options:

| Option | Meaning |
|---|---|
| `--socket <PATH>` | the core's Unix socket (default `$XDG_RUNTIME_DIR/archentic/core.sock`) |
| `--ws[=<URL>]` | use the WebSocket instead: `--ws` for `ws://127.0.0.1:8890/events`. `ARCHENTIC_CORE` (a `ws://` URL or a socket path) works too |
| `--test` | talk to the [test instance](#the-test-instance) |
| `--json` | most commands: machine-readable output |

`archyctl --help` and `archyctl <command> --help` show everything; the source is
[`crates/archyctl/`](../crates/archyctl/).

### Talking and watching

| Command | What it does | Example |
|---|---|---|
| `status` | the core: version, uptime, whether the thinker is connected, the connected clients and modules, the conversation, the active persona; with a cockpit a line `cockpit` (folder, reachable, last write), with a task list a line `runway` (host, connected, last call or the error) | `archyctl status` |
| `ask <TEXT>…` | ask Agent Archy something as typed text and print the answer as it arrives. If she needs a yes or no, it is asked in the terminal. `--timeout <SECS>` gives up and cancels; `--json` prints every event | `archyctl ask "Wie spät ist es in New York?"` ("What time is it in New York?") |
| `watch` | follow every event of the core: what was heard, every tool call, every guardian decision, every answer | `archyctl watch` |
| `confirm <yes\|no> [ID]` | answer an open confirmation ("May I send …?"). Without an id: the only open one. Unanswered confirmations count as *no* after 60 s | `archyctl confirm yes` |
| `talk <start\|stop>` | what the talk key sends: start or stop a recording (bound in Hyprland, see [installation](#what-installsh-does-not-do)) | `archyctl talk start` |

A typed `ask` is answered in text only; spoken turns are also answered aloud
(`speak_text_turns = true` in `core.toml` speaks typed turns too).

### What she shows, holds and remembers

| Command | What it does | Example |
|---|---|---|
| `stage` | what is on the stage (the cards in the middle of the screen); `stage choose <N>` picks choice N like a click and prints the answer; `stage clear` empties it like the close button; `stage answer ja\|nein [reason]\|anders <what>` answers the Mappe card on the stage like a click | `archyctl stage choose 2` |
| `requests [ID]` | the requests: reminders and things she works on in the background (files in `requests/`), and which background runs are working right now with their cost so far. With an id: the whole file. `--all` includes done and dropped ones | `archyctl requests r12` |
| `notices` | notices waiting to be told, and the last ones told (`-n` how many) | `archyctl notices -n 5` |
| `memory` | what she remembers about you (`memory/<topic>.md`) and the confirmed lessons (`lessons.md`); `--topic` for one topic | `archyctl memory --topic preferences` |
| `persona [NAME]` | list the personas and the active one; with a name, switch to it (voice and speed change at once). `persona migrate` copies the TOML personas into the cockpit as Markdown, once (`--to <DIR>` for another folder; the TOML files stay) | `archyctl persona greta` |
| `limits` | the limits she ran into (budgets, waiting background runs, tools a background run may not use, confirmations that timed out): hits, last value, most wanted. `--since 7d` | `archyctl limits --since 24h` |

The [stage](../assets/screens/stage-choice.webp) is also a web page served by the core, on this
computer only: `http://127.0.0.1:8890/stage/`.

![The stage: a numbered choice and a recipe card](../assets/screens/stage-choice.webp)

### The Mappe

Cards that agents lay down and you answer with Ja, Nein or Anders (see
[features](features.md#the-mappe)). Without a subcommand `archyctl mappe` lists the open cards.

| Command | What it does | Example |
|---|---|---|
| `mappe list` | the open cards in the order of the stack; `--all` every card, `--expired` the expired ones | `archyctl mappe list --all` |
| `mappe show <ID>` | one card with its payload and its answers | `archyctl mappe show <id>` |
| `mappe answer <ID> ja\|nein [reason]\|anders <what>` | answer a card: on `ja` the core carries out exactly its payload; reasons for `nein` such as „unwichtig“, „falsch verstanden“, „mache ich selbst“, „nicht jetzt“; `anders` says what should be different | `archyctl mappe answer <id> nein nicht jetzt` |
| `mappe undo <ID>` | take an answer back: the card is open again, and what its Ja did is turned back where that is safe (task fields, cockpit files nobody changed since). `--before '<JSON>'` says how a task was, for a card older than the core's picture of it | `archyctl mappe undo <id>` |
| `mappe stats` | per kind and agent: laid down, Ja, Nein, Anders, expired, open | `archyctl mappe stats` |
| `mappe open` / `mappe close` | put the stack on the stage / take it off | `archyctl mappe open` |
| `mappe morning` | start the morning run now, as the timer does (a background run; **costs money**, at most `mappe_morning_budget_usd`) | `archyctl mappe morning` |

Agent Archy herself can lay down and show cards but never answer or undo them; the guardian
denies `mappe answer` and `mappe undo` in her own shell.

### The guardian's rules

| Command | What it does | Example |
|---|---|---|
| `guard` / `guard rules` | every rule with its stage in the core and in the Claude Code hook (from `guardian.toml`), and which entries there were ignored | `archyctl guard rules` |
| `guard log` | what the rules only observed (`guard-observed.jsonl`): per rule how often, then the last ones | `archyctl guard log` |
| `guard install-hook [COCKPIT]` | put the Claude Code hook into `<COCKPIT>/.claude/settings.json`: keeps every other setting and hook, replaces an older entry of this hook, backs the file up first. `--print` only prints the snippet | `archyctl guard install-hook --print` |
| `guard review` | the security review: what went wrong or was close in the action log (denied, asked, said no, failed, restored, `sudo`) and what the rules observed, as candidate rules. `--since 7d`; `--cards` lays each finding seen at least `--min` times (default 3) into the Mappe as a card of kind `regel`, once per finding | `archyctl guard review --cards` |
| `guard device` | the nightly security look: updates, a pending restart, the firewall, open ports, Tailscale (Funnel, versions), modes of key files; fixed code, changes nothing, exit 0. `--json`; `--cards` lays each finding into the Mappe as a card of kind `sicherheit`, once per state (the dream timer does this every night) | `archyctl guard device` |
| `guard --hook claude-code` | the hook itself: reads Claude Code's `PreToolUse` JSON from stdin, classifies the call with the guardian's tables (no running core needed), always exits 0. Not meant to be run by hand | |
| `shield -- '<command>'` | run a search in the guardian's sandbox: secrets folders and `secrets.env` empty, file system read-only, no disks, no network, a cleared environment. The guardian rewrites Agent Archy's searches to this; you can use it yourself. Exit code of the command, 126 if the sandbox could not be set up (then nothing ran). Everything after `shield` is run, so there is no `--help` | `archyctl shield -- 'rg -l invoice ~'` |

### Sessions, the brain, dreaming

| Command | What it does | Example |
|---|---|---|
| `session` | the main Claude session: its size, whether it is due for a fresh start (from `session_fresh_tokens`, default 150 000 tokens), the last handover note. `session fresh` starts fresh now (the old session writes its handover note first); `session keep <days>` keeps the conversation for up to 7 days (0 ends that) | `archyctl session keep 2` |
| `brain` | the shared brain: where memory, requests, dreams, handover notes and personas live, and the last Markdown export for other agents. `brain export` writes the export now; `brain export --cockpit [DIR]` writes the guardian's rules into the cockpit instead (`skills/waechter/SKILL.md` and the marked section of `AGENTS.md`); `brain move <TARGET>` copies the files into a new folder (deletes nothing) and prints the next steps | `archyctl brain export` |
| `dream` | the nightly look back: tidy memory, propose lessons and capabilities (report in `dreams/<date>.md`, with a cockpit in `memory/archy/dreaming/`). Runs only if something happened since the last dream, unless `--now`; `--since 24h` sets where to look back from. The timer runs it at 03:00 | `archyctl dream --now` |

### Modules and timings

| Command | What it does | Example |
|---|---|---|
| `modules` | every module from the manifests in `modules.d/`: kind, health check, whether it is connected to the core, and its tools with their risk class. `--costly` also runs checks that ask the thinker (costs a turn) | `archyctl modules` |
| `timings` | voice timings of the last spoken turns (from `timings.jsonl`), with median and maximum; `-n 0` for all | `archyctl timings -n 20` |
| `tempo` | what comes before the first word; see [measuring speed](#measuring-speed) | `archyctl tempo` |
| `check` | run the test requests; see [running checks](#running-checks) | `archyctl check E1` |

## Running checks

Every test request a person would try by hand also exists as a file `checks/<ID>.toml`, run by
`archyctl check`. A check sends the questions to the core as if typed (or, with `--audio`, as
recordings), waits for the answer and checks it against regular expressions, time limits, the
guardian's decisions and the state of the system afterwards.

```sh
archyctl check E1                # one check
archyctl check E1 U1             # several
archyctl check --all             # every check file
archyctl check E1 --runs 5       # repeat; prints min · median · max per question
archyctl check E1 --audio        # speak the questions (checks/audio/<ID>-<n>.wav), check voice timings too
archyctl check E1 --audio --play # ... and play the answers aloud
archyctl check E3 --manual       # also the questions a person is meant to try by hand
archyctl check R1 --live         # against the real instance (on purpose only)
```

By default a check run targets the **test instance**: it resets it (data emptied except the
results archive, settings from the template, the test brain copied in), starts it, waits until
core, thinker, audio and the modules are connected (at most 180 s; a missing module is only
warned about), runs the checks and stops it again if this run started it. `--keep` leaves it running, `--keep-state` skips the reset.

The checks by group: `E1`–`E8`, `E10` (everyday requests), `U1`–`U3` (system and desktop), `T1`
(first sentence), `R1`–`R3` (undo, restarts, fresh session), `B1`, `L1` (background runs,
limits), `P1`, `D1`, `X1` (personas, dreaming, export), `C1`–`C3` (cockpit and task list),
`M1`–`M3` (the Mappe), `G1`–`G3` (rules for all agents, foreign text, the search shield); `tempo`
is a bench, not a check.

`--live` runs against your real instance (your conversation, memory and settings), says so
loudly and touches no unit. Use it only for checks that need it, such as `R1` (bring a file back
from a real snapshot), which is skipped against the test instance.

Each question prints one line:

```
  PASS  E1#1  first 1.12 s  total 4.80 s  0.0130 $  Wie spät ist es in New York?  → In New York ist es …
```

and the run ends with `N passed, M failed · cost … $`. Exit code 0 if every question passed, 1 if
any failed, 2 if the files could not be read or the core was not reachable. Results are appended
to `checks.jsonl` in the target instance's data folder. Checks ask the real model and **cost
money** (the cost is printed).

**The format**, briefly: one TOML file per check with an `id`, a `title` and one or more
`[[ask]]` tables. Each ask has the `text` the person says and expectations such as `expect_any`,
`expect_all`, `expect_none` (case-insensitive regexes over the answer), `max_first_text_ms`,
`max_total_ms`, `expect_tool`, `expect_snapshot`, `confirm = "yes"`, and shell commands `setup`,
`verify` and `restore` that look at and put back the state of the system. Unknown keys are an
error, so typos never silently disable a check. Example: [`checks/E1.toml`](../checks/E1.toml).

The full format, the environment of the shell commands, spoken checks and how recordings are
made: [`checks/README.md`](../checks/README.md).

## Measuring speed

The goal is the first word of an answer within about 2 s of releasing the talk key.
`archyctl tempo` shows what comes before that word.

```sh
archyctl tempo                        # the last 20 turns of the real instance
archyctl tempo -n 0 --json            # all, as JSON
archyctl tempo --context              # what the main session's context is made of
archyctl tempo --bench --label before # fixed questions against the test instance
archyctl --test tempo                 # the test instance's turns
```

- **Without options**, per turn from `timings.jsonl`: first word, first sound, speech-to-text
  time, how many model calls and which tools came before the first text, and the context size;
  then the median per number of model calls and the share of turns answered at once.
- **`--context`**: Agent Archy's system prompt per section, the core's tools per group and per
  lane, other MCP servers, skills, and the measured size of the running session (from
  `thinker-context.json`). Its output is in German today.
- **`--bench`**: asks the fixed everyday questions of [`checks/tempo.toml`](../checks/tempo.toml)
  (time, memory, theme and back, weather, …) against the test instance (reset and started like
  `check`; `--keep`, `--keep-state`, `--live` work the same), appends the run to
  `tempo-bench.jsonl` in the instance's data folder and compares it with the run before.
  `--label` names a run. Keep the question list stable; add new questions at the end.

`archyctl timings` shows the voice timings in more detail: release of the key → text understood
→ first text → first sound, with stt and tts times. The thinker also logs one line per turn
(`turn done … first_text_ms=… total_ms=… cost_usd=…`, see [Logs](#logs)).

## Logs

Every service writes to the systemd journal; there are no log files of their own.

```sh
journalctl --user -u archentic-core -u archentic-thinker-claude -u archentic-audio -u archentic-shell -f
journalctl --user -u archentic-desktop -u archentic-vision -u archentic-files -u archentic-documents
journalctl --user -u stt -u tts
journalctl --user -u archentic-dream -u archentic-morning --since today
journalctl --user -u 'archentic-test-*'               # the test instance
journalctl --user -u archentic-thinker-claude | grep 'turn done'
```

The Rust services log at `RUST_LOG=info` (set in the units). For more from the thinker, including
Claude Code's own stderr, set `THINKER_LOG=debug` (for example in a drop-in with
`systemctl --user edit archentic-thinker-claude`).

Beyond the journal, the readable record of what Agent Archy *did* is the action log
`~/.local/share/archentic/action-log.jsonl`; `archyctl watch` shows the same live. A search the
guardian sent through the shield has both the original command (`input`) and the rewritten one
(`input_rewritten`) there. What a rule saw but did not enforce is in `guard-observed.jsonl`
(`archyctl guard log`).

## Troubleshooting

**First look:** `archyctl status` (is the core up, is the thinker connected, which clients and
modules are there?) and `archyctl modules` (is each module reachable?).

| Symptom | Likely cause and what to do |
|---|---|
| `archyctl` cannot reach the core | `systemctl --user status archentic-core`; the socket is `$XDG_RUNTIME_DIR/archentic/core.sock`. Nothing starts at boot: enable lingering (`loginctl enable-linger $USER`) and check that `archentic.target` is enabled |
| Every question gets the error „Gerade ist kein Denker verbunden, ich kann nicht antworten." ("No thinker is connected right now, I can't answer.") | the thinker is not connected. `journalctl --user -u archentic-thinker-claude`: is `claude` in `~/.local/bin` and logged in? Did `uv sync` run in `services/thinker-claude`? Is the checkout still at the path the unit was rendered with (rerun `install.sh` after moving it)? |
| The thinker log says `could not resume claude session …` | its saved session was not found; it opened a new one. Nothing to do; the conversation history before it is still in `conversation.jsonl` |
| Holding the talk key does nothing | `archyctl status` must list `audio`; `journalctl --user -u archentic-audio`; is the key bound in Hyprland to `archyctl talk start` / `stop` (release)? A core without `audio` logs "talk start, but no audio service is connected" |
| Dictation with voxtype records, but no text is pasted after Hyprland was restarted | the running voxtype daemon still has the old `HYPRLAND_INSTANCE_SIGNATURE` in its environment and talks to a Hyprland that is gone. `systemctl --user restart voxtype` fixes it (voxtype is a separate program, not part of archentic) |
| She says „Nichts verstanden" ("Didn't catch anything") | the recording was silent or shorter than `min_record_ms` (300 ms). Check the microphone level; tune `silence_dbfs` and `min_snr_db` in `audio.toml`; pick the device with `input = "<node.name>"` (`wpctl status`) |
| She says „Ich höre kein Mikrofon." ("I can't hear a microphone.") | PipeWire has no default input, or the configured `input` node does not exist |
| A long recording is thrown away | it was longer than `max_record_s` (60 s by default) |
| The first spoken question after a start is slow | whisper.cpp compiles its GPU shaders on the first request (~7 s); `stt.service` sends a warm-up request at start, so wait for it. The TTS server needs about half a minute after boot to load its model |
| No spoken answer, text is fine | `systemctl --user status tts`; `curl http://127.0.0.1:8880/health`. The voice must exist (`GET /v1/audio/voices`) |
| No strip on screen | `archentic-shell` needs the graphical session: `systemctl --user status archentic-shell`. The conversation works without it |
| A capability's tools are missing | `archyctl modules`: is the unit running and the manifest in `~/.config/archentic/modules.d/`? The core picks up new manifests while running; a missing module never stops the others |
| Action-log entries say `WARNING: snapshot failed (…), allowed anyway` | snapper could not create a snapshot (it gets 5 s): check that the configs `root` and `home` exist and allow your user (`snapper -c home create` as your user must work) |
| A confirmation went unanswered | after 60 s it counts as *no* and is recorded as a limit (`archyctl limits`) |
| Background requests do not start | the daily budget is used up (`background_daily_usd`, default 2 USD) or all places are busy (`background_parallel`, default 3); `archyctl limits` and `archyctl requests` show it |
| A check run fails with exit code 2 | the check files could not be read or the test core was not reachable within 180 s: `journalctl --user -u 'archentic-test-*'` |
| The test reset refuses a folder | it refuses the real instance's folders and any folder whose name does not say `test`. Point `ARCHENTIC_TEST_*` variables at test folders only |
| A search over the home folder is denied instead of running shielded | bubblewrap is missing or may not create user namespaces (`bwrap --ro-bind / / --unshare-all /bin/true` must work), or `archyctl` is not at `~/.local/bin/archyctl`. The core tests this once at start: restart it after fixing. Packing or copying such a folder, `sudo` and writing stay denied by design |
| A search prints „Abgeschirmt gesucht …" on stderr | it ran in the shield and a secrets folder lay in the searched area; hits there are missing on purpose |
| `archyctl shield` exits with 126 | the sandbox could not be set up (or `guardian.toml` is missing); nothing ran |
| `archyctl status` shows `cockpit … NOT reachable` or a `runway` error | the folder in `cockpit_dir` is missing (not mounted, not synced yet), or the task-list server did not answer: check `[runway] url` and that the variable named in `key_env` is in `secrets.env`. Requests and reminders keep working from the local files |
| No cards in the morning | `systemctl --user list-timers archentic-morning.timer`, `journalctl --user -u archentic-morning`; the run needs core and thinker, has its own budget (`mappe_morning_budget_usd`) within the background money of the day (`background_daily_usd`; a notice and `archyctl limits` say when that was used up), and lays no card for something you answered in the last 3 days |
| A spoken „ja" did not answer the card | only an unmistakable Ja, Nein or Anders counts while the Mappe is open (it closes by itself after 15 minutes); everything else goes to Agent Archy as an ordinary sentence. Click, or use `archyctl mappe answer` |
| `mappe undo` says it changed nothing | the task or file was changed since the card's Ja, or the action cannot be taken back (a started request, a tool call, a created or completed task) |
| A setting in `guardian.toml` `[stages]` has no effect | a fixed rule cannot be set lower than its default; `archyctl guard rules` lists what was ignored |
| A setting in `lanes.toml` has no effect | invalid entries are skipped with a warning in `journalctl --user -u archentic-core` |

Still stuck? Run the thinker without systemd to see everything it does:

```sh
systemctl --user stop archentic-thinker-claude
cd services/thinker-claude && THINKER_LOG=debug uv run thinker-claude
```

More detail per part: [`services/thinker-claude/README.md`](../services/thinker-claude/README.md),
[`checks/README.md`](../checks/README.md), the module contract in [extending](extending.md).

## Planned

Today archentic installs from a source checkout on one Arch Linux machine with Hyprland, and
Agent Archy speaks German. Packaging and other languages (English first) are on the roadmap in
[project/](project/). Access from a phone was struck from it: that is meant to become a separate
app in another project, and nothing here serves the stage beyond `127.0.0.1`.
