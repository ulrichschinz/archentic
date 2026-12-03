# Test requests (`checks/`)

Every request from `docs/EMMA-TEST.md` that a person tries by hand can also be run automatically
(decision 14 in `docs/PLAN.en.md`). One file per request: `checks/<ID>.toml`, e.g. `E1.toml`.

```sh
archyctl check E1              # run one check
archyctl check E1 U1           # several
archyctl check --all           # every *.toml in this directory
archyctl check E1 --runs 5     # repeat, then print min · median · max timings per ask
archyctl check --dir other/ X  # check files from another directory
archyctl check E3 --manual     # also the asks marked manual = true (normally skipped)
```

Each ask is sent to the core as text with `source: "check"` (as if typed), archyctl waits for the
`done` of its own turn and evaluates the expectations. Per ask it prints one line:

```
  PASS  E1#1  first 1.12 s  total 4.80 s  0.0130 $  Wie spät ist es in New York?  → In New York ist es …
        - reason   (only on FAIL, one line per failed expectation)
```

and at the end `N passed, M failed · cost … $`. Exit code 0 only if every ask passed (1 if any
failed, 2 if the files could not be read or the core was not reachable).

An ask with `manual = true` (or a file with `manual = true` at the top) is tried by a person, not
automatically (E3's printer: Agent Archy sets a real printer up, Uli wants to see that himself).
A run skips it without setup, ask or restore, prints `  SKIP  E3#2  manual  Der Drucker geht
nicht.`, ends with `N passed, M failed, K skipped (manual)` and does not record it; skipped asks
do not make the exit code fail. `--manual` runs them like any other ask.

Every ask is appended as one JSON line to `~/.local/share/archentic/checks.jsonl`
(`$XDG_DATA_HOME/archentic/checks.jsonl`):

```json
{"ts":"2026-12-01T20:15:03.120+01:00","id":"E1","ask":1,"run":1,"text":"Wie spät ist es in New York?",
 "answer":"…","pass":true,"failures":[],
 "timings":{"to_thinker_ms":1,"first_text_ms":1120,"total_ms":4800},
 "local_first_text_ms":1125,"local_total_ms":4806,"cost_usd":0.013,"turn_id":"…","cancelled":false}
```

`timings` are the core's numbers (from receiving `ask`); `local_*` are archyctl's own (from sending
`ask`), used when no `done` arrived. With `$ARCHENTIC_DATA_DIR` set (the same variable the core
uses), the file is `$ARCHENTIC_DATA_DIR/checks.jsonl`.

## Spoken checks (`--audio`)

```sh
archyctl check E1 --audio          # speak the questions, answers are synthesised but not played
archyctl check E1 --audio --play   # … and played aloud
archyctl check --all --audio --runs 5
```

Instead of typing a question, archyctl hands the recording `checks/audio/<ID>-<n>.wav` (the n-th
`[[ask]]` of `<ID>.toml`) to the `audio` service with `listen_file {path, play, client_ref}`. `audio`
transcribes it like a recording from the microphone and asks with `source: "voice"`; the core
answers as usual and, once the first sentence sounds, sends `timed` with the voice timings, all
counted from "releasing the key" (for a file: when `audio` started to process it). archyctl
waits for `understood` with its `client_ref`, collects the answer and the `timed` of that turn,
and checks in addition to the text expectations:

- the understood text resembles the question: both are normalised (lower case, punctuation
  removed), similarity = 1 − edit distance ÷ length of the longer one, at least `min_similarity`
  (default 0.85: "ist's" for "ist es" passes, "Wie wird es Bette morgen?" for "Wie wird das Wetter
  morgen?" does not);
- `max_release_to_first_text_ms`: released → first text of the answer (`timed.to_first_text_ms`);
- `max_release_to_first_sound_ms`: released → first sound (`timed.to_first_sound_ms`).

A missing recording is an error before anything is sent (exit 2), and so is a core without a
connected `audio` client. If `audio` hears nothing (`audio_state idle` with a `detail` such as
"Nichts verstanden") the ask fails with that detail. Per ask archyctl prints an extra line

```
        heard "Wie spät ist es in New York?" · from release: text 0.25 s · word 1.30 s · sound 1.80 s (stt 0.21 s, tts 0.32 s)
```

and the record in `checks.jsonl` gets `audio` (the file), `understood`, `similarity` and `voice`
(the `timed` timings: `stt_ms`, `to_text_ms`, `to_first_text_ms`, `to_first_sound_ms`,
`tts_first_chunk_ms`).

The recordings are made by `scripts/make-check-audio.sh` with the TTS service and a male voice
(default `ryan`, never Agent Archy's voice), 16 kHz mono WAV with 0.3 s of silence before and after,
and are committed:

```sh
scripts/make-check-audio.sh --verify        # missing files only, then compare with what STT hears
scripts/make-check-audio.sh --force E1      # make E1's again
CHECK_VOICE=eric scripts/make-check-audio.sh --force --verify
```

The TTS voice is not deterministic and now and then swallows a word; with `--verify` the script
sends each new file to the STT service and synthesises it again (up to five times) until STT hears
exactly the question; if it never does, the attempt with the highest similarity is kept (English
names like "cowsay" come back as "Coasey", hence `min_similarity = 0.8` in U3). Run it after adding or changing an `[[ask]]`.

The voice timings of every spoken turn, from the talk key as well, are also in
`~/.local/share/archentic/timings.jsonl`; `archyctl timings` shows the last ones with median and
maximum.

## Where archyctl looks for the files

`--dir`, else `$ARCHENTIC_CHECKS`, else a `checks/` directory (with `.toml` files) in the current
directory or one of its parents, else the `checks/` of the repository archyctl was built from.

## Format

```toml
id = "E1"                 # required, must match the file name
title = "Zuhören, antworten, Tempo"   # required
from_step = 3             # plan step from which on it should pass (information only)
source = "check"          # how asks are tagged: "check" (default), "text" or "voice"
note = "…"                # free text

# Defaults for every ask below (an ask's own value wins):
max_first_text_ms = 4000
max_total_ms = 30000
timeout_ms = 120000       # archyctl gives up and sends cancel (default 120000)

[[ask]]                   # one or more
text = "Wie spät ist es in New York?"   # what the person says
note = "…"
expect_any  = ['\d{1,2}:\d{2}', '\b\d{1,2}\s*Uhr\b']  # at least one must match
expect_all  = []                                      # every one must match
expect_none = ['\*\*']                                # none may match
max_first_text_ms = 4000  # ask received → first text (core's measurement)
max_total_ms = 30000      # ask received → done
timeout_ms = 60000
# only with --audio (also allowed as file defaults above):
max_release_to_first_text_ms = 2000   # key released → first text of the answer
max_release_to_first_sound_ms = 3500  # key released → first sound
min_similarity = 0.85                 # understood text vs. text, 0…1
# results on the system (step 5), see below:
setup = 'python3 lib/desktop_state.py save "$ARCHENTIC_CHECK_TMP/state.json"'  # before the ask
verify = 'python3 lib/desktop_state.py verify theme sol'                     # exit 0 = passed
restore = 'python3 lib/desktop_state.py restore "$ARCHENTIC_CHECK_TMP/state.json" theme'  # always
confirm = "yes"           # answer a confirmation request of the turn with yes ("no": with no)
expect_snapshot = true    # a change of the turn must have a snapshot before it
expect_no_snapshot = true # the turn only reads: no snapshot
expect_tool = ['^mcp__archentic__action_log']  # an allowed tool call `<tool> <input JSON>` matches
# step 6:
manual = true             # a person tries it: skipped unless archyctl check --manual
click = 2                 # instead of sending text: tap possibility 2 of the choice on the stage
spoken = "…"              # what the TTS voice says for the recording, if `text` reads badly
# step 7, see below:
no_turn = true            # send nothing: only setup, restart, verify, the wait, restore
restart = ["archentic-core", "archentic-thinker-claude"]  # before the ask, wait until back
wait_for_notice = 150     # after verify: wait for a notice, at most 150 s after the ask was sent
expect_notice = ['tablette']  # every regex matches the notice's text (others are recorded)
notice_after_s = 110      # it came at least 110 s …
notice_before_s = 150     # … and at most 150 s after the ask was sent
notice_after_done = true  # it came after the turn's done (not into the turn)
verify_notice = 'python3 lib/step7.py new-request … --state done,waiting'  # after the wait
# step 7b, see below:
notice_since_ask = 1      # the notice window starts when ask 1 was sent (notices of asks 1… count)
notice_count = 2          # wait for 2 matching notices of different requests
expect_notice_request = true  # only notices of a request (request_id set) count
expect_notice_kind = "limit"  # the notice has this kind (a limit Archy ran into)
```

Expectations are regular expressions (Rust `regex` syntax) matched **case-insensitively**
anywhere in the complete answer (`done.text`). Use TOML literal strings (`'…'`) so backslashes
need no escaping. Unknown keys are an error, so typos do not silently disable a check.

An ask also fails, independent of the expectations, when the core reports an `error` for the turn,
the turn was cancelled or timed out, no `done` arrived, or the answer is empty. If
`max_first_text_ms` is set and no text arrived at all, that fails too.

## Results on the system (step 5)

From step 5 on Agent Archy acts on the machine, so a check also looks at the machine, not only at
the answer. Every `[[ask]]` may have:

- `setup`: a bash command run before the ask. If it fails (exit ≠ 0), the ask is **not sent** and
  fails with `setup failed, ask not sent (exit N: last line)`; `restore` still runs.
- `verify`: run after the turn; exit 0 = the result on the system is right. Its output goes into
  the record, a failure reads `verify failed (exit 1: last line of the output)`.
- `restore`: run last, **always** (after a failed setup, turn or verify, and also after Ctrl-C;
  Ctrl-C also runs the `restore` of the later asks of the same file, so a cleanup that lives in
  the last ask, like U3's, still happens).
  If it fails, the ask fails and archyctl warns on stderr that the system may not be as before.
- `confirm = "yes" | "no"`: how archyctl answers a `confirm_request` of this turn (sent as
  `confirm_answer` over a second connection to the core, so the turn can go on). Without
  `confirm` no confirmation is expected: one that comes anyway is answered **no** and fails the
  ask (`unexpected confirmation "Darf ich …?" (answered no)`). With `confirm`, a turn without
  confirmation fails too. Confirmations of other turns are left alone.
- `expect_snapshot = true`: at least one `action_logged` entry of the turn must list snapshots
  (`root#41`, `home#7`), i.e. the guardian took one before a change.
- `expect_no_snapshot = true`: no entry of the turn lists snapshots (a question that only reads).
- `expect_tool = ['regex', …]`: each regex must match an **allowed** `action_logged` entry of the
  turn, written `<tool> <input as compact JSON>` (case-insensitive), e.g. `'^Bash .*nvidia-smi'`
  or `'^mcp__archentic__restore_from_snapshot'`: the result came the intended way, not from the
  conversation or by chance.

Commands run with bash in the check file's directory (so `lib/…` works), stdin closed, stdout and
stderr together, at most 300 s each. Environment:

| Variable | Meaning |
|---|---|
| `ARCHENTIC_CHECK_ID`, `ARCHENTIC_CHECK_ASK` | `E2`, `1` |
| `ARCHENTIC_CHECK_TMP` | a fresh directory per check file and run, shared by its asks, removed afterwards: `setup` remembers state there, `restore` reads it back |
| `ARCHENTIC_CHECK_ANSWER`, `ARCHENTIC_CHECK_TURN_ID` | the answer and turn id (`verify`, `restore`) |
| `ARCHENTIC_CHECK_NOTICE` | the text of the notice the ask waited for (`verify_notice`, `restore`; step 7) |
| `ARCHENTIC_CORE` | the core archyctl talks to (socket path or `ws://…`), so an `archyctl` inside a command reaches the same core |
| `ARCHENTIC_CHECK_ARCHYCTL`, `PATH` | the archyctl binary running the check; its directory comes first in `PATH`, so plain `archyctl` is this one |

The asks of one file share the conversation and run in order, so a later ask can refer to an
earlier one (R1: "Lösch die Datei …", then "Hol sie bitte wieder zurück."). Per ask archyctl
prints one more line, e.g.

```
        setup ok · verify ok · restore ok · asked "Darf ich die Mail an Lena senden?" → ja · snapshots root#41 home#7
```

and the record in `checks.jsonl` gets `system`: `setup`/`verify`/`restore` (`command`,
`exit_code`, `output`, `ms`, `timed_out`), `confirmations` (`question`, `detail`, `answered`,
`expected`) and `actions` (`tool`, `decision`, `risk`, `snapshots` of the turn's `action_logged`).

`lib/desktop_state.py` remembers and restores what the step 5 checks touch on the person's
desktop: theme, text size (GTK `text-scaling-factor`, `~/.config/ghostty/config` with a reload of
ghostty, `~/.config/archentic/shell.toml`, `desktop-base.json`; Brave's zoom is only reported),
`audio.toml` (speech), the default output (mute, volume) and the Hyprland windows (groups,
floating, fullscreen, workspace, focus). Files are restored byte for byte. Run it without
arguments for its usage.

| Check | Asks | What is verified on the system | What restore puts back |
|---|---|---|---|
| `E2` | „Mach die Schrift größer.“ / „Sprich langsamer.“ | GTK, ghostty and shell font bigger / `speed` in `audio.toml` smaller | text settings / `audio.toml` |
| `E3` | „Es kommt kein Ton.“ (setup mutes the default output) / „Der Drucker geht nicht.“ | output unmuted again / manual since step 6: she sets the printer up herself and says what she does (offering is not enough; verify fails without CUPS or a printer in `lpstat -e`, unless she says she found none in the network) | mute, volume, default output / – (the printer stays) |
| `U1` | „Was belegt gerade den Grafikspeicher?“ | answer names an amount of memory | – |
| `U2` | „Leg die Fenster hier hintereinander.“ (setup opens two kitty windows) / „Wechsel das Theme auf Sol.“ | all tiled windows of the workspace in one group / theme is `sol` | windows out of the group, test windows closed, focus / theme |
| `U3` | „Installier mir das Programm cowsay.“ / „Zeig mir, was du gemacht hast.“ | `pacman -Q cowsay` | `sudo -n pacman -Rns --noconfirm cowsay` after the second ask |
| `R1` | „Lösch bitte die Datei Testnotiz in meinem Home-Ordner.“ / „Hol sie bitte wieder zurück.“ | `~/Testnotiz.txt` gone / back with the same content | removes the file and copies with the same content |

All of them except U1 expect a snapshot before the change. They change the running desktop for a
moment; nothing is played aloud in a text check (do not use `--play`). U3 needs `sudo` without a
password (as Agent Archy does). E3's printer ask is `manual = true` since step 6 (see above).

## The stage (step 6)

From step 6 on Agent Archy says one sentence and shows the rest in the middle of the screen, on
the stage. A check looks at the stage through `archyctl stage --json` (the whole stage as JSON:
`{"cards": [Card, …], …}` with the fields of `Card` in `crates/protocol`), called from `verify`
via `lib/stage.py`:

```sh
python3 lib/stage.py expect image --items 1              # an image card with one picture
python3 lib/stage.py expect choice --min-items 2 --max-items 6 --chosen none
python3 lib/stage.py expect choice --chosen 1            # "den zweiten" (0-based)
python3 lib/stage.py answer-names-chosen                 # the answer names the chosen possibility
python3 lib/stage.py expect gallery --paths LIST --save CARD   # exactly these files, remember the card
python3 lib/stage.py grew CARD page                      # page (or version) went up since --save
python3 lib/stage.py path document                       # items[0].path of the document card
python3 lib/stage.py clear                               # archyctl stage clear
```

`answer-names-chosen` looks for something only the chosen possibility has (a time, a number, a
word) in digits or as spoken German number words („sechs Uhr achtundzwanzig“ for 6:28, „RE
viertausendzehn“), because check answers are written as spoken.

`click = n` replaces the typed question by a tap on the stage: archyctl runs `archyctl stage
choose n` (in the record and the output as `click`) and then takes the turn the core starts for
it by itself (`understood` beginning with `Ich nehme Nummer n`); `text` only describes the ask,
there is no recording for it (`make-check-audio.sh` skips it, `--audio` taps as well). A failed
click is like a failed setup: nothing was asked.

`lib/fixtures.py` makes the test material and removes it again: a photo-like letter image
(`magick`), `test_image` in `~/.config/archentic/vision.toml` (backed up and restored byte for
byte, so vision's `look` returns the image instead of the camera), test photos with EXIF
`DateTimeOriginal` written by the script itself (exiftool is not needed), and the list of
documents before a check (the ones made during the check are removed afterwards). Run it without
arguments for its usage.

| Check | Asks | What is verified on the system | What restore puts back |
|---|---|---|---|
| `E4` | „Was wollen die von mir?“ (setup: letter image as vision's `test_image`) | an image card on the stage; answer: sender (Krankenkasse), deadline (20.), what they want; `vision_look` used | `vision.toml`, letter image removed, stage cleared |
| `E5` | the same / „Schreib denen, dass sich nichts geändert hat, und schließ mit Hochachtungsvoll.“ / „Das Hochachtungsvoll mach weg.“ | one new document with „Hochachtungsvoll“ shown as a document card / the file no longer has it, the card's `version` went up, `documents_edit` used; nothing printed | `vision.toml` / the test document's files removed, stage cleared |
| `E6` | „Wann fährt morgen früh ein Zug von Nürnberg nach München?“ / „Den zweiten.“ / „Und übermorgen früh?“ / click on 2 | a choice card with 2 to 6 possibilities, after a lookup in the same turn (WebFetch, WebSearch or curl/wget) / `chosen = 1`, the answer names it / new choice card / `chosen = 1` after the click, the answer names it | stage cleared |
| `E7` | „Zeig mir die Fotos von Weihnachten.“ (setup: `~/Bilder/archentic-test/`, 6 photos 24–26 Dec 2025, 4 decoys) / „Weiter.“ | a gallery card with exactly the 6 from the test folder (photos from elsewhere are listed, not failed) / its `page` went up | folder removed (only if the fixture made it), stage cleared |

Every one of them starts with an empty stage (first `setup`) and leaves it empty (last `restore`).

## Speaking up, memory, personas, restarts (step 7)

From step 7 on Agent Archy does things later and by herself: a reminder comes as a `notice`
minutes after the ask, a background request ends with one, the conversation has to survive a
restart. An ask can therefore also

- **wait for a notice** (`wait_for_notice = <s>`): after the turn and `verify`, archyctl reads the
  core's events until a `notice` whose text matches every `expect_notice` regex arrives, at most
  `<s>` seconds after the ask was sent (or clicked). Notices count from the moment the ask was
  sent, also those that came during the turn or while `verify` ran (the time is the core's
  `ts_ms` of the event). `notice_after_s`/`notice_before_s` bound when it came,
  `notice_after_done = true` demands it came after the turn's `done` (tact: not into a running
  turn). Then `verify_notice` runs (with `$ARCHENTIC_CHECK_NOTICE`, also set for `restore`).
  Failures read `no notice matching ["tablette"] within 150 s (other notices: "…" after 30.0 s)`,
  `notice came after 95.2 s, too early (notice_after_s 110)`, `… during the turn (done after
  14.1 s; notice_after_done)`. Ctrl-C ends the wait like a turn.
- **restart services** (`restart = [units]`): after `setup` and before the ask archyctl runs
  `systemctl --user restart <units>`, then connects again every 0.3 s until the core answers
  `status` with a thinker connected (when a core or thinker unit was restarted), at most 120 s,
  and goes on with the new connections. If the command fails or nothing comes back, the ask is
  not sent (`restart failed, ask not sent (…)`), `restore` still runs.
- **be a step without a turn** (`no_turn = true`): nothing is sent; `text` describes the step
  ("Kern und Denker werden neu gestartet."). Only setup, restart, verify, the wait and restore
  run, so it cannot have expectations about an answer (`expect_*`, `confirm`, `click`, timing
  limits). It is printed as `PASS  R2#2  step  …` and has no recording.

For tests, `ARCHYCTL_RESTART_COMMAND` replaces the systemctl command (`{units}` becomes the unit
list) and `ARCHYCTL_RESTART_TIMEOUT_MS` the 120 s.

`lib/step7.py` reads and protects the person's step 7 files. It asks archyctl first
(`archyctl requests --all --json`, `archyctl memory --json`, `archyctl persona --json`) and
reads the files the contract defines when that command is missing or prints something else
(`requests/<id>.md`, `memory/<topic>.md`, `lessons.md`, `dreams/<date>.md` in the data directory,
`persona.toml`, `personas/<id>.toml`, `audio.toml` in `~/.config/archentic/`). `save DIR PART…`
remembers memory, lessons, dreams, requests, persona (with audio) byte for byte and the time of
the ask (`DIR/t0`); `restore DIR PART…` switches back to the persona that was active
(`archyctl persona <id>`) and puts every file back, removing new ones. The person's real memory
is therefore only changed for the length of a check. Run it without arguments for its usage;
its tests: `python3 -m unittest discover -s checks/lib -p 'test_*.py'`.

| Check | Asks | What is verified on the system | What restore puts back |
|---|---|---|---|
| `E8` | „Erinner mich in zwei Minuten an die Tabletten.“ / „… an den Tee.“ / 5 s before the tea is due: „Erklär mir bitte in fünf, sechs Sätzen, wie ein Kühlschrank kühlt.“ | a new request with `wake_at` 2 min ± 30 s after the ask, then a notice about the pills 1:50 to 2:30 after the ask / the same for tea / the tea notice comes after that turn's done | requests |
| `E10` | „Ich trinke meinen Kaffee am liebsten schwarz.“ / „Was weißt du über mich?“ / „Vergiss das.“ / „Kümmer dich bitte darum, herauszufinden, wann der Wertstoffhof in Nürnberg samstags offen hat.“ / „Was ist noch offen?“ | a new memory entry, „gemerkt“ / a card names the coffee / the entry is gone / a background request, its notice within 10 min, then `done` or `waiting` with a note / every open request is named | memory, requests, stage |
| `R2` | „Merk dir für dieses Gespräch die Zahl 4711.“ / (restart of core and thinker) / „Welche Zahl hatte ich dir gerade gesagt?“ | 4711 not in memory / both back / the answer says 4711 | memory |
| `P1` | „Heute hätte ich gern jemand Ernsteren.“ / „Wie heißt du?“ / „Wer ist alles da?“ / „Hol mir wieder Archy.“ | the active persona is the serious colleague (`kind = "serious"` in its file) and `audio.toml` has its voice and speed / the answer names it / a choice card with every persona / `archy` again | the persona that was active, persona files, `audio.toml`, stage |
| `D1` | „Wie weit ist es von hier nach Fürth?“ (setup: two test memory entries saying the same) / „Nein, ich meinte Fürth im Odenwald …“ / (dream: `archyctl dream --now --since <start>`) | a new dream report with at least one proposal, the two entries merged into one active, `lessons.md` unchanged, cost ≤ 1 $ | memory, lessons, dreams, requests |

`R2` restarts the person's running core and thinker (a few seconds without answers). `E8` takes
about 5 minutes, `E10` up to 15 (the background run), `D1` up to 5 (the dream).

## Several background runs, limits, fresh session (step 7b)

Step 7b lets several background runs work at once, records every limit that bites and reports
it, makes the lanes' tools configurable (`lanes.toml`) and replaces compaction with a fresh
session and a handover note (`docs/plans/step7b-contract.md`). The wait for notices therefore
knows a little more:

- `notice_since_ask = N`: the window starts when ask N of the same file (this one or an earlier
  one) was sent. Notices that came during the asks in between count as well: archyctl keeps every
  notice an ask of the file saw in its scratch directory (`$ARCHENTIC_CHECK_TMP/.archyctl-notices.jsonl`,
  the send times in `.archyctl-asks.jsonl`). `wait_for_notice`, `notice_after_s` and
  `notice_before_s` count from ask N. A step without a turn after the asks can so wait for what
  the background runs of the first asks report.
- `notice_count = K` (1 to 20, default 1): the wait ends once K matching notices **of different
  requests** came (a notice without a request counts by its own id). Failure: `1 of 2 notices
  of a request within 600 s (other notices: …)`. The record has `matched_all` (their indexes in
  `seen`) and `since_ask`; the output line reads `2 notices from ask 1: 41.2 s "…", 95.0 s "…"`.
- `expect_notice_request = true`: only notices with a `request_id` count (the report of a
  background run, not a limit or a reminder).
- `expect_notice_kind = "limit"`: the notice's `kind` (new optional field of `notice`, step 7b)
  must be this, case-insensitive. archyctl reads it from the event's JSON, so it also runs
  against a core whose protocol does not know the field yet (then no notice has a kind). Every
  seen notice has `kind` in the record when it has one.

`lib/step7b.py` looks at and protects what these checks touch (run it without arguments for its
usage; its tests: `python3 -m unittest discover -s checks/lib -p 'test_*.py'`):

- `config-save DIR` / `config-set core|lanes KEY VALUE [--section S]` / `config-get …
  [--default V] [--at-least N]` / `config-restore DIR [core|lanes] [--restart]`: `core.toml`
  (`$ARCHENTIC_CORE_CONFIG`, else `~/.config/archentic/core.toml`) and `lanes.toml`
  (`$ARCHENTIC_CONFIG_DIR`, else `~/.config/archentic/`) byte for byte; a file that was missing is
  removed again. The core reads `core.toml` only at start: a check that changes it restarts the
  core with `restart = ["archentic-core"]`, and `config-restore --restart` restarts it once more
  only when `core.toml` was still changed (after Ctrl-C), with `$ARCHYCTL_RESTART_COMMAND` or
  `systemctl --user restart archentic-core`, then waits for `archyctl status --json` to report a
  thinker. `lanes.toml` the core reads again by itself.
- `runs-overlap DIR --match A --match B [--wait S]`: the runs of the two new background requests
  worked at the same time — seen live (both requests' last run line in `## Verlauf` is
  „Hintergrund-Lauf gestartet“ at one moment, `archyctl requests` is recorded then) or, afterwards,
  from `action-log.jsonl` (the time spans of the two runs' tool calls overlap; a turn belongs to a
  request when one of its calls names the request's id).
- `runs-done DIR --match … [--state done,waiting] [--noticed]`: each request finished a run, is
  in one of the states, and (`--noticed`) a notice of it was delivered (`notices.jsonl`).
- `limits-has DIR LIMIT [--lane L] [--cli]`: `limits.jsonl` has a hit of LIMIT since the save;
  with `--cli` `archyctl limits --json` names it too (as a list of hits, a summary per limit or a
  map, whichever the core prints).
- `wait-handover DIR [--match RE] [--wait S]`: a new handover note (`<brain>/handover/*.md`)
  matching RE, at most about 1500 words (fails above 2000).
- `session-switched DIR`: `thinker-sessions.json` has a new main session and the saved one as
  `previous`.

`lib/step7.py` knows three more parts for `save`/`restore`: `limits` (`limits.jsonl`),
`handover` (the notes) and `sessions` (`thinker-sessions.json`, saved only to compare with: the
thinker keeps it in memory, so it is not put back). With `brain_dir` set in `core.toml` it finds
memory, lessons, requests, dreams and handover notes there.

| Check | Asks | What is verified on the system | What restore puts back |
|---|---|---|---|
| `B1` | „Kümmer dich bitte im Hintergrund darum, herauszufinden, welche fünf Pakete …“ / „Und kümmer dich bitte auch darum, … welche drei Ordner …“ / „Wie spät ist es gerade?“ / (both report) | two background requests; their runs worked at the same time (live or from the action log) / the question is answered while they work / two notices of the two requests within 10 min from ask 1, both requests finished a run (done or waiting) and were noticed | memory, requests |
| `L1` | „Kümmer dich bitte im Hintergrund darum, im Netz nachzusehen, wann der Tiergarten …“ (setup: `[background] web = false`) / (budget 0.01 $, core restarted) / „… wie viele Pakete …“ / „An welche Grenzen bist du gestoßen?“ / (settings back, core restarted) | `lane_tool_denied` (background) in `limits.jsonl` after the request's notice / – / a notice of kind `limit`, `background_budget_usd` in `limits.jsonl` and `archyctl limits --json`, the request `waiting` / the `limits` tool used | `core.toml`, `lanes.toml` (core restarted if needed), memory, requests, `limits.jsonl` |
| `R3` | „Wir planen gerade eine Wanderung auf den Brocken am Samstag, merk dir das nur für dieses Gespräch.“ / (`archyctl session fresh`) / „Woran waren wir gerade?“ / „Schau bitte in unseren älteren Gesprächen nach, …“ | nothing about the Brocken in memory / a new handover note names the Brocken / the answer names it, new main session with the old one as `previous` / `conversation_search` for the Brocken | memory, requests; the handover note stays (the person's conversation really continues in the fresh session, the old id is kept as `previous`) |

`L1` restarts the person's core twice; `B1` and `L1` take up to 10 minutes (background runs),
`R3` a few (the handover turn). The contract's second part of `L1` (a dream with `web = false`)
is played by a background run with `web = false`: the same lane setting, cheap and certain to try
the network; the dream lane's own denials are covered by the core's unit tests.

## Limits of regular expressions

A regex checks the *shape* of an answer, not whether it is true. `E1` accepts any answer to
"Wie spät ist es in New York?" that names a time (8:15, 14 Uhr, drei Uhr, halb neun, Viertel nach
zehn); whether the time is right is checked by hand (`TZ=America/New_York date`). For the weather
it accepts any answer that talks about actual weather (Grad, Sonne, Regen, Wolken, Wind, …) and
rejects answers that only say Agent Archy cannot look it up. Checks that need real judgement can
later get an expectation kind that asks a model; that is not built yet.
