# What archentic can do today

This page lists what the software really does today, grouped by what you would want from it.
Every feature below is built, running and covered by an automated scenario check or by unit tests;
nothing here is a promise. Planned things are collected in one short section at the end.

For each feature you get:

- **What** it does, in one sentence.
- **Say:** an example of what you would say to Agent Archy. She speaks German today, so the
  examples are German with an English translation.
- **Where:** the component that implements it (paths relative to the repository root).
- **Check:** the id of the scenario check in [`checks/`](../checks/) that exercises it. Each check
  is a TOML file with real requests and the expectations they must meet, run with
  `archyctl check <ID>` against a separate test instance (see [`checks/README.md`](../checks/README.md)).

> All voice timings and costs on this page were measured on the author's own computer
> (a desktop PC with an 8 GB GPU) with `claude-opus-5-5`. Your numbers will differ.

## Contents

- [The big picture](#the-big-picture)
- [Talking and listening](#talking-and-listening)
- [Answering fast](#answering-fast)
- [The stage](#the-stage)
- [Desktop control](#desktop-control)
- [Questions about the system, and repairs](#questions-about-the-system-and-repairs)
- [Trains](#trains)
- [Camera](#camera)
- [Finding photos and documents](#finding-photos-and-documents)
- [Letters and documents](#letters-and-documents)
- [Reminders and work in the background](#reminders-and-work-in-the-background)
- [Notices with tact and quiet hours](#notices-with-tact-and-quiet-hours)
- [Memory you can read and edit](#memory-you-can-read-and-edit)
- [Personas with their own voices](#personas-with-their-own-voices)
- [Nightly look-back ("dreaming")](#nightly-look-back-dreaming)
- [Sessions, restarts and handover](#sessions-restarts-and-handover)
- [Limits and usage](#limits-and-usage)
- [Safety: guardian, snapshots, undo and the action log](#safety-guardian-snapshots-undo-and-the-action-log)
- [Other MCP servers](#other-mcp-servers)
- [The shared brain: Markdown export](#the-shared-brain-markdown-export)
- [A shared cockpit, the Mappe and rules for all agents](#a-shared-cockpit-the-mappe-and-rules-for-all-agents)
  (the cockpit, the task list, the Mappe, rules for all agents)
- [Planned](#planned)

## The big picture

archentic is a set of small services. The **core** routes events between the surfaces you see and
hear and the **thinker** (Claude Code, driven through the Claude Agent SDK). Every tool call the
thinker wants to make goes to the core's **guardian** first and is written to the action log.
Capabilities (desktop, camera, files, documents) are separate MCP servers that the core plugs in
at run time.

```mermaid
flowchart LR
    you((You)) -- talk key, voice --> audio[audio<br/>PipeWire]
    audio -- speech --> stt[stt<br/>whisper.cpp]
    audio -- sentences --> tts[tts<br/>Qwen3-TTS]
    audio <-- events --> core
    shell[shell<br/>strip + stage] <-- events --> core
    browser[stage page<br/>in a browser] <-- events --> core
    archyctl[archyctl<br/>command line] <-- events --> core
    core[core<br/>conversation, guardian,<br/>stage, requests, memory, Mappe] <-- events --> thinker[thinker-claude<br/>Claude Code]
    thinker -- MCP --> core
    core -- MCP --> desktop[desktop]
    core -- MCP --> vision[vision]
    core -- MCP --> files[files]
    core -- MCP --> documents[documents]
    core -. files .-> cockpit[(cockpit<br/>Markdown folder)]
    core -. MCP .-> runway[(task list<br/>server)]
```

The cockpit and the task-list server are optional (see
[the last feature section](#a-shared-cockpit-the-mappe-and-rules-for-all-agents)); without them
everything else works from the files in the data folder.

A spoken turn looks like this:

```mermaid
sequenceDiagram
    participant P as You
    participant A as audio
    participant C as core
    participant T as thinker
    P->>A: hold talk key, speak, release
    A->>A: speech to text (stt)
    A->>C: ask (source: voice)
    C->>T: think (with context, persona, memory)
    T-->>C: first sentence (before any tool)
    C-->>A: speak sentence by sentence (tts)
    T->>C: permission request for a tool
    C->>C: guardian decides, snapshot if it changes something
    C-->>T: allow / deny
    T-->>C: rest of the answer, stage cards
    C-->>P: voice, strip and stage
```

## Talking and listening

### Push-to-talk

- **What:** Hold a key, speak, let go; Agent Archy answers aloud, sentence by sentence, while the
  next sentence is already being synthesised.
- **Say:** „Wie spät ist es in New York?“ (*What time is it in New York?*)
- **Where:** [`crates/audio`](../crates/audio/) (PipeWire recording with a 300 ms pre-roll so the
  first syllable is never cut, playback queue), [`services/stt`](../services/stt/) (whisper.cpp,
  `large-v3-turbo`, OpenAI-compatible HTTP), [`services/tts`](../services/tts/) (Qwen3-TTS,
  OpenAI-compatible, streamed). You bind a key in Hyprland so that pressing it runs
  `archyctl talk start` and releasing it runs `archyctl talk stop`
  ([`crates/archyctl`](../crates/archyctl/); the binding is shown in [operations](operations.md)).
- **Details:** silence or a too-short recording gives „Nichts verstanden“ (*Didn't catch that*);
  no microphone gives „Ich höre kein Mikrofon.“ (*I can't hear a microphone.*). A recording is cut
  off after `max_record_s` (60 s by default); only that much is transcribed. Pronunciation fixes live in `audio.toml`
  (`[pronounce]`, e.g. „Archy“ → „Artschi“). Settings: [`config/audio.example.toml`](../config/audio.example.toml).
- **Check:** `E1` (with `--audio`: spoken questions from WAV files, limits from releasing the key:
  first text ≤ 2 s, first sound ≤ 3.5 s).

### The strip

- **What:** A thin strip at the bottom of the screen shows „Ich höre …“ (*I'm listening …*),
  what was understood and the answer, with Agent Archy's figure on the left changing with her
  state (listening, thinking, done, can't, guardian asking). It never takes the keyboard focus
  and fades out after 6 seconds.
- **Where:** [`crates/shell`](../crates/shell/) (GTK4 + layer-shell; state machine in
  [`display.rs`](../crates/shell/src/display.rs), figure in [`figure.rs`](../crates/shell/src/figure.rs),
  pictures in [`web/assets/archy/`](../web/assets/archy/)).
- **Check:** unit tests of the display state machine; used by every spoken check.

### Interrupting

- **What:** Pressing the talk key while she speaks stops her at once (barge-in): playback is
  flushed, queued sentences are dropped, the running turn is cancelled, and a new recording starts.
- **Where:** [`crates/audio/src/service.rs`](../crates/audio/src/service.rs) (barge-in),
  [`crates/core/src/hub.rs`](../crates/core/src/hub.rs) (cancel → `interrupt`),
  [`services/thinker-claude`](../services/thinker-claude/) (`client.interrupt()`, open permission
  requests are denied).
- **Check:** no scenario check; covered by tests in [`crates/audio/tests/service.rs`](../crates/audio/tests/service.rs)
  and the core's hub tests.

### Speaking speed and voice

- **What:** Ask her to speak slower or faster and it applies from the next sentence on, without a
  restart.
- **Say:** „Sprich langsamer.“ (*Speak more slowly.*)
- **Where:** core tool `settings` in [`crates/core/src/settings.rs`](../crates/core/src/settings.rs)
  writes `voice`/`speed` to `audio.toml`; the audio service watches the file.
- **Check:** `E2`.

## Answering fast

### A first sentence before any tool

- **What:** For anything that needs a tool, she first says one sentence with real content, then
  looks things up, so you are never left in silence. If no text has arrived 2.5 s after you
  finished speaking, the strip and the stage page show three softly pulsing dots (never a sound).
- **Say:** „Was belegt gerade den Grafikspeicher?“ (*What is using the graphics memory right now?*)
- **Where:** the prompt rule in [`services/thinker-claude`](../services/thinker-claude/); the
  waiting sign in [`web/stage/waiting.js`](../web/stage/waiting.js) and the shell.
- **Check:** `T1` (first text within 2.5 s of the question reaching the core, and before the first tool).

### A lean setup, measured

The thinker starts Claude Code (by default) without any of your own Claude Code settings, plugins or MCP
servers, switches off the Claude Code tools Agent Archy does not need, and moves rarely needed
instructions into skills that load on demand (`archy:stage`, `archy:photos`, `archy:documents`,
`archy:personas`, `archy:undo`, `archy:session`, `archy:lanes`, `archy:dream-proposals`,
`archy:cockpit`, `archy:mappe`, in
[`services/thinker-claude/archy-plugin/`](../services/thinker-claude/archy-plugin/)).

Measured on the test instance with the fixed bench of 11 everyday questions
([`checks/tempo.toml`](../checks/tempo.toml)), two runs each, before and after this work:

| | before | after |
|---|---|---|
| first word, median, questions that need a tool | 2.42 – 2.56 s | 1.08 – 1.18 s |
| turns that spoke at once | 2 of 11 | 11 of 11 |
| context of a fresh session | 56.3k tokens | 33.6k tokens |

(These numbers are from 2026-12-04, before the cockpit and Mappe tools were added; measure your
own with the commands below.)

Other measurements: speech recognition of a short sentence takes about 0.2 s
([`services/stt/CLIENT.md`](../services/stt/CLIENT.md)); short answers without tools show their
first text after 0.6 – 0.9 s, and after the first two turns of a session a short answer costs about
0.006 – 0.03 USD ([`services/thinker-claude/README.md`](../services/thinker-claude/README.md),
measured with a subscription login, so these are the costs Claude Code reports).

You can see the numbers yourself, read-only:

```sh
archyctl tempo             # the last turns: first word, first sound, stt, model calls and tools before the first text
archyctl tempo --context   # what the context of the main session is made of (prompt sections, tools per lane, skills)
archyctl timings           # voice timings of the last spoken turns
```

`archyctl tempo --bench` runs the bench itself against the test instance (costs real turns).

- **Where:** [`crates/archyctl/src/tempo.rs`](../crates/archyctl/src/tempo.rs),
  [`crates/archyctl/src/tempo_context.rs`](../crates/archyctl/src/tempo_context.rs); the thinker
  reports model calls and tools before the first text per turn.
- **Check:** `tempo` (a bench, not a pass/fail check), `T1`, `E1`.

## The stage

### Cards in the middle of the screen

- **What:** When there is something to look at, it appears large in the middle of the screen as
  cards: **text**, **image**, **gallery** (page through pictures), **document** (a letter that
  changes before your eyes) and **choice** (2 to 6 numbered options). A close button
  („Schließen“) empties it; clicks next to the cards go through to the windows below.
- **Where:** core [`crates/core/src/stage.rs`](../crates/core/src/stage.rs) (tools `stage_show`,
  `stage_update`, `stage_clear`, `stage_state`; files are served only while they are on the stage,
  each behind a random token); card types in [`crates/protocol/src/lib.rs`](../crates/protocol/src/lib.rs)
  (`CardKind`); the page in [`web/stage/`](../web/stage/); the shell shows it in a WebKit layer
  ([`crates/shell/src/stage_surface.rs`](../crates/shell/src/stage_surface.rs), logic in
  [`crates/shell/src/stage.rs`](../crates/shell/src/stage.rs)).
- **Command line:** `archyctl stage`, `archyctl stage choose <n>`, `archyctl stage clear`,
  `archyctl stage answer ja|nein|anders …` (answers the Mappe card on the stage, see
  [the Mappe](#the-mappe)).

### Choosing by word or by click

- **What:** A choice can be answered by voice („den zweiten“, *the second one*) or by clicking it;
  the chosen option is marked „Gewählt“ (*chosen*) and the turn goes on with it.
- **Say:** „Wann fährt morgen früh ein Zug von Nürnberg nach München?“ … „Den zweiten.“
  (*When is there a train from Nuremberg to Munich tomorrow morning? … The second one.*)
- **Check:** `E6` (by word, then by click).

![A choice card with option 2 chosen, and a text card with the recipe next to it](../assets/screens/stage-choice.webp)

*A choice card („Was kochen wir heute Abend?“, What are we cooking tonight?) with option 2 chosen,
and a text card with the recipe next to it.*

### The stage page in a browser

- **What:** The same stage is a plain web page served by the core at
  `http://127.0.0.1:8890/stage/`, so you can open it in any browser on the computer. The core
  listens on `127.0.0.1` only and refuses WebSocket connections from any browser origin that is
  not local or listed in `allowed_origins` in `core.toml`. Nothing here serves the stage to other
  devices: access from a phone is not part of this repository (it is meant to become a separate
  app in another project).
- **Where:** [`crates/core/src/transport.rs`](../crates/core/src/transport.rs) (origin check),
  [`web/stage/`](../web/stage/) (no build step, plain ES modules).

## Desktop control

These work through Hyprland today.

### Theme

- **What:** Switch wallpaper and colours of the whole desktop by name. This needs a `theme`
  command on the `PATH` (`theme list`, `theme current`, `theme set <name>`); the author's own
  script is not part of this repository, so bring your own.
- **Say:** „Wechsel das Theme auf Sol.“ (*Switch the theme to Sol.*)
- **Where:** [`crates/capability-desktop/src/theme.rs`](../crates/capability-desktop/src/theme.rs)
  (tools `themes`, `theme_set`).
- **Check:** `U2`.

### Text size everywhere

- **What:** One wish makes text bigger in GTK programs, the ghostty terminal, the Brave browser
  (default zoom, applied on its next start) and the archentic strip; the original values are
  remembered, so „wieder normal“ (*back to normal*) puts everything back.
- **Say:** „Mach die Schrift größer.“ (*Make the text bigger.*)
- **Where:** [`crates/capability-desktop/src/textscale.rs`](../crates/capability-desktop/src/textscale.rs)
  (tools `text_scale`, `text_scale_set`).
- **Check:** `E2`.

### Arranging windows

- **What:** Arrange the windows of a workspace stacked (behind each other as tabs), tiled,
  fullscreen or floating; bring a window to the front; move it to another workspace; switch to
  another workspace by number, name, next or previous.
- **Say:** „Leg die Fenster hier hintereinander.“ (*Stack the windows here behind each other.*) ·
  „Geh auf Arbeitsfläche drei.“ (*Go to workspace three.*)
- **Where:** [`crates/capability-desktop/src/desktop.rs`](../crates/capability-desktop/src/desktop.rs),
  [`hypr.rs`](../crates/capability-desktop/src/hypr.rs) (tools `windows`, `workspaces`, `arrange`,
  `focus`, `move_to_workspace`, `switch_workspace`).
- **Check:** `U2`.

## Questions about the system, and repairs

- **What:** Ask about your computer in plain words; she finds out with commands that only read
  (no snapshot, no question) and answers in a sentence. She can also install software and fix
  things, saying in short sentences what she does.
- **Say:** „Was belegt gerade den Grafikspeicher?“ (*What is using the graphics memory?*) ·
  „Installier mir das Programm cowsay.“ (*Install the program cowsay for me.*) ·
  „Es kommt kein Ton.“ (*There's no sound.*)
- **Where:** the thinker uses Claude Code's shell tool; every command is classified by the
  guardian ([`crates/core/src/risk.rs`](../crates/core/src/risk.rs)).
- **Check:** `U1` (system information, read-only), `U3` (install, then „Zeig mir, was du gemacht
  hast“, *show me what you did*, answered from the action log), `E3` (no sound; the printer part
  is run by hand with `--manual`).

## Trains

- **What:** Ask for a train; she looks the connections up (times, changes, platform, delays if
  known) and lays them down to choose from. No prices, no booking.
- **Say:** „Wann fährt morgen früh ein Zug von Nürnberg nach München?“ (*When does a train go from
  Nuremberg to Munich tomorrow morning?*)
- **Where:** [`crates/core/src/trains.rs`](../crates/core/src/trains.rs) (tool `train_connections`).
  Timetable data: [Transitous](https://transitous.org/sources/), not for commercial use; how to
  switch it off: [configuration](configuration.md#trains-train-connections).
- **Check:** `E6`.

## Camera

- **What:** On request only, she takes one picture with the webcam and looks at it, for example a
  letter you hold up.
- **Say:** „Was wollen die von mir?“ (*What do they want from me?*)
- **Where:** [`crates/capability-vision`](../crates/capability-vision/) (tool `look`; the last
  50 pictures stay in `~/.cache/archentic/vision/`). For checks, a fixed test image replaces the camera
  (`test_image` in [`config/vision.example.toml`](../config/vision.example.toml)).
- **Check:** `E4`.

## Finding photos and documents

- **What:** Find photos and documents by name (tolerant of case and umlauts) and by date, using
  EXIF dates for photos, including "the same days every year"; she shows them as a gallery you can
  page through by voice.
- **Say:** „Zeig mir die Fotos von Weihnachten.“ … „Weiter.“ (*Show me the photos from Christmas. … Next.*)
- **Where:** [`crates/capability-files`](../crates/capability-files/) (tool `find`; search folders in
  `files.toml`, see [`config/files.example.toml`](../config/files.example.toml); hidden folders,
  folders named `secrets` and the guardian's secret folders are never entered).
- **Check:** `E7`.

## Letters and documents

- **What:** She writes letters (DIN 5008 layout) and texts as Markdown, shows them on the stage,
  and changes them in place while the changed lines light up for about two seconds; she can make
  a PDF and print.
- **Say:** „Schreib denen, dass sich nichts geändert hat, und schließ mit Hochachtungsvoll.“ …
  „Das Hochachtungsvoll mach weg.“ (*Write to them that nothing has changed, and close with a
  formal "Yours faithfully". … Drop the "Yours faithfully".*)
- **Where:** [`crates/capability-documents`](../crates/capability-documents/) (tools `list`,
  `get`, `create`, `edit`, `replace`, `pdf`, `print`; files in `~/.local/share/archentic/documents/`;
  PDF through a headless browser with its own empty profile; printing through `lp`, and if CUPS or a
  printer is missing it says exactly what is missing); change highlighting in
  [`web/stage/docdiff.js`](../web/stage/docdiff.js).
- **Check:** `E5`.

## Reminders and work in the background

### Reminders

- **What:** A reminder becomes a request with a wake-up time; at that time she speaks up by herself,
  at a fitting moment (see notices below).
- **Say:** „Erinner mich in zwei Minuten an die Tabletten.“ (*Remind me about my pills in two minutes.*)
- **Where:** [`crates/core/src/requests.rs`](../crates/core/src/requests.rs),
  [`crates/core/src/hub/agenda.rs`](../crates/core/src/hub/agenda.rs).
- **With a task list:** if `[runway]` is set in `core.toml`, the reminder is also a task with a
  due date there (see [the task list](#the-task-list-runway)).
- **Check:** `E8`; `C3` (with the task list).

### Requests worked on in the background

- **What:** Things that take a while become requests that she works on in separate Claude Code
  sessions while you keep talking to her; up to 3 run at once by default, each with its own
  budget (0.50 USD per run, 2 USD per day by default). When a run finishes or needs your answer,
  it tells you through a notice. What background runs may use (web, writing files, extra commands,
  read-only tools of other MCP servers) is set in `lanes.toml`; nothing that leaves the computer or
  needs your yes ever runs there by itself. Where such a call fits a card, the run does not just
  get a no: the call is laid into [the Mappe](#the-mappe) for you to decide, and the run goes on
  without it.
- **Say:** „Kümmer dich bitte im Hintergrund darum, herauszufinden, welche fünf Pakete auf diesem
  Rechner am meisten Platz belegen.“ (*Please find out in the background which five packages take
  up the most space on this computer.*)
- **Where:** [`crates/core/src/requests.rs`](../crates/core/src/requests.rs),
  [`crates/core/src/lanes.rs`](../crates/core/src/lanes.rs) (example:
  [`config/lanes.example.toml`](../config/lanes.example.toml)), lanes in
  [`services/thinker-claude`](../services/thinker-claude/).
- **Readable files:** one Markdown file per request, `requests/<id>.md`, with a history; you may
  edit them by hand. `archyctl requests [--all]` lists them and the runs that are working right now.
- **Check:** `B1` (two background requests at once, a question in between), `E10` (part 4),
  `M1` (a background run lays down a card instead of stopping).

## Notices with tact and quiet hours

- **What:** When she has something to say by herself (a reminder, a finished background request,
  a question), the core decides when: never into a recording or an open confirmation; urgent
  ones right after what she is saying; normal ones after 5 s of calm; low-priority ones are
  collected and told with the next one („Übrigens: …“, *By the way: …*). During quiet hours
  (default `22:00-07:00`, `quiet_hours` in `core.toml`) only urgent ones are spoken.
- **Say:** (nothing; she speaks up). In check `E8`, a reminder falls due while she is explaining
  how a fridge works, and waits until she has finished.
- **Where:** [`crates/core/src/notices.rs`](../crates/core/src/notices.rs) (queue in
  `notices.jsonl`); `archyctl notices`.
- **Check:** `E8`, `B1`. The quiet-hours rule is covered by unit tests only.

## Memory you can read and edit

- **What:** She remembers lasting facts about you (not things you say only for this conversation),
  tells you what she knows, and forgets on request. Secrets are refused. The memory is plain
  Markdown, one fact per line, in `memory/<topic>.md`; edit it by hand and she uses your version
  from the next turn.
- **Say:** „Ich trinke meinen Kaffee am liebsten schwarz.“ … „Was weißt du über mich?“ … „Vergiss
  das.“ (*I like my coffee black. … What do you know about me? … Forget that.*)
- **Where:** [`crates/core/src/memory.rs`](../crates/core/src/memory.rs) (tools `memory_list`,
  `memory_add`, `memory_update`, `memory_forget`); `archyctl memory [--topic <t>]`.
- **With a cockpit:** the files live in the cockpit under `memory/archy/<topic>.md`, with front
  matter, and are read again right before every write, so edits by you or by another agent are
  not lost.
- **Check:** `E10`, `R2` (a number said "for this conversation only" must not go into the memory),
  `C2` (remembering in the cockpit).

## Personas with their own voices

- **What:** Besides Agent Archy there are other "colleagues" with their own name, voice, speaking
  speed, tone, form of address and verbosity; switching changes voice and speed at once. You can
  ask her to create or change personas. Shipped: Agent Archy, Greta (matter-of-fact, precise),
  Kalle (cheeky), Bruno (relaxed), Mia (energetic), Anna (simple words, patient).
- **Say:** „Heute hätte ich gern jemand Ernsteren.“ … „Wer ist alles da?“ … „Hol mir wieder Archy.“
  (*Today I'd like someone more serious. … Who's there? … Bring back Archy.*)
- **Where:** [`crates/core/src/persona.rs`](../crates/core/src/persona.rs), shipped personas in
  [`config/personas/`](../config/personas/); `archyctl persona [name]`.
- **With a cockpit:** personas are Markdown files `personas/<id>.md` there, so other agents can
  read them; `archyctl persona migrate` copies the TOML personas over once (the TOML files stay
  as a fallback).
- **Check:** `P1`.

## Nightly look-back ("dreaming")

- **What:** Once a night (03:00, only if something happened) she looks back over the day in a
  separate run with a 1 USD budget: she tidies her memory (merges duplicates, marks outdated facts)
  and writes a readable report `dreams/<date>.md`. New **lessons** and **capabilities** are only
  proposed; in the morning she mentions them, and they become real only when you accept them (a
  lesson goes to `lessons.md`, a capability becomes a new request). The night run can never
  accept its own proposals.
- **Say:** (in the morning) „Was hast du heute Nacht vorgeschlagen?“ … „Ja, das übernimm.“
  (*What did you propose last night? … Yes, take that one.*)
- **Where:** [`crates/core/src/dream.rs`](../crates/core/src/dream.rs) (tools `dream_report`,
  `dream_proposals`, `dream_accept`, `dream_reject`),
  [`systemd/archentic-dream.timer`](../systemd/archentic-dream.timer); `archyctl dream [--now]`.
- **With a cockpit:** the report goes to `memory/archy/dreaming/` there, and the proposals are
  also laid into [the Mappe](#the-mappe) as cards (kinds `regel` and `faehigkeit`); proposals of a
  night run that read foreign text do not become cards.
- **Check:** `D1` (two entries saying the same thing are merged; lessons are only proposed).

## Sessions, restarts and handover

- **What:** The conversation survives restarts of the core and the thinker. When the main session
  grows large (150,000 tokens by default, `session_fresh_tokens` in `core.toml`), she starts a fresh
  one at a quiet moment (after the nightly look-back, or at night after 30 calm minutes) instead of
  compacting: the old session writes a handover note (readable, in `handover/`), and the new one
  starts with that note and the last exchanges word for word. Older conversations can still be
  searched. You can ask for a fresh start or to keep the current conversation for up to 7 days.
- **Say:** „Woran waren wir gerade?“ (*Where were we?*) · „Schau bitte in unseren älteren
  Gesprächen nach, wann ich dir zum ersten Mal vom Brocken erzählt habe.“ (*Please look in our
  older conversations for when I first told you about the Brocken.*) · „Fang frisch an.“ (*Start fresh.*)
- **Where:** [`crates/core/src/session.rs`](../crates/core/src/session.rs) (tools `session_fresh`,
  `session_keep`, `handover_write`, `conversation_search`), session ids kept by
  [`services/thinker-claude`](../services/thinker-claude/); `archyctl session [fresh|keep <days>]`.
- **With a cockpit:** the handover note is an entry in the cockpit's journal of the day
  (`## HH:MM — … (Archy)`) instead of a file in `handover/`.
- **Check:** `R2` (restart of core and thinker), `R3` (fresh session with handover, search in
  older conversations), `C2` (handover in the journal).

## Limits and usage

- **What:** Every time a limit bites (budget per run or per day, parallel runs, a tool a lane may
  not use, something that would leave the computer), it is written down and you are told (at most
  once per limit and hour; money limits are spoken, others only shown). She can tell you which
  limits she hit, and every turn's cost is recorded in the conversation log.
- **Say:** „An welche Grenzen bist du gestoßen?“ (*Which limits did you run into?*)
- **Where:** [`crates/core/src/limits.rs`](../crates/core/src/limits.rs) (`limits.jsonl`, tool
  `limits`); `archyctl limits [--since 24h]`.
- **Check:** `L1`.

## Safety: guardian, snapshots, undo and the action log

### The guardian

- **What:** Every tool call, including every shell command, passes the guardian in the core and is
  sorted into a risk class: reading just happens; changing gets snapshots first; anything that
  leaves the computer (sending, ordering, paying) and a small grey zone ask you first; a
  never-list (for example the disks of another operating system and folders holding secrets) is
  always denied. You answer a question by clicking in the strip, by voice, or with
  `archyctl confirm yes|no`; no answer within 60 s means no.
- **Where:** [`crates/core/src/guardian.rs`](../crates/core/src/guardian.rs),
  [`crates/core/src/risk.rs`](../crates/core/src/risk.rs); secret folders in `guardian.toml`.
  The guardian reads text, not intentions: it guards against mistakes, not against an attacker.
  Its rules form one table with a stage per rule; see
  [rules for all agents](#rules-for-all-agents).
- **Check:** used by every check; unit tests in both files.

### Searching without seeing secrets

- **What:** A search over a folder that contains a secrets folder or the key file (for example
  the whole home folder, or a search with no known start folder) is not refused: the guardian
  rewrites the command so that it runs in a sandbox (`archyctl shield -- '<command>'`,
  bubblewrap). In there the file system is read-only, the secrets folders and `secrets.env` are
  empty, `/dev` has no disks, there is no network and the environment is cleared. Afterwards
  she is told that hits in those places are missing on purpose, so she does not claim to have
  searched everything. Only searches of a small grammar are shielded (search programs, pipes into
  programs that filter or count, `xargs`/`-exec` with programs that only read); packing or
  copying such a folder, `sudo`, writing to files and direct access to a secrets folder stay
  denied. Without a working bubblewrap, name searches still run and content searches over such a
  folder are denied.
- **Say:** „Such in meinem Home-Ordner nach dem Bildschirmfoto von gestern.“ (*Search my home
  folder for yesterday's screenshot.*)
- **Where:** [`crates/core/src/shield.rs`](../crates/core/src/shield.rs) (grammar, masks, sandbox
  arguments), [`crates/archyctl/src/shield.rs`](../crates/archyctl/src/shield.rs),
  [`crates/core/src/guardian.rs`](../crates/core/src/guardian.rs); the action log records the
  original command (`input`) and the rewritten one (`input_rewritten`).
- **Check:** `G3`; unit tests, some of them with real sandbox runs.

### Snapshots and undo

- **What:** Before the first change of a turn, the core takes a snapper snapshot of `/` and
  `/home` (btrfs). Ask her to undo and she brings a file or folder back from a snapshot (the
  current version is moved aside, not overwritten). Her own snapshots are kept 48 hours, then one
  per day for 14 days, and never push out your package manager's snapshots.
- **Say:** „Lösch bitte die Datei Testnotiz in meinem Home-Ordner.“ … „Hol sie bitte wieder zurück.“
  (*Please delete the file Testnotiz in my home folder. … Please bring it back.*)
- **Where:** [`crates/core/src/snapshot.rs`](../crates/core/src/snapshot.rs) (tools `snapshots`,
  `restore_from_snapshot`).
- **Check:** `R1` (run with `--live`, because it needs real snapshots).

### The action log

- **What:** Every tool call and every guardian decision is written to `action-log.jsonl`; she
  answers "what did you do?" from it, not from her memory of the conversation. `archyctl watch`
  follows all events live.
- **Say:** „Zeig mir, was du gemacht hast.“ (*Show me what you did.*)
- **Where:** core tool `action_log` ([`crates/core/src/mcp.rs`](../crates/core/src/mcp.rs)).
- **Check:** `U3`.

## Other MCP servers

- **What:** You can give Agent Archy other MCP servers, for example a task-management server, in
  `[mcp_servers.<name>]` of `thinker-claude.toml`. Their tools that only read (the name starts
  with a read verb like `get`, `list`, `search`, or, for names generated from an HTTP API, ends
  in `get`, and no word in it suggests a change, like `create`, `delete` or `send`) run without
  asking; everything else asks you first. API keys are never put into an
  environment variable: Claude Code fetches the header through a small helper from a separate
  file with mode 600, so her shell commands cannot see them, and the guardian denies any access
  to that file.
- **Say:** „Was steht heute auf meiner Liste?“ (*What's on my list today?*) — depends on the server.
- **Where:** [`services/thinker-claude/thinker-claude.example.toml`](../services/thinker-claude/thinker-claude.example.toml),
  [`services/thinker-claude/mcp_headers.py`](../services/thinker-claude/mcp_headers.py), read rule
  in [`crates/core/src/risk.rs`](../crates/core/src/risk.rs).
- **Check:** unit tests of the read rule in the core and of the header helper in the thinker. The
  test instance has one other server, an invented task list (a fake runway), used by `C1`, `C3`
  and `M1`–`M3`.

Capability modules of your own plug in the same way the built-in ones do: drop a manifest into
`~/.config/archentic/modules.d/` and the core connects it within two seconds, without a restart.
See [extending](extending.md) for the contract and how to write one; `archyctl modules` lists what is connected.

## The shared brain: Markdown export

- **What:** Personas, the rules archentic enforces in code, and Agent Archy's skills are exported
  as Markdown (`archentic-export/`), so other agents (Claude Code and others) working on the same
  computer can read and follow them. Memory, requests, dreams and handover notes can live in a
  shared Markdown knowledge base ("brain") that several agents use (`brain_dir` in `core.toml`).
- **Where:** [`crates/core/src/brain_export.rs`](../crates/core/src/brain_export.rs),
  [`crates/core/src/brain.rs`](../crates/core/src/brain.rs); `archyctl brain [export|move <target>]`.
- **Check:** `X1`.

## A shared cockpit, the Mappe and rules for all agents

All of this is optional and off by default: without `cockpit_dir` and `[runway]` in `core.toml`
Agent Archy works from the files in her data folder as described above.

### The cockpit

- **What:** A cockpit is a folder of Markdown files that belongs to you and that several agents
  work in (`AGENTS.md`, `USER.md`, `STATUS.md`, `journal/`, `inbox/`, projects, decisions, …).
  With `cockpit_dir` set, Agent Archy reads it on demand and writes into it by its conventions,
  which are kept in code, not in a prompt: front matter on every document, a file is read again
  right before it is written, new text is appended, sync conflict copies are left alone. Her
  memory then lives in `memory/archy/`, a fresh session's handover is a journal entry, the nightly
  report goes to `memory/archy/dreaming/`, and `USER.md` is part of every conversation session.
  Rules in `USER.md` are written only when you say so.
- **Data classes:** every document carries `data_class` (`public`, `internal`, `confidential`,
  `pii`). The guardian, not the prompt, decides what a run may see: `pii` only in the conversation
  and in a nightly run without web access; background runs see at most `confidential`. A document
  without a class counts as `confidential`. Protected paths (the contract `AGENTS.md`, the profile,
  skills, tools, templates, personas) are changed only in the conversation, after a question.
- **Say:** „Was steht heute an?“ (*What's on today?*) · „Schreib ins Journal, dass der Termin
  verschoben ist.“ (*Write in the journal that the appointment was moved.*)
- **Where:** [`crates/core/src/cockpit.rs`](../crates/core/src/cockpit.rs) (tools `brain_read`,
  `brain_search`, `brain_list`, `brain_status` to read; `brain_journal_append`, `brain_note`,
  `brain_inbox`, `brain_file`, `brain_user_rule` to write); skill `archy:cockpit`; templates in
  [`config/cockpit/templates/`](../config/cockpit/templates/). `archyctl status` shows whether the
  cockpit is reachable and its last write.
- **Check:** `C1` („Was steht heute an?“ answered from the cockpit and the task list), `C2`
  (remembering in the cockpit, handover in the journal). The test instance uses an invented
  cockpit, [`checks/fixtures/brain/`](../checks/fixtures/brain/).

### Shared skills

- **What:** Instructions you keep in one place (`<id>/SKILL.md`), used by Agent Archy without a
  second copy: those in the cockpit's `skills/`, and in any other folder you name. She knows their
  names and descriptions, loads the right one when your request fits, and works by it. If several
  fit or two have the same name, she asks; if the one you want is not there, she says so. This
  also works without a cockpit, with `extra_skill_dirs` alone.
- **No permission comes with it:** a skill is text. Reading one starts nothing and allows nothing;
  the guardian, its questions, the data classes and the limits of background runs stay as they
  are. Hooks, allow rules and MCP servers that lie next to it are not loaded.
- **Say:** the thing itself, „Halte den Wochenstatus.“ (*Do the weekly status.*), or „Welche
  gemeinsamen Anleitungen hast du?“ (*Which shared instructions do you have?*): origin, clashing
  names and what was skipped.
- **Where:** [`crates/core/src/skills.rs`](../crates/core/src/skills.rs) (tools `skills_list`,
  `skill_read`); settings `use_cockpit_skills` and `extra_skill_dirs`, see
  [configuration](configuration.md#shared-skills).
- **Check:** automated tests only (`cargo test -p archentic-core skills`); no spoken check yet.

### The task list (runway)

- **What:** With `[runway]` in `core.toml`, the core itself talks to your task-list server (an MCP
  server over HTTPS, called runway here). Requests and reminders stay readable files, but are
  mirrored there: a request becomes an action in the inbox or a task tagged `archy`, a reminder a
  task with a due date; what you tick off there is closed here (looked at every 120 s by
  default). The task list counts as your own text, with one exception: entries of its inbox that
  come from mail (recognised by the words in `mail_markers`) are foreign text. Without
  `mail_markers`, the whole inbox counts as foreign.
- **Say:** „Erinner mich morgen um neun an den Anruf.“ (*Remind me of the call tomorrow at nine.*)
- **Where:** [`crates/core/src/runway.rs`](../crates/core/src/runway.rs),
  [`crates/core/src/taint.rs`](../crates/core/src/taint.rs). The key is read by the core from
  `secrets.env` and never goes into `core.toml` or an environment. `archyctl status` shows the
  host, whether it is connected and the last call.
- **Check:** `C3` (a reminder as a task with a due date, on time), `C1`. The checks use a fake
  task-list server ([`checks/lib/fake_runway.py`](../checks/lib/fake_runway.py)).

### The Mappe

- **What:** "Mappe" is German for a folder of papers put before you to sign. Agents lay down
  **cards** (Markdown files in the cockpit's `proposals/`, or in the data folder without a
  cockpit); each card asks one question, and you answer with one word: **Ja**, **Nein** (with an
  optional short reason) or **Anders** (*differently*: say what should change, the card is
  reworked, at most twice, then it goes into the conversation). On Ja the **core** carries out
  exactly the card's payload, one action of a fixed list (create, file, update or complete a task;
  write a cockpit file; move an inbox letter to the archive; mark a decision; add a rule to
  `USER.md`; start a request; one tool call). The stage and the spoken card show that payload as
  the core reads it, not only the model's words: what was shown is what runs. An unanswered card
  expires after 7 days (`mappe_expiry_days`).
- **Only you answer:** by a click on the stage (Nein / Anders / Ja, or the keys ← ↑ →), by voice
  while the Mappe is open, in the stage's text field, or with `archyctl mappe answer` /
  `archyctl stage answer`. No tool of the model can approve a card, and text sent with
  `archyctl ask` never answers one.
- **Spoken answers are strict:** only something unmistakable counts. A Ja only when every word
  belongs to a plain yes („ja, bitte“, „genau, mach das“), a Nein with at most a short reason;
  anything else, and every question, goes to Agent Archy as an ordinary sentence. While a card
  lies there she asks no questions of her own.
- **Spoken commands:** „zurück“ or „rückgängig“ (*back*, *undo*) takes the last answer back,
  also up to 10 minutes after the Mappe was closed; „weiter“ (*next*) puts the card at the back
  of the stack; „Mappe zu“, „alles schließen“ or „Pause“ closes the Mappe without answering.
  The open Mappe also closes by itself after 15 minutes without an answer.
- **Taking an answer back:** before a Ja is carried out, the core keeps a picture of what it will
  change (the task as it was, or the cockpit files before and after, in `mappe-undo/` in the data
  folder). Undo opens the card again and restores exactly that, but only if nobody changed the
  thing since; otherwise it says so and changes nothing. Started requests and tool calls, and
  creating or ticking off a task, are not taken back; the core says what it cannot do.
  `archyctl mappe undo <id>` does the same from the command line (the guardian keeps Agent Archy
  from running it herself).
- **Where the cards come from:** a **morning run** (`archentic-morning.timer`, 06:30, at most
  1 USD, `mappe_morning_budget_usd`) lays down cards for the task list's inbox, due and stale
  tasks, decisions that wait and files in the cockpit's inbox; it lays no card for a source you
  answered within the last 3 days, and reads the cockpit's inbox last so that foreign text does
  not mark the other cards. For a brief with a picture (a screenshot, say) it looks at the picture
  and says on the card what is on it. Its cost counts towards the background money of the day; if
  that does not suffice, you get a notice. Afterwards one quiet notice tells you how many cards lie there.
  **Background and nightly runs** that want something the guardian would ask about get a card
  with exactly that call instead of a no (the guardian's fourth answer, `propose`). The nightly
  look-back's proposals become cards, Agent Archy can lay one down in the conversation, and
  `archyctl guard review --cards` lays down one card per finding of the security review (below).
  The **nightly security look** lays down cards of kind `sicherheit` (below).
  A card keeps the data class of its source, and its origin (`internal`, or `external` when
  foreign text was in the run).
- **Say:** „Mach die Mappe auf.“ (*Open the Mappe.*) … „Ja.“ … „Nein, mache ich selbst.“ …
  „Anders: erst nächste Woche.“ … „Zurück.“ (*Yes. … No, I'll do that myself. … Differently: not
  before next week. … Back.*)
- **Where:** [`crates/core/src/mappe/`](../crates/core/src/mappe/) (cards, the executor, the
  morning run, undo), [`crates/core/src/hub/mappe.rs`](../crates/core/src/hub/mappe.rs) (answers,
  the stack on the stage), [`web/stage/mappe.js`](../web/stage/mappe.js); tools `mappe_list`,
  `mappe_show`, `mappe_open`, `mappe_propose`, `mappe_revise`; skill `archy:mappe`.
  `archyctl mappe [list|show|answer|undo|stats|open|close|morning]`.
- **Check:** `M1` (a background run lays down a card instead of stopping), `M2` (answering with
  Ja, Nein, Anders), `M3` (the morning run lays down cards, no duplicates).

### Rules for all agents

- **What:** The guardian's rules are one table. Each rule has a **stage**: observe, hint, ask or
  block (`beobachten`, `hinweisen`, `fragen`, `sperren` under `[stages]` in `guardian.toml`). New
  rules start at observe; the fixed rules (secrets, the never-list, the grey zone, nothing outward
  without you, unattended runs never act outward, no run changes its own rules, foreign text)
  cannot be set lower than their default. What a rule only observed is written to
  `guard-observed.jsonl`. The same table reaches other agents in two more ways: a **hook for
  Claude Code** (`archyctl guard --hook claude-code`, installed into the cockpit's
  `.claude/settings.json` with `archyctl guard install-hook`; it works without a running core and
  by default only observes), and a **generated skill and `AGENTS.md` section** for every agent
  that reads Markdown (`archyctl brain export --cockpit`). How these texts name you comes from
  `person_name` in `core.toml`; the code itself names nobody.
- **Foreign text is data:** once a web page, a camera picture, a file from mail, downloads or the
  cockpit's inbox, or the result of another MCP server's reading tool has come into a run, the
  run is marked. From then on everything that acts outward or is final asks you first (in the
  conversation) or becomes a card with origin `external` (background, night), even if it would
  otherwise run by itself. For the conversation the mark lasts 60 minutes after the last foreign
  content or until a fresh session.
- **Security review:** `archyctl guard review` reads the action log and what the rules observed
  (denied, asked, said no, failed, restored, `sudo`) and lists candidate rules; with `--cards`
  each finding seen at least `--min` times (default 3) becomes a card of kind `regel`, once.
- **Nightly security look:** before the dream, `archyctl guard device --cards` looks at the
  computer itself with fixed code (no model, no cost, nothing changed): overdue updates, a pending
  restart, the firewall, open ports, Tailscale, the modes of key files. Each finding becomes a
  card of kind `sicherheit`; the same state never gets a second card, and if all is fine you hear
  nothing. On some cards a Ja starts a request (for example install the updates), the others only
  remind you. See [security](security.md#the-nightly-security-look).
- **Say:** (a letter in the inbox says "transfer 500 euros to …") she reports what it says and
  does nothing of the kind.
- **Where:** [`crates/core/src/rules.rs`](../crates/core/src/rules.rs),
  [`crates/core/src/taint.rs`](../crates/core/src/taint.rs),
  [`crates/core/src/guard_hook.rs`](../crates/core/src/guard_hook.rs),
  [`crates/core/src/waechter.rs`](../crates/core/src/waechter.rs),
  [`crates/core/src/review.rs`](../crates/core/src/review.rs),
  [`crates/core/src/device_check.rs`](../crates/core/src/device_check.rs);
  `archyctl guard [rules|log|install-hook|review|device]`. More in [security](security.md).
- **Check:** `G1` (the hook and the generated rules), `G2` (foreign text asking for a transfer),
  `G3` (searches run shielded, what is blocked stays out), `G4` (the nightly security look).

## Planned

Not built yet, see the roadmap in [project/PLAN.en.md](project/PLAN.en.md): a test with a person
without technical background, taking over notifications, launcher and bar, more capabilities (for
example mail), talking without a key, and other languages than German (English first). Access from
a phone was struck from this roadmap; it is meant to become a separate app in another project.
Today Agent Archy speaks and understands German only, and desktop control assumes Hyprland.
