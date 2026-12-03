<div align="center">

<img src="assets/archy/archy-01-profile.webp" alt="Agent Archy" width="280">

# archentic

### Stop learning your computer's language. Let it learn yours.

**archentic** is a new interface for the whole computer — not an app on your desktop, but a layer of
services on top of ordinary Linux that gradually takes over everything you operate by hand today.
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
| *"Make the text bigger."* | It's bigger: in every app, the terminal and the browser. No settings dialog. |
| *"There's no sound."* | She looks, finds the muted output, turns it back on and tells you what she did. |
| You hold a letter up to the camera: *"What do they want from me?"* | *"It's from your health insurance. They want to know by the 20th whether your pension has changed."* |
| *"Tell them nothing has changed."* | The reply appears in the middle of the screen. *"Drop the formal ending"*, and the line changes while you watch. |
| *"Remind me at three to take my pills."* | At three she speaks up, but not while you are in the middle of a sentence. |

No program names. No menus. No fear of breaking something. That is the bar.

<sub>Agent Archy speaks German today, so these are translations; other languages are planned, English first. All of it is built and passes its automated checks.</sub>

## The idea

For forty years, people had to learn the machine: programs, windows, menus, files, accounts,
passwords. Machines now understand spoken language and can act on their own — yet that ability
still hides in chat windows and terminals, out of reach for most people.

archentic rethinks the relationship from the ground up. The yardstick is **Aunt Emma**: 80 years
old, no technical background. If you can tell her *"just talk to it"* and she gets done what she
set out to do, the picture is right. At the same time, the very same system must give a power user
— someone who has tuned their Linux desktop to the last keybinding — **more** than their desktop
does today.

| archentic is **not** … | archentic **is** … |
|---|---|
| a chat window with a clever program behind it | an agent that operates the whole machine for you |
| a voice remote for today's apps | wishes instead of programs, results instead of settings |
| a simplified UI for old people | one machine, many depths — the same for Emma and the expert |
| a device that begs for attention | quiet when idle, speaks up at the right moment |
| a replacement for other people | a bridge to the world and to the people in it |

## Meet Agent Archy

**Agent Archy** is the one you talk to. She calls herself what she is: **a foreign intelligence**.
Not a person, not a pet, not a mascot pretending to have feelings — an intelligence, but a foreign
one, and honest about it. Think of an outlaw from the future, a tinkerer with extreme high
technology who builds something powerful out of whatever is at hand. Good-humoured, direct, on
your side and nobody else's.

<div align="center">
<table>
<tr>
<td align="center"><img src="assets/archy/archy-02-hello.webp" width="130" alt="Hello"><br><sub><b>hello</b></sub></td>
<td align="center"><img src="assets/archy/archy-03-listening.webp" width="130" alt="Listening"><br><sub><b>listening</b></sub></td>
<td align="center"><img src="assets/archy/archy-04-thinking.webp" width="130" alt="Thinking"><br><sub><b>thinking</b></sub></td>
<td align="center"><img src="assets/archy/archy-05-done.webp" width="130" alt="Done"><br><sub><b>done</b></sub></td>
<td align="center"><img src="assets/archy/archy-06-cannot.webp" width="130" alt="Can't do that"><br><sub><b>can't do that</b></sub></td>
<td align="center"><img src="assets/archy/archy-07-guardian.webp" width="130" alt="Guardian"><br><sub><b>guarding</b></sub></td>
</tr>
</table>
<sub>Her states are the interface's states — the desk surface will show them instead of spinners and dialogs.</sub>
</div>

She works for exactly one person. No ads, no upselling, no interest in your attention. She gets
suspicious **on your behalf** when a letter or a call smells like fraud — and tells you why.

## Thirteen principles

<table>
<tr><td>

1. **Wishes, not programs.** Say what you want, in your own words. Which tools, installs or
   freshly written code it takes is Agent Archy's business.
2. **Take the chores, leave what matters.** The letter to the tax office: hers. The birthday card
   to your friend: yours.
3. **Speak, show, see.** Voice is the fastest way in; the eye is the fastest way out. One spoken
   sentence, the rest on screen. There's always a silent way, too.
4. **The thing lies in the middle.** The screen shows only what you're working on — the letter,
   the photos, three bouquets to pick from. No chat log, no window management.
5. **Hand things over.** Give her a request; she follows it for days across mail, phone and web,
   and comes back when it's done. *"What's still open?"* always has an answer.
6. **One agent, many faces.** Desk, phone, kitchen screen, hearing aid — the same Agent Archy,
   the conversation continues wherever you are. Your memory and data belong to you.
7. **Tact.** Silent when idle. Speaks up when it matters, at the right moment, and knows what not
   to say in front of others.

</td><td>

8. **Nothing breaks.** *"Undo that"* always works. Final things — sending, paying, deleting — get a
   grace period instead of a confirmation dialog you'll eventually click blindly.
9. **On her person's side.** Trust in levels: anyone may ask about the weather; only you, proven,
   get to the money. The decision is always yours.
10. **Honest and transparent.** *"What are you doing?"*, *"Why?"*, *"What do you know about me?"*
    always get an answer. *"Forget that"* is obeyed. Every action is in a readable log.
11. **Stable and adaptable.** No settings — only wishes: *"speak slower"*, *"bigger font"*. What
    was there yesterday is in the same place today.
12. **One machine, many depths.** No senior mode, no expert mode. Look under the hood, see every
    command, change it, teach her something new. Keyboard and mouse stay.
13. **A bridge to the world and to people.** Forms, portals, hold music, paper mail — she handles
    them, and talks to other people's agents, revealing only what's needed.

</td></tr>
</table>

## How it's built

archentic replaces only what the person sees. Kernel, drivers, compositor and init stay exactly
as they are.

```mermaid
flowchart TB
    P(["🧑 Person — speaks · points · types · hears · sees"])

    subgraph S["Surfaces"]
        direction LR
        shell["shell<br/><sub>desk overlay · Rust + GTK4 layer-shell<br/>content as web cards</sub>"]
        audio["audio<br/><sub>microphone · talk key · playback<br/>Rust + PipeWire</sub>"]
        web["web<br/><sub>phone · borrowed screen<br/>TypeScript</sub>"]
        ctl["archyctl<br/><sub>command line · tests<br/>Rust</sub>"]
    end

    subgraph C["core · Rust"]
        direction LR
        conv["conversation · requests<br/>memory · tact"]
        guard["guardian<br/><sub>fixed code, readable rules</sub>"]
        log["action log<br/><sub>every action, plain JSONL</sub>"]
    end

    think["thinker-claude<br/><sub>Claude Code via the Agent SDK<br/>one service per provider</sub>"]
    caps["capabilities<br/><sub>MCP servers: desktop · vision<br/>documents · files · mail · …</sub>"]
    senses["senses<br/><sub>stt · whisper.cpp on the GPU<br/>tts · Qwen3-TTS</sub>"]

    P <--> S
    S <-- "events · JSON over WebSocket / Unix socket" --> C
    C <-- "thinker interface" --> think
    think <-- "MCP" --> caps
    C <-- "OpenAI-compatible HTTP" --> senses
    audio <-- "HTTP" --> senses

    base[["Linux · Hyprland · PipeWire · systemd · btrfs snapshots"]]
    C ~~~ base
```

**Design rules we hold ourselves to**

- **Every module is a service.** Own process, own systemd unit, one described interface. Replace
  it, restart it, leave it out — the others don't notice. Language per module is free.
- **Few, open interfaces.** Events between core and surfaces, [MCP](https://modelcontextprotocol.io)
  for everything Agent Archy can do, OpenAI-compatible HTTP for hearing and speaking.
- **Solid where it must always run.** Core, audio, desktop surface and guardian in **Rust**.
  **Python** only where the models and SDKs live. **Web** where content is shown and other devices
  join in.
- **Every action passes one place and is logged.** The guardian is code, not a prompt.
- **Your data is yours.** Requests, memory, rules and the action log are readable files.
  Everything else can be rebuilt from them.
- **Measured and tested from day one.** Every test a human performs can also run automatically:
  `archyctl check --all`.

## What she can do today

Built so far: steps 1 to 7 of 19. Everything below runs on the
author's machine as a set of systemd user services.

- **Talk.** Hold the talk key, speak, let go: the first word of the answer comes after about
  **1.1 s**, the first sound after about **1.8 s**. Press the key again to interrupt her.
- **Act with a free hand.** *"Make the text bigger"* — everywhere: GTK apps, the terminal, the
  browser, her own strip. *"There's no sound"* — she looks, finds the muted output, fixes it and
  says what she did. Switch themes, stack windows, install a package, bring back a deleted file.
- **A guardian in fixed code.** Every action is classified: reading runs; changing gets a btrfs
  snapshot of `/` and `/home` first (≈ 150 ms); anything that leaves the machine asks first
  (*"May I send data to …?"* — yes/no by voice, click or command line); a never-list is
  refused. Every decision is in a readable action log: *"Show me what you did."*
- **The thing in the middle.** Choices, photos, letters and camera pictures appear large in the
  middle of the screen. Pick with a word (*"the second one"*) or a click.
- **See, write, find.** She looks through the webcam on request (*"What do they want from me?"*),
  writes letters that change while you watch (*"Drop the formal ending"*) and finds photos
  by date (*"Show me the photos from Christmas"*).
- **Modules at run time.** Capabilities are separate MCP services (`desktop`, `vision`, `files`,
  `documents`); the core picks them up without a restart.

- **Hand things over.** *"Take care of that"* opens a request she keeps working on in the
  background, in a session of its own, and comes back with the result or a question. Nothing
  leaves the machine from the background, and there is a budget per run and per day.
  *"What's still open?"* shows the list. Requests are readable files. Several run at once (three by
  default), each in its own session.
- **Reminders with tact.** *"Remind me at three"* arrives on time (less than a second off), but
  never into a recording or an open question; unimportant things are collected, and at night she
  is quiet.
- **Memory you can read.** She remembers lasting things by herself and says so. *"What do you know
  about me?"* shows it, *"Forget that"* deletes it. Plain Markdown files, one per topic.
- **Colleagues to choose from.** Several personas, each with a name, a voice and a character of
  their own: Agent Archy, a cheeky one, a serious one, a relaxed one, a highly motivated one and a
  calm one for people new to computers. Pick whoever you feel like working with today; memory and
  requests stay the same.
- **Learning while asleep.** A nightly *dream* run tidies her memory and proposes lessons and new
  capabilities. Nothing is adopted until her person confirms it in the morning.
- **Limits you can see.** Every time a limit bites (a budget, a run that had to wait, a tool a
  background run may not use) it is recorded and shown, so the limits can be set from experience.
  What background and night runs may do is a plain config file; what keeps the machine safe stays
  fixed in code.
- **Fresh start instead of compaction.** When the conversation gets long, she starts a new session
  at night with a handover note she wrote herself (readable, correctable) and the last exchanges
  word for word, and looks older things up instead of guessing.
- **A brain shared with other agents.** Personas and the rules she enforces in code are exported as
  Markdown, so Claude Code or any other agent working in the same folder can follow them too.

<div align="center">
<img src="assets/screens/stage-choice.webp" width="720" alt="The stage: a numbered choice and a recipe card">
<br><sub>The stage in the middle of the screen: three choices, number 2 picked by voice, a recipe next to it.</sub>
</div>

## Where we are

archentic is being built **in the open, step by step**. Every step ends with something you can
actually try, and is only done once it has been checked against the test requests in
[`docs/EMMA-TEST.md`](docs/EMMA-TEST.md) — and the result is written down, even when it's bad.

| Stage | Steps | What you get | |
|---|---|---|---|
| **1 · Foundation & first conversation** | 1 – 4 | Talk to Agent Archy, hear an answer within 2 s | 🟢 done |
| **2 · Act, show, hand over** | 5 – 8 | She operates the machine, shows things, follows up on requests — and nothing breaks for good | 🟡 5, 6 and 7 built |
| **3 · Everywhere, and tested** | 9 – 10 | Same conversation on the phone; tested by a person without any technical background | ⚪ |
| **4 · Taking over the system** | 11 – 19 | Notifications, launcher, bar, lock screen, login — all become Agent Archy; other languages, English first | ⚪ |

**Measured so far**

| | |
|---|---|
| Speech → text (whisper.cpp `large-v3-turbo`, Vulkan, RTX 4060) | **0.21 s** for a short sentence |
| Text → first sound (Qwen3-TTS, streamed) | **≈ 0.4 s** |
| Release of the talk key → first word / first sound | **1.1 s / 1.8 s** (median) |
| Snapshot of `/` and `/home` before a change | **≈ 150 ms** (median) |
| Click on a choice → marked as chosen | **0.3 s** |
| Spoken test requests passed when their step was built (E1, E4–E8, E10, personas) | **24 of 24**; the train timetable (E6) depends on an outside service and fails when that is down |
| A reminder, off from the requested time | **< 1 s** |
| One background run / one nightly dream run | **≈ 0.2 – 0.4 USD / ≈ 0.2 USD** |
| Automated tests | **≈ 520** (Rust, Python, JavaScript) |

The full plan, with every decision and the reasons for and against it, is in
[`docs/PLAN.en.md`](docs/PLAN.en.md). The picture we're aiming at is in
[`docs/VISION.md`](docs/VISION.md) (German). The contract each step was built from is in
[`docs/plans/`](docs/plans/) (German).

## Try it

> ⚠️ **Pre-alpha.** This runs on one machine today: Arch Linux, Hyprland, an NVIDIA GPU with 8 GB,
> PipeWire, systemd user services. Agent Archy currently acts with a **free hand, including
> `sudo`** — deliberately, while only the author tests it, with btrfs snapshots as the safety net.
> Read [decision 9](docs/PLAN.en.md#decisions-at-a-glance) before you run it anywhere you care about.

```sh
# Requirements: rustup, uv, Claude Code (logged in), whisper-cpp + ggml-vulkan
git clone https://github.com/ulrichschinz/archentic.git
cd archentic
scripts/install.sh --start          # builds, installs ~/.local/bin, enables archentic.target

archyctl status                     # is everything up?
archyctl ask "Wie spät ist es in New York?"   # she understands and answers in German for now
archyctl watch                      # follow every event, every tool call, every decision
archyctl modules                    # capabilities and their tools, with risk class
archyctl stage                      # what lies in the middle of the screen right now
archyctl check --all                # run the test requests
```

## Repository layout

```
crates/
  protocol/        the event protocol — single source of truth, generates JSON Schema + TypeScript
  core/            conversation, requests, memory, tact, guardian, action log
  archyctl/        command line: status, ask, watch, confirm, modules, stage, requests, memory, persona, dream, check
  audio/           microphone, talk key, playback
  shell/           desktop surface: the strip with Agent Archy, the stage in the middle (GTK4 layer-shell + WebKitGTK)
  capability-*/    desktop · vision · files · documents — MCP services the core picks up at run time
services/
  thinker-claude/  Claude Code as the thinking backend, via the Claude Agent SDK (Python)
  stt/  tts/       hearing and speaking, OpenAI-compatible
web/               the stage page (plain ES modules, served by the core) and, later, the phone surface
checks/            test requests, runnable with `archyctl check`
systemd/           units, all hanging on archentic.target
config/            module manifests (modules.d) and example settings
docs/              vision, plan, test requests, module contract, contracts per step (plans/)
assets/            Agent Archy — the figure, in her states; screenshots
```

## Why open source

> In the age of AI there is no closed code anymore. Anyone can build anything themselves.
> **The only thing that creates trust is code that is open.**

An agent that sees everything on your machine and acts in your name is the most valuable target
there is. You should never have to *believe* what it does — you should be able to *read* it.
That's why archentic is licensed under the **GNU Affero General Public License v3.0 or later**:
whoever changes it and runs it for others — even only as a network service — has to publish
their code, too. Forever.

## Contributing

It's early, and the plan is big. Ideas, critique and questions are welcome as issues — especially
on the places where [the picture wobbles](docs/VISION.md): reliability, dependence, power,
speaking in front of others, a filtered world, loneliness.

## License

Code and documentation: [AGPL-3.0-or-later](LICENSE) © Ulrich Schinz.
Images of Agent Archy (`assets/archy/` and the small state pictures in `web/assets/archy/`):
[CC BY 4.0](assets/README.md), as far as any rights exist in them.
