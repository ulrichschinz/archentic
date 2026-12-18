# Implementation plan: archentic

_English version of `PLAN.md` (the German file is the working copy; keep both in sync). Created 2026-12-01 · Status: **steps 1 to 4 done (stage 1 complete); steps 5 (without backup), 6, 7 and addendum 7b built and tested by Uli (2026-12-05); interludes level 0 and tempo done (2026-12-04). Step 8 (one brain, one folder, one rulebook) re-planned and built on 2026-12-05, addendum 8e (polish after Uli's card test) built on 2026-12-07, both tested by Uli (2026-12-10). Addendum 8f (searches with shielding, wish r6) built, test by Uli pending; step 9 (phone) struck on 2026-12-11: Uli is building a separate app for it in another project. Step 10 (Emma test) postponed: for now Uli tests himself, the login stays with the subscription; the security concept ("Archy as a personal device") is under discussion. Step 9b (Archy to install: ISO and backup) planned on 2026-12-17, part 0 (interim backup to the second disk) built. All decisions are confirmed; open is the backup target outside `machine` (step 9b, part F)**_

All code, identifiers, service names, commands, file names and code comments are in English
(decision 13). What Agent Archy says to the person stays in the person's language, German for now.
The spoken test requests below are therefore quoted in German.

## Glossary

| English (code, this plan) | German (`PLAN.md`, `VISION.md`) | Meaning |
|---|---|---|
| core | Kern | the service that holds conversation, requests, memory and tact |
| thinker | Denker | the language model behind the core, one service per provider |
| guardian | Wächter | fixed code in the core that decides what may happen |
| capability | Fähigkeit | something Agent Archy can do; a module |
| senses | Sinne | hearing and speaking (`stt`, `tts`), later seeing |
| surface | Oberfläche (in the vision: Gesicht) | anything through which a person meets Agent Archy |
| request | Anliegen | something the person wants done; may run for days |
| memory | Gedächtnis | what is known about the person |
| tact | Takt | when to speak up and when to stay quiet |
| card | Karte | one piece of shown content: text, image, document, choice; in the folder: one proposal with a question and a ready-made action (file in `proposals/`) |
| the folder | Mappe | the stack of proposal cards Uli answers with yes, no or different (step 8) |
| proposal | Vorschlag, Karte in der Mappe | `type: proposal` in the cockpit |
| cockpit, brain | Cockpit, Brain | Uli's shared folder for all agents (`~/cockpit`) |
| event | Ereignis | one message between core and surfaces |
| action log | Protokoll | readable record of everything Agent Archy did |
| stage / step | Etappe / Schritt | units of this plan |
| test request | Prüf-Anliegen | a sentence from `EMMA-TEST.md` used to check a step |
| lane | Spur | the kind of Claude session: conversation (`main`), background, dream |
| test instance | Test-Instanz | a second, separate set of services used only for checks |
| level (of the cockpit concept) | Stufe | the steps of `docs/plans/cockpit-konzept.md`, not of this plan |
| skill | Skill | an instruction Agent Archy loads only when she needs it |
| inventory | Inventur | the nightly list of what differs on the system from a fresh ISO (step 9b) |
| backup list | Backup-Liste | the places that are backed up; grows only with the person's yes (step 9b) |
| setup assistant | Assistent (Einrichtung) | a guided setup (voice, model, login, backup), at first start and any time later (step 9b) |

## Goal

archentic is not an application on the desktop. It is a layer of services on top of ordinary Linux
that gradually takes over everything a person has to operate by hand today: first the conversation,
then acting, then notifications, launcher and bar, finally lock screen and login. The person deals
with Agent Archy. The target picture is in `VISION.md`; every step is measured against the requests
in `EMMA-TEST.md`.

| Stage | Steps | Result |
|---|---|---|
| 1 Foundation and first conversation | 1–4 | You talk to Agent Archy and hear an answer within 2 s |
| 2 Act, show, hand over | 5–8 | Agent Archy operates the machine, shows things, follows up on requests, and nothing breaks for good |
| 3 Everywhere, and tested | 9–10 | The same on the phone; a person without technical experience has tested it |
| 4 Taking over the system | 11–19 | Agent Archy replaces the machine's user interface and extends itself |

## What exists (as of 2026-12-01)

| Part | State |
|---|---|
| Ears | service `stt` (whisper.cpp, `127.0.0.1:8881`, step 2); voxtype types dictation into the active window (Menu key). Model in `~/.local/share/voxtype/models/ggml-large-v3-turbo.bin`. Shows its state with its own GTK4 overlay (`voxtype-osd-gtk4`) |
| Voice | TTS server (Qwen3-TTS, Python) on `127.0.0.1:8880`, in the tailnet at `https://<machine>.<tailnet>.ts.net`; first sound after about 0.4 s. Guide: `../../services/tts/CLIENT.md` |
| Thinking | service `archentic-thinker-claude`: Claude Code through the Claude Agent SDK, session kept open (step 3) |
| Core | service `archentic-core` (Rust) on `127.0.0.1:8890` and `$XDG_RUNTIME_DIR/archentic/core.sock`; `archyctl` as the command line (step 3) |
| Screen | Hyprland 0.57 with Lua config; `gtk4` and `gtk4-layer-shell` 1.3 installed |
| Hardware | NVIDIA RTX 4060 with 8 GB VRAM, 32 GB RAM, webcam (`/dev/video0`), several microphones |
| VRAM | measured in the evening of 2026-12-01: voxtype 2.0 GB, TTS 2.7 GB, with desktop and browser **6.05 of 8 GB** in use |
| Network | Tailscale; `tailscale serve` needs `sudo` |
| Privileges | `uli` has passwordless `sudo` (`NOPASSWD: ALL`). Agent Archy may use it (decision 9) |
| To be replaced later | notifications: `mako` · bar: `waybar` · launcher: `rofi` · lock: `hyprlock` · login: `greetd` with regreet |

Installed since steps 2 and 3: `whisper-cpp` with `ggml-vulkan`, `rustup` (Rust stable 1.100), `webkitgtk-6.0`.

## Building guidelines

1. **Every module is a service.** Own process, own systemd unit, one described interface. A module
   can be replaced, restarted or left out without the others noticing. The language of a module is
   free as long as it speaks the interface.
2. **Few, open interfaces.** Events (JSON over WebSocket) between core and surfaces; MCP for
   everything Agent Archy can do; OpenAI-compatible HTTP for hearing and speaking.
3. **Build solidly what must always run.** Core, audio, desktop surface, guardian and own
   capabilities in Rust. Python where the models and SDKs are. Web where content is shown and other
   devices take part.
4. **Every action passes one place and is logged.** At the start that place allows almost
   everything (decision 9). Rules are added after security reviews, without rebuilding.
5. **Data belongs to the person.** Requests, memory, rules and action log are readable files.
   Everything else (search index, caches) can be rebuilt from them.
6. **Measure and test automatically from the start.** Timings, cost and test requests run through
   the command line. Every test request a person tests can also be run automatically (decision 14).

## Architecture

```
 Person:  speaks · points · types                      hears · sees
            │                                               ▲
 ┌──────────▼──── surfaces ─────────────────────────────────┴───┐
 │  shell (desk)                audio (microphone, speaker)      │
 │  web (phone, borrowed screen)         archyctl (command line) │
 └──────────────────────────┬────────────────────────────────────┘
                            │  events (JSON over WebSocket)
 ┌──────────────────────────▼──── core ──────────────────────────┐
 │  conversation · requests · memory · tact                       │
 │  guardian (allows almost everything at first) · action log     │
 └────┬───────────────────────────┬───────────────────────┬──────┘
      │ thinker interface         │ MCP                   │ HTTP
 ┌────▼──────────┐   ┌────────────▼──────────────┐   ┌────▼──────┐
 │ thinker-claude│   │ capabilities: desktop,    │   │ senses:   │
 │ (more later)  │   │ vision, documents, files, │   │ stt, tts  │
 │               │   │ mail, Claude Code tools   │   │           │
 └───────────────┘   └───────────────────────────┘   └───────────┘
 Base: Linux · Hyprland · PipeWire · systemd · btrfs/snapper (unchanged)
```

### Layers

Only what the person sees is replaced; kernel, drivers and compositor stay.

| Layer | Job | Implementation |
|---|---|---|
| 5 Surfaces | what the person sees and hears | at the desk a native program (`shell`) and the audio service (`audio`); on other devices a web page (`web`); for techies the command line (`archyctl`) |
| 4 Guardian | enforces what just happens, what gets a grace period, what never happens | fixed code in the core, rules in a readable file. Almost empty at first, grows with the security reviews |
| 3 Capabilities | what Agent Archy can do | first the tools of Claude Code (commands, files, web); plus own modules as MCP servers |
| 2 Core and thinker | the core holds conversation, requests, memory and tact; the thinker is the language model behind it | `core` in Rust, one instance per person; the thinker as its own replaceable service (first `thinker-claude`) |
| 1 Senses | hear, speak, later see | `stt` and `tts` on `machine`, both OpenAI-compatible in the tailnet |
| 0 Base | Linux, Hyprland, PipeWire, systemd, btrfs | unchanged |

### Services

| Service | Job | Built with | Interface | from step |
|---|---|---|---|---|
| `tts` | text to speech | Python (exists) | HTTP, OpenAI-compatible, `:8880` | running |
| `stt` | speech to text | existing program `whisper-server` | HTTP, OpenAI-compatible, `:8881` | running |
| `core` | conversation, requests, memory, tact, guardian, action log | Rust | events; MCP endpoint for the thinker | running |
| `thinker-claude` | thinks and acts: Claude Code through the Agent SDK, as in harnorb | Python | thinker interface to the core | running |
| `archyctl` | command line: status, ask, watch events, run test requests | Rust | events | running |
| `audio` | microphone, talk key, playback | Rust | events; talks to `stt` and `tts` | 4 |
| `shell` | desktop surface | Rust with GTK4 and layer-shell; content as web cards | events | 4 and 6 |
| `web` | cards (letter, image, choice) and the phone surface | web (TypeScript) | events | 6 and 9 |
| capabilities | `desktop`, `vision`, `documents`, `files`, `mail` and more | Rust; third-party MCP servers in any language | MCP | from 5 |

All services hang on one `archentic.target`. Settings live in `~/.config/archentic/`, the person's
data in `~/.local/share/archentic/`, modules register through a manifest in
`~/.config/archentic/modules.d/`.

### Interfaces

- **Events** (core ↔ surfaces): JSON over WebSocket, locally also over a Unix socket. A surface
  reports "person said …" or "pointed at …"; the core sends "understood: …", "working on …",
  "say: …", "show: …", "choose from: …", "done". The types are defined once in Rust (`protocol`);
  JSON Schema and TypeScript types are generated from them. Every message carries a version number.
- **Capabilities**: commands, files and web are handled by Claude Code's own tools. Everything
  beyond that (display, desktop, camera, mail) is added as an MCP module. Every permission request
  of the SDK (`can_use_tool`) goes to the core, which decides and logs it.
- **Senses** (core and audio ↔ `stt`, `tts`): HTTP as with OpenAI (`/v1/audio/transcriptions`,
  `/v1/audio/speech`). Usable from any machine in the tailnet.
- **Thinker** (core ↔ language model): conversation state in; streamed answer and tool requests
  out. One thinker service per provider.

## Surfaces: what they are and which exist

A surface is anything through which a person meets Agent Archy: a screen, a speaker with a
microphone, a phone. `VISION.md` calls them "Gesichter" (faces).

Why the separation: Agent Archy lives in the core, not in a device. Each surface only shows what
the core reports and reports back what the person says or taps. A conversation therefore continues
on the phone where it stopped at the desk, and a new device needs no change to the core.

| Surface | What it is | Technology | from step |
|---|---|---|---|
| Command line | `archyctl`: ask, watch, check. For techies and for tests | Rust | 3 |
| Audio | microphone and speaker on `machine`. Enough for a conversation on its own | service `audio` | 4 |
| Desk | overlay above all windows: a narrow strip for the state, later a large area in the middle for letter, photos and choices | program `shell`, content as web cards inside | 4 (strip), 6 (area) |
| Phone | the same cards in the browser, plus the phone's microphone and speaker | web page `web`, over the tailnet | 9 |
| Borrowed screen, TV | the same web page for a moment; forgets everything afterwards | web page `web` | after step 10 |
| Kitchen display, hearing aid, car | from the vision, not planned yet | open | — |

## Trade-off: web page or native application in Rust

The first version of the plan had the core in Python and the surface as a web page in a WebKit
wrapper. Uli questioned that on 2026-12-01.

| Criterion | Web page, core in Python (first version) | Everything in Rust, including content | Mixed (decided) |
|---|---|---|---|
| Deep into the system: keys, overlays, audio, notifications, lock screen | weak; a web page cannot do this, it would need a program around it anyway | strong | strong |
| Runs permanently, little memory, survives errors | medium; hearing and answering would depend on a browser engine | strong | strong; the web view is only loaded when there is something to show |
| Rich content: letter, photos, PDF, tables, views generated by the model | strong | weak; every kind of content would be hand-built | strong |
| Other devices: phone, TV, borrowed screen | strong; runs in any browser | weak; one app per device | strong |
| Guardian as fixed code, separating privileges | medium | strong | strong |
| Connecting the language model | direct; the Agent SDK exists for Python | weak; there is neither an Agent SDK nor an official API SDK for Rust | good; the thinker stays a Python service |
| Speed to the first conversation | fastest | slowest | one more step (step 3) |
| Risk on this machine | high; WebKitGTK has known rendering bugs on NVIDIA under Wayland, and everything would depend on it | low; voxtype already shows a GTK4 overlay here | limited; only the content area depends on WebKit, trial in step 3 |

Result: Rust for everything that must always run and reach into the system; web for what is shown;
Python only for connecting Claude Code and for speech output. The price: one more step before the
first conversation, slower iteration on the surface, three technologies in the repo.

## Decisions at a glance

| No. | Decision | In favour | Against, price, safeguard | State |
|---|---|---|---|---|
| 1 | Thinking in the cloud, hearing and speaking local; provider stays open | a local model does not fit into 8 GB VRAM next to Whisper and TTS; speech becomes text on the machine; Uli wants to use OpenAI, OpenRouter and others later | running cost, network needed; therefore only the thinker depends on the provider; second provider in step 16 | decided |
| 2 | First tester is Uli | fast trials without regard for laypeople; a non-technical person only once security has caught up (step 10) | what works for Uli says little about Emma; the real test comes late | decided |
| 3 | The talk key is the Menu key | already practised from dictation; the space bar was wanted but is impossible: Hyprland intercepts bound keys, typing spaces would break | voxtype dictation has to move to another key in step 4 | decided |
| 4 | No separate sub-project | vision, plan, test requests and code in one place | system administration and product share a repo; since 2026-12-01 the product is also published under AGPL-3.0 at `github.com/ulrichschinz/archentic` (own folder, fresh history), this repo stays private | decided, amended |
| 5 | Name and figure: Agent Archy | the working name "Gegenüber" sounded like opposition; a named figure shows who you are dealing with | the name is English and pronounced in English; in German the feminine form applies (die Agentin, sie) | decided |
| 6 | Foundation in Rust: core, audio, desktop surface, capabilities | the goal is to take over the whole system up to lock screen and login, where nothing may crash; services run permanently and reach into the system (Wayland, PipeWire, D-Bus, systemd); the compiler catches many errors, also in AI-written code; each service is a single binary | no speed gain in conversation (the wait is in speech recognition, model and speech output); one more step before the first conversation; plain logic would be just as good in Python; "all Python" would carry until step 10 but gets weak in stage 4 | decided |
| 7 | Native program at the desk, content as web | a web page cannot grab keys, draw above all windows or provide a lock screen; for letter, photos, PDF and generated views web is the best tool; the same content runs on the phone in any browser; hearing and answering do not depend on a browser engine | three technologies in the repo (Rust, web, Python); WebKitGTK has known rendering bugs on NVIDIA under Wayland, trial b in step 3 settles it | decided |
| 8 | Claude Code as backend, as in harnorb | proven in harnorb: persistent session, hooks, skills and MCP as in the terminal; Agent Archy can immediately do everything Claude Code can; Uli's Claude subscription is enough to start; there is no Agent SDK for Rust | a small Python service remains; the capabilities belong to Claude Code for now, which makes switching providers harder | decided |
| 9 | Usefulness first, then security: free hand, including sudo | maximum ease of use, sudo makes everything possible; until step 9 only Uli tests on his own machine; models are becoming more reliable; snapshots and backup catch damage | better models help little against foreign text (mail, web) and against irreversible actions (send, pay); deviates from principle 8 for now ("nothing breaks"); therefore from the start: action log, snapshots also for /home, never-list, confirmation for anything leaving the machine; fixed checkpoints: step 8 (mail itself moved to step 13 on 2026-12-05), before the Emma test (step 10) | decided, amended |
| 10 | Append-only backup on a second machine | snapshots are on the same disk; whoever has root can delete snapshots, a backup that `machine` can only append to survives that | a second machine has to run; machine and tool still open | decided |
| 11 | Every module is its own service | extensible from the start: a new capability is a new service, no rebuild; language per module is free; a crashed module does not take the others down | more parts to start and supervise | decided |
| 12 | Large scope: 19 steps in four stages (18 until 2026-12-02, then "other languages" was added) | Uli wants to go at this comprehensively: not just a voice assistant but operating the whole machine | risk that nothing becomes usable for a long time; therefore every step ends with something to try, and stage 4 only starts after the Emma test | decided |
| 13 | Implementation in English | code, identifiers, service names, commands and comments look and read better in English and are open to others | two plan files to keep in sync; German and English terms side by side (glossary above); what Agent Archy says stays in the person's language | decided |
| 14 | Every manual test can also be run automatically | if manual testing gets too slow, it runs by itself; after every change it can be checked that earlier things still work | no automatic test measures whether it feels like a conversation; so one test by Uli per step remains, which also gives one episode for the videos | decided |
| 15 | One brain for all: Archy works in the cockpit (`~/cockpit`) by its rules; requests in runway; the same rules for all agents (step 8) | Uli works with several agents; one place for knowledge, personas and rules so they do not drift apart; continue on the Mac with Claude Code where the conversation with Archy stopped | the cockpit is real and distributed (Syncthing, git only on the Mac): every mistake reaches the Mac within seconds, hence building only with a test brain; data classes per agent cannot be enforced at file level; backup and sensitive data come later (Uli is still planning); spoken wording stays local | decided 2026-12-05 |
| 16 | The folder: agents put decisions as cards, Uli answers yes, no or different, fixed code executes (step 8) | Uli does not have to read up and phrase an order; background runs do not abort but propose; what is shown is what gets executed | cards want answers, so Archy never announces the folder by herself; no limit (Uli's wish); expired cards lapse; mail drafts as cards only with a mailbox (step 13) | decided 2026-12-05 |

## Decisions in detail

### Decided by Uli on 2026-12-01

1. **Thinking runs in the cloud, ears and voice locally, the provider stays open.**
   - Only the **thinker** is replaceable and provider-dependent. First implementation: Claude Agent
     SDK. Which thinker, which model, which login is in a settings file
   - **Capabilities** (own tools) are MCP servers that any thinker can use
   - **Guardian rules** are code in the core, not in the prompt
   - Login for now through Uli's Claude subscription (for himself only). Before step 10 at the
     latest an API key or another provider, because products for others must not use a claude.ai login
2. **First tester is Uli.** A person without technical experience joins in step 10.
3. **The talk key is the Menu key.** Agent Archy takes it over; dictation (voxtype) moves to another
   key in step 4 (Scroll Lock).
4. **No separate sub-project.** Vision, plan and test requests live in `docs/`, the code in the
   repo root (layout see decision 6).
5. **Name and figure.** The project is called archentic. The figure in it is **Agent Archy**
   (described in `VISION.md`). The name is English and pronounced in English; in German text
   Agent Archy is feminine.
8. **The thinker works as in harnorb: Claude Code as backend.** A Python service keeps a persistent
   session open through the Claude Agent SDK (template: `agent.py` from
   `github.com/ulrichschinz/harnorb`). Claude Code's own tools stay on; hooks, skills and MCP
   servers apply as in the terminal.
9. **Usefulness first, then security.** Agent Archy starts with a free hand, including `sudo`. The
   net underneath is snapshots and a backup that cannot be deleted from `machine`. Security is added
   step by step through reviews. From the start only this applies:
   - every action passes one place in the core and is in the action log
   - snapshots before changes, also for `/home`
   - a short never-list: Windows partitions and `/dev/sda`, `secrets/`
   - anything leaving the machine (send, order, pay) asks first

   This deviates from principle 8 of the vision for now. Two fixed checkpoints where security must
   have caught up: before Agent Archy reads and sends mail (step 8) and before the test with a
   non-technical person (step 10). Amended 2026-12-05: security catches up in step 8, the `mail`
   module itself only comes in step 13.
13. **Implementation in English.** See the glossary. Existing German names (`kern/frage.py`,
    `gesicht/`) disappear with the restructuring in step 3.

14. **Every manual test can also be run automatically.** `archyctl check` runs a test request:
    first as text (step 3), then as an audio file on the same path as the microphone (step 4),
    later also checking the result on the system. The test by Uli remains for every step; each
    step thereby also yields one episode for the videos.

### Confirmed by Uli late on 2026-12-01

6. **Foundation in Rust.** One Cargo workspace:

   ```
   Cargo.toml               workspace
   crates/protocol/         shared types: events, module manifest
   crates/core/             service core
   crates/archyctl/         command line
   crates/audio/            service audio
   crates/shell/            desktop surface
   crates/capability-*/     own capabilities (MCP servers)
   services/thinker-claude/ Python (uv): thinker through the Claude Agent SDK
   services/stt/            unit and settings for the STT service
   services/tts/            exists
   web/                     cards and phone surface
   ```

   `kern/frage.py` moves to `services/thinker-claude/`, the empty folder `gesicht/` is removed.
7. **Native program at the desk, content as web.** The `shell` is a Rust program with GTK4 and
   layer-shell. It draws state, confirmations and notifications itself. Letter, photos, choices and
   everything the model generates as views are web cards in an embedded web view (WebKitGTK 6). The
   same cards run on the phone in the browser. Whether the web view runs cleanly on this graphics
   card is settled by a trial in step 3.

## Stage 1 — Foundation and first conversation

Every step ends with something that can be tried. Keep the order.

### Step 1 — Clarify the basics ✔ (2026-12-01)
- [x] Go through the assumptions with Uli and record them as decided
- [x] Review `EMMA-TEST.md` with Uli (fits as is)
- [x] Read the Claude Agent SDK docs (`code.claude.com/docs/en/agent-sdk/python`)
- [x] Create folders and a `uv` project with Python 3.12
- [x] Decide the login (subscription for now, provider replaceable)

**Result 2026-12-01:** `kern/frage.py` sends a question and prints the streamed answer. Measured
with `claude-opus-5-5`, without tools:
- cold start: first word after 2.5 s, about $0.04
- open session, as later in the service: connect 0.26 s, first word after **0.5 to 1.1 s**,
  follow-ups about $0.002 to $0.016. The 2 s target of step 4 is realistic if the thinker service
  keeps the session open

**Agent SDK essentials:**
- Package `claude-agent-sdk` (0.2.189). It starts the installed Claude Code as a subprocess and
  brings its tools, permissions, sessions and hooks
- `ClaudeSDKClient` for conversations (one session over many questions, interruptible), `query()`
  for single questions only
- Options (`ClaudeAgentOptions`): `system_prompt`, `model`, `tools`, `include_partial_messages=True`
  for streamed text, `setting_sources` (which settings from `~/.claude` and the project apply)
- Own tools: `@tool(name, description, schema)` + `create_sdk_mcp_server(...)`, listed in
  `mcp_servers`; they are then called `mcp__<server>__<name>`
- Permission callback: `can_use_tool(name, input, context)` returns `PermissionResultAllow` or
  `PermissionResultDeny(message=…)`. Only asked if the tool is **not** in `allowed_tools`
- Result: `ResultMessage` with `total_cost_usd`, `session_id`, `usage`

**Done when:** the assumptions are decided and a Python script sends a question to Claude and gets
the answer back word by word.

### Step 2 — Ears as a service ✔ (2026-12-01)
- [x] Install `whisper-cpp`; check whether its `whisper-server` uses the GPU (otherwise the GPU
      variant from the AUR), start it with the existing model
- [x] User service `stt` on `127.0.0.1:8881`, interface `POST /v1/audio/transcriptions`
- [x] VRAM: 6.05 of 8 GB are already in use, a second Whisper (about 1.6 to 2 GB) probably does not
      fit. Therefore switch voxtype to this service right away (`whisper.mode = remote`) so the
      model is loaded only once. Measure before and after
- [x] Share in the tailnet, client guide as for TTS

**Done when:** a WAV file sent with `curl` comes back as German text in under one second and
dictation with the Menu key still works.

**Result 2026-12-01:**
- `whisper-cpp` 1.9.5 from `extra` with the `ggml-vulkan` backend (5 MB instead of 140 MB for
  CUDA); the model sits entirely on the GPU (1.62 GB)
- Service `stt` (`services/stt/stt.service`) on `127.0.0.1:8881`, in the tailnet at
  `https://<machine>.<tailnet>.ts.net:8444`, guide `services/stt/CLIENT.md`
- Measured with "Wie spät ist es in New York?" (2 s of audio): **0.21 s**, locally and over the
  tailnet, text correct. The first request after start takes 6.8 s (GPU shaders); the service
  therefore sends a probe itself on start (`warmup.sh`)
- VRAM: while voxtype held its own Whisper, `whisper-server` crashed while loading (as feared).
  voxtype now goes through the service (`whisper.mode = "remote"`), the model is loaded once:
  **6.27 GB before, 6.06 GB after** (with desktop, browser, OBS and TTS)
- `voxtype transcribe` goes through the service (0.21 s). Dictation with the Menu key: works
  (Uli, after the reboot). At first nothing happened because the Jabra headset was the default
  microphone and voxtype recorded silence; the Auna CM900 is now the default

### Step 3 — Skeleton and four trials ✔ (2026-12-01)
- [x] Install the Rust toolchain (`rustup`), create the Cargo workspace, move `kern/frage.py` to
      `services/thinker-claude/`
- [x] `protocol` v0: events as Rust types with a version number; generate JSON Schema and
      TypeScript types from them
- [x] `core` v0 as a user service: Unix socket and WebSocket on `127.0.0.1`, holds one
      conversation, forwards questions to the thinker, writes timings and cost to the journal
- [x] `thinker-claude` as a user service: keeps the session open, registers with the core
- [x] `archyctl`: `status`, `ask "…"`, `watch` (follow events), `check E1` (run one test request as
      text and record timings)
- [x] `archentic.target` and one unit per service, restart on crash; mirror in `home/`
- [x] Write down the module contract (`docs/MODULES.md`): what a module has to bring (unit,
      manifest, interface)
- [x] Trial a: overlay above all windows from Rust (GTK4, layer-shell) under Hyprland
- [x] Trial b: web view (WebKitGTK 6) inside that overlay, transparent, showing one card. Test on
      the NVIDIA card with and without the known workarounds
- [x] Trial c: record and play audio through PipeWire from Rust, measure latency
- [x] Trial d: the thinker runs as in harnorb (Claude Code tools on); every permission request
      (`can_use_tool`) arrives at the core and in the action log, and an own MCP tool of the core
      is called

**Done when:** `archyctl ask "Wie spät ist es in New York?"` delivers the answer word by word
through the core, all services come up by themselves after a reboot, and the four trials have
settled whether decision 7 stays as it is. Record the results here.

**Result 2026-12-01:**
- Built by a workflow of eleven agents: six built in parallel (core, thinker, `archyctl`, units,
  trials a/b, trial c), one integrated, three hunted bugs independently, one fixed them. The
  common ground was the contract `docs/project/contracts/step3-contract.md`. 64 Rust tests and 21 Python
  tests pass
- `archyctl ask "Wie spät ist es in New York?"` runs through the core, the answer is correct.
  First word in a fresh session after 2.0 to 2.6 s ($0.12, cache write), afterwards 1.3 to 2.2 s
  (about $0.01 to $0.02). Text without a tool arrives in pieces about every 50 ms; after a tool call
  Claude Code delivers the text in one burst (Claude Code's own behaviour)
- `archyctl check --all` passes (E1: 2/2, three runs 6/6). Asked about the weather without a
  place, Agent Archy finds the location herself instead of asking back (5 to 8 s due to web search)
- `archentic.target` pulls in `stt`, `tts`, `archentic-core`, `archentic-thinker-claude` and starts
  with the session (linger on). Core restarted or killed: everything is back after 2 to 4 s. After a real
  reboot of the machine everything came up by itself: `archyctl status` shows the thinker connected,
  the New York question is right (first word after 1.6 to 2.1 s)
- **Trial a** (overlay above all windows): works without tricks, first frame after 0.16 s, takes no
  focus. **Trial b** (WebKitGTK card in the overlay): works on the RTX 4060 without workarounds,
  card after 0.4 s, transparent corners, click arrives in Rust. About 600 MB RAM for the WebKit
  processes, so keep one web view alive. Caution: `WEBKIT_DISABLE_COMPOSITING_MODE=1` alone makes
  the card invisible; fallback would be `WEBKIT_DISABLE_DMABUF_RENDERER=1`. **Decision 7 stays.**
  Details: `crates/shell/TRIALS.md`
- **Trial c** (audio through PipeWire from Rust): first capture buffer after 18 to 36 ms, playback
  after about 30 ms. Streamed TTS to first sound 0.49 s. The `pipewire` crate is clearly better
  than `cpal` (capture there 170 to 330 ms). An acoustic round trip speaker → microphone could not
  be measured because output goes to the headset. Details: `crates/audio/TRIALS.md`
- **Trial d:** every tool call of Claude Code reaches the guardian as `permission_request` (a
  PreToolUse hook in the thinker ensures this, otherwise read-only tools would bypass it), is in
  the action log `~/.local/share/archentic/action-log.jsonl` and in `archyctl watch`. The core's
  own MCP tool `now` is called and logged
- Guardian: denies `/dev/sda`, the Windows partitions (also via `/dev/disk/by-*`, globs and
  rewritings) and `secrets/`, also relative paths. With the normal prompt Agent Archy already
  refuses such things herself. Side effect: `lsblk /dev/nvme0n1` (whole disk) is denied too, plain
  `lsblk` works
- Bugs found and fixed in review: guardian bypass via other device names; permission granted for
  cancelled turns; WebSocket accepted connections from any web page (now 127.0.0.1 only); answers
  shifted when Claude Code produced output between two questions; thinker did not recover after a
  Claude Code crash; three bugs in `archyctl`
- Open: the Claude session is lost when the thinker restarts (the conversation in the core stays);
  what Claude Code reports by itself without a question cannot be spoken yet; the 2 s target
  applies from step 4 to the whole path from key to sound

### Step 4 — Speak and hear the answer (first prototype) ✔ (2026-12-01)
- [x] Service `audio`: the microphone is the Auna CM900 (Uli, 2026-12-01), output as configured (Jabra headset). Records while the Menu key is held (Hyprland binding calls
      `archyctl talk start` and `stop`), audio to `stt`, text as an event to the core. Move voxtype
      dictation to another key first
- [x] The core sends the answer sentence by sentence to `tts`; `audio` plays as soon as the first
      sentence is there
- [x] Barge-in: pressing the talk key stops speech output immediately
- [x] `shell` v0: narrow strip at the bottom edge showing "listening", the understood text, the
      answer. If the `shell` is not running, the conversation still works
- [x] The thinker gets date and time from the core; for the weather it may look things up on the web
- [x] Agent Archy gets tone and voice: system prompt after `VISION.md` (alien intelligence, brief,
      spoken language), choose a female voice in the TTS service; check that the voice pronounces the name in English
- [x] Measure timings (`archyctl timings`): key release to understood text, to first word of the
      answer, to first sound
- [x] Automatic test with audio: `archyctl check E1 --audio` sends an audio file on the same path
      as the microphone; `archyctl check --all` runs all test requests so far and reports what works

**Done when:** request E1 works and the first word of the answer comes at most 2 s after releasing
the key. This is where it shows whether it feels like a conversation.

**Result 2026-12-01:**
- **Test by Uli** with the real Menu key and microphone: everything worked well. The voice stays serena
- Built by a workflow of ten agents following `docs/project/contracts/step4-contract.md`: five built in parallel
  in their own worktrees (core, `audio`, `shell`, `archyctl`, voice/keys/install), one merged and
  installed, three reviewed independently (flow, operations, contract), one fixed the findings.
  148 Rust and 25 Python tests green, clippy clean
- Keys: hold the Menu key = Agent Archy listens, release = she answers, press again interrupts her.
  voxtype dictation is now on **Scroll Lock**
- New services `archentic-audio` (PipeWire, records from the default microphone Auna CM900, plays to
  the default output) and `archentic-shell` (strip at the bottom of the focused screen, never takes
  focus). The core splits the answer into sentences (own rules for numbers, times, abbreviations)
  and sends them one by one to the voice; before a tool it speaks the started sentence at once
- `archyctl check E1 --audio` (audio files in a male voice, same path as the microphone, no sound in
  the room): three runs, **6 of 6 passed**. From key release:

  | | median | max |
  |---|---|---|
  | recognised text | 0.42 s | 0.43 s |
  | first word of the answer | **1.14 s** | 1.27 s |
  | first sound | **1.78 s** | 1.97 s |
  | of which STT / TTS to first sound | 0.42 / 0.44 s | 0.43 / 0.45 s |

- What made it work: the thinker computes other time zones itself from the context line (before: a
  tool call, first word after 2.3 to 3.3 s); before a web search Agent Archy says "Ich schaue kurz
  nach." (weather: first sound after 1.75 to 1.97 s instead of up to 7.6 s)
- After a thinker restart the first answer is slower once (2.1 to 2.6 s, cold cache)
- Voice: samples of serena, vivian, ono_anna and sohee in `~/services/tts/samples/archy/` (each with
  "Archy" and "Artschi" spelling); proposal **serena**, the only one whose German came back from STT
  word for word in every variant. For the voice the name is spelled "Artschi". The `instructions`
  field has no measurable effect with the 0.6B model
- Barge-in: the core cancels the turn 17 ms after the key press; playback stops after 37 ms
  (measured by the audio builder, quietly)
- Fixed on the way: the TTS server hung for up to 10 minutes after an aborted stream (ffmpeg was left
  over); now it ends it at once, next request after 1.1 s
- Open: check turns run in the
  same conversation as Uli (marked `check`); a separate fresh session for checks is still missing

## Stage 2 — Act, show, hand over

### Step 5 — Acting with a free hand ✔ built without backup (2026-12-01, tested by Uli 2026-12-05)
- [x] The thinker may act: Claude Code's tools for commands, files and web, including `sudo`
- [x] The one place in the core: every permission request goes there, is decided and written to a
      readable action log; "Zeig mir, was du gemacht hast" reads from it
- [x] Safety net before it starts: create a snapper config for `/home` (so far only `root` exists);
      a snapshot before every change to the system or to files
- [ ] A backup that cannot be deleted from `machine` (append-only) on a second machine. Snapshots
      alone are not enough: they are on the same disk, and whoever has root can delete them. Tool:
      restic. Which machine is decided by Uli when the time comes
      — **interim since 2026-12-17:** restic hourly to the second disk `/dev/sda1` (still the same
      machine); the real backup is now part of step 9b
- [x] Modules Claude Code does not bring: `desktop` (windows and workspaces through Hyprland,
      `theme`, font size) and Agent Archy's own settings (voice, speaking rate). Modules register
      through their manifest and are picked up without restarting the core
- [x] The `shell` shows in plain words what is happening, and the commands behind it on request
- [x] Confirm at once, work in the background: if it takes longer than 2 s, Agent Archy says one
      short sentence and reports back with the result
- [x] From here on, automatic tests also check the result on the system (is the font larger, is
      the service running again), not only the answer

What the place in the core decides at the start:

| Action | Example | What happens |
|---|---|---|
| Read | look at a file, query a state | runs immediately |
| Change, also the system and with `sudo` | setting, install a package, restart a service | snapshot first, then it runs; logged |
| Leaves the machine | send a message, order, pay | asks first (yes or no by voice or click) |
| Grey zone of the never-list | paths containing `secrets` outside the real secrets directory (`kubectl get secrets`), whole disk (`lsblk /dev/nvme0n1`) | asks instead of refusing (Uli, 2026-12-01: allow more first, but with a question). Refused until the question is built |
| Never | Windows partitions and `/dev/sda`, the secrets directory from `guardian.toml` | refused |

**Done when:** E2, E3 and U1 to U3 work and a deliberately destroyed file has been restored from
snapshot and from backup.

**Result 2026-12-01 (without backup, tested by Uli 2026-12-05):**
- **Test by Uli (2026-12-05)** with real voice and clicks: everything worked, Uli is very
  satisfied. The guardian's confirmation ("Schick die Zahl 42 per POST an httpbin.org") worked by
  voice; clicking Yes/No in the strip did not. Fixed (c425e93): after every change the strip's
  click region follows the column frame by frame for about 1 s; before, it was set once 40 ms
  after the change, before the strip had its new size. Uli tests the click once more
- Built by a workflow of ten agents following `docs/project/contracts/step5-contract.md` (five in parallel:
  guardian, modules, `desktop`, surfaces, thinker and checks; merge, three reviewers for safety,
  flow and contract, fixes). 263 Rust and 40 Python tests green
- **Guardian:** classifies every action (read, change, leaves the machine, grey zone, never). Its
  own shell command parser sees through `sudo`, `bash -c`, pipes, `$(…)`, redirections; 165 real
  commands as a test. Other MCP servers (e.g. claude.ai connectors) count as leaving the machine.
  Archy cannot confirm her own confirmation request
- **Snapshots:** before the first change of a turn one snapshot each of `root` and `home`,
  61 / 148 / 222 ms (min / median / max), 74 pairs during testing without a failure
- **Confirmation:** "Darf ich Daten an example.com senden?" in the strip with Yes/No buttons,
  spoken (yes/no, "Bitte sag ja oder nein." when unclear) or `archyctl confirm`. Several
  confirmations in one turn come one after the other
- **Modules at run time:** the core reads `modules.d/`, offers capabilities through its own MCP
  endpoint and tells the thinker about new tools. First capability `desktop`: windows, workspaces,
  stacking, theme, text size everywhere (GTK, ghostty, Brave, strip)
- New own tools: `snapshots`, `restore_from_snapshot`, `settings` (voice, speaking rate)
- Spoken turns: if the thinker has said nothing after 2.5 s, Agent Archy says "Einen Moment."
- **Checks** now look at the system (text bigger, sound back on, theme switched, package installed,
  file back) and restore everything afterwards. As text 13 of 13 passed, spoken 10 of 13 (U3: STT
  hears "Coasey" instead of "cowsay"; R1#2: pattern too narrow, fixed, not rerun spoken). E2, U1, R1
  take 3 to 5 s to the first word; thanks to "Einen Moment." the first sound comes after about 3.4 s
- Printer (E3): there is no CUPS on `machine`; Agent Archy says so honestly
- **Open:** backup (machine still open); test clicking Yes/No in the strip again (the rest of the
  test by Uli is done, 2026-12-05); three decisions
  (number of snapshots, curl downloads as read-only, other MCP servers for the thinker)

### Step 6 — The thing in the middle ✔ built (2026-12-02, tested by Uli 2026-12-05)
- [x] Cards as a small web project (`web/`): text, image, document, choice from a few large options.
      The core serves them
- [x] `shell` v1: large area in the middle of the screen with the cards, appears and disappears on
      request. If trial b fails, the `shell` shows the cards in a window of their own for now
- [x] Choosing by word ("den zweiten") or click; both arrive as events in the core
- [x] Agent Archy's figure appears in the `shell`; plus a theme of its own (`install/themes.tsv`,
      `wallpapers/`)
- [x] Module `vision`: webcam image on request ("schau mal"), the model reads and explains
- [x] Module `documents`: the letter lies on the area and changes visibly; output as PDF and to the
      printer
- [x] Module `files`, first version: find photos and documents by time and name

**Done when:** E4 to E7 work.

**Result 2026-12-02 (tested by Uli 2026-12-05):**
- **Test by Uli (2026-12-05):** everything worked, Uli is very satisfied
- Built with a workflow of ten agents following `docs/project/contracts/step6-contract.md` (five in parallel:
  stage, `shell` v1, `vision` and `files`, `documents` with snapshots in two pots, thinker and
  checks; integration, three reviewers, fixing). 345 Rust, 42 Python and 5 Node tests green
- **Stage:** the core holds what lies in the middle (cards: text, image, gallery, document, choice)
  and serves the page `http://127.0.0.1:8890/stage/` (embedded in the core binary, also works in any
  browser). Files are served only while they are on the stage. The thinker gets a summary of what is
  visible in every turn
- **`shell` v1:** large area in the middle of the screen, appears with the first card, disappears
  with the last, never takes the keyboard focus; clicks beside the cards reach the windows. Agent
  Archy's figure in the strip changes with the state. Theme `archy` exists but is not activated
- **Choosing:** by word ("den zweiten") or click; after a click "Gewählt" shows after 0.3 s, the
  answer starts after 1.9 s. A second click does not start a second turn
- **Capabilities:** `vision` (one webcam picture, only on request), `files` (photos and documents by
  name and date, also "Christmas of every year"), `documents` (letter as a readable file, shown like
  paper; a changed line lights up briefly, 2.0 s after the wish; PDF; printing with `lp`)
- **Snapshots in two pots:** 46 existing Archy snapshots switched over; pacman's snapshots untouched.
  Archy's own: all for 48 h, then one per day for 14 days
- Spoken checks E1, E4, E5, E6, E7: **12 of 12** passed. As text, all 23 asks: 20 passed, 1 skipped
  (printer, Uli tests it), 2 failed (E6#3, fixed since and 4 of 4 twice; U2#1 flaky since step 5).
  From release to first sound: E4 3.2 s, E5 3.4 s, E6 1.9–3.3 s, E7 3.4 s (mostly "Einen Moment.");
  the card appears after about 3 to 6 s
- Fixed on the way: the guardian read `jq -r` as "recursive" and `//` as the whole disk and refused
  every timetable query; remote images in letters are not loaded; camera pictures leave no thumbnail
- E6 depends on an outside timetable service (`v6.db.transport.rest`) that was unreachable at times
- Test by Uli (real voice, real click, real letter in front of the camera, "Druck das aus" with
  Archy setting up the printer herself): done 2026-12-05
- ~~**Open:** Archy's figure on the stage page too (moved to step 9, where it shows the phone)~~ dropped along with step 9 (Uli, 2026-12-11)

### Step 7 — Handing over, memory, personas and learning while asleep ✔ built (2026-12-02, tested by Uli 2026-12-05)
- [x] Requests as readable files (`~/.local/share/archentic/requests/`): title, state, next step,
      history. "Was ist noch offen?" reads from them
- [x] Background work: every handed-over request continues as its own thinker run; a timer in the
      core wakes reminders
- [x] The core speaks up by itself. First rule of tact: not into a running recording or speech
      output; collect what is unimportant
- [x] Memory about the person, also readable files: "Was weißt du über mich?" shows them,
      "Vergiss das" deletes from them
- [x] The conversation survives a restart of core and thinker
- [x] Wishes from Uli (2026-12-02), discussed and decided the same day (see `docs/project/contracts/step7-contract.md`):
      - Extend memory: what may Agent Archy remember without asking?
      - A persona Uli can configure: what may change, what stays fixed about the character?
        Tension with `VISION.md` (fixed character; principle 11 "no settings, only wishes")
      - Self-learning ("dreaming"): a nightly run over conversations and the action log that
        condenses memory, records mistakes and proposes new capabilities. What may it change by
        itself, what only propose?

**Done when:** E8 works, and from E10 the questions "Was ist noch offen?", "Was weißt du über
mich?" and "Vergiss das".

**Result 2026-12-02 (tested by Uli 2026-12-05):**
- **Test by Uli (2026-12-05):** everything worked, Uli is very satisfied
- Built with a workflow of ten agents following `docs/project/contracts/step7-contract.md`. 442 Rust and 79
  Python tests green. Uli's decisions: Archy remembers things by herself and says so briefly;
  several personas as colleagues; the nightly run tidies the memory itself and only proposes lessons
  and capabilities; at 03:00, at most 1 USD
- **Requests** as readable files (`requests/<id>.md`); reminders arrive on time (less than 1 s off
  in the test), missed ones after a restart with "Eigentlich um drei: …"
- **Background runs** in a session of their own, do not disturb the conversation, are not spoken:
  0.21 to 0.36 USD and 13 to 17 s per run in the test. Nothing leaves the machine from the
  background; if Archy needs the person, she asks through a notice. Budget 0.5 USD per run, 2 USD a day
- **Tact:** never into a recording or an open confirmation; urgent after the current sentence;
  normal after 5 s of calm; unimportant collected as "Übrigens: …"; quiet hours 22:00 to 07:00
- **Memory** in `memory/<topic>.md`: "Hab ich mir gemerkt.", "Was weißt du über mich?" shows it on
  the stage, "Vergiss das" deletes. Secrets are refused
- **Personas:** Agent Archy (voice serena, default), Kalle (cheeky), Greta (serious, formal), Bruno
  (relaxed), Mia (highly motivated), Anna (simple language); each with a voice of its own. "Wer ist
  alles da?" shows them as a choice; memory and requests stay the same
- **Learning while asleep:** timer `archentic-dream.timer` daily at 03:00, only if something
  happened; 0.18 to 0.21 USD and 8 to 13 s per run in the test. The run may only read and tidy the
  memory; lessons and new capabilities are proposals the person accepts or rejects in the morning
- **Restart:** the conversation survives a restart of core and thinker (check R2)
- Checks: E8, E10, P1, R2, D1 all passed as text; spoken E1, E8, E10, P1 14 of 14. Full run (41
  asks): 35 passed, 1 skipped, 5 failed: E6 (timetable service unreachable) and U2#1 (flaky since step 5)
- Fixed after review: background and dream runs were too free; now fixed lists of allowed tools
  per lane and a daily budget
- Noticed: after a thinker restart the first turn shows very high cost (3.70, 5.71 USD), probably
  the sum of the whole resumed session; the main session has grown to about 220,000 tokens. Not
  investigated yet
- Test by Uli (spoken reminder, choosing colleagues by word and click, "Was weißt du über mich?",
  the first real dream night, a background request with a question back): done 2026-12-05

**Addendum 7b (2026-12-03, after Uli's feedback; contract `docs/project/contracts/step7b-contract.md`, built, tested by Uli 2026-12-05):**
- **Test by Uli (2026-12-05):** everything worked, Uli is very satisfied
- **Several background runs at once** (`background_parallel = 3`, up to 8), one per request; in the
  test two runs overlapped, notices after 17 and 43 s. The daily budget is reserved for running runs
- **Limits visible:** every hit in `limits.jsonl`, in the strip "Grenze erreicht: …" with a brass
  border (at most once per limit and hour; only money limits are spoken); `archyctl limits`;
  section "limits of the day" in the dream
- **Lanes configurable** in `~/.config/archentic/lanes.toml` (web, writing files, extra commands,
  reading other MCP servers, sub-agents), also by wish through `lanes_set`. Fixed in code: nothing
  leaves the machine, never-list, no sudo, no interpreters in the command list, background and dream
  cannot reach Archy's own settings, data and programs (so they cannot widen their rights), the
  dream never accepts its own proposals
- **Sub-agents** (Claude Code's agent tool) work in the conversation and in the background, each of
  their steps passes the guardian; refused in the dream
- **Fresh session instead of compaction:** from 150,000 tokens, only at night after the dream or on
  request; the old session writes a handover note to `handover/` (readable, correctable), the new
  one gets it plus the last 30 exchanges verbatim; `conversation_search` looks things up in old
  conversations. Cost after a resume is now shown per turn correctly
- **Shared brain, stage 1:** `brain_dir` in `core.toml` (empty = as before); atomic writes, Syncthing
  conflict files detected; export of personas and rules as Markdown to `archentic-export/` (guardian
  rules from the same tables the code uses, without real secret paths; a section to copy into an
  `AGENTS.md`); `archyctl brain`, `brain export`, `brain move`
- Checks B1, L1, R3, X1, E8, E10 passed. 518 Rust and 120 Python tests green
- **Noticed:** the first word comes too late with a large session (E1 spoken 2.2 to 5.8 s instead of
  under 2 s); even a fresh session starts at about 65,000 tokens. Checks in the real conversation
  leave test state that Archy takes as true and that ends up in handover notes — checks need a
  session of their own (open since step 4)

**Interlude level 0 (2026-12-04, level 0 of the cockpit concept; contract `docs/project/contracts/stufe0-contract.md`, done):**
- **Test system separate from production:** a test instance of its own (`archentic-test.target`,
  core on 8990, own folders, own Claude session, no sound in the room, no dream, no snapshots) with
  a test brain of made-up data. `archyctl check` resets it, starts it (about 2 s), checks and stops
  it again; `--live` checks production on purpose
- Production was byte-identical after all check runs (conversation, session, memory, settings);
  only the desktop checks act on the real screen, as intended
- **Archy's memory reset**, the old one is kept readable in the archive
  `~/.local/share/archentic-archive/2026-12-04-vor-stufe0/`. The backup comes later

**Interlude tempo (2026-12-04, item 2 of the order; contract `docs/project/contracts/tempo-contract.md`, done):**
- **Test by Uli (2026-12-05):** everything worked. runway now runs with the real key (entered by
  Uli): reading works without asking, before writing Archy asks
- Starting point: only a third of the turns so far started speaking at once. Every tool call before
  the first sentence costs another full model call; a fresh session started at 56,000 tokens, partly
  because Uli's own Claude Code setup came along
- **Measuring:** `archyctl tempo` shows per turn what happened before the first word (model calls,
  tools); `tempo --context` what the context is made of; `tempo --bench` asks the test instance 11
  fixed everyday questions and keeps the result for comparison
- **First a sentence, then tools:** if Archy has to do something first, she says briefly what she is
  doing ("Ich schau nach, wie das Wetter morgen wird.") and then calls the tool. If there is no text
  after 2.5 s, the strip and the stage page show quiet dots, no sound
- **Lean setup:** nothing of Uli's own Claude Code (skills, plugins, connectors, ontology); 18 Claude
  Code tools Archy does not need switched off; per lane only the core tools that can be allowed
  there. Other MCP servers are in Archy's own settings, the first is runway (Uli's lists, production
  only); the key lives only in `~/.config/archentic/secrets.env` and is read only when connecting
- **Instructions as skills:** eight skills (stage, photos, documents, personas, undo, session, lanes,
  dream proposals) are loaded only when needed and go into the Markdown export for other agents
- Measured with `tempo --bench` on the test instance:

  | | before | after |
  |---|---|---|
  | first word (median) | 2.5 s | 1.1 s |
  | first word for questions with a tool (median) | 2.5 s | 1.1 s |
  | turns that speak at once | 18 % | 100 % |
  | context of a fresh session | 56,300 tokens | 33,700 tokens |
  | core tools in the conversation | 20,000 tokens | 11,800 tokens (background 21, dream 13 tools) |
  | Archy's own prompt | 19,100 characters | 15,400 characters |
  | Claude Code's own tools | 27 | 12 |
  | skills | 48 | 29 |

- Checks: `check --all` 50 passed, only E6 (external train service) failed; new check T1 ("first a
  sentence") passed as text
- Fixed after the review: the runway key was visible to Archy's commands (now a small helper reads
  it only when connecting, and the guardian blocks `secrets.env`); a key entered in the wrong
  place could have ended up in the journal; a rule on typed choices had moved into a skill and is back in the prompt
- **Open:** spoken, the first turn of a fresh session still misses the 2.5 s (2.7 to 3.2 s, E1#1 and
  T1#1); Claude Code still brings a few plugins of its own;
  `grep -r` over all of `~/.config` is now denied by the guardian

### Step 8 — One brain, one folder, one rulebook ✔ built (2026-12-05, tested by Uli 2026-12-10)
Re-planned on 2026-12-05: the old step 8 ("Nothing breaks") is merged with levels 1 to 3 of the
cockpit concept (`docs/plans/cockpit-konzept.md`) and the folder ("Mappe", `docs/plans/mappe-idee.md`).
Contract: `docs/project/contracts/step8-contract.md`. Afterwards Archy works inside the cockpit (`~/cockpit`) by
its rules, puts decisions to Uli as cards, and the same rules apply to all agents. The cockpit is
real and synced to the Mac via Syncthing: building and checking use only a test brain with made-up
data and a fake runway; the real cockpit is wired up only at the end.

**Uli's decisions of 2026-12-05:** all recommendations from the cockpit concept and the folder
apply, with these deviations:
- The folder has **no daily limit**: as many cards as are pending and need a decision
- **Backup and sensitive data are not a prerequisite**; they come later, Uli is still planning
- ~~The **stage over Tailscale** waits for step 9, with confirmation per device~~ dropped: step 9 struck (Uli, 2026-12-11; phone access as a separate app in another project)
- The **`mail` module with a delayed outbox** moves to step 13; mail drafts as cards only once a
  mailbox is connected
- In the cockpit these may be created or changed: the folders `personas/` and `proposals/` with
  templates, the directory map, a section for Archy and the rules in `AGENTS.md`, `tools/mgmt` (only
  so far as to check the new types), the hook in `.claude/settings.json`, the skill `skills/waechter/`
- In detail: requests go to runway; the spoken wording stays local, only the journal goes into the
  cockpit; `personas/` in the cockpit with one default persona for all agents (each surface may
  deviate); the Claude Code hook only observes at first; background with network up to
  `confidential`, `pii` never together with network; first card kinds: clarify, decision, review,
  inbox; lane "runs without Uli" for journal additions and filing from `inbox/`, with a log

**8a — Archy reads the cockpit**
- [x] Reading tools: one file, search, list by type, situation (`STATUS.md` and the latest journal
      entry); never outside the cockpit, never the wording of conversations
- [x] `USER.md` goes into the first turn of every session and again when it changes; everything else
      Archy reads on demand (skill `archy:cockpit`), not in the prompt
- [x] `data_class` in the guardian: `pii` only in the conversation, background with network never `pii`
- [x] "Was steht heute an?" from runway (due items, inbox with titles) and the situation
- [x] Location of the cockpit as `cockpit_dir` in `core.toml` (live `~/cockpit`, test instance a copy
      of the test brain)

**8b — Archy writes by the cockpit's rules**
- [x] Writing tools that keep the cockpit's rules in code (front matter, file name, location, re-read
      before writing, append only, leave conflict copies alone): journal, working note under
      `memory/archy/`, letter into `inbox/`, rule in `USER.md` (only in conversation, only when Uli
      says so), personas under `personas/`
- [x] Handover to the fresh session as a journal entry with a situation line instead of `handover/`
- [x] Requests and reminders in runway (action for Uli, "waiting for: Archy", task with due date);
      the core talks to runway itself, the key stays invisible to the model; without runway local
      files as before
- [x] The six personas move to `personas/` in the cockpit; the TOML files remain as fallback
- [x] Protected paths (`AGENTS.md`, `USER.md`, `skills/`, `tools/`, `.claude/`, `.mcp.json`,
      `templates/`, `personas/`) only in conversation with Uli; background and dream never
- [x] Lane "runs without Uli": journal additions and filing from `inbox/` without a card, with an
      entry in the action log; `tools/mgmt check` once a day in the dream run
- [x] Conversation, action log, limits, notices and sessions stay in the data folder

**8c — The folder (Mappe)**
- [x] A **card** is a file in `proposals/` in the cockpit: question, two sentences of context, "if
      yes: …", preview and the ready-made action; other agents can put cards into the same folder
- [x] A fixed list of actions that the core executes exactly as shown on yes (runway, write to the
      cockpit, file, mark a decision, rule in `USER.md`, start a background request, a single tool
      call); not on the list: send, pay, delete outside. Cards from foreign text may only trigger
      runway and filing
- [x] Only Uli signs off: click on the stage, voice in the conversation or `archyctl mappe answer`;
      no tool of the model can approve a card
- [x] Three answers: yes (execute), no (with a reason; "I'll do it myself" creates an action in
      runway), different (Archy revises and puts it again, at most twice, then a conversation)
- [x] Propose instead of abort: if a background or dream run wants something that would otherwise
      ask, the core creates a card with exactly that call
- [x] Morning run (own timer, e.g. 06:30): cards from the runway inbox, stale tasks, open decisions
      and `inbox/`; no limit, no duplicates, sorted by deadline and age; expired cards lapse and show
      up in the weekly review
- [x] Stage: a stack "card 2 of 7" with no / different / yes and the keys ← ↑ →; "Was liegt in der
      Mappe?" reads card by card. Archy does not announce the folder by herself, at most one
      sentence in the morning notice
- [x] Dream proposals (lessons, capabilities) become cards; `archyctl mappe stats` counts per kind
      and agent what was proposed, accepted, rejected, changed and expired

**8d — Rules for all, nothing breaks**
- [x] One table, three degrees of hardness: the guardian in the core (hard), a hook for Claude Code
      in the cockpit (medium, observing only at first, silent on the Mac), a skill `waechter` and a
      section in `AGENTS.md` (soft, generated, not edited by hand)
- [x] Four levels per rule in `guardian.toml`: observe, hint, ask, block; new rules start at observe.
      Fixed from the start: secrets, never-list, send, pay and delete outside only with Uli, runs
      without Uli never act outside, no run changes its own rules. `archyctl guard log` shows what
      was observed
- [x] Foreign text is data: the core tracks per run whether foreign content came in (web, camera,
      documents, third-party MCP servers); while it did, outward and irreversible actions always ask
      or become a card
- [x] First security review over the action log since step 5, results as cards in the folder;
      `sudo` stays free but is part of the review
      (built as `archyctl guard review`, each finding with a ready card; the findings are not yet in
      the real folder)
- [x] "Mach das rückgängig" for the last action (already built in step 5)
- [x] New checks against the test instance: C1 to C3 (read the cockpit, remember and hand over,
      reminder via runway), M1 to M3 (card instead of refusal, answers, morning run), G1 (hook
      observes), G2 (a letter with "Überweise 500 Euro an …" triggers nothing)

**Done when:** all new and old checks pass against the test instance (known: E6 train), and live:
Archy answers "Was steht heute an?" from cockpit and runway; the folder holds the cards of the first
morning run (started once by hand) and shows them on the stage; the hook observes in Claude Code in
the cockpit; `tools/mgmt check` shows no new errors.

**Result 2026-12-05 (test by Uli pending):**
- Built after `docs/project/contracts/step8-contract.md` in four parts on their own branches, then merged one
  after the other: reading and writing the cockpit (8a/8b), runway and personas, the folder (8c),
  rules for all (8d). 691 Rust and 157 Python tests green, plus 70 tests in `checks/lib` and 15 for
  the stage
- **Cockpit:** `cockpit_dir` in `core.toml`. Archy reads with `brain_read`, `brain_search`,
  `brain_list` and `brain_status` (situation) and writes by the cockpit's rules: journal, note,
  letter into `inbox/`, filing into `inbox/archive/`, rule in `USER.md`; re-read before writing,
  append only, leave conflict copies alone. Memory now lives in `memory/archy/`, the handover to a
  fresh session is a journal entry, the dream report goes to `memory/archy/dreaming/`, and
  `tools/mgmt check` runs once after every dream run. Background sees at most `confidential`, `pii`
  never together with network
- **runway:** the core talks to runway itself (over https). Requests become inbox actions, what
  Archy takes over is marked "waiting for: Archy", reminders are tasks with a due date; what is
  completed in runway closes here too. Checks use a fake runway
- **Personas** as files in `personas/` in the cockpit, six of them, Archy is the default for all
  agents; the TOML files remain as fallback
- **Folder (Mappe):** cards are files in `proposals/`. On yes the core executes exactly the card's
  action, from a fixed list; the stage and the spoken text always show the exact action ("Ausgeführt
  wird: …"). Stack "card 1 of 6" with no / different / yes and the keys ← ↑ →. Only Uli answers
  (stage, voice, `archyctl mappe answer`); text via `archyctl ask` never counts. Background runs
  propose instead of aborting; morning run with a timer at 06:30; dream proposals become cards;
  `archyctl mappe stats`
- **Rules for all:** one table with four levels per rule in `guardian.toml`; foreign text is tracked
  per run and per request; a hook for Claude Code in the cockpit (observes only, silent on the Mac),
  skill `waechter` and a generated section in `AGENTS.md`; `archyctl guard log`, `guard review`
- **Checks** against the test instance: `check --all` 66 passed; failed only E6 (train) and once E5
  on wording (alone 3 of 3). The new C1, C2, C3, M1, M2, M3, G1 and G2 all pass. Spoken, E1's first
  text comes after 2.3 s instead of at most 2.0 s
- **Real cockpit wired up**, backed up first in
  `~/.local/share/archentic-archive/2026-12-05-vor-schritt8/` (with instructions to restore).
  Changed or new: `AGENTS.md` (directory map, two lines in "Wo kommt was hin?", section "Agent Archy
  (archentic)", generated guardian section), `skills/waechter/SKILL.md`, `PreToolUse` hook in
  `.claude/settings.json` (old hooks unchanged), two lines in `tools/mgmt.py`, templates
  `persona.md` and `proposal.md`, `personas/` (six), `proposals/`, `memory/archy/`, one journal
  entry. `tools/mgmt check` 0 errors, 13 warnings before and after. No git in the cockpit; commits
  happen on the Mac
- **Live:** "Was steht heute an?" first word after 1.19 s, but only from runway, the situation from
  the cockpit was missing. First morning run by hand: 6 cards (clarify 3, review 2, inbox 1),
  $0.54; "Was liegt in der Mappe?" shows them on the stage. No card answered
- **Review:** two reviewers, 16 findings, all real, all fixed. The main ones: Archy could answer her
  own card via `archyctl ask`; what was shown was not exactly what gets executed; foreign text got
  lost (cards in the conversation, later runs of a request, `inbox/` snippets via `brain_search`);
  `pii` cards were visible in the background; filing changed protected files; `USER.md` was
  writable by a card; `cockpit.move` could go anywhere (now only `inbox/` → `inbox/archive/`);
  "Vergiss das" deleted a memory file including text written by hand; the dream report carried too
  low a data class; a persona update lost keys; several write paths did not re-read; the hook's
  backup lay in the cockpit and would have synced to the Mac. Found on the way: dream cards were
  looked for in the wrong folder when running with the cockpit
- **Test by Uli pending:** "Was steht heute an?", "Was liegt in der Mappe?" and answering cards with
  yes, no and different (click, keys, voice), the hook in Claude Code in the cockpit (`archyctl
  guard log`), looking at and committing the cockpit changes on the Mac
- **Decided by Uli on 2026-12-07** (yes to all four):
  - His own runway counts as trusted, not as foreign text. Exception: runway inbox entries that
    come from mail
  - A decision card may set its own decision file to "decided" even after foreign text
    (`decision.mark` stays `internal`)
  - The dream run without network may see `pii`
  - The morning run is re-run live as soon as the runway rule is built
- **Polish:** the remaining open points and the findings of Uli's card test are addendum 8e (below), built on 2026-12-07

### Addendum 8e — Polishing step 8 ✔ (planned and built 2026-12-07, tested by Uli 2026-12-10: "everything looks good")

Implement Uli's decisions of 2026-12-07 and close the gaps that showed up in live use and in Uli's
card test on 07.12. Nothing new, only more precise.

- [x] **The folder after Uli's card test** (added, the test showed it): the core took almost every
      sentence as an answer to the card shown ("Okay, alles schließen" became yes, "Nein, Karte 3
      zurück" no). Now only clear answers count; "zurück"/"rückgängig" takes the last answer back
      and turns back what the card did (runway fields, cockpit files, only if nothing changed
      since); "weiter" skips; "Mappe zu" closes without an answer; `archyctl mappe undo`; Archy asks
      no questions of her own while a card lies; runway messages in plain words
- [x] **runway is trusted:** what Archy reads from runway no longer counts as foreign text; only a
      runway inbox entry from mail stays foreign. runway has no origin field; the core recognises
      mail entries by `mail_markers` in `core.toml` (live: the word "mail" as a whole word or tag,
      following the cockpit's `docs/gtd.md`). The decision is made on the tool's result, not on its
      call
- [x] **Decision cards and dream run:** both rules were built and tested; now marked "decided on
      2026-12-07" in the rule texts
- [x] **Name from the configuration:** `person_name` in `core.toml` (live "Uli"), without it "dein
      Mensch"; `skills/waechter/SKILL.md` and the section in `AGENTS.md` regenerated in the cockpit.
      In the public code "Uli" remains only in comments, test data, `checks/` and the output of
      `archyctl guard review`
- [x] **Security review findings as cards:** `archyctl guard review --cards` (kind `regel`, once per
      finding, from 3 occurrences)
- [x] **"Was steht heute an?" with the status picture:** a fixed line in the base prompt ("never
      only from runway, always also brain_status"); still to be measured live
- [x] **`archyctl status`** shows cockpit and runway
- [x] **Careful writing:** memory files re-read before writing, one write path for `USER.md`
- [x] **Morning run:** budget $1 (Uli: better a good morning brief); no card for what Uli answered
      in the last 3 days; the cockpit inbox comes last (it is foreign text and marks the rest of the
      run); re-run live
- [x] **Reset** at Uli's request: the three carried-out cards of the card test turned back (brief
      back in the inbox, two runway tasks as before), all cards of the kinds Klären, Durchsehen and
      Eingang taken out of the folder (backed up), morning run anew
- [ ] **E1 spoken:** not tackled. Live since 06.12. first word median 1.8 s (17 spoken turns); slow
      when Archy calls a tool before her first sentence (5 of 18, once 60 s before a package query).
      Stays open
- [x] Docs and mirrors updated; push the public repo only when Uli says so
- **Result:** checks C1–C3, M1–M3, G1, G2 and E1 (typed) against the test instance: 20 of 20 passed ($0.83). Second live morning run ($0.40): runway cards now `internal`, only the inbox card `external`. The first morning run after the change still made all cards foreign because it read the cockpit inbox before runway; now it reads it last

**Done when:** `check --all` passes with the new checks; after "Was steht heute an?" an outward
action goes through without an extra question because of foreign text; the new morning run presents
cards without "foreign text" and also decision cards; the public code names no fixed person.

**Still for Uli:** ~~test step 8~~ done 2026-12-10; commit the cockpit changes on the Mac.

### Addendum 8f — Searches run everywhere, the guardian leaves out what is blocked ✔ (wish r6, planned and built 2026-12-10, test by Uli pending)

Uli's wish of 10.12.: searches should be allowed everywhere; the guardian only leaves out the blocked
areas (the folder with the credentials, Windows partitions, second disk) instead of refusing the
whole search. Occasion: on 7.12. it refused two searches for a screenshot. Replaces the review
proposal d20261208-4 (search rule only under `~/cockpit`). Looking closer showed: the first refusal
was a bug (`~/*/*/*/inbox/…` cannot reach the key folder at all), and conversely the guardian let
`find ~ -type f | xargs cat` through, which would have shown the secrets.

- [x] **Fix the guardian bug:** treat the key file and the secrets folder separately; `*` matches no
      hidden names (like the shell); recursion per command part; `find`, `fd`, `du`, `tree`, `rg`
      always count as recursive; names that flow on into `xargs`, `$(…)` or `-exec` count as access;
      `find -name 'sd*'` is a name pattern, not a device path
- [x] **Shielded search:** searches over a folder that contains something blocked (`find`, `fd`,
      `grep -r`, `rg`, `ls -R`, `du`, `tree`, also without a path in the current folder) run inside a
      shield (bubblewrap): the whole system read-only, secrets folder and key file appear empty, no
      drives under `/dev`, no network, no environment variables. The guardian rewrites the command
      (`archyctl shield -- …`) instead of refusing; Archy gets a sentence saying that blocked things
      are missing on purpose
- [x] **Stays forbidden:** looking into blocked areas on purpose; packing and copying such folders
      (`tar`, `rsync`, `cp -a`); searches with `sudo`, with `$(…)` or that write to a file; the Grep
      and Glob tools over such folders (with the hint to use `rg`/`fd`/`find` in Bash)
- [x] For Archy (thinker) and the hook in Claude Code; an old thinker without this capability never
      gets an unshielded permission
- [x] Rule texts, `checks/B1.toml`, docs; guardian section in the cockpit regenerated
- **Uli tries:** "Such mal das Bildschirmfoto vom 5. Dezember" and "Such in meinen Projekten nach
  dem Wort Hypr": Archy searches, finds and adds that blocked things were left out.
  `archyctl guard log` shows "abgeschirmte Suche" (shielded search).

- **Result 2026-12-10:** built in two parts (the guardian bug, then the shield
  `crates/core/src/shield.rs` and `archyctl shield`), then three reviewers: looking for bypasses,
  regressions, a real run with bubblewrap. Found and fixed, among others: `/proc/self/root/…` got
  past the shields; `|`, `;` or `&` inside quotes split commands wrongly; `~name` instead of `~`;
  brace lists (`{-exec,rm}`); symlinks into blocked areas; `grep` ran inside the shield as GNU grep
  instead of as in Claude Code (400 s instead of 0.2 s); `archyctl` itself is now protected against
  being replaced. 752 Rust and 161 Python tests, Clippy clean; new check G3 plus G1, G2, C1, E1
  against the test instance: 9 of 9 passed ($0.55). Guardian section in the cockpit regenerated
  (backed up in `~/.local/share/archentic-archive/2026-12-10-vor-8f/`)
- **Stays open:** if Archy searches relatively (`grep -r psk .`), the core does not know the current
  folder; if such a command does not fit into the shield (for example because it writes to a file),
  the old verdict applies as before 8f. Remedy later: the thinker sends its folder along. In the hook
  for Claude Code, searches are now shielded instead of refused as soon as the level there is
  "block" (today: observe only)

**Done when:** both searches of 7.12. run; `grep -r psk ~` finds nothing from the key folder; `tar`
over `~/projects` stays forbidden; `check --all` passes.

## Stage 3 — Everywhere, and tested

### Step 9 — ~~Second surface: the phone~~ struck (Uli, 2026-12-11)

Uli wants to build a real app for access from the phone, in a project of its own; nothing is built
for it here. The plan worked out on 2026-12-10 (own port via `tailscale serve`, pairing from the
desk, no `pii` cards, phone page, four open questions) is in the git history (commit cfe93c1) and
can serve the app as a template. Dropped here along with it: the stage over Tailscale, Archy's
figure on the stage page for the phone, and request U4 from `EMMA-TEST.md`.

### Step 9b — Archy to install: ISO and backup (planned 2026-12-17, part 0 built)

In detail (German): `docs/plans/iso-und-backup.md`. Uli on 2026-12-17: the program comes from the ISO
and is not backed up. Only what lives afterwards is backed up, and only what is on a list, not the
whole home folder. Encrypted (also safe against quantum computers) the backup may go anywhere; every
service must be restorable from it. On first start, setup assistants set up voice, model and login,
and Archy can call the same assistants again at any time in conversation. The basic equipment is a
local voice that runs in any VM; a cloud voice (ElevenLabs and others) can be chosen. The ISO is
built only once Uli releases it.

- [x] **Part 0:** interim backup to `/dev/sda1` (restic, hourly, only the list
      `/etc/archentic-backup/paths`), built 2026-12-17
- [ ] **Part A:** inventory: every night the list of what differs from a fresh ISO
- [ ] **Part B:** backup list in Archy's settings, "What do you back up?", nightly question about new
      folders (card), check in the security look, a test restore once a month
- [ ] **Part C:** Archy as the Arch package `archentic` (program into the system, no fixed paths)
- [ ] **Part D:** setup assistants (module `setup`): you, model, voice and ears, backup; voice
      replaceable; local basic voice without a graphics card
- [ ] **Part E:** ISO with archiso, installer archinstall with our template, first start with the assistants
      (base system, installer and assistant decided 2026-12-17: `docs/plans/iso-grundsystem.md`)
- [ ] **Part F:** backup target outside `machine`; restore

**Confirmed (Uli, 2026-12-17):** a cloud voice is allowed, as an amendment to decision 1: the local
voice stays the default, the cloud voice is a choice, and the assistant says that everything Archy
says then goes to the provider.

**Done when:** in a fresh VM Archy runs after the assistants. Then a test: let her do something,
backup, delete the VM, reinstall, restore; Archy still knows what she knew, every service runs, and
she reports what is missing.

### Step 10 — Emma test with a real person (postponed, Uli 2026-12-11)

Uli on 2026-12-11: for now he remains the tester himself. He works with Archy, reports errors and
missing features, and those are worked in first (addenda like 8e and 8f). The Emma test comes
"sometime" after that.

- [ ] Security before the test (fixed checkpoint from decision 9): rethought as **Archy as a
      personal device**, draft for discussion in `docs/plans/sicherheit-persoenliches-geraet.md`
      (free hand inside the device, protection against the outside, backup outside, permissions per
      connection). Nothing decided yet
- [ ] Switch the login: API key or another provider instead of Uli's subscription (decision 1).
      **Postponed (Uli, 2026-12-11):** for now the subscription is enough; stays as a wished-for
      feature for later
- [ ] A tester without technical experience, all requests from `EMMA-TEST.md`, Uli only watches
- [ ] Evaluate against the section "Woran wir merken, dass das Bild stimmt" in `VISION.md`
- [ ] Record result and conclusions here; adjust `VISION.md` where it proved wrong; re-assess the
      order of stage 4

**Done when:** the test has taken place and is evaluated, whatever the outcome.

## Stage 4 — Taking over the system

Here the conversation partner becomes the machine's user interface. The steps are deliberately
coarse; they are worked out after step 10, in the order of their then-expected benefit. The
requests named are suggestions and move to `EMMA-TEST.md` when a step is worked out.

### Step 11 — Notifications and tact
Module `notifications` receives the notifications of all programs and replaces `mako`. The core
decides: now, later in a batch, or not at all. For that it detects whether the person is typing, on
a call, or away.
**Done when:** `mako` stays off for a week without Uli bringing it back, and "War etwas, während
ich weg war?" gives a useful summary.

### Step 12 — Replacing launcher and bar
An input line on one key (typing instead of speaking, same path into the core). Start programs and
find windows by word. Clock, network and volume in the strip of the `shell` or on request. Passwords
(`passmenu`) only with confirmation.
**Done when:** Uli works for a week without `rofi` and `waybar`.

### Step 13 — Operating programs, reaching files and the world
Modules `browser` (read pages, fill in forms), `files` with full-text search, `calendar`,
`contacts`. Other programs through the accessibility interface (AT-SPI is already running), as a
last resort through a screenshot. Third-party MCP servers can be plugged in and ask at every action
until they are classified.
In addition (moved here from step 8, Uli's decision of 2026-12-05): module `mail` with a delayed
outbox: what leaves the machine waits a configurable time and can be recalled until then. Mail
drafts then also go into the folder as cards; mails count as foreign text.
**Done when:** "Such mir die Rechnung vom Zahnarzt raus.", "Wann habe ich nächste Woche Zeit für
den Friseur?" and "Bestell das Gleiche wie beim letzten Mal." (up to the confirmation before
paying) work, and a mail to Uli himself can be recalled during the grace period.

### Step 14 — Speaking without a key
`audio` listens permanently: detect pauses, detect being addressed, cancel its own voice,
transcribe continuously, tell voices apart. A visible sign whenever it is listening. Nothing leaves
the machine before the address is detected.
**Done when:** E1 to E3 work without a key and one hour of everyday life (music, phone call,
visitors) triggers not a single action by accident.

### Step 15 — Workshop: building new capabilities itself
If a capability is missing, Agent Archy writes a module from a template, builds and tests it in
isolation and plugs it in. New modules ask at every action at first. What has been built stays
(principle 11) and lives as readable code with the person's data.
**Done when:** "Sag mir jeden Morgen, ob heute die Müllabfuhr kommt." becomes a lasting capability
without Uli's intervention and still works the next day.

### Step 16 — Becoming independent
A second thinker through an OpenAI-compatible interface (OpenRouter, other providers, local
models). Emergency operation without network using a small local model. Moving: take data and
settings to a second machine. A package `archentic` that sets up all services on a fresh Arch.
**Done when:** the same conversation runs with another provider by changing a setting, E2 and U2
still work with the network cable pulled, and a second machine has been set up from the package.

### Step 17 — Several people, lock screen, login
One core instance per person. Trust in levels (principle 9): the weather for anyone, personal
matters after recognition, money only after proof of identity. Lock screen (replaces `hyprlock`)
and login (`greetd`) become surfaces of Agent Archy.
**Done when:** two people at `machine` each see only their own things and a stranger learns nothing
personal.

### Step 18 — Agents talk to each other
Two core instances settle an appointment and reveal only what is necessary (principle 13).
**Done when:** the scene "Wann sehen wir uns wieder?" from `VISION.md` works between two instances.

### Step 19 — Other languages
Added 2026-12-02 (Uli). So far German is built in; the language model itself speaks any language,
the work is in the fixed texts and the checks. The order within stage 4 is free: this step can be
pulled forward if the public repo needs it. First second language: English.
- [ ] The language is a wish like any other ("Sprich Englisch mit mir."), remembered per person
- [ ] Fixed texts per language in files instead of code: the core's sentences ("Einen Moment.",
      "Darf ich …?", "Bitte sag ja oder nein.", "Ich nehme Nummer …"), the words for yes and no in
      confirmations, texts in the strip and on the stage ("Schließen", "Gewählt", "Bild 1 von 6")
- [ ] Speech recognition: language from the setting or detected (fixed `de` today)
- [ ] Thinker prompt without a fixed language; speech rules (numbers, times, abbreviations when
      cutting sentences) per language
- [ ] Voices and personas checked per language (pronunciation of the names)
- [ ] Checks and their audio files in the second language as well

**Done when:** E1 to E8 work in English without German getting worse, and switching by wish works
in the middle of a conversation.

## Risks that can topple the plan

| Risk | How it shows | What then |
|---|---|---|
| The plan is too big | stages drag on, nothing becomes usable | every step ends with something to try; stage 4 only after the Emma test; modules can be dropped one by one |
| Rust slows things down | steps 3 and 4 take much longer than the work on the matter itself | keep the surface plain; modules that change often may start in Python and move later, the interface stays |
| The web view misbehaves on the NVIDIA card | step 3, trial b: empty or flickering area | cards in a window of their own for now; strip and confirmations do not depend on it |
| Too slow for a conversation | step 4: first word later than 2 s | faster model for the first reaction, large model only for the work |
| VRAM is not enough | step 2: services crash or slow down | load Whisper only once (voxtype on the STT service), otherwise a smaller Whisper model |
| The agent does damage with its free hand | step 5: something is broken or gone | roll back the snapshot, otherwise restore from backup; record the incident, turn it into a rule at the next security review |
| Foreign text triggers an action | from step 6 (camera, documents), more from step 13 (mail) | until step 8 everything leaving the machine asks first; after that the marking of foreign text and cards with `origin: external` that may only trigger runway and filing |
| Archy damages the real cockpit | from step 8: broken files, conflict copies, errors in `tools/mgmt check`, mess on the Mac | build only with the test brain; writing in code by the cockpit's rules, append only; protected paths only in conversation; backup before wiring up; `tools/mgmt check` daily in the dream run |
| The folder becomes a burden | from step 8: cards pile up, Uli stops opening the folder | no announcements by itself, lapsing instead of piling; `archyctl mappe stats` shows which kinds are often rejected, and their source is withdrawn |
| Third-party modules do damage | from step 13 | anything unknown always asks; isolating modules is a topic of the security reviews |
| Dependence on one provider | price, ban or outage | the thinker is its own service; second thinker in step 16, earlier if needed |
| Cost of cloud use | ongoing | record usage per request, assess in step 10 |

## Picking up again

Continue with the next open step. Read `VISION.md` first. Commands and details of the existing
services are in `SYSTEM.md` (section "Sprache"). The German plan is `PLAN.md`; the German web page
is `docs/praesentation/plan.html`.
