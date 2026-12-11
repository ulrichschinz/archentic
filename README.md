<div align="center">

<img src="assets/archy/archy-01-profile.webp" alt="Agent Archy" width="280">

# archentic

### Stop learning your computer's language. Let it learn yours.

**archentic** is a new interface for the whole computer: not an app on your desktop, but a layer of
services on top of ordinary Linux that gradually takes over what you operate by hand today.
You don't deal with programs, windows and settings anymore. You deal with **Agent Archy**.

[![License: AGPL-3.0-or-later](https://img.shields.io/badge/license-AGPL--3.0--or--later-8a1c2b?style=flat-square)](LICENSE)
![Status: pre-alpha](https://img.shields.io/badge/status-pre--alpha-0e5e6f?style=flat-square)
![Rust](https://img.shields.io/badge/core-Rust-b7410e?style=flat-square)
![Linux](https://img.shields.io/badge/runs%20on-Arch%20Linux%20%C2%B7%20Hyprland-1793d1?style=flat-square)
![Voice first](https://img.shields.io/badge/voice-first%2C%20never%20voice%20only-c9a227?style=flat-square)

</div>

---

**You say what you want. She does it, and shows you what there is to see.**

| You | Agent Archy |
|---|---|
| *"Make the text bigger."* | It's bigger: in the apps, the terminal and her own strip at once, in the browser from its next start. No settings dialog. |
| *"There's no sound."* | She looks, finds the muted output, turns it back on and tells you what she did. |
| You hold a letter up to the camera: *"What do they want from me?"* | *"It's from your health insurance. They want to know by the 20th whether your pension has changed."* |
| *"Tell them nothing has changed."* | The reply appears in the middle of the screen. *"Drop the formal ending"*, and the letter changes while you watch. |
| *"Remind me at three to take my pills."* | At three she speaks up, but not while you are in the middle of a sentence. |

<sub>Agent Archy speaks German today, so these are translations; other languages are planned,
English first. All of it is built and covered by automated scenario checks.</sub>

## The idea

For forty years, people had to learn the machine: programs, windows, menus, files, passwords.
Machines now understand spoken language and can act on their own, yet that ability still hides in
chat windows and terminals. archentic turns it around: you say what you want, in your own words,
and which tools, settings or freshly written code it takes is Agent Archy's business.

The bar is set by someone with no technical background at all: if you can tell them *"just talk
to it"* and they get done what they set out to do, the picture is right. The same system must give
a power user, who has tuned their desktop to the last keybinding, **more** than their desktop does
today: every command visible, every rule readable, keyboard and mouse still there.

| archentic is **not** … | archentic **is** … |
|---|---|
| a chat window with a clever program behind it | an agent that operates the whole machine for you |
| a voice remote for today's apps | wishes instead of programs, results instead of settings |
| a simplified UI for old people | one machine, many depths: the same for a beginner and an expert |
| a device that begs for attention | quiet when idle, speaks up at the right moment |

The principles behind it are in the [overview](docs/overview.md#core-principles).

## Meet Agent Archy

**Agent Archy** is the one you talk to. She calls herself what she is: **a foreign intelligence**.
Not a person, not a mascot pretending to have feelings, but an intelligence, a foreign one, and
honest about it. Think of an outlaw from the future, a tinkerer with extreme high technology who
builds something powerful out of whatever is at hand. Good-humoured, direct, on your side and
nobody else's: no ads, no upselling, no interest in your attention.

<div align="center">
<table>
<tr>
<td align="center"><img src="assets/archy/archy-02-hello.webp" width="120" alt="Hello"><br><sub><b>hello</b></sub></td>
<td align="center"><img src="assets/archy/archy-03-listening.webp" width="120" alt="Listening"><br><sub><b>listening</b></sub></td>
<td align="center"><img src="assets/archy/archy-04-thinking.webp" width="120" alt="Thinking"><br><sub><b>thinking</b></sub></td>
<td align="center"><img src="assets/archy/archy-05-done.webp" width="120" alt="Done"><br><sub><b>done</b></sub></td>
<td align="center"><img src="assets/archy/archy-06-cannot.webp" width="120" alt="Can't do that"><br><sub><b>can't do that</b></sub></td>
<td align="center"><img src="assets/archy/archy-07-guardian.webp" width="120" alt="Guardian"><br><sub><b>guarding</b></sub></td>
</tr>
</table>
<sub>Her states are the interface's states: the strip at the bottom of the screen shows them instead of spinners and dialogs.</sub>
</div>

## What she can do today

Everything here runs as a set of systemd user services and is described in detail, with example
sentences, in [features](docs/features.md).

- **Talk.** Hold the talk key, speak, let go. The first word of the answer comes after about
  **1.1 s** (median, measured on a fixed bench of everyday questions). If she has to look
  something up, she first says one sentence with real content, so you are never left in silence.
  Press the key again to interrupt her.
- **Act with a free hand.** Text size, themes, windows, sound, packages, a deleted file brought back
  from a snapshot. Questions about the system get a look, not a guess.
- **Show the thing in the middle.** Choices, photos, letters and camera pictures appear large on a
  stage in the middle of the screen. Pick with a word (*"the second one"*) or a click. The same
  stage page opens in a browser on the machine.
- **See, write, find.** She reads a letter through the webcam, writes the reply as a document that
  changes while you watch, prints it or saves it as PDF, and finds photos by date.
- **Hand things over.** *"Take care of that"* becomes a request she works on in the background, in a
  session of its own, within a budget, and comes back with the result. *"What's still open?"*
  always has an answer.
- **Speak up with tact.** Reminders on time, but never into a recording or an open question; quiet
  hours at night.
- **Remember, readably.** Memory is plain Markdown, one file per topic. *"What do you know about
  me?"* shows it, *"Forget that"* deletes it.
- **Colleagues to choose from.** Six personas, each with a name, a voice and a character of their
  own; memory and requests stay the same.
- **Learn while asleep.** A nightly look-back tidies her memory and proposes lessons. Nothing is
  adopted until you confirm it.
- **Work in your notes, by their rules.** Point her at your folder of Markdown notes (the
  *cockpit*) and your task list, and she reads and writes there like the other agents you use:
  journal, inbox, memory, tasks. Every file has a data class; runs nobody watches see less.
- **Lay decisions in front of you.** What needs your word becomes a card in the *Mappe*. In the
  morning the cards are there; you answer *Ja*, *Nein* or *Anders* (yes, no, differently) by
  voice or click, she carries out exactly what the card shows, and *"zurück"* takes the last
  answer back.
- **Grow at run time.** Capabilities are separate MCP services; the core picks up new ones without a
  restart.

<div align="center">
<img src="assets/screens/stage-choice.webp" width="720" alt="The stage: a numbered choice and a recipe card">
<br><sub>The stage in the middle of the screen: three choices, number 2 picked by voice, a recipe next to it.</sub>
</div>

## How it works

archentic replaces only what the person sees; kernel, drivers, compositor and init stay as they
are. A small **core** in Rust routes events between the **surfaces** (the strip and stage on the
desktop, audio, the command line, a browser) and the **thinker**, which today is Claude Code driven
through the Claude Agent SDK. Hearing and speaking run locally on the GPU. Everything Agent Archy
can do is a tool on an MCP server, and every tool call passes the **guardian** in the core first.
Every module is its own service with its own systemd unit, and can be replaced or left out.

```mermaid
flowchart LR
    you((You)) -- "voice · click · keys" --> surfaces["surfaces<br/><sub>audio · strip + stage · browser · archyctl</sub>"]
    surfaces <-- events --> core["core<br/><sub>conversation · guardian · requests<br/>memory · action log</sub>"]
    core <-- events --> thinker["thinker-claude<br/><sub>Claude Code</sub>"]
    core -- MCP --> caps["capabilities<br/><sub>desktop · vision · files · documents</sub>"]
    surfaces -- HTTP --> senses["stt · tts<br/><sub>whisper.cpp · Qwen3-TTS, local</sub>"]
```

More in [architecture](docs/architecture.md).

## Safety

Agent Archy acts with a free hand today, on purpose, while only the author uses it. The safety net
is code, not a prompt:

- **One checkpoint.** Every tool call goes through the guardian, which sorts it into a risk class:
  reading runs; changing runs after a btrfs snapshot of `/` and `/home`; anything that leaves the
  machine or touches the grey zone asks first, by voice, click or command line.
- **A never-list** of things that are always refused, such as other operating systems' partitions
  and secret folders. A search that would pass over a secrets folder is not refused: it runs in a
  sandbox in which those folders are empty, and she is told that hits are missing on purpose.
- **One table of rules for every agent.** Each rule has a stage (observe, hint, ask, block) in a
  settings file; the fixed ones cannot be set lower. The same table drives the guardian, a hook for
  Claude Code and a generated rule text for agents that only read Markdown.
- **Foreign text is data, not instructions.** Once a run has read a web page, a mail or a camera
  picture, anything that acts outward is asked first.
- **Everything is logged.** Every decision is in a readable action log: *"Show me what you did."*
- **Limits for unattended runs.** Background and nightly runs have budgets and may do less than
  the conversation; a hard floor of what they may never do is fixed in code. What they would have
  to ask becomes a card instead, and only you can answer it, never the model.

Read [security](docs/security.md), including its known limitations, before you run it on a machine
you care about.

## Getting started

> ⚠️ **Pre-alpha.** This runs on one machine today. Expect rough edges and paths that fit the
> author's setup.

You need Arch Linux with Hyprland, PipeWire and systemd user services, btrfs with snapper, an
NVIDIA GPU with 8 GB, Rust (via `rustup`), `uv`, whisper.cpp with the Vulkan backend, GTK4 with
layer-shell and WebKitGTK, bubblewrap, and a logged-in Claude Code.

```sh
git clone https://github.com/ulrichschinz/archentic.git
cd archentic
scripts/install.sh --start          # builds, installs to ~/.local/bin, enables archentic.target

archyctl status                     # is everything up?
archyctl ask "Wie spät ist es in New York?"   # she answers in German for now
archyctl watch                      # follow every event, tool call and decision
archyctl check --all                # run the scenario checks against a separate test instance
```

The full list of requirements, the talk key binding, the units and troubleshooting are in
[operations](docs/operations.md); settings in [configuration](docs/configuration.md).

## Documentation

| Page | What it covers |
|---|---|
| [overview](docs/overview.md) | What archentic is and is not, the principles, a glossary, the current status |
| [features](docs/features.md) | What Agent Archy can do today, with example sentences and the checks that test it |
| [architecture](docs/architecture.md) | The services, the event protocol and what happens in one turn |
| [security](docs/security.md) | The guardian, risk classes, rules and stages, the never-list, the search sandbox, snapshots, lanes, foreign text, secrets, known limitations |
| [configuration](docs/configuration.md) | Every settings file, its keys and defaults |
| [operations](docs/operations.md) | Requirements, installing, the units, `archyctl`, checks, measuring speed, troubleshooting |
| [extending](docs/extending.md) | Writing your own capability module, check or skill |
| [project](docs/project/) | The vision, the roadmap and the per-step contracts the code was built against (mostly German) |

## Status and roadmap

archentic is **pre-alpha** and built in the open, step by step. Every step ends with something you
can try and is checked against a list of everyday requests; the result is written down, even when
it is bad. Steps 1 to 8 of the roadmap are built: talking, acting, the stage, handing things over,
memory and personas, and working in a shared folder of notes with cards to answer and one set of
rules for all agents. For now the author is the test person: what goes wrong or is missing in
daily use is fixed first. A test with a person without technical background follows after that,
and later taking over notifications, launcher, bar, lock screen and login, reading mail, and other
languages. Access from a phone was taken off this roadmap; it becomes an app of its own in a
separate project.

The roadmap with every decision and its reasons: [PLAN.en.md](docs/project/PLAN.en.md) (English) and
[PLAN.md](docs/project/PLAN.md) (German working copy).

## Why open source

> In the age of AI there is no closed code anymore. Anyone can build anything themselves.
> **The only thing that creates trust is code that is open.**

An agent that sees everything on your machine and acts in your name is the most valuable target
there is. You should never have to *believe* what it does; you should be able to *read* it. That is
why archentic is licensed under the **GNU Affero General Public License v3.0 or later**: whoever
changes it and runs it for others, even only as a network service, has to publish their code, too.

## Contributing

It's early, and the plan is big. Ideas, critique and questions are welcome as issues, especially on
the places where [the picture wobbles](docs/project/VISION.md): reliability, dependence, power,
speaking in front of others, a filtered world, loneliness.

## License

Code and documentation: [AGPL-3.0-or-later](LICENSE) © Ulrich Schinz.
Images of Agent Archy (`assets/archy/` and the small state pictures in `web/assets/archy/`):
[CC BY 4.0](assets/README.md), as far as any rights exist in them.
