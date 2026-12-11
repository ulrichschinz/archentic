# Overview

**archentic** is a voice-first interface layer for the whole computer. It runs as a set of
services on top of ordinary Linux (today: Arch Linux with the Hyprland compositor). You don't
operate programs, windows and settings anymore. You talk to **Agent Archy**, and she does it for
you.

> *"Mach die Schrift größer."* (Make the text bigger.) The text gets bigger in GTK apps, the
> terminal and her own strip at once, and in the browser the next time it starts. You don't open
> a settings dialog.

![The stage: a numbered choice and a recipe card](../assets/screens/stage-choice.webp)

*The stage in the middle of the screen: three choices, number 2 picked by voice, a recipe next
to it.*

## What archentic is

- **An agent that operates the machine for you.** Agent Archy can run commands, change
  settings, install packages, find files, look through the webcam when you ask, write letters,
  set reminders and work on longer tasks in the background. A language model does the thinking
  (today Claude, through Claude Code). Everything she does passes a **guardian** written in fixed
  Rust code and is written to a readable **action log**.
- **A layer, not an app.** Kernel, drivers, compositor, PipeWire and systemd stay as they are.
  archentic adds services next to them: a core, a thinker, speech recognition and speech
  output, a small strip at the bottom of the screen, a stage in the middle, and capability
  services that give Agent Archy her tools.
- **Readable files.** Requests, memory, notices, personas, rules and the action log are plain
  Markdown, TOML or JSONL files you can open, read and edit by hand. They can live in a shared
  folder of Markdown notes (the **cockpit**) that other agents work in too, by the same rules.
- **Open code.** AGPL-3.0-or-later. An agent that sees everything on your machine and acts in
  your name should be something you can read, not something you have to trust blindly.

## What archentic is not

| archentic is **not** … | instead it is … |
|---|---|
| a chat window with a clever program behind it | an agent that operates the whole machine |
| a voice remote control for today's apps | wishes instead of programs, results instead of settings |
| a simplified UI for old people | one machine with many depths, the same for everyone |
| a device that asks for your attention | quiet when idle, speaks up at the right moment |
| a replacement for other people | a bridge to the world and to the people in it |

It is also **not a finished product**. See [Current status](#current-status) below.

## Who it is for

archentic is built for two very different people, and both should get something out of the
*same* system:

- **An 80-year-old with no technical background.** She should be able to hear "just talk to it"
  and then get done what she set out to do: answer a letter, find the photos from Christmas, be
  reminded of her pills. She doesn't need to know a single program name, and she shouldn't be
  afraid of breaking something.
- **The power user** who has tuned their Linux desktop down to the last keybinding. For them
  archentic should do *more* than their desktop does today. Keyboard and mouse stay. They can
  watch every event (`archyctl watch`), read every decision in the action log, edit the
  rules and teach Agent Archy something new.

There is no senior mode and no expert mode. It is one machine with many depths, and anyone can
look under the hood.

## Core principles

These come from the project's vision (see [project/](project/)), shortened here.

1. **Voice first, never voice only.** Speaking is the fastest way from person to machine.
   Reading and looking are the fastest way back. Agent Archy says one sentence and shows the
   rest on screen. You pick with a word ("die zweite", *the second one*) or a click. There is
   always a quiet way too: typing, clicking, the command line.
2. **The agent operates the whole machine.** You say what you want to achieve, in your own
   words. Which tools it takes, or whether something has to be installed or set up first, is
   Agent Archy's business. Today she works with a free hand, including `sudo`, protected by
   snapshots and the guardian (see [security](security.md)).
3. **Quiet when idle.** No chat log, no window to manage. The strip fades out after an answer;
   the stage shows only what you are working on right now. Agent Archy speaks up by herself
   (a reminder, a finished background task), but with tact: never into your recording, never
   while a question is open, and not at night unless it is urgent.
4. **An honest foreign intelligence.** Agent Archy calls herself what she is: a *foreign
   intelligence*. She never pretends to be human and never fakes feelings. "What are you
   doing?", "Why?" and "What do you know about me?" always have an answer, and "Forget that"
   is obeyed.
5. **Reversible instead of asking.** If you keep getting asked "Are you sure?", sooner or later
   you click yes without reading. So changes on the machine are made undoable instead: a btrfs
   snapshot of `/` and `/home` is taken before the first change of a turn, and "mach das
   rückgängig" (*undo that*) brings things back. Only actions that **leave the machine**
   (sending, ordering, paying, sending data to an outside service) and a small grey zone of
   risky-looking commands ask first. What a run nobody watches would have to ask is not
   dropped: it becomes a card in the **Mappe** that you answer later with yes, no or
   "differently".
6. **Open code.** AGPL-3.0-or-later, so that anyone who runs a changed version for others, even
   as a network service, has to publish their changes too.

## Glossary

These terms are used throughout the docs. Where the German term shows up in the UI or in the
code's history, it is given in brackets.

| Term | Meaning |
|---|---|
| **core** | The central Rust service (`archentic-core`). It holds the conversation, requests, memory, notices and the stage, routes events between surfaces and the thinker, runs the guardian and writes the action log. Source: [`crates/core/`](../crates/core/). |
| **thinker** | The language model behind the core, one service per provider. Today there is one: `thinker-claude`, a Python service that drives Claude Code through the Claude Agent SDK. Every tool call it wants to make is decided by the core: Claude Code's own tools through a permission request, the core's and the capabilities' tools when the core runs them. Source: [`services/thinker-claude/`](../services/thinker-claude/). |
| **guardian** | Fixed code in the core that sorts every tool call into a risk class (`read`, `change`, `final`, `outside`, `grey`, `never`) and decides what happens: run it, snapshot first, ask the person, lay it down as a card, or deny. Its rules are one table in code, not a prompt; each rule has a **stage** (observe, hint, ask, block) that can be set in `guardian.toml`, and the fixed rules (secrets, the never-list, nothing outward without the person) cannot be set lower. Searches that would pass over a secrets folder are not refused but run in a sandbox in which those folders are empty (`archyctl shield`). The same table feeds a hook for Claude Code and a generated rule text for other agents. It guards against mistakes, not against an adversary. Source: [`crates/core/src/guardian.rs`](../crates/core/src/guardian.rs), [`risk.rs`](../crates/core/src/risk.rs), [`rules.rs`](../crates/core/src/rules.rs), [`shield.rs`](../crates/core/src/shield.rs). |
| **foreign text** | Text that somebody else wrote and that could contain instructions: web pages, mail, files in the cockpit's inbox, camera pictures, results of other MCP servers' reading tools. A run that has read foreign text is marked; from then on anything that acts outward is asked, or in a run nobody watches becomes a card. |
| **lane** | The context a thinker session runs in: `main` (the conversation with the person), `background` (a request Agent Archy works on by herself, one session per request) or `dream` (the nightly look back). Background and dream may use less than the main lane. What exactly is set in `lanes.toml`, within a hard limit fixed in code. |
| **stage** | The large area in the middle of the screen where content appears as **cards**: text, images, a gallery, a document or a numbered choice. It is a web page served by the core and shown by the shell. `archyctl stage` shows what is on it. |
| **strip** | The small bar at the bottom of the screen (`archentic-shell`, GTK4 layer-shell). It shows Agent Archy's figure in her current state, "Ich höre …" (*I'm listening …*), what was understood and the spoken answer, and yes/no buttons for confirmations. It never takes the keyboard focus and fades out after a few seconds. |
| **persona** | A colleague to work with: name, voice, speaking speed, tone, form of address and figure. Agent Archy is the default; five more are shipped (a patient one who explains things simply, a calm one, a matter-of-fact one, a cheeky one and an enthusiastic one). Switching a persona changes how she sounds, not the rules, the memory or the requests. Files: [`config/personas/`](../config/personas/); with a cockpit they live there as `personas/<id>.md`. |
| **memory** (Gedächtnis) | What Agent Archy remembers about her person: one fact per line in `memory/<topic>.md` (with a cockpit: `memory/archy/<topic>.md` there), plus `lessons.md` for lessons confirmed after the nightly dream. Plain Markdown. Secrets are never stored. `archyctl memory` shows it. |
| **request** (Anliegen) | Something that is not done in one turn: a reminder, a task worked on in the background, something the person still has to decide. One readable Markdown file per request with a small TOML header (state, next step, wake-up time, cost so far). `archyctl requests` lists them. With **runway** configured they are mirrored into the person's task list. |
| **notice** (Meldung) | Something Agent Archy says without being asked: a reminder, the result or a question from a background run, a limit that was hit. Notices are queued with a priority (`urgent`, `normal`, `low`) and delivered by the rules of tact (not into a recording, not during an open question; `normal` and `low` wait through the quiet hours, by default 22:00–07:00). `archyctl notices` shows them. |
| **dream** | A nightly run (03:00, by a systemd timer) in which Agent Archy tidies her memory and proposes lessons and new capabilities. Nothing is adopted until the person confirms it. |
| **module / capability** | A **module** is any archentic service with its own systemd user unit and a manifest in `~/.config/archentic/modules.d/`. Kinds: `core`, `surface`, `thinker`, `capability`, `sense`. A **capability** is a module that gives Agent Archy tools over MCP, each tool with a risk class. Today: `desktop`, `vision`, `files`, `documents`. The core picks new ones up at run time, without a restart. See [extending](extending.md). |
| **surface** | Anything through which the person meets Agent Archy: the shell (strip and stage), `audio` (microphone, talk key, playback), `archyctl` (command line) and the stage web page. |
| **senses** | Hearing and speaking: `stt` (speech to text, whisper.cpp) and `tts` (text to speech, Qwen3-TTS), both local and OpenAI-compatible over HTTP. |
| **talk key** | Hold the key, speak, let go; Agent Archy answers aloud. Pressing it again interrupts her. On the author's machine it is the Menu key, bound in Hyprland to `archyctl talk start` / `stop`. |
| **turn** | One exchange: the person says or types something, the thinker answers, maybe with tool calls in between. Snapshots are taken at most once per turn. |
| **action log** | `action-log.jsonl` in the data directory: every tool call and every guardian decision, one JSON object per line. |
| **snapshot** | A btrfs snapshot (made with snapper, configs `root` and `home`) of `/` and `/home`, taken by the core before the first change in a turn. Agent Archy can restore single files from it. Her snapshots are kept apart from the package manager's and pruned by their own retention rule. Without btrfs and snapper there is no such safety net. `snapshots = false` in `core.toml` switches them off (meant for the test instance); every change is then logged with a snapshot warning. |
| **test instance** | A second, separate copy of archentic (`archentic-test.target`) with its own core, ports, data and settings, and made-up test data. `archyctl check` runs the test scenarios there, so tests never touch the person's real conversation, memory or requests. Only speech recognition and speech output are shared, though the test instance's `desktop` capability still changes the real desktop (the checks set it back). |
| **check** | A scripted test scenario in [`checks/`](../checks/) (`<ID>.toml`), run with `archyctl check`. Every scenario a person tries by hand can also run automatically, as text or as a recorded audio file. |
| **brain** | The folder where Agent Archy's readable files live (memory, requests, dream reports, handover notes, optionally personas). It can be moved into a shared Markdown knowledge base that other agents use too, and it is exported as Markdown for them. |
| **cockpit** | The person's own folder of Markdown files (notes, journal, projects, an inbox, `AGENTS.md` with its conventions), shared with other agents and set with `cockpit_dir` in `core.toml`. Agent Archy reads and writes it only through the core's `brain_*` tools and by the cockpit's conventions; every file has a data class, and runs nobody watches see less. Her memory, the personas and the Mappe's cards live there. Optional: without it everything stays in the data directory. |
| **runway** | The person's task list, an MCP server of its own (optional, `[runway]` in `core.toml`). Requests and reminders are mirrored there, and what is ticked off there is closed here. |
| **Mappe** | The folder of **cards** waiting for an answer ("Mappe" is German for a signature folder). Agents lay down a card (`proposals/<id>.md`) for something the person has to decide; the person answers *Ja*, *Nein* or *Anders* (yes, no, differently) by voice, click or `archyctl mappe answer`. On yes the core carries out exactly what the card shows, and the answer can be taken back. A morning run lays out the day's cards. |

## Current status

archentic is **pre-alpha**. Please read this before you try it.

- **One machine.** It is developed and used on a single desktop: Arch Linux, Hyprland, PipeWire,
  systemd user services, btrfs with snapper, and an NVIDIA GPU with 8 GB for local speech
  recognition and speech output. Other setups are untested, and some paths and device rules
  (for example the guardian's list of disks that must never be touched) match the author's
  machine.
- **German only.** Agent Archy speaks and understands German today. The code, the docs and the
  command line are in English. Other languages are planned, English first.
- **Free hand.** Agent Archy currently acts with broad permissions, including `sudo`, on
  purpose, while only the author uses it. Snapshots, the guardian and the action log are the
  safety net. Read [security](security.md) before you run it on a machine you care about.
- **One thinker.** The only thinker today is Claude through Claude Code (`thinker-claude`), so
  you need a working Claude Code login. The thinker interface is open to other providers, but
  none is built yet.
- **What works** is listed in [features](features.md): talking with the talk key, acting on the
  desktop, the stage, reading letters through the webcam, writing documents, finding photos,
  reminders and background requests, memory, personas, the nightly dream, the shared cockpit
  with the task list, the Mappe, one set of rules for all agents, and the test instance.

### Planned

For now the author is the test person, and what goes wrong or is missing in daily use is fixed
first. A test with a person without any technical background follows after that (it was put back
in December 2026), and later taking over notifications, launcher, bar, lock screen and login,
reading mail, and other languages. Final
actions are meant to get a grace period instead of a question. Access from a phone was part of
this roadmap and was taken out in December 2026: it becomes an app of its own in a separate
project, and nothing for it is built here. The roadmap is in [project/](project/).

## Where to go next

- [features](features.md): what Agent Archy can do today, with example sentences
- [architecture](architecture.md): how the services fit together and what happens in a turn
- [security](security.md): the guardian, its rules and stages, snapshots, lanes and foreign text
- the [docs index](README.md) for the full list and a suggested reading order
