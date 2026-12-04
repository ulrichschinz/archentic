# Stufe 0 — Vertrag: Testsystem getrennt vom Betrieb, Archys Gedächtnis zurücksetzen

_Angelegt 2026-12-04. Erste Stufe aus `docs/plans/cockpit-konzept.md` (Abschnitt 5), von Uli in dieser
Reihenfolge bestätigt. Das Backup gehört eigentlich dazu, kommt aber später (Uli). Baut auf den
Verträgen der Schritte 3 bis 7b auf. Text deutsch, alle Namen im Code englisch._

## Ziel

Prüfläufe hinterlassen nichts mehr im echten Gespräch. Heute laufen `archyctl check` und alle
Prüf-Anliegen gegen Ulis laufende Agent Archy: Sie landen in seinem Gespräch, in seiner Übergabe-Notiz,
in seinem Gedächtnis, und Archy hält Test-Zustand für wahr (z. B. „der Hintergrund darf nicht ins Netz“
aus L1). Danach: eine eigene **Test-Instanz** mit eigenem Kern, eigenem Denker (eigene Claude-Sitzung),
eigenem Ton-Dienst ohne Mikrofon und Lautsprecher, eigenen Daten und Einstellungen. Und Archys
bisheriges Gedächtnis wird einmal sauber zurückgesetzt (archiviert, nicht gelöscht).

**Fertig, wenn:** `archyctl check --all` und `archyctl check … --audio` laufen gegen die Test-Instanz,
und danach sind Ulis Gespräch, Gedächtnis, Anliegen, Meldungen, Grenzen, Personas und Einstellungen
unverändert (Vergleich vorher/nachher); Ulis Agent Archy hat ein frisches Gedächtnis und eine frische
Sitzung, das Alte liegt lesbar im Archiv.

## Die Test-Instanz

| | Betrieb (wie heute) | Test-Instanz |
|---|---|---|
| systemd | `archentic.target` | `archentic-test.target` (startet nicht beim Booten) |
| Kern | `127.0.0.1:8890`, `$XDG_RUNTIME_DIR/archentic/core.sock` | `127.0.0.1:8990`, `$XDG_RUNTIME_DIR/archentic-test/core.sock` |
| Daten | `~/.local/share/archentic/` | `~/.local/share/archentic-test/` |
| Einstellungen | `~/.config/archentic/` | `~/.config/archentic-test/` (eigene Kopie; `install.sh` legt sie an) |
| Zwischenspeicher | `~/.cache/archentic/` | `~/.cache/archentic-test/` |
| Denker | eigene Sitzung | **eigene** Claude-Sitzung, eigenes `thinker-sessions.json` im Test-Datenordner, eigene Einstellungsdatei (neue Variable z. B. `ARCHENTIC_THINKER_CONFIG`; nicht `XDG_CONFIG_HOME` umbiegen, das träfe auch Claude Code selbst) |
| Ton | PipeWire, Sprech-Taste | **ohne PipeWire** (vorhandener Betrieb ohne Aufnahme und Wiedergabe): nur `listen_file`, kein Ton im Raum, keine Sprech-Taste |
| Streifen und Fläche (`shell`) | ja | **nein** (die Bühne wird über `archyctl stage --json` geprüft) |
| Module | 8892–8895 | eigene Prozesse auf **8992–8995** mit Test-Ordnern (Dokumente, Kamera-Testbild, Suchorte); `desktop` wirkt zwangsläufig auf Ulis echten Desktop (wie heute, Checks stellen zurück) |
| Nachtlauf | `archentic-dream.timer` | **kein** Timer; `archyctl dream` nur auf Abruf |
| Brain | `brain_dir` leer (wie heute) | `brain_dir` = Test-Brain mit **erfundenen** Daten (siehe unten) |
| Personas | `~/.config/archentic/personas/` | Kopie in `~/.config/archentic-test/personas/` |
| Gesprächs- und Handlungsprotokoll, Grenzen, Meldungen | Betrieb | Test |

- Gemeinsam genutzt werden nur die Sinne `stt` (8881) und `tts` (8880) — sie haben keinen Zustand.
- Die Test-Instanz kennt die gleichen Schutzregeln wie der Betrieb (Wächter, Nie-Liste,
  Geheimnis-Ordner aus der eigenen `guardian.toml`, die auf denselben echten Geheimnis-Ordner zeigt).
- Snapshots: Die Test-Instanz legt **keine** Snapshots an (`snapshots = false` in ihrer `core.toml`),
  damit Ulis Snapshot-Topf nicht wächst. Prüfungen, die Snapshots prüfen (R1, `expect_snapshot`),
  bekommen eine eigene snapper-freie Prüfung oder laufen ausdrücklich mit `--live` (siehe unten);
  der Bauende entscheidet und dokumentiert, welche.
- Units als eigene Dateien `systemd/archentic-test-*.service` und `systemd/archentic-test.target`
  (oder als Vorlagen `archentic-core@.service` mit Instanzname — der Bauende wählt das Einfachere und
  begründet es). Die Betriebs-Units bleiben unverändert in Name und Verhalten.

## `archyctl` und die Prüf-Anliegen

- `archyctl check` zielt **standardmäßig auf die Test-Instanz**: startet `archentic-test.target`,
  wenn es nicht läuft, wartet bis Kern, Denker, Ton und Module verbunden sind, und stoppt es nach dem
  Lauf wieder, wenn es ihn selbst gestartet hat (`--keep` lässt es laufen). `--live` zielt auf den
  Betrieb (nur für bewusst gewollte Prüfungen, z. B. die echte Sprech-Taste) und sagt das laut.
- Alle `setup`/`verify`/`restore`-Befehle der Checks bekommen die Umgebung der Zielinstanz
  (`ARCHENTIC_CORE`, `ARCHENTIC_DATA_DIR`, `ARCHENTIC_CONFIG_DIR`, …), damit z. B. `vision.toml`,
  Personas, `core.toml`, `lanes.toml` der **Test-Instanz** geändert und zurückgestellt werden, nie die
  des Betriebs. Pfade wie `~/.config/archentic/vision.toml` in den Check-Dateien werden durch die
  Variable ersetzt. Die Sicherungen und `--restart-core`-Umwege aus `checks/lib/step7.py`, die nur
  wegen des geteilten Betriebs nötig waren, werden einfacher (die Test-Instanz darf frisch starten).
- Prüfungen, die Dienste neu starten (R2, R3), starten die **Test**-Dienste neu.
- Zu Beginn jedes Prüflaufs (nicht jedes einzelnen Checks) wird die Test-Instanz auf einen sauberen
  Stand gesetzt: Test-Datenordner leeren (außer dem Archiv der Prüfergebnisse `checks.jsonl`),
  frische Denker-Sitzung, Einstellungen aus der Vorlage. `--keep-state` lässt den Stand stehen.
- Die übrigen Befehle (`archyctl status`, `ask`, `watch`, `stage`, `requests`, `memory`, `persona`,
  `limits`, `session`, `brain`, `dream`) bekommen eine Option `--test`, die auf die Test-Instanz zielt.
- `archyctl` gibt am Anfang jeder Ausgabe gegen die Test-Instanz eine Zeile `[test]` aus, damit man
  nie verwechselt, wohin man spricht.

## Test-Brain mit erfundenen Daten

`checks/fixtures/brain/`: ein kleines Cockpit nach den Konventionen von Ulis Cockpit (siehe
`docs/plans/cockpit-konzept.md` und das `AGENTS.md` in Ulis eigenem Cockpit als Vorbild für **Aufbau und
Konventionen** — **keine** Inhalte daraus übernehmen): `AGENTS.md`, `USER.md` (erfundene Person, z. B.
„Max Beispiel“), `STATUS.md`, je ein bis zwei Dateien in `journal/`, `decisions/`, `projects/`,
`contacts/`, `knowledge/`, `inbox/`, alle mit Frontmatter und `data_class`, darunter mindestens eine
`confidential` und eine `pii`. Beim Zurücksetzen der Test-Instanz wird es frisch in den Test-Ordner
kopiert (`~/.local/share/archentic-test/brain/`) und als `brain_dir` gesetzt. Es wird in Stufe 1
gebraucht, wenn Archy das Cockpit liest; jetzt reicht, dass es da ist und die Test-Instanz mit ihm
startet. `scripts/export-public.sh` darf es exportieren (alles erfunden).

## Archys Gedächtnis zurücksetzen (einmalig, im Betrieb)

Nach der Installation, als letzter Schritt, mit gestoppten Diensten des Betriebs:

1. Archiv anlegen: `~/.local/share/archentic-archive/2026-12-04-vor-stufe0/` mit einer **Kopie**
   (`cp -a`) des ganzen Datenordners `~/.local/share/archentic/` und der Einstellungen
   `~/.config/archentic/`. Dazu eine `README.md` im Archiv: was das ist, warum, wie man etwas
   zurückholt.
2. Zurücksetzen im Datenordner: `memory/`, `requests/`, `handover/`, `dreams/`, `lessons.md`,
   `notices.jsonl`, `limits.jsonl`, `background-spent.json`, `dream-state.json`, `session.json`,
   `thinker-sessions.json`, `conversation.jsonl`, `checks.jsonl`, `documents/` (die Test-Rezepte),
   `archentic-export/`, `brain-export.json`. **Bleiben:** `action-log.jsonl` und `timings.jsonl`
   (Handlungsprotokoll und Messwerte, Nachvollziehbarkeit), `state.json` mit neuer `conversation_id`
   (neues Gespräch), `desktop-base.json`.
3. Einstellungen: aktive Persona `archy` (Stimme serena), `lanes.toml` auf die Standardwerte,
   `core.toml` und andere Einstellungen bleiben, wie Uli sie hat; alles, was Prüfläufe verstellt
   haben könnten, mit dem Archiv vergleichen und im Bericht nennen (nicht stillschweigend ändern).
4. Snapshots: nur `archentic-test`-Snapshots löschen, falls es welche gibt. Archys eigene Snapshots
   räumt der Kern nach 48 h / 14 Tagen selbst auf; pacman-Snapshots nie anfassen.
5. Dienste starten. `archyctl status` zeigt Persona archy, frische Sitzung, leere Anliegen.
   Eine kurze Frage im Betrieb („Was weißt du über mich?“) muss „nichts“ ergeben — **diese eine Frage
   ist die einzige Runde im echten Gespräch** und wird im Bericht genannt.

## Installation

`scripts/install.sh`: Units der Test-Instanz installieren (nicht aktivieren, nicht starten),
`~/.config/archentic-test/` aus Vorlagen anlegen, wenn es fehlt (mit den Abweichungen aus der Tabelle:
Ports, `snapshots = false`, `brain_dir`, keine Shell, kein Timer). `uninstall.sh` entsprechend.
`docs/MODULES.md`: Ports der Test-Instanz eintragen. `docs/SYSTEM.md` zieht die Hauptsitzung nach.

## Regeln für alle Bauenden

- Laufende Dienste des Betriebs nicht stoppen/neu starten, nichts nach `~/.local/bin` oder
  `~/.config` installieren, `install.sh` nicht ausführen (das macht der Integrator). Zum Testen eigene
  Ports oberhalb von 9000 und eigene Ordner im Scratchpad, nicht 8990–8995 (die gehören künftig der
  Test-Instanz).
- Ulis echte Daten unter `~/.local/share/archentic/` und `~/.config/archentic/` nicht verändern.
- Keine echten Claude-Läufe nötig außer sparsam zum Prüfen der eigenen Sitzung des Test-Denkers.
- `cargo build`/`test`/`clippy`/`fmt` grün; Python-Tests mit `uv run python -m unittest discover -s tests`.
- Englisch im Code, deutsch, was Agent Archy oder die Oberflächen zum Menschen sagen.
