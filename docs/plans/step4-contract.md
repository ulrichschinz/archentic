# Schritt 4 — Vertrag zwischen den Teilen (Arbeitsgrundlage)

_Angelegt 2026-12-01 vor dem Bau von Schritt 4. Baut auf `step3-contract.md` auf, alles dort gilt
weiter. Hält fest, worauf sich `core`, `audio`, `shell`, `archyctl`, Denker und Units in Schritt 4
verlassen. Text deutsch, alle Namen im Code englisch._

## Ziel

Menü-Taste halten → sprechen → loslassen → Agent Archy antwortet hörbar. Erstes Wort der Antwort
höchstens 2 s nach dem Loslassen (Anliegen E1). Taste erneut drücken unterbricht sie sofort.

## Neue Ereignisse (schon in `crates/protocol/src/lib.rs`, Schema und TypeScript erzeugt)

| Ereignis | Richtung | Bedeutung |
|---|---|---|
| `talk {action: start\|stop}` | archyctl → Kern | Sprech-Taste gedrückt/losgelassen |
| `listen {active}` | Kern → alle Oberflächen | Aufnahme starten/stoppen |
| `listen_file {path, play, client_ref?}` | archyctl → Kern → alle Oberflächen | WAV-Datei wie eine Aufnahme behandeln (Test) |
| `ask {…, voice?: VoiceInfo}` | audio → Kern | gesprochene Frage, `source: voice`, `voice.released_ts_ms`, `audio_ms`, `stt_ms`, `play` |
| `speak {turn_id, seq, text, play}` | Kern → alle Oberflächen | ein fertiger Satz der Antwort für TTS |
| `sounding {turn_id, seq, sound_ts_ms, tts_ms}` | audio → Kern | Satz `seq` ist hörbar geworden |
| `timed {turn_id, timings: VoiceTimings}` | Kern → alle Oberflächen | Zeiten einer gesprochenen Runde |
| `audio_state {phase, detail?, client_ref?}` | audio → Kern → alle Oberflächen | idle/listening/transcribing/speaking, `detail` deutsch für die Shell („Nichts verstanden“) |

Änderungen am Protokoll nur in `crates/protocol/src/lib.rs`, danach
`cargo run -p archentic-protocol --bin protocol-gen`. Wer eins braucht, das fehlt: im Ergebnis
melden statt still erfinden; kleine, rückwärtskompatible Ergänzungen (neues optionales Feld) sind
erlaubt, wenn sie im Ergebnis stehen.

## Kern (`crates/core`)

- `talk start`: läuft eine Runde, wird sie abgebrochen wie bei `cancel` (Ins-Wort-Fallen). Dann
  `listen {active:true}` an alle Oberflächen. Ist kein Client mit Namen `audio` verbunden: zusätzlich
  `error {message:"Ich kann gerade nicht hören: der Ton-Dienst läuft nicht."}`.
- `talk stop`: `listen {active:false}` an alle.
- `listen_file`, `audio_state`: unverändert an alle Oberflächen weiterreichen (nicht an den Denker).
- `ask` mit `source: voice` und `voice`: Der Kern merkt sich `voice` für die Runde. Während die
  Antwort als `think_delta` kommt, schneidet er sie in Sätze und schickt jeden fertigen Satz als
  `speak` (`play` aus `voice.play`). Satzende: `.`, `!`, `?`, `…`, `:` oder Zeilenumbruch, gefolgt
  von Leerraum oder Ende — aber nicht bei Zahlen (`3.5`, `14.30`, `1.` als Datum) und gängigen
  Abkürzungen (`z. B.`, `d. h.`, `bzw.`, `ca.`, `Dr.`, `Nr.`, `usw.`). Der erste Satz darf früher
  raus: Ist er nach 80 Zeichen noch offen, beim nächsten Komma schneiden (früher Ton). Bei
  `think_done` den Rest als letzten `speak` schicken. Markdown-Reste (`*`, `#`, Backticks) vor dem
  Senden entfernen. Abgebrochene Runden schicken keine `speak` mehr.
- Text-Runden (`source` text/check) bekommen keine `speak` (Einstellung `speak_text_turns = false`
  in `core.toml`, Standard false).
- Zeiten: aus `voice.released_ts_ms` (Uhr von audio, gleiche Maschine) und eigener Uhr:
  `to_text_ms` = Eingang `ask` − Loslassen, `to_first_text_ms` = erstes `think_delta` − Loslassen,
  `to_first_sound_ms` = `sounding.sound_ts_ms` für `seq 0` − Loslassen, `tts_first_chunk_ms` =
  `sounding.tts_ms` für seq 0, `stt_ms` aus `voice`. `timed` wird gesendet und eine Zeile
  `{ts_ms, turn_id, text, timings}` an `~/.local/share/archentic/timings.jsonl` angehängt, sobald
  `sounding seq 0` da ist, spätestens 30 s nach `done` (dann ohne `to_first_sound_ms`).
  Journalzeile `turn voice turn_id=… to_text_ms=… to_first_text_ms=… to_first_sound_ms=…`.
- `status`: zusätzlich nichts nötig (die Client-Liste zeigt `audio`, `shell`).
- Tests im Stil von `hub.rs`/`tests/turn.rs`: Satzschnitt (Tabelle mit Grenzfällen), Barge-in,
  `speak` nur bei voice, `timed`-Berechnung, Weiterleitung `listen_file`/`audio_state`.

## Ton-Dienst `audio` (`crates/audio`, Binary `archentic-audio`)

- Rust, Crate `pipewire` (siehe `crates/audio/TRIALS.md`; `cpal` nicht verwenden). Verbindet sich
  per Unix-Socket (oder WebSocket) mit dem Kern, `hello {role: surface, name: "audio"}`,
  Wiederverbindung alle 2 s.
- Einstellungen `~/.config/archentic/audio.toml` (fehlt sie: Standardwerte): `stt_url`
  (`http://127.0.0.1:8881`), `tts_url` (`http://127.0.0.1:8880`), `voice` (weibliche Stimme, siehe
  unten), `language` (`german`), `instructions` (optional, Sprechanweisung an TTS), `input`
  (PipeWire-Ziel, Standard: Standard-Mikrofon; auf `machine` ist das das Auna CM900), `output`
  (Standard: Standard-Ausgabe, das Jabra-Headset), `pronounce` (Tabelle Wort → Schreibung für TTS,
  Standard `{"Archy" = "Artschi"}` damit der Name englisch klingt), `max_record_s` (60).
- `listen active:true`: laufende Wiedergabe **sofort** stoppen (Puffer verwerfen, Ziel < 50 ms),
  Satz-Warteschlange leeren, Aufnahme starten (16 kHz mono s16), `audio_state listening`.
  Aufnahme-Stream möglichst warm halten, damit die ersten Silben nicht fehlen (z. B. Stream dauerhaft
  offen und Puffer nur bei Bedarf sammeln, oder einen kurzen Vorlauf-Ringpuffer).
- `listen active:false`: Aufnahme beenden, `released_ts_ms` merken, `audio_state transcribing`,
  WAV an `stt` (`POST /v1/audio/transcriptions`, multipart, `model=whisper-1`, `language=de`). Leerer
  Text, zu kurze Aufnahme (< 300 ms) oder nur Stille: `audio_state idle` mit `detail:"Nichts
  verstanden"`, kein `ask`. Sonst `ask {text, source: voice, voice{…, play:true}}`.
- `listen_file {path, play, client_ref}`: WAV lesen (auf 16 kHz mono umrechnen), genauso an `stt`,
  `released_ts_ms` = Zeitpunkt des Eingangs, `ask` mit `client_ref` und `voice.play = play`.
- `speak`: Sätze einer Runde in Reihenfolge abarbeiten. Je Satz `POST /v1/audio/speech`
  (`response_format: "pcm"` wenn der Server es kann, sonst wav; Aussprache-Tabelle vorher anwenden),
  gestreamt abspielen, sobald der erste Block da ist; den nächsten Satz schon holen, während der
  vorige spielt (eine Anfrage voraus). `sounding` beim ersten Block jedes Satzes. Bei `play:false`
  TTS trotzdem holen (Zeitmessung), aber nicht abspielen. `audio_state speaking` / am Ende `idle`.
  `speak` einer abgebrochenen oder alten Runde ignorieren (neue Runde verdrängt alte).
- Läuft `stt` oder `tts` nicht: `audio_state idle` mit verständlichem `detail`, kein Absturz.
- Unit `systemd/archentic-audio.service` (`PartOf=archentic.target`, `After=archentic-core.service
  pipewire.service`, `Restart=always`, `RestartSec=2`); im Target per `Wants=` mitziehen.

## Oberfläche `shell` v0 (`crates/shell`, Binary `archentic-shell`)

- GTK4 + gtk4-layer-shell wie Probe a (`trial-overlay`); `ensure_layer_shell_linked()` am Start.
  Für v0 reicht natives GTK (Labels), keine Web-Ansicht. Schmaler Streifen am unteren Rand des
  fokussierten Bildschirms, nimmt nie den Fokus, Layer `Overlay`, exklusive Zone 0.
- Verbindet sich als `hello {role: surface, name: "shell"}` (Wiederverbindung alle 2 s; Netzwerk in
  einem eigenen Thread/Tokio, Ereignisse per Kanal in den GTK-Hauptloop).
- Zeigt: bei `listen active:true` „Ich höre …“; bei `audio_state transcribing` „…“; bei
  `understood` mit `source: voice` den verstandenen Text; dann die Antwort aus `say` (mitlaufend,
  bei Überlänge die letzten Zeilen); `working` als kleine Zeile; `audio_state` mit `detail` (z. B.
  „Nichts verstanden“); `error`. Text-Runden aus `archyctl` zeigt sie nicht. Blendet sich 6 s nach
  `done` bzw. nach dem Ende des Sprechens (`audio_state idle`) aus. Unsichtbar heißt: Fenster
  versteckt, nicht nur leer.
- Läuft die Shell nicht, funktioniert das Gespräch trotzdem (Kern und audio hängen nicht von ihr ab).
- Unit `systemd/archentic-shell.service`: braucht die grafische Sitzung (`PartOf=graphical-session.target`,
  `After=graphical-session.target archentic-core.service`, `WantedBy=graphical-session.target`,
  `Restart=always`, `RestartSec=2`). Hyprland stellt `graphical-session.target` bereit (voxtype nutzt
  es auch).

## `archyctl`

- `archyctl talk start|stop` — schickt `talk`, wartet nicht auf Antwort, beendet sich schnell
  (Ziel < 30 ms; wird von Hyprland bei jedem Tastendruck gestartet).
- `archyctl timings [-n 10] [--json]` — liest `timings.jsonl` und zeigt je gesprochener Runde
  Loslassen → Text, → erstes Wort, → erster Ton, STT, TTS; darunter Median und Maximum.
- `archyctl check E1 --audio [--play]` — für jede Frage eine Sprachdatei aus
  `checks/audio/<ID>-<n>.wav` (fehlt sie: Fehlermeldung, wie man sie erzeugt), schickt
  `listen_file {path, play, client_ref}`, wartet auf `understood` mit diesem `client_ref`, sammelt die
  Antwort wie bisher und dazu `timed`. Prüft zusätzlich `max_release_to_first_text_ms` und
  `max_release_to_first_sound_ms`, wenn in der Check-Datei gesetzt, und dass der verstandene Text der
  Frage ähnelt. `checks.jsonl` bekommt die Sprachzeiten. `check --all --audio` geht auch.
- `scripts/make-check-audio.sh`: erzeugt die Sprachdateien über den TTS-Dienst mit einer **anderen**
  (männlichen) Stimme als Agent Archy, 16 kHz mono WAV. Die erzeugten WAVs werden eingecheckt.
- `checks/E1.toml`: Abschnitt für Ton: `max_release_to_first_text_ms = 2000` (Ziel des Plans),
  `max_release_to_first_sound_ms` (Messwert + Luft, z. B. 3500). Text-Grenzen bleiben.
- `watch`/`describe`: die neuen Ereignisse lesbar darstellen.

## Denker und Stimme

- Systemprompt (`services/thinker-claude/thinker.py`, `DEFAULT_SYSTEM_PROMPT`) nach `VISION.md`:
  Agent Archy, eine fremde Intelligenz (sagt das, wenn es passt, ohne Rollenspiel), deutsch,
  gesprochene Sprache, knapp; **erster Satz kurz** (damit der Ton früh kommt); keine Listen, kein
  Markdown, keine Emojis; Zahlen, Uhrzeiten und Einheiten so schreiben, wie man sie spricht, wenn
  `source` voice ist; Datum und Uhrzeit aus dem Kontext bzw. `mcp__archentic__now`; fürs Wetter im
  Netz nachschlagen, Ort per IP ermitteln statt zurückzufragen. Den Kontext `source` im Prompt der
  Runde sichtbar machen, falls noch nicht.
- Stimme: Weibliche Stimmen des TTS-Dienstes (`GET /v1/audio/voices`) mit dem Satz „Hallo, ich bin
  Agent Archy. Was kann ich für dich tun?“ (mit Aussprache-Tabelle) als Hörproben nach
  `~/services/tts/samples/archy/` schreiben; eine als Standard in `audio.toml` vorschlagen. Uli hört
  und entscheidet; der Vorschlag gilt bis dahin.

## Tasten (Hyprland, `home/.config/hypr/keybinds.lua` ↔ `~/.config/hypr/keybinds.lua`)

- Menü-Taste: drücken → `archyctl talk start`, loslassen (`release = true`) → `archyctl talk stop`.
- voxtype-Diktat zieht auf **Scroll Lock** (Keysym `Scroll_Lock`), gleiche Art (start/stop).
- Spiegel und Live-Datei gleich halten; `hyprctl reload` erst bei der Zusammenführung.

## Installation

`scripts/install.sh`: Binaries `archentic-audio`, `archentic-shell` dazu, Units
`archentic-audio.service`, `archentic-shell.service` (Shell mit `enable` auf
`graphical-session.target`), Spiegel in `home/.config/systemd/user/`. `archentic.target` zieht
`archentic-audio.service` mit.

## Regeln für alle Bauenden

- Laufende Dienste des Nutzers (`archentic.target`, `stt`, `tts`, `voxtype`) nicht stoppen oder
  neu starten, nichts nach `~/.local/bin` oder `~/.config` installieren — das macht erst die
  Zusammenführung. Lesen und Anfragen an `stt`/`tts` sind erlaubt. Für eigene Tests einen Kern auf
  eigenem Socket/Port starten (`archentic-core` hat Optionen dafür) oder Fakes im Test.
- Ton abspielen nur kurz und leise (das Headset sitzt evtl. auf Ulis Kopf). Aufnehmen ist erlaubt.
- `cargo build`/`cargo test` für das eigene Paket müssen grün sein; `cargo clippy` ohne neue Warnungen.
- Englisch im Code, deutsch in dem, was Agent Archy oder die Shell zum Menschen sagt.
