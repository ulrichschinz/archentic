# Step 3, trial c: audio through PipeWire from Rust

_Measured 2026-12-01 on `machine` (PipeWire 1.6.12, WirePlumber, graph rate 48 kHz, default quantum
1024, min-quantum 32). Default sink: Jabra Link 380 (headset dongle, volume 0.40). Default source:
NexiGo N930AF webcam mic (suspended when idle). OBS was running and held the Auna CM900 desk mic and
the Jabra monitor open the whole time, so the graph was already running._

Binary: `trial-audio` (package `archentic-audio`, `crates/audio/src/bin/trial-audio.rs`).
Library modules for step 4: `pw` (PipeWire session with capture and/or playback stream),
`signal` (click, detection, WAV), `http` (TTS streaming, STT upload). The cpal comparison
(`cpal_io`, subcommand `trial-audio cpal`) was removed in step 4 together with the `cpal`
dependency; its numbers stay below. The step-4 service `archentic-audio` builds on `pw` in its
own module `engine`.

```sh
cargo build -p archentic-audio --release
trial-audio record --seconds 3 --out rec.wav --stt      # 16 kHz mono s16 WAV, then STT
trial-audio play file.wav [--raw-rate 24000] [--gain 0.3]
trial-audio latency --runs 10                           # start-up latency, plays only silence
trial-audio --latency 256/48000 latency --runs 10       # same with node.latency 256/48000
trial-audio loopback --source monitor|mic|both [--target <node>] [--amp 0.1]
trial-audio tts [--prewarm] [--save out.wav]            # streamed TTS, play on first chunk
trial-audio stt file.wav
```

## Chosen crate: `pipewire` 0.10 (feature `v1_2_0`)

The API is low level (format pods, raw buffers, a main loop) but was fine: about 400 lines for a
session that runs a capture and a playback stream in one loop, with timing. It gives what step 4
needs and cpal does not: stream properties (`node.latency`, `target.object`, `media.role`,
`stream.capture.sink`), the device delay (`pw_time.delay`), the quantum (`pw_time.size`), the
number of frames the graph wants per cycle (`buffer.requested`), and PipeWire does format
conversion and resampling for us (we ask for s16le mono at 16 kHz or 24 kHz and get it).

cpal 0.17 (ALSA host → pipewire-alsa) works too, but with 2048-frame periods it is much slower
to start capturing and adds about 128 ms per capture buffer at 16 kHz. **Recommendation: pipewire
crate; drop cpal from the step-4 service** (it is only in this crate for the comparison).

## Numbers

Start = `pw::init` + connect to the daemon + create and connect the stream (everything a service
would do once). Release build.

| Measurement | default (1024/48000) | `--latency 256/48000` |
|---|---|---|
| capture: start → first buffer (10 runs) | min 29, median 36, max 104 ms | min 16, median 18, max 19 ms |
| capture: one earlier series (5 runs) | 17 – 162 ms, median 51 | — |
| capture: device delay (`pw_time.delay`) | 32 ms | 16 ms |
| capture buffer size at 16 kHz | 341 frames (21 ms) | 85 frames (5 ms) |
| playback: start → first buffer consumed (10 runs) | min 17, median 31, max 71 ms | min 31, median 32, max 47 ms |
| playback: delay to device (`pw_time.delay`) | 32 ms | 16 ms |
| playback: frames requested per cycle at 48 kHz | 1024 | 256 |
| stream state `streaming` reached after | ~10 ms | ~10 ms |

The spread in capture start (up to 100–180 ms) comes from waking up the suspended webcam mic: the
stream is `streaming` after ~10 ms, the first buffer comes when the ALSA device is running.

**Loopback (round trip):**
- Via the **monitor of the default sink**: click found in every run (ncc 1.00), round trip **0 ms**
  measured from the app: the monitor delivers what our playback stream wrote in the same graph
  cycle. That proves the measurement chain, but says nothing about the acoustic path.
- Via the **microphone** (default webcam mic and the Auna CM900 desk mic, 3 runs each, click 5 ms,
  1 kHz, −20 dBFS, sink volume 0.40): **click not found**. The person wears a headset (Jabra), so the
  speakers are not acoustically coupled to the mics. The click was deliberately not made louder.
  Estimate from the reported delays: 32 ms (to device) + 32 ms (from device) + up to one quantum of
  scheduling ≈ **65–85 ms** at the default quantum, ≈ 35–40 ms at 256/48000. One early run gave a
  false hit at −214 ms (a start-up transient of the mic); the search now starts at the moment the
  click was handed over.

**Streaming TTS** (`"Hallo, ich bin Agent Archy."`, voice `vivian`, `response_format: "pcm"` =
s16le mono 24 kHz, played at gain 0.3; 5 runs):

| | without prewarm (stream created on first chunk) | with prewarm (stream open before request) |
|---|---|---|
| request → HTTP headers | 398 – 419 ms | 411 – 412 ms |
| request → first PCM chunk | 444 – 464 ms | 456 – 457 ms |
| request → first audio handed to PipeWire | 456 – 478 ms | 459 – 460 ms |
| request → first sound at device (+32 ms delay) | **488 – 510 ms** | **491 – 492 ms** |
| request → last chunk (≈3 s of audio) | 1.14 – 1.28 s | 1.24 – 1.32 s |
| underruns | 0 | 0 |

Synthesis runs ~2.5× faster than real time, so playing from the first chunk never ran dry. Creating
the playback stream costs ~12–14 ms; keeping it open (prewarm) saves just that. Time to first sound
is dominated by the TTS service (~450 ms to the first chunk; the server sends the headers only
together with the first audio).

**STT** (`POST /v1/audio/transcriptions`, multipart `file`, `model=whisper-1`):
- room recording (3 s, 16 kHz): 1630 ms on the first request after a while (once), then ~200 ms
  and 452 ms; text `"* Musik *"` or `"."` (room noise / OBS) — the chain mic → WAV → STT works.
- the TTS output saved as WAV: **196–205 ms → "Hallo, ich bin Agent Archie."** (TTS → PCM → STT
  works end to end; Whisper spells the name "Archie").

**cpal comparison** (3 runs, device "Default Audio Device" = pipewire-alsa):

| | cpal | pipewire crate |
|---|---|---|
| capture: start → first callback | 173 – 330 ms (2048 frames = 128 ms per buffer) | 17 – 104 ms (341 frames) |
| cpal-reported capture delay | 222 ms (first run) | 32 ms (`pw_time`) |
| playback: start → first callback | 19 – 34 ms (2048 frames) | 17 – 71 ms (1024 frames) |
| cpal-reported playback delay | 53 ms | 32 ms |

## Pitfalls

- The `pipewire` crate uses bindgen: building needs `clang` (installed). First build ~45 s.
- Enable feature `v1_2_0` (or at least `v0_3_44`): without it there is no `TARGET_OBJECT`, no
  `buffer.requested()`, no `pw_time.size`.
- With `RT_PROCESS` the `process` closure runs on PipeWire's real-time thread, but the API does not
  require `Send`. Only move `Send` data into it (`Arc<Mutex<…>>`, `mpsc::Receiver`); never `Rc`.
  Stopping is done from a main-loop timer (every 5 ms) that checks the shared state, because the
  main loop itself cannot be touched from the RT thread.
- Playback must fill only `buffer.requested()` frames, not the whole buffer, otherwise latency
  grows to the buffer size.
- The graph quantum is shared: the smallest `node.latency` of all running nodes wins (OBS was
  running). 256/48000 halves the device delay (32 → 16 ms) and makes capture start faster, but costs
  CPU wake-ups for the whole graph.
- The default source is the **webcam** mic, not the desk mic (Auna CM900) that OBS uses. The audio
  service must pick its source explicitly (node name in its config), not rely on the default.
- A suspended source needs 20–170 ms to deliver the first buffer after the stream is connected.
- The monitor loopback cannot measure the acoustic round trip (0 ms by construction).

## Recommendation for the step-4 `audio` service

1. Use the `pipewire` crate, one main loop on its own thread, streams s16le mono: capture at
   16 kHz (what `stt` likes), playback at 24 kHz (what `tts` sends as `pcm`). Let PipeWire resample.
2. **Keep the capture stream open all the time** and write into a ring buffer (~0.5 s). When the
   talk key goes down, take the buffer from a little before the key press: no start-up delay, the
   first syllable is never cut. (Alternative: keep it connected but inactive with `set_active`.)
   Pick the source by node name from the config (the Auna desk mic, not the webcam).
3. **Keep a playback stream open** (silence costs nothing; saves ~13 ms and avoids wake-up spikes)
   and feed it from a channel; barge-in = clear the queue in the `process` callback.
4. Ask TTS for `response_format: "pcm"` and play from the first chunk; no WAV/MP3 decoding needed.
   Time to first sound ≈ TTS first chunk + ~45 ms. The 2 s budget of step 4 is spent elsewhere
   (STT ~0.2 s, thinker); audio itself is not the bottleneck.
5. Default quantum is fine for speech; set `node.latency` 512/48000 at most if echo detection or
   barge-in needs it. Use `media.role = Communication`.
6. Send STT a 16 kHz mono WAV built in memory (`hound` into a `Vec`), multipart `file`, `model`.
7. Echo: the person uses a headset, so no echo cancellation is needed at the desk. For loudspeakers later,
   PipeWire's `echo-cancel` module would be the place, not our code.
