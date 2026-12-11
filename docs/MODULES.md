# Modulvertrag

_Angelegt 2026-12-01 in Schritt 3. Hält fest, was ein Modul mitbringen muss, damit es in archentic
mitläuft. Der Text ist deutsch, alle Namen im Code, in Dateien und Feldern englisch (Wörterliste in
`PLAN.en.md`)._

Ein **Modul** ist ein eigener Dienst mit einer beschriebenen Schnittstelle (Bauregel 1 in `PLAN.md`,
Entscheidung 11). Es läuft als eigener Prozess, kann ersetzt, neu gestartet oder weggelassen werden,
ohne dass die anderen es merken. In welcher Sprache es geschrieben ist, ist gleich, solange es die
Schnittstelle spricht.

Jedes Modul bringt genau fünf Dinge mit:

1. eine **systemd-User-Unit**
2. ein **Manifest** in `~/.config/archentic/modules.d/<name>.toml`
3. eine der drei **Schnittstellen**: Ereignisse, MCP oder OpenAI-kompatibles HTTP
4. **Protokollierung ins Journal**, Einstellungen und Daten an festen Orten
5. eine **Prüfung**, die `archyctl check` ausführen kann

## Arten von Modulen

| `kind` | Aufgabe | Schnittstelle | Beispiele |
|---|---|---|---|
| `core` | der Kern selbst (genau einer) | Ereignisse (Server), MCP (Server) | `core` |
| `surface` | Oberfläche: was der Mensch sieht und hört | Ereignisse (Client, Rolle `surface`) | `archyctl`, `audio`, `shell`, die Bühnen-Seite des Kerns |
| `thinker` | das Sprachmodell dahinter | Ereignisse (Client, Rolle `thinker`) | `thinker-claude` |
| `capability` | Fähigkeit: etwas, das Agent Archy tun kann | MCP (Server) | `desktop`, `vision`, `files`, `documents` |
| `sense` | Sinn: hören, sprechen, später sehen | HTTP, OpenAI-kompatibel | `stt`, `tts` |

## 1. Die Unit

- Liegt im Repo unter `systemd/<unit>` (eigene Dienste) bzw. beim Dienst (`services/stt/stt.service`),
  installiert nach `~/.config/systemd/user/`, Spiegel in `home/.config/systemd/user/`.
  `scripts/install.sh` erledigt das für die eigenen Dienste.
- Name: `archentic-<name>.service`. Ausnahme sind Dienste, die es vor archentic schon gab und die
  auch andere benutzen (`stt.service`, `tts.service`); sie behalten ihren Namen.
- Pflicht für eigene Module:

  ```ini
  [Unit]
  PartOf=archentic.target
  StartLimitIntervalSec=0

  [Service]
  Restart=always
  RestartSec=2

  [Install]
  WantedBy=archentic.target
  ```

  `PartOf=` sorgt dafür, dass `systemctl --user stop|restart archentic.target` das Modul mitnimmt.
  `Restart=always` mit `StartLimitIntervalSec=0`: ein abgestürztes Modul kommt nach 2 s wieder,
  systemd gibt nie auf.
- Wer den Kern braucht, setzt `After=archentic-core.service` und `Wants=archentic-core.service`,
  muss aber trotzdem damit leben, dass der Kern kurz weg ist: Clients verbinden sich alle 2 s neu.
- Pfade in der Unit mit `%h` statt eines festen Home-Ordners, damit sie auch für andere Menschen taugt.
- `archentic.target` (in `systemd/`) zieht über `Wants=` alle Module, die immer laufen sollen; es
  selbst hängt an `default.target` und startet so mit der Anmeldung.

## 2. Das Manifest

Eine TOML-Datei je Modul in `~/.config/archentic/modules.d/<name>.toml`. Die Vorlagen der
vorhandenen Module liegen im Repo unter `config/modules.d/` und werden von `scripts/install.sh`
installiert. Der Kern liest den Ordner beim Start und danach alle 2 s wieder (Schlüssel
`modules_dir` in `core.toml`): Neue Manifeste mit `kind = "capability"` und einer MCP-Schnittstelle
verbindet er im laufenden Betrieb, ohne Neustart, und bietet ihre Werkzeuge dem Denker als
`<modul>_<werkzeug>` an; entfernte verschwinden wieder. Ungültige Manifeste: WARN im Journal,
übersprungen. `archyctl modules` zeigt alle Module mit Zustand und Werkzeugen. Seit Tempo
(2026-12-04) richtet sich die Liste (`tools/list`) nach der Spur in der MCP-Adresse (`?lane=`):
Eine Sitzung im Hintergrund oder im Nachtlauf sieht nur, was die Spur-Regeln (`lanes.toml`,
`hub::lane_policy`) dort überhaupt erlauben können, Modul-Werkzeuge nach ihrer Risikoklasse;
`dream_report` gibt es nur im Nachtlauf. Der Wächter bleibt die eigentliche Schranke. Die Unit eines
Moduls gehört zu `archentic.target` (`WantedBy=`), wird aber von `install.sh` einzeln eingeschaltet
(nicht über `Also=`).

### Felder

| Feld | Pflicht | Bedeutung |
|---|---|---|
| `manifest` | ja | Version des Manifest-Formats, derzeit `0` |
| `name` | ja | eindeutiger Name, Kleinbuchstaben und `-`, gleich dem Dateinamen |
| `kind` | ja | `core`, `surface`, `thinker`, `capability` oder `sense` (siehe oben) |
| `description` | ja | ein Satz, was das Modul tut (englisch) |
| `version` | ja | Version des Moduls (bei fremden Programmen deren Version) |
| `unit` | ja | Name der systemd-User-Unit, z. B. `archentic-core.service` |
| `languages` | ja | Sprachen, die das Modul mit dem Menschen spricht oder versteht (`["de"]`); leer, wenn es nicht mit dem Menschen spricht |
| `[[interface]]` | ja, mindestens eine | Schnittstellen, siehe unten |
| `[[tool]]` | bei `capability` und `core` | ein Eintrag je MCP-Werkzeug, siehe unten |
| `[paths]` | nein | `config` (Einstellungsdatei) und `data` (Datenordner), falls vorhanden |
| `[check]` | ja | wie man prüft, ob das Modul lebt: `url` (HTTP-GET, erwartet 200) oder `command` |

**`[[interface]]`**

| Feld | Bedeutung |
|---|---|
| `type` | `events`, `mcp` oder `http` |
| `side` | `server` (das Modul bietet die Schnittstelle an) oder `client` (es verbindet sich dorthin) |
| `endpoint` | Adresse: `ws://…`, `unix:<pfad>`, `http://…`. Umgebungsvariablen wie `$XDG_RUNTIME_DIR` sind erlaubt |
| `protocol` | bei `events`: Version des Ereignis-Protokolls (`0`) |
| `role` | bei `events` als Client: `surface` oder `thinker` (wie in `hello`) |
| `mcp_server` | bei `mcp`: Name, unter dem der Denker den Server einbindet; Werkzeuge heißen dann `mcp__<mcp_server>__<tool>` |
| `api` | bei `http`: `openai` |
| `paths` | bei `http`: die angebotenen Pfade |
| `remote` | optional: Adresse im Tailnet |

**`[[tool]]` und Risikoklassen**

Jedes Werkzeug einer Fähigkeit nennt seine Risikoklasse; ohne Angabe gilt `change`. Seit Schritt 5
benutzt der Wächter sie: `read` geschieht einfach, `change` und `final` bekommen vor der ersten
Änderung einer Runde je einen Snapshot von `root` und `home`, `outside` fragt vorher
(`docs/project/contracts/step5-contract.md`). Die Spalte rechts ist die weitere Richtung.

| `risk` | Bedeutung | spätere Regel (Richtung, nicht beschlossen) |
|---|---|---|
| `read` | liest nur, ändert nichts | geschieht einfach |
| `change` | ändert etwas auf dem Rechner, ist zurückholbar (Snapshot, Papierkorb) | geschieht, steht im Protokoll, „mach das rückgängig“ wirkt |
| `final` | endgültig auf dem Rechner, nicht zurückholbar (löschen ohne Papierkorb, Platte formatieren) | bekommt eine Frist (Grundsatz 8 der Vision) |
| `outside` | verlässt den Rechner: senden, bestellen, bezahlen | fragt vorher (Entscheidung 9), später Frist |

Die Nie-Liste (Windows-Partitionen, `/dev/sda`, `secrets/`) ist keine Risikoklasse, sondern feste
Regel im Kern (`crates/core/src/guardian.rs`) und gilt für jedes Werkzeug. Suchen über einem
Ordner, der einen Geheimnis-Ordner enthält, lehnt der Wächter seit Nachtrag 8f nicht ab, sondern
lässt sie abgeschirmt laufen (`crates/core/src/shield.rs`): `permission_decision` trägt dann
`updated_input` (der Bash-Befehl als `<home>/.local/bin/archyctl shield -- '<befehl>'`), aber nur
für einen Denker, der im `hello` `capabilities: ["updated_input"]` ankündigt; der Denker prüft,
dass sich nur `command` geändert hat und genau so. Werkzeuge der Module bekommen nie eine
umgeschriebene Eingabe.

Die Werkzeuge von Claude Code (Befehle, Dateien, Web) stehen in keinem Manifest; jeder Aufruf
erreicht den Kern als `permission_request` und wird dort entschieden.

### Beispiel

Die Manifeste der vorhandenen Dienste liegen in `config/modules.d/` (`core.toml`,
`thinker-claude.toml`, `audio.toml`, `shell.toml`, `stt.toml`, `tts.toml`, `desktop.toml`,
`vision.toml`, `files.toml`, `documents.toml`). So sieht der Kern aus, gekürzt (das echte Manifest
nennt alle 49 Werkzeuge des Kerns, von `now` bis `mappe_revise`):

```toml
manifest = 0
name = "core"
kind = "core"
description = "Conversation, guardian and action log; routes events between surfaces and the thinker"
version = "0.1.0"
unit = "archentic-core.service"
languages = []

[[interface]]
type = "events"
side = "server"
endpoint = "ws://127.0.0.1:8890/events"
protocol = 0

[[interface]]
type = "events"
side = "server"
endpoint = "unix:$XDG_RUNTIME_DIR/archentic/core.sock"
protocol = 0

[[interface]]
type = "mcp"
side = "server"
endpoint = "http://127.0.0.1:8890/mcp"
mcp_server = "archentic"

[[tool]]
name = "now"
description = "Current date, time, weekday and time zone; optional IANA time zone"
risk = "read"

[[tool]]
name = "action_log"
description = "The last N entries of the action log"
risk = "read"

[paths]
config = "~/.config/archentic/core.toml"
data = "~/.local/share/archentic/"

[check]
command = "archyctl status"
```

Ein Sinn (`stt`):

```toml
manifest = 0
name = "stt"
kind = "sense"
description = "Speech to text: whisper-server (whisper.cpp, Vulkan) with large-v3-turbo"
version = "1.9.5"
unit = "stt.service"
languages = ["de"]

[[interface]]
type = "http"
side = "server"
api = "openai"
endpoint = "http://127.0.0.1:8881/v1"
paths = ["/v1/audio/transcriptions"]
remote = "https://<machine>.<tailnet>.ts.net:8444/v1"

[check]
url = "http://127.0.0.1:8881/health"
```

Eine Fähigkeit, gekürzt (vollständig: `config/modules.d/desktop.toml`):

```toml
manifest = 0
name = "desktop"
kind = "capability"
description = "Windows, workspaces, theme and font size through Hyprland"
version = "0.1.0"
unit = "archentic-desktop.service"
languages = []

[[interface]]
type = "mcp"
side = "server"
endpoint = "http://127.0.0.1:8892/mcp"
mcp_server = "desktop"

[[tool]]
name = "windows"
description = "Open windows with title, program and workspace"
risk = "read"

[[tool]]
name = "theme_set"
description = "Switch wallpaper and colours"
risk = "change"

[check]
url = "http://127.0.0.1:8892/health"
```

## 3. Die Schnittstellen

Es gibt genau drei (Bauregel 2). Ein Modul spricht eine davon, der Kern spricht zwei davon.

- **Ereignisse** (Oberflächen und Denker ↔ Kern): JSON über WebSocket
  `ws://127.0.0.1:8890/events` (ein Objekt je Text-Frame) oder lokal über den Unix-Socket
  `$XDG_RUNTIME_DIR/archentic/core.sock` (ein Objekt je Zeile). Jede Nachricht
  `{"v":0,"ts_ms":…,"type":"…",…}`. Die Typen stehen einzig in
  [`crates/protocol/src/lib.rs`](../crates/protocol/src/lib.rs); daraus erzeugt sind das JSON-Schema
  `crates/protocol/schema/events.schema.json` und die TypeScript-Typen in `web/src/protocol/`. Ein
  Modul in Rust benutzt die Crate `archentic-protocol` direkt, eines in anderer Sprache prüft gegen
  das Schema. Jeder Client meldet sich zuerst mit `hello {role, name}` (Name = Manifest-`name`); ein
  Denker kann dabei `capabilities` nennen (derzeit nur `updated_input`, siehe oben).
  Den Ablauf einer Runde beschreibt `docs/project/contracts/step3-contract.md`.
- **MCP** (Fähigkeiten): ein MCP-Server, bevorzugt „streamable HTTP“ auf `127.0.0.1` mit einem
  eigenen Port ab 8891; `stdio` ist für fremde Server erlaubt, dann startet sie der Denker. Jedes
  Werkzeug steht im Manifest mit Risikoklasse. Werkzeugnamen englisch, Beschreibungen englisch,
  Ergebnisse so, dass Agent Archy sie dem Menschen auf Deutsch sagen kann.
- **HTTP, OpenAI-kompatibel** (Sinne): `/v1/audio/transcriptions` (hören), `/v1/audio/speech`
  (sprechen), dazu `GET /health`. Damit lässt sich jeder Sinn durch einen anderen Anbieter ersetzen,
  und jedes Gerät im Tailnet kann ihn benutzen.

Belegte Ports (neue Module nehmen den nächsten freien ab 8891, dessen Gegenstück + 100 auch frei
ist, und tragen ihn hier nach):

| Port | Modul |
|---|---|
| 8765 | Präsentation (kein Modul) |
| 8880 | `tts` |
| 8881 | `stt` |
| 8890 | `core` (Ereignisse, MCP, Bühne: `/stage/` und `/stage/file/<token>`) |
| 8892 | `desktop` (MCP) |
| 8893 | `vision` (MCP) |
| 8894 | `files` (MCP) |
| 8895 | `documents` (MCP) |
| 8990 | Test-Instanz: `core` (Ereignisse, MCP, Bühne), Socket `$XDG_RUNTIME_DIR/archentic-test/core.sock` |
| 8992 | Test-Instanz: `desktop` (MCP) |
| 8993 | Test-Instanz: `vision` (MCP) |
| 8994 | Test-Instanz: `files` (MCP) |
| 8995 | Test-Instanz: `documents` (MCP) |
| 8996 | Test-Instanz: falscher runway für die Prüfungen (`checks/lib/fake_runway.py`, MCP, erfundene Aufgaben, Schritt 8) |

Die **Test-Instanz** (`archentic-test.target`, Stufe 0, `docs/project/contracts/stufe0-contract.md`) ist eine
zweite Agent Archy neben dem Betrieb, gegen die `archyctl check` läuft: Ports = Betrieb + 100,
eigene Units `archentic-test-*.service` (nicht aktiviert, startet nicht beim Booten), Daten
`~/.local/share/archentic-test/`, Einstellungen `~/.config/archentic-test/` (Vorlagen in
`config/test/`, angelegt von `scripts/make-test-config.sh`), Zwischenspeicher
`~/.cache/archentic-test/`. Ton ohne PipeWire, keine Shell, kein Nachtlauf; `stt` und `tts` teilt
sie mit dem Betrieb. Ein neues Modul bekommt dort den Port seines Betriebs-Ports + 100, eine Unit
`systemd/archentic-test-<name>.service` und ein Manifest in `config/test/modules.d/`. Achtung:
8996 ist in der Test-Instanz schon vom falschen runway belegt; das nächste Modul nimmt deshalb
nicht 8896, sondern 8897 (Test 8997).

Der Kern liefert unter `http://127.0.0.1:8890/stage/` die Bühne als Webseite aus (eingebettet, ohne
Bau-Schritt) und unter `/stage/file/<token>` nur die Dateien, die gerade auf der Bühne liegen
(verkleinerte Bilder im Zwischenspeicher `~/.cache/archentic/core/thumbs/`; Kamerabilder von
`vision` aus `~/.cache/archentic/vision/` werden nur im Speicher verkleinert, nie dort abgelegt).
HTML-Dokumente bekommen eine CSP ohne Skripte und ohne Bilder von außen. Ein Modul, das etwas
zeigen will, gibt dem Denker absolute Pfade zurück; auf die Bühne legt es der Denker mit `stage_show`.

Alle Dienste hören nur auf `127.0.0.1`. Was im Tailnet erreichbar sein soll, gibt `tailscale serve`
frei (siehe `docs/SYSTEM.md`), nicht das Modul selbst.

## 4. Protokollierung, Einstellungen, Daten

- **Journal:** Ein Modul schreibt nach stdout/stderr, systemd legt es ins Journal
  (`journalctl --user -u <unit>`). Keine eigenen Logdateien. Rust-Module benutzen `tracing` (Stufe
  über `RUST_LOG`), Python-Module `logging` mit `PYTHONUNBUFFERED=1` in der Unit. Wichtige Ereignisse
  als eine Zeile mit `schlüssel=wert`, damit man sie mit `journalctl | grep` findet (z. B.
  `turn done turn_id=… total_ms=…`).
- **Einstellungen:** `~/.config/archentic/<name>.toml`. Fehlt die Datei, gelten sinnvolle
  Standardwerte; ein Modul muss ohne Einstellungsdatei starten. Der Ordner kommt aus
  `$ARCHENTIC_CONFIG_DIR`, wenn gesetzt (die Test-Instanz setzt `~/.config/archentic-test`);
  `XDG_CONFIG_HOME` wird dafür nie umgebogen.
- **Daten des Menschen:** `~/.local/share/archentic/` (bei Bedarf Unterordner `<name>/`), bzw.
  `$ARCHENTIC_DATA_DIR`, wenn gesetzt. Lesbare
  Dateien (JSONL, TOML, Markdown), damit sie dem Menschen gehören und umziehen können (Bauregel 5).
  Was sich daraus neu bauen lässt (Index, Zwischenspeicher), gehört nach `~/.cache/archentic/<name>/`.
- **Laufzeit:** Sockets und Ähnliches unter `$XDG_RUNTIME_DIR/archentic/`.
- **Das Cockpit des Menschen** (seit Schritt 8, `cockpit_dir` in `core.toml`): Module schreiben dort
  nie selbst. Archy liest und schreibt es nur über die `brain_*`-Werkzeuge des Kerns, Karten der
  Mappe (`proposals/`) legt nur der Kern an, Personas liegen in `personas/<id>.md`.
- **Regeln des Wächters** (seit Schritt 8d): Jede Regel hat eine Stufe (beobachten, hinweisen,
  fragen, sperren) in `guardian.toml` unter `[stages]`; feste Regeln lassen sich nicht senken. Was
  eine Regel nur beobachtet hat, steht in `guard-observed.jsonl` im Datenordner (`archyctl guard
  log`); der Hook für Claude Code (`archyctl guard --hook claude-code`) schreibt dorthin und tut
  höchstens `[hook] stage` (Standard beobachten). Ein Modul-Werkzeug, das nach außen wirkt, wird
  in einem Lauf mit fremdem Text immer erfragt bzw. im Hintergrund zur Karte.
- **Geheimnisse** (API-Schlüssel) nie ins Repo und nie ins Manifest. Sie stehen in
  `~/.config/archentic/secrets.env` (Rechte 600) und werden von dem, der sie braucht, erst beim
  Verbinden gelesen (so liest der Kern den runway-Schlüssel, der Denker über einen
  `headersHelper`); in die Umgebung eines Dienstes gehören sie nicht, sonst sähen Archys Befehle
  sie mit `env`. Der Wächter sperrt die Datei und jeden Ordner aus `secret_dirs` in
  `guardian.toml`.

## 5. Neustart und Ausfall

- Ein Modul darf jederzeit abstürzen; systemd startet es nach 2 s neu.
- Clients (Oberflächen, Denker) verbinden sich nach einer Trennung alle 2 s neu und melden sich
  wieder mit `hello` an. Sie dürfen nicht abbrechen, weil der Kern gerade nicht da ist.
- Fehlt ein Modul, arbeiten die anderen weiter. Fehlt der Denker, antwortet der Kern auf `ask` mit
  einem `error` („kein Denker“) und `done`; fehlt ein Sinn, sagt die Oberfläche das dem Menschen.
- Beim Beenden (SIGTERM) laufende Arbeit sauber abschließen und binnen 10 s enden.

## 6. Prüfen

- Jedes Manifest hat einen `[check]`: `url` (HTTP-GET, Antwort 200) oder `command` (Rückgabewert 0).
  `archyctl status` zeigt den Zustand der verbundenen Clients (und Cockpit und runway);
  `archyctl modules` prüft die Manifeste in `modules.d/` und zeigt je Modul Zustand und Werkzeuge
  (`--costly` fragt auch den Denker).
- Was ein Modul für den Menschen bewirkt, prüft `archyctl check <ID>` an den Anliegen aus
  `docs/project/EMMA-TEST.md` (Dateien `checks/<ID>.toml`, Entscheidung 14). Die Prüfungen laufen gegen
  die Test-Instanz, Ergebnisse in `~/.local/share/archentic-test/checks.jsonl`; nur mit `--live`
  gegen den Betrieb und nach `~/.local/share/archentic/checks.jsonl`.
- Vor dem Einbau: `systemd-analyze --user verify <unit>` für die Unit, das Manifest muss als TOML
  lesbar sein.

## Neues Modul einbauen (Kurzfassung)

1. Dienst bauen (Rust-Crate in `crates/capability-<name>/` oder Dienst in `services/<name>/`).
2. Unit nach `systemd/archentic-<name>.service` (oder neben den Dienst), mit `PartOf=` und
   `WantedBy=archentic.target`; soll es immer laufen, in `archentic.target` bei `Wants=` eintragen.
3. Manifest nach `config/modules.d/<name>.toml`, Port in die Tabelle oben. Für die Test-Instanz
   das Gegenstück: Unit `systemd/archentic-test-<name>.service`, Manifest in
   `config/test/modules.d/`, Port + 100.
4. `scripts/install.sh` um das Modul erweitern und ausführen; `docs/SYSTEM.md` und `docs/HISTORY.md`
   nachziehen.
5. Mit `archyctl modules` und `archyctl check` prüfen.
