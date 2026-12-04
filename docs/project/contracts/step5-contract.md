# Schritt 5 — Vertrag zwischen den Teilen (Arbeitsgrundlage)

_Angelegt 2026-12-01 vor dem Bau von Schritt 5 (ohne Backup: der Rechner dafür ist noch offen, Uli
entscheidet später). Baut auf `step3-contract.md` und `step4-contract.md` auf, alles dort gilt
weiter. Text deutsch, alle Namen im Code englisch._

## Ziel

Agent Archy handelt mit freier Hand (Entscheidung 9), auch mit `sudo`. Netz darunter: vor jeder
Änderung ein Snapshot, jede Handlung im Protokoll, Rückfrage bei allem, was den Rechner verlässt,
und bei der Grauzone der Nie-Liste. Fertig, wenn E2, E3, U1, U2, U3 klappen und eine absichtlich
zerstörte Datei aus einem Snapshot zurückgeholt wurde (Backup folgt, wenn der Rechner feststeht).

Uli hat entschieden (2026-12-01): „Mach die Schrift größer“ heißt **überall** (Programme/GTK,
Terminal ghostty, Browser Brave, der Streifen `shell`).

## Schon vorbereitet (Commit vor dem Bau)

- Snapper: neue Konfiguration `home` für `/home` (`NUMBER_LIMIT=30`, keine Zeitleiste), bei `root`
  und `home` `ALLOW_USERS="uli"` → `snapper -c root|home create …` geht **ohne sudo**. Spiegel unter
  `rootfs/etc/snapper/configs/`, `rootfs/etc/conf.d/snapper`.
- Protokoll (`crates/protocol/src/lib.rs`, Schema und TypeScript erzeugt):
  - `ActionEntry` hat neu `risk: Option<String>` und `snapshots: Vec<String>`.
  - `confirm_request {confirm_id, turn_id?, question, detail?, timeout_s}` Kern → Oberflächen
  - `confirm_answer {confirm_id, allow}` Oberfläche → Kern
  - `confirm_resolved {confirm_id, allow, via}` Kern → Oberflächen (`via`: click/voice/cli/timeout/cancelled)
  - `tools_changed {modules}` Kern → Denker
- Kern: `HubMsg::Authorize {tool, input, declared_risk, reply}` mit Antwort `Authorization {allow,
  message, snapshots}` als Platzhalter in `crates/core/src/hub.rs` (erlaubt alles). Die Wächter-Arbeit
  füllt ihn, die Modul-Arbeit benutzt ihn.

## Risikoklassen und was der Wächter tut

| Klasse | Woran erkannt | Was geschieht |
|---|---|---|
| `never` | Nie-Liste wie bisher (`guardian.rs`); seit dem Review auch Bash, das am Wächter vorbeigeht: `archyctl confirm`, `127.0.0.1`/`localhost` auf Port 8890–8899 (Kern, Module), `archentic/core.sock` | abgelehnt |
| `grey` | Grauzone: Wort `secrets` außerhalb des echten Geheimnis-Ordners (`kubectl get secrets`), ganze Platte ohne Partition (`lsblk /dev/nvme0n1`) — heute als `never` abgelehnt | Rückfrage |
| `outside` | verlässt den Rechner: `curl`/`wget` mit Daten (`-d`, `--data*`, `-F`, `-T`, `-X POST/PUT/PATCH/DELETE`), `git push`, `ssh`/`scp`/`rsync`/`sftp` auf fremde Rechner, `mail`/`sendmail`/`msmtp`, `gh` mit `create`/`comment`/`merge`/`release`, `npm publish`, `cargo publish`, `twine upload`, `tailscale file cp`; Modul-Werkzeuge mit `risk = "outside"`; Werkzeuge anderer MCP-Server als `archentic` (`mcp__<server>__*`, z. B. claude.ai-Konnektoren) und `PushNotification`, `RemoteTrigger`, `SendMessage` | Rückfrage; mehrere Rückfragen einer Runde nacheinander, nie zwei gleichzeitig offen |
| `change` | alles, was nicht sicher nur liest: Bash außer der Lese-Liste, `Write`, `Edit`, `NotebookEdit`, Modul-Werkzeuge mit `change` oder `final` | vor der **ersten** Änderung einer Runde je ein Snapshot von `root` und `home`, dann erlaubt |
| `read` | `Read`, `Grep`, `Glob`, `WebSearch`, `WebFetch`, `TodoWrite`, eigene Werkzeuge mit `read`; Bash nur aus der Lese-Liste (jedes Glied einer Pipe/Kette ein Lesebefehl, keine Umleitung `>`/`>>` in eine Datei außer `/dev/null`, kein `sudo` außer vor Lesebefehlen) | erlaubt |

Lese-Liste (Bash), erweiterbar: `ls cat head tail less wc grep rg find(ohne -delete/-exec) stat file
du df free uptime uname hostname whoami id date ps pgrep top(-b) nvidia-smi lsblk lspci lsusb
lsmod ip ss which type echo printf env printenv journalctl systemctl(status/is-active/is-enabled/
list-units/list-timers/show/cat) hyprctl(clients/workspaces/monitors/activewindow/layers/binds/
getoption/version, auch -j) wpctl(status/inspect/get-volume) pactl(list/info/get-*) pw-dump
pacman(-Q*/-S[ils]/-Ss/-Si) yay(-Q*/-Ss) snapper(list/list-configs) btrfs(… show/list) sensors
theme(list/current) gsettings(get/list-*) cmp diff sort uniq cut tr awk sed(ohne -i) jq column
tree realpath readlink basename dirname git(status/log/diff/show/branch)`.

Nach dem Review (2026-12-01) ergänzt bzw. enger: `curl` nur als Download auf stdout (keine Daten,
keine Methode außer GET/HEAD, keine Ausgabe in Dateien wie `-o`/`-c`/`--etag-save`/`--hsts`, keine
zur Laufzeit berechneten Werte in der Adresse; Daten an `localhost` = `change`, an andere Rechner
oder berechnete Werte in der Adresse = `outside`; **Lockerung, von Uli noch zu bestätigen**);
`awk` ohne `print > / |`, `getline` mit `|`, `system`, `-f`; `sed` ohne `w`/`W`/`e` und ohne
`s///w|e`, ohne `-f`; `rg` ohne `--pre`; `git` ohne `-c`/`--config-env` vor dem Unterbefehl; `uniq`
mit höchstens einer Datei; `xxd` ohne `-r`; `sort` ohne `-o…`; `env -S` wird als eigener Befehl
geprüft; `yay -G` ändert.

Snapshots: `snapper -c root create --print-number -c number -d "archentic <turn_id kurz>: <tool>"
--userdata "archentic=<turn_id>"` und dasselbe für `home`, parallel, Zeitlimit 5 s. Schlägt es fehl,
wird trotzdem erlaubt, aber im Protokoll (`reason`) und im Journal steht es laut (WARN). Je Runde
höchstens ein Paar; Änderungen ohne Runde (Modul-Werkzeug ohne laufende Runde) bekommen je Aufruf
eines, höchstens eins pro 60 s. `ActionEntry.snapshots` = `["root#41","home#7"]`, `risk` gesetzt.

Rückfrage: Kern schickt `confirm_request` (Frage deutsch und kurz, „Darf ich … ?“, aus Werkzeug und
Eingabe gebaut; `detail` = Befehl), `timeout_s = 60`. Ist die Runde gesprochen (`source voice`), geht
die Frage zusätzlich als `speak` hinaus. Antwort:
- Klick (`shell`) oder `archyctl confirm yes|no [id]` → `confirm_answer`.
- Gesprochen: Während eine Rückfrage offen ist, bricht `talk start` die Runde **nicht** ab (Ton
  stoppt trotzdem), und das nächste `ask` mit `source voice` wird als Antwort gelesen, nicht als neue
  Frage: ja/jo/okay/mach/gerne/darfst/einverstanden/klar → ja; nein/nicht/stopp/lass/abbrechen →
  nein; sonst nachfragen („Bitte sag ja oder nein.“) und offen lassen.
- Zeitüberschreitung oder Runde abgebrochen → nein. Immer `confirm_resolved` an alle,
  Protokolleintrag mit Entscheidung und `via`.

Wartet der Denker in `can_use_tool`, solange die Rückfrage offen ist? Ja — `permission_decision`
kommt erst nach der Antwort.

## Eigene Werkzeuge des Kerns (MCP-Server `archentic`), neu

- `snapshots(path?, limit?)` (`read`): letzte Snapshots von `root` und `home` mit Nummer, Zeit,
  Beschreibung; mit `path`: in welchen Snapshots die Datei existiert und wie groß/alt sie dort ist.
- `restore_from_snapshot(path, snapshot?)` (`change`): holt Datei oder Ordner aus einem Snapshot
  (`/.snapshots/N/snapshot/…` bzw. `/home/.snapshots/N/snapshot/…`, ohne Angabe der jüngste, in dem
  es existiert) an den Originalort; vorher wird die aktuelle Fassung, falls vorhanden, nach
  `<path>.archentic-<zeit>` verschoben. Geht durch den Wächter (Snapshot vorher). Für Root-Pfade mit
  `sudo`.
- `settings(get|set, key?, value?)` (`read`/`change`): Agent Archys eigene Einstellungen:
  `voice` (TTS-Stimme), `speed` (Sprechtempo 0.5–2.0, an TTS als `speed`) in
  `~/.config/archentic/audio.toml`. `audio` liest die Datei neu, wenn sie sich ändert (mtime, ≤ 1 s).
- Werkzeug-Beschreibungen englisch, kurz, mit wann zu benutzen.

## Module im laufenden Betrieb

- Der Kern liest `~/.config/archentic/modules.d/*.toml` beim Start und beobachtet den Ordner
  (`notify` oder Abfrage alle 2 s). Ungültige Manifeste: WARN, überspringen.
- Für jedes Manifest mit `kind = "capability"` und einer `[[interface]] type = "mcp"` verbindet sich
  der Kern als MCP-Client (rmcp, streamable HTTP) und bietet dessen Werkzeuge über **seinen eigenen**
  MCP-Endpunkt an, Name `<modulname>_<werkzeug>` (z. B. `desktop_theme_set`; der Denker sieht
  `mcp__archentic__desktop_theme_set`). Jeder Aufruf geht über `HubMsg::Authorize` mit dem `risk` aus
  dem Manifest (Werkzeug ohne `risk` = `change`), wird protokolliert (`kind: "mcp"`), dann
  weitergereicht. Modul nicht erreichbar: verständlicher Fehler an den Denker, später neu verbinden.
- Ändert sich die Werkzeugmenge: MCP-Benachrichtigung `notifications/tools/list_changed` an
  verbundene MCP-Sitzungen **und** `tools_changed {modules}` an den Denker. Der Denker sorgt dafür,
  dass das Modell die neuen Werkzeuge in der nächsten Runde sieht (zuerst prüfen, ob Claude Code
  `list_changed` selbst beachtet; sonst den MCP-Server `archentic` neu verbinden, zwischen Runden,
  ohne die Sitzung zu verlieren; letzter Ausweg: Sitzung neu starten und es im Journal sagen).
- `archyctl modules`: Liste der Module mit Art, Zustand (erreichbar ja/nein), Werkzeugen und Risiko.
  `archyctl` liest dafür die Manifeste selbst und führt `[check]` aus; der Kern meldet verbundene
  Module zusätzlich im `status` unter `clients` (Namen `module:<name>`), ohne Protokolländerung.

## Fähigkeit `desktop` (neues Modul)

- Crate `crates/capability-desktop`, Binary `archentic-desktop`, MCP-Server (rmcp, streamable HTTP)
  auf `127.0.0.1:8892/mcp`, Unit `systemd/archentic-desktop.service` (Modulvertrag), Manifest
  `config/modules.d/desktop.toml` mit `risk` je Werkzeug.
- Werkzeuge (englische Namen, deutsch beschriebene Wirkung nur in Antworten):
  - `windows` (`read`): Fenster mit Klasse, Titel, Arbeitsfläche, Bildschirm, Fokus (`hyprctl -j clients`)
  - `workspaces` (`read`)
  - `arrange(mode, workspace?)` (`change`): `stacked` = Fenster der Arbeitsfläche hintereinander (Hyprland-Gruppe/Tabs),
    `tiled` = wieder nebeneinander, `fullscreen`, `float` — „Leg die Fenster hier hintereinander“ → `stacked`
  - `focus(window)`, `move_to_workspace(window, workspace)` (`change`)
  - `themes` (`read`): `theme list` + aktuelles; `theme_set(name)` (`change`): `theme set <name>`,
    Namen tolerant (Groß/Klein, Umlaute, „Sol“ → `sol`)
  - `text_scale()` (`read`) und `text_scale_set(factor)` (`change`), Faktor 0.75–2.0, „größer“ =
    ×1.25 vom aktuellen: **überall** — GTK (`gsettings set org.gnome.desktop.interface
    text-scaling-factor`), ghostty (`font-size` in `~/.config/ghostty/config` relativ zur
    Grundgröße, Konfiguration live neu laden, z. B. per Signal oder Aktion — herausfinden), Brave
    (Standard-Zoom: herausfinden, ob live möglich; sonst beim nächsten Start und das ehrlich sagen),
    `shell` (`text_scale` in `~/.config/archentic/shell.toml`, die Shell liest neu bei Änderung).
    Grundwerte beim ersten Aufruf in `~/.local/share/archentic/desktop-base.json` merken, damit
    `text_scale_set(1.0)` alles zurückstellt. Ergebnis sagt, was wo geändert wurde.
- Spiegel: geänderte Dotfiles (ghostty, ggf. Brave nicht) — nur die Laufzeitwerte, das Repo-Spiegeln
  macht der Mensch/die Hauptsitzung; nicht automatisch ins Repo schreiben.

## Oberflächen

- `shell`: Rückfrage als Zeile mit zwei klickbaren Knöpfen „Ja“/„Nein“ (Pointer geht, Tastatur bleibt
  aus, Fokus wird nie genommen) bis `confirm_resolved`; zeigt `working` in Klartext (gibt es schon),
  und ein Klick auf den Streifen klappt „Was dahinter steckt“ auf: die Befehle/Werkzeug-Eingaben der
  laufenden Runde aus `action_logged` (gekürzt, `risk` und Snapshot-Nummern dabei). Liest
  `text_scale` aus `~/.config/archentic/shell.toml` und passt die Schrift live an. Text-Runden aus
  `archyctl` weiter nicht zeigen — Rückfragen aber **immer** zeigen, egal woher die Runde kam.
- `audio`: liest `audio.toml` bei Änderung neu (Stimme, `speed`), schickt `speed` an TTS; spricht
  `speak` der Rückfrage wie jeden anderen Satz.
- `archyctl`: `confirm yes|no [confirm_id]` (ohne id: die einzige offene), `modules`, Darstellung der
  neuen Ereignisse in `watch` (gibt es als Platzhalter), `ask` zeigt Rückfragen an und fragt im
  Terminal interaktiv (j/n), wenn stdin ein Terminal ist.

## Denker

- `tools_changed` behandeln (siehe oben).
- Prompt: Agent Archy handelt selbst, statt Anleitungen zu geben; vor längerem Arbeiten ein kurzer
  Satz („Ich schaue nach, was den Ton blockiert.“), am Ende in einem Satz, was sie geändert hat; fragt
  nicht selbst um Erlaubnis (das macht der Wächter), lehnt Abgelehntes ehrlich ab; für „Mach das
  rückgängig“ / gelöschte Dateien die Werkzeuge `snapshots` und `restore_from_snapshot`; für „Zeig
  mir, was du gemacht hast“ `action_log`; Einstellungen über `settings`; für den Desktop die
  `desktop_*`-Werkzeuge; Systemfragen (U1) mit Lesebefehlen beantworten.
- 2-s-Regel: Kommt bei einer gesprochenen Runde 2,5 s nach `ask` noch kein Text vom Denker, spricht
  der Kern selbst „Einen Moment.“ (einmal je Runde, nicht wenn schon etwas gesagt wurde). Das baut
  die Wächter-Arbeit im Kern.

## Prüf-Anliegen mit Ergebnis am System

- Check-Dateien bekommen je `[[ask]]` optional `setup` (Shell-Befehl vorher), `verify` (Befehl
  nachher, Exit 0 = bestanden, Ausgabe kommt ins Ergebnis), `restore` (Befehl danach, immer, auch bei
  Fehlschlag), `confirm = "yes"|"no"` (wie `archyctl` eine Rückfrage beantwortet; ohne Angabe: nein
  und als Fehlschlag werten, wenn eine kam und keine erwartet war), `expect_snapshot = true`.
- Neue Dateien `checks/E2.toml`, `E3.toml`, `U1.toml`, `U2.toml`, `U3.toml`, `R1.toml`
  (Rückholen: Datei anlegen, „Lösch die Datei …“, prüfen dass weg, „Hol sie wieder zurück“, prüfen
  dass da und gleich). E3 Drucker: auf `machine` gibt es kein CUPS — erwartet wird eine ehrliche
  Antwort (kein Drucker eingerichtet) und ein Angebot, nichts Erfundenes; E3 Ton: `setup` schaltet
  die Standard-Ausgabe stumm, `verify` prüft, dass sie wieder an ist. U3: kleines harmloses Paket
  (z. B. `cowsay` aus `extra`), `restore` entfernt es wieder (`sudo pacman -Rns --noconfirm`).
  Sprachdateien mit `scripts/make-check-audio.sh` dazu erzeugen.
- Checks verändern Ulis laufenden Desktop kurz (Theme, Schrift, Fenster); `restore` stellt alles
  zurück. Kein Ton im Raum (`--play` nicht benutzen).

## Installation

`scripts/install.sh`: Binary `archentic-desktop`, Unit `archentic-desktop.service` (im Target),
Manifest `desktop.toml`, `~/.config/archentic/shell.toml` anlegen, wenn sie fehlt (Spiegel unter
`home/.config/archentic/` wie `audio.toml`). `uninstall.sh` entsprechend.

## Regeln für alle Bauenden

- Wie in Schritt 4: laufende Dienste des Nutzers nicht stoppen/neu starten, nichts nach
  `~/.local/bin` oder `~/.config` installieren, `install.sh` nicht ausführen; eigene Kern-Instanz auf
  eigenem Port/Socket/Datenordner zum Testen. Snapshots zum Testen sind erlaubt, aber nur mit
  Beschreibung, die mit `archentic-test` beginnt, und danach wieder löschen
  (`snapper -c … delete <nr>`); `ALLOW_USERS` erlaubt das ohne sudo.
- **Den Desktop des Nutzers nicht verstellen** (Theme, Schrift, Fenster): `desktop` gegen Hyprland
  nur mit Lese-Befehlen testen oder Änderungen sofort zurückstellen; `gsettings`/ghostty nur mit
  sofortigem Zurückstellen. Kein `pacman -S`.
- `cargo build`/`test`/`clippy` grün; Python-Tests mit `uv run python -m unittest discover -s tests`.
- Englisch im Code, deutsch, was Agent Archy oder die Shell zum Menschen sagt.
