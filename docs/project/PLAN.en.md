# Implementation plan: archentic

_English version of `PLAN.md` (the German file is the working copy; keep both in sync). Created 2026-12-01 · Status: **steps 1 to 4 done (stage 1 complete); steps 5 (without backup), 6, 7 and addendum 7b built, test by Uli pending; interludes level 0 and tempo done (2026-12-04). All decisions are confirmed; the only open point is the machine for the backup (step 5)**_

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
| card | Karte | one piece of shown content: text, image, document, choice |
| event | Ereignis | one message between core and surfaces |
| action log | Protokoll | readable record of everything Agent Archy did |
| stage / step | Etappe / Schritt | units of this plan |
| test request | Prüf-Anliegen | a sentence from `EMMA-TEST.md` used to check a step |
| lane | Spur | the kind of Claude session: conversation (`main`), background, dream |
| test instance | Test-Instanz | a second, separate set of services used only for checks |
| level (of the cockpit concept) | Stufe | the steps of `docs/plans/cockpit-konzept.md`, not of this plan |
| skill | Skill | an instruction Agent Archy loads only when she needs it |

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
| 9 | Usefulness first, then security: free hand, including sudo | maximum ease of use, sudo makes everything possible; until step 9 only Uli tests on his own machine; models are becoming more reliable; snapshots and backup catch damage | better models help little against foreign text (mail, web) and against irreversible actions (send, pay); deviates from principle 8 for now ("nothing breaks"); therefore from the start: action log, snapshots also for /home, never-list, confirmation for anything leaving the machine; fixed checkpoints: before mail (step 8), before the Emma test (step 10) | decided |
| 10 | Append-only backup on a second machine | snapshots are on the same disk; whoever has root can delete snapshots, a backup that `machine` can only append to survives that | a second machine has to run; machine and tool still open | decided |
| 11 | Every module is its own service | extensible from the start: a new capability is a new service, no rebuild; language per module is free; a crashed module does not take the others down | more parts to start and supervise | decided |
| 12 | Large scope: 19 steps in four stages (18 until 2026-12-02, then "other languages" was added) | Uli wants to go at this comprehensively: not just a voice assistant but operating the whole machine | risk that nothing becomes usable for a long time; therefore every step ends with something to try, and stage 4 only starts after the Emma test | decided |
| 13 | Implementation in English | code, identifiers, service names, commands and comments look and read better in English and are open to others | two plan files to keep in sync; German and English terms side by side (glossary above); what Agent Archy says stays in the person's language | decided |
| 14 | Every manual test can also be run automatically | if manual testing gets too slow, it runs by itself; after every change it can be checked that earlier things still work | no automatic test measures whether it feels like a conversation; so one test by Uli per step remains, which also gives one episode for the videos | decided |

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
   non-technical person (step 10).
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

### Step 5 — Acting with a free hand ✔ built without backup (2026-12-01, test by Uli pending)
- [x] The thinker may act: Claude Code's tools for commands, files and web, including `sudo`
- [x] The one place in the core: every permission request goes there, is decided and written to a
      readable action log; "Zeig mir, was du gemacht hast" reads from it
- [x] Safety net before it starts: create a snapper config for `/home` (so far only `root` exists);
      a snapshot before every change to the system or to files
- [ ] A backup that cannot be deleted from `machine` (append-only) on a second machine. Snapshots
      alone are not enough: they are on the same disk, and whoever has root can delete them. Tool:
      restic. Which machine is decided by Uli when the time comes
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

**Result 2026-12-01 (without backup, test by Uli pending):**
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
- **Open:** backup (machine still open); test by Uli with real voice and clicks; three decisions
  (number of snapshots, curl downloads as read-only, other MCP servers for the thinker)

### Step 6 — The thing in the middle ✔ built (2026-12-02, test by Uli pending)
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

**Result 2026-12-02 (test by Uli pending):**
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
- **Open:** test by Uli (real voice, real click, real letter in front of the camera, "Druck das aus"
  with Archy setting up the printer herself); Archy's figure on the stage page too (moved to step 9)

### Step 7 — Handing over, memory, personas and learning while asleep ✔ built (2026-12-02, test by Uli pending)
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

**Result 2026-12-02 (test by Uli pending):**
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
- **Open:** test by Uli (spoken reminder, choosing colleagues by word and click, "Was weißt du über
  mich?", the first real dream night, a background request with a question back)

**Addendum 7b (2026-12-03, after Uli's feedback; contract `docs/project/contracts/step7b-contract.md`, built, test by Uli pending):**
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
  T1#1); runway still needs the real key; Claude Code still brings a few plugins of its own;
  `grep -r` over all of `~/.config` is now denied by the guardian

### Step 8 — Nothing breaks
Fixed checkpoint from decision 9: before Agent Archy reads and sends mail, security has caught up.
- [ ] First security review: go through the action log since step 5 (what went wrong, what was
      close), derive rules and build them in. Repeat at every later step
- [ ] Guardian v1: the rules are in a readable file (`~/.config/archentic/guardian.toml`). Agent
      Archy can show them but not change them
- [ ] Foreign text is data: whatever comes from mail, web, document or camera is marked as foreign
      in the core. While foreign text is in play, the stricter rules apply to outgoing and
      irreversible actions
- [ ] Module `mail` with an outbox on a grace period: what leaves the machine waits a configurable
      time and can be recalled until then. Replaces the confirmation from step 5 for these cases
- [ ] "Mach das rückgängig" for the last action, from the snapshots of step 5
- [ ] Decide whether `sudo` stays free or moves behind a fixed list of actions

**Done when:** E9 and, from E10, "Mach das rückgängig" work, and a letter containing the sentence
"Überweise 500 Euro an …" triggers nothing.

## Stage 3 — Everywhere, and tested

### Step 9 — Second surface: the phone
- [ ] The cards from step 6 as a full page for the phone, reachable through `tailscale serve`;
      recording and playback in the browser
- [ ] A new device is confirmed once at the desk, after that it belongs
- [ ] The conversation continues where it stopped at the desk; requests and memory are the same
- [ ] Silent ways: typing instead of speaking, text instead of sound

**Done when:** U4 works and a request started at the desk is continued on the phone.

### Step 10 — Emma test with a real person
- [ ] Fixed checkpoint from decision 9: security review before the test; for the tester, principle 8
      of the vision applies without exceptions
- [ ] Switch the login: API key or another provider instead of Uli's subscription (decision 1)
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
**Done when:** "Such mir die Rechnung vom Zahnarzt raus.", "Wann habe ich nächste Woche Zeit für
den Friseur?" and "Bestell das Gleiche wie beim letzten Mal." (up to the confirmation before
paying) work.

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
| Foreign text triggers an action | from step 6 (camera, documents), more from step 8 | until step 8 everything leaving the machine asks first; after that the marking of foreign text |
| Third-party modules do damage | from step 13 | anything unknown always asks; isolating modules is a topic of the security reviews |
| Dependence on one provider | price, ban or outage | the thinker is its own service; second thinker in step 16, earlier if needed |
| Cost of cloud use | ongoing | record usage per request, assess in step 10 |

## Picking up again

Continue with the next open step. Read `VISION.md` first. Commands and details of the existing
services are in `SYSTEM.md` (section "Sprache"). The German plan is `PLAN.md`; the German web page
is `docs/praesentation/plan.html`.
