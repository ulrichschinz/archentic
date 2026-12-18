# Umsetzungsplan: archentic

_Erstellt: 2026-12-01 · zweite Fassung vom selben Tag (größerer Anspruch, Module und Dienste von Anfang an, Fundament in Rust) · Status: **Schritte 1 bis 4 erledigt (Etappe 1 fertig); Schritte 5 (ohne Backup), 6, 7 und Nachtrag 7b gebaut und von Uli getestet (2026-12-05); Zwischenschritte Stufe 0 und Tempo erledigt (2026-12-04). Schritt 8 (ein Brain, eine Mappe, ein Regelwerk) am 2026-12-05 neu geplant und gebaut, Nachtrag 8e (Feinschliff nach Ulis Kartentest) am 2026-12-07 gebaut, beide von Uli getestet (2026-12-10). Nachtrag 8f (Suchen mit Abschirmung, Wunsch r6) gebaut, Test durch Uli steht aus; Schritt 9 (Telefon) am 2026-12-11 gestrichen: Uli baut dafür eine eigene App in einem anderen Projekt. Schritt 10 (Emma-Test) zurückgestellt: Uli testet vorerst selbst, die Anmeldung bleibt beim Abo; das Sicherheitskonzept („Archy als persönliches Gerät“) ist in Diskussion. Schritt 9b (Archy zum Installieren: ISO und Backup) am 2026-12-17 geplant, Teil 0 (Zwischen-Backup auf die zweite Platte) gebaut. Alle Grundentscheidungen sind bestätigt; offen ist das Backup-Ziel außerhalb von `machine` (Schritt 9b, Teil F)**_
_Fortschritt: Checkboxen abhaken, Datum und Testergebnis unter dem Schritt eintragen._

## Ziel

archentic wird kein Programm auf dem Desktop, sondern eine Schicht aus Diensten über dem normalen
Linux. Sie übernimmt nach und nach alles, was der Mensch heute selbst bedienen muss: zuerst das
Gespräch, dann das Handeln, dann Benachrichtigungen, Starter und Leiste, am Ende Sperrbildschirm und
Anmeldung. Der Mensch hat es dabei mit Agent Archy zu tun. Das Zielbild steht in `VISION.md`,
gemessen wird an den Anliegen in `EMMA-TEST.md`.

| Etappe | Schritte | Am Ende steht |
|---|---|---|
| 1 Fundament und erstes Gespräch | 1–4 | Man spricht mit Agent Archy und hört nach höchstens 2 s eine Antwort |
| 2 Handeln, zeigen, abgeben | 5–8 | Agent Archy bedient den Rechner, zeigt Dinge, verfolgt Anliegen, und nichts geht dabei kaputt |
| 3 Überall und geprüft | 9–10 | Dasselbe am Telefon; ein Mensch ohne Technik-Erfahrung hat es getestet |
| 4 Das System übernehmen | 11–19 | Agent Archy löst die Bedienoberfläche des Rechners ab und erweitert sich selbst |

## Was schon da ist (Stand 2026-12-01)

| Baustein | Zustand |
|---|---|
| Ohren | Dienst `stt` (whisper.cpp, `127.0.0.1:8881`, Schritt 2); voxtype tippt Diktat ins aktive Fenster (seit Schritt 4 Scroll Lock). Modell in `~/.local/share/voxtype/models/ggml-large-v3-turbo.bin`. Zeigt seinen Zustand mit einer eigenen GTK4-Einblendung (`voxtype-osd-gtk4`) |
| Stimme | TTS-Server (Qwen3-TTS, Python) auf `127.0.0.1:8880`, im Tailnet unter `https://<machine>.<tailnet>.ts.net`; erster Ton nach etwa 0,4 s. Anleitung: `../../services/tts/CLIENT.md` |
| Denken | Dienst `archentic-thinker-claude`: Claude Code über das Claude Agent SDK, Sitzung bleibt offen (Schritt 3) |
| Kern | Dienst `archentic-core` (Rust) auf `127.0.0.1:8890` und `$XDG_RUNTIME_DIR/archentic/core.sock`; `archyctl` als Kommandozeile (Schritt 3) |
| Fläche | Hyprland 0.57 mit Lua-Config; `gtk4` und `gtk4-layer-shell` 1.3 installiert (für Einblendungen über allen Fenstern) |
| Geräte | NVIDIA RTX 4060 mit 8 GB Grafikspeicher, 32 GB RAM, Webcam (`/dev/video0`), mehrere Mikrofone |
| Grafikspeicher | gemessen am Abend des 2026-12-01: voxtype 2,0 GB, TTS 2,7 GB, mit Desktop und Browser zusammen **6,05 von 8 GB** belegt (mittags waren es 5,25 GB) |
| Netz | Tailscale; `tailscale serve` braucht `sudo` |
| Rechte | `uli` darf `sudo` ohne Passwort (`NOPASSWD: ALL`). Agent Archy darf das nutzen (Entscheidung 9) |
| Was später abgelöst wird | Benachrichtigungen: `mako` · Leiste: `waybar` · Starter: `rofi` · Sperre: `hyprlock` · Anmeldung: `greetd` mit regreet |

Seit Schritt 2 und 3 installiert: `whisper-cpp` mit `ggml-vulkan`, `rustup` (Rust stable 1.100),
`webkitgtk-6.0`. `nodejs` ist ebenfalls da.

## Leitlinien für den Bau

1. **Jedes Modul ist ein Dienst.** Eigener Prozess, eigene systemd-Unit, eine beschriebene
   Schnittstelle. Ein Modul lässt sich austauschen, neu starten oder weglassen, ohne dass die anderen
   es merken. Die Programmiersprache eines Moduls ist frei, solange es die Schnittstelle spricht.
2. **Wenige, offene Schnittstellen.** Ereignisse (JSON über WebSocket) zwischen Kern und Oberflächen;
   MCP für alles, was Agent Archy tun kann; OpenAI-kompatibles HTTP für Hören und Sprechen. Keine
   privaten Sonderwege zwischen Modulen.
3. **Fest bauen, was immer laufen muss.** Kern, Ton, Oberfläche am Schreibtisch, Wächter und eigene
   Fähigkeiten entstehen in Rust. Python bleibt dort, wo die Modelle und SDKs sind (Sprachausgabe,
   Denker). Web bleibt dort, wo Inhalte gezeigt werden und fremde Geräte mitmachen sollen.
4. **Jede Handlung läuft über eine Stelle und wird mitgeschrieben.** Anfangs erlaubt diese Stelle
   fast alles (Entscheidung 9). Regeln kommen nach Sicherheitsreviews dazu, ohne Umbau.
5. **Daten gehören dem Menschen.** Anliegen, Gedächtnis, Regeln und Protokoll sind lesbare Dateien.
   Alles andere (Suchindex, Zwischenspeicher) lässt sich daraus neu erzeugen.
6. **Messen und automatisch testen von Anfang an.** Zeiten, Kosten und Prüf-Anliegen laufen über die
   Kommandozeile mit. Jedes Prüf-Anliegen, das ein Mensch testet, lässt sich auch automatisch
   durchspielen (Entscheidung 14).

## Aufbau

```
 Mensch:  spricht · zeigt · tippt                      hört · sieht
            │                                               ▲
 ┌──────────▼──── Oberflächen ──────────────────────────────┴───┐
 │  shell (Schreibtisch)        audio (Mikrofon, Lautsprecher)   │
 │  web (Telefon, fremder Bildschirm)    archyctl (Kommandozeile)│
 └──────────────────────────┬────────────────────────────────────┘
                            │  Ereignisse (JSON über WebSocket)
 ┌──────────────────────────▼──── core ──────────────────────────┐
 │  Gespräch · Anliegen · Gedächtnis · Takt                       │
 │  Wächter (anfangs fast alles erlaubt) · Protokoll              │
 └────┬───────────────────────────┬───────────────────────┬──────┘
      │ Denker-Schnittstelle      │ MCP                   │ HTTP
 ┌────▼──────────┐   ┌────────────▼──────────────┐   ┌────▼──────┐
 │ thinker-claude│   │ Fähigkeiten: desktop,     │   │ Sinne:    │
 │ (später       │   │ vision, documents, files, │   │ stt, tts  │
 │  weitere)     │   │ mail, Claude-Code-Werkz.  │   │           │
 └───────────────┘   └───────────────────────────┘   └───────────┘
 Basis: Linux · Hyprland · PipeWire · systemd · btrfs/snapper (bleibt unverändert)
```

### Ebenen

Die Ebenen beantworten die Frage, wie tief Agent Archy ins System muss. Ersetzt wird nur, was der
Mensch sieht; Kernel, Treiber und Fenstersystem bleiben.

| Ebene | Aufgabe | Umsetzung |
|---|---|---|
| 5 Oberflächen | was der Mensch sieht und hört (siehe nächster Abschnitt) | am Schreibtisch ein eigenes Programm (`shell`) und der Ton-Dienst (`audio`); auf anderen Geräten eine Webseite (`web`); für Techies die Kommandozeile (`archyctl`) |
| 4 Wächter | setzt durch, was ohne Weiteres geht, was eine Frist bekommt und was nie geht | fester Code im Kern, Regeln in einer lesbaren Datei. Anfangs fast leer, wächst mit den Sicherheitsreviews |
| 3 Fähigkeiten | was Agent Archy tun kann | zuerst die Werkzeuge von Claude Code (Befehle, Dateien, Netz); dazu eigene Module als MCP-Server |
| 2 Kern und Denker | der Kern hält Gespräch, Anliegen, Gedächtnis und Takt; der Denker ist das Sprachmodell dahinter | `core` in Rust, eine Instanz pro Mensch; der Denker als eigener, austauschbarer Dienst (zuerst `thinker-claude`) |
| 1 Sinne | hören, sprechen, später sehen | `stt` und `tts` auf `machine`, beide OpenAI-kompatibel im Tailnet |
| 0 Basis | Linux, Hyprland, PipeWire, systemd, btrfs | bleibt unverändert |

### Dienste

| Dienst | Aufgabe | Gebaut mit | Schnittstelle | ab Schritt |
|---|---|---|---|---|
| `tts` | Text zu Sprache | Python (vorhanden) | HTTP, OpenAI-kompatibel, `:8880` | läuft |
| `stt` | Sprache zu Text | fertiges Programm `whisper-server` | HTTP, OpenAI-kompatibel, `:8881` | läuft |
| `core` | Gespräch, Anliegen, Gedächtnis, Takt, Wächter, Protokoll | Rust | Ereignisse; MCP-Zugang für den Denker | läuft |
| `thinker-claude` | denkt und handelt: Claude Code über das Agent SDK, wie in harnorb | Python | Denker-Schnittstelle zum Kern | läuft |
| `archyctl` | Kommandozeile: Status, fragen, Ereignisse mitlesen, Prüf-Anliegen durchspielen | Rust | Ereignisse | läuft |
| `audio` | Mikrofon, Sprech-Taste, Wiedergabe | Rust | Ereignisse; spricht mit `stt` und `tts` | 4 |
| `shell` | Oberfläche am Schreibtisch | Rust mit GTK4 und Layer-Shell; Inhalte als Web-Karten | Ereignisse | 4 und 6 |
| `web` | Karten (Brief, Bild, Auswahl) und die Oberfläche fürs Telefon | Web (TypeScript) | Ereignisse | 6 und 9 |
| Fähigkeiten | `desktop`, `vision`, `documents`, `files`, `mail` und weitere | Rust; fremde MCP-Server in beliebiger Sprache | MCP | ab 5 |

Alle Dienste hängen an einem gemeinsamen `archentic.target`. Einstellungen liegen in
`~/.config/archentic/`, Daten des Menschen in `~/.local/share/archentic/`, Module melden sich über
eine Beschreibungsdatei in `~/.config/archentic/modules.d/` an.

### Schnittstellen

- **Ereignisse** (Kern ↔ Oberflächen): JSON über WebSocket, lokal zusätzlich über einen Unix-Socket.
  Eine Oberfläche meldet „Mensch hat gesagt …“ oder „hat auf … gezeigt“; der Kern sendet
  „verstanden: …“, „ich tue gerade …“, „sag: …“, „zeig: …“, „wähle aus: …“, „fertig“. Die Typen
  stehen einmal in Rust (`protocol`), daraus entstehen JSON-Schema und TypeScript-Typen. Jede
  Nachricht trägt eine Versionsnummer.
- **Fähigkeiten**: Befehle, Dateien und Netz erledigt Claude Code mit seinen eigenen Werkzeugen.
  Was darüber hinausgeht (Anzeige, Desktop, Kamera, Post), kommt als MCP-Modul dazu. Jede
  Erlaubnisfrage des SDK (`can_use_tool`) geht an den Kern; dort wird entschieden und mitgeschrieben.
- **Sinne** (Kern und Ton ↔ `stt`, `tts`): HTTP wie bei OpenAI (`/v1/audio/transcriptions`,
  `/v1/audio/speech`). Dadurch nutzbar von jedem Rechner im Tailnet.
- **Denker** (Kern ↔ Sprachmodell): Gesprächsstand hinein; Antwort Stück für Stück und
  Werkzeugwünsche heraus. Ein Denker-Dienst pro Anbieter.

## Oberflächen: was das ist und welche es gibt

Eine Oberfläche ist alles, worüber ein Mensch Agent Archy begegnet: ein Bildschirm, ein Lautsprecher
mit Mikrofon, ein Telefon. In `VISION.md` heißen sie „Gesichter“ (Grundsatz 6); das Wort stammt aus
dem Brainstorming und wird im Plan nicht mehr benutzt.

Wozu die Trennung: Agent Archy wohnt im Kern, nicht in einem Gerät. Jede Oberfläche zeigt nur an,
was der Kern meldet, und meldet zurück, was der Mensch sagt oder antippt. Deshalb geht ein Gespräch
am Telefon dort weiter, wo es am Schreibtisch stand, und ein neues Gerät braucht keinen Umbau des
Kerns.

| Oberfläche | Was sie ist | Technik | ab Schritt |
|---|---|---|---|
| Kommandozeile | `archyctl`: fragen, mitlesen, prüfen. Für Techies und für Tests | Rust | 3 |
| Ton | Mikrofon und Lautsprecher an `machine`. Reicht allein für ein Gespräch | Dienst `audio` | 4 |
| Schreibtisch | Einblendung über allen Fenstern: ein schmaler Streifen für den Zustand, später eine große Fläche in der Mitte für Brief, Fotos und Auswahl | Programm `shell`, Inhalte als Web-Karten darin | 4 (Streifen), 6 (Fläche) |
| Telefon | dieselben Karten im Browser, dazu Mikrofon und Lautsprecher des Telefons | Webseite `web`, über das Tailnet | 9 |
| Fremder Bildschirm, Fernseher | dieselbe Webseite für einen Moment; vergisst danach alles | Webseite `web` | nach Schritt 10 |
| Küchenbildschirm, Hörgerät, Auto | aus der Vision, noch nicht geplant | offen | — |

## Abwägung: Webseite oder eigene Anwendung in Rust

Die erste Fassung des Plans sah vor: Kern in Python, Oberfläche als Webseite in einer WebKit-Hülle.
Uli hat das am 2026-12-01 in Frage gestellt. Bewertung nach Kriterien:

| Kriterium | Webseite, Kern in Python (erste Fassung) | Alles in Rust, auch die Inhalte | Mischform (entschieden) |
|---|---|---|---|
| Tief ins System: Tasten, Einblendungen, Ton, Benachrichtigungen, Sperrbildschirm | schwach; eine Webseite kann das nicht, es bräuchte ohnehin ein Programm darum herum | stark | stark |
| Läuft dauerhaft, braucht wenig Speicher, übersteht Fehler | mittel; hören und antworten hingen an einer Browser-Engine | stark | stark; die Web-Ansicht wird nur geladen, wenn etwas zu zeigen ist |
| Reiche Inhalte: Brief, Fotos, PDF, Tabellen, vom Sprachmodell erzeugte Ansichten | stark | schwach; jede Art von Inhalt müsste von Hand gebaut werden | stark |
| Andere Geräte: Telefon, Fernseher, fremder Bildschirm | stark; läuft in jedem Browser | schwach; je Gerät eine eigene App | stark |
| Wächter als fester Code, Rechte trennen | mittel | stark | stark |
| Anbindung des Sprachmodells | direkt; das Agent SDK gibt es für Python | schwach; für Rust gibt es weder Agent SDK noch offizielles API-SDK | gut; der Denker bleibt ein Python-Dienst |
| Tempo bis zum ersten Gespräch | am schnellsten | am langsamsten | ein Schritt mehr (Schritt 3) |
| Risiko auf dieser Maschine | hoch; WebKitGTK hat auf NVIDIA unter Wayland bekannte Darstellungsfehler, und alles hinge daran | gering; voxtype zeigt hier schon eine GTK4-Einblendung | begrenzt; nur die Fläche für Inhalte hängt an WebKit, Probe in Schritt 3 |

Ergebnis: Als Fundament ist die Webseite zu schwach, als Zeichenfläche für Inhalte und als
Oberfläche auf fremden Geräten ist sie das beste Werkzeug. Rust überall wäre an zwei Stellen ein
Rückschritt (Inhalte, fremde Geräte) und an einer ein Umweg (Sprachmodell). Deshalb die Mischform:
Rust für alles, was immer laufen und ins System greifen muss; Web für das, was gezeigt wird; Python
für die Anbindung des Sprachmodells und die Sprachausgabe. Der Preis: ein Schritt mehr vor dem
ersten Gespräch, langsameres Ausprobieren an der Oberfläche, drei Techniken im Repo.

## Entscheidungen im Überblick

Was entschieden ist, was dafür sprach und was es kostet. Einzelheiten im Abschnitt „Grundentscheidungen“.
Die Nummern 1 bis 9 entsprechen den Nummern dort; 10 bis 12 stehen sonst in Schritt 5, in den
Leitlinien und im Ziel; 15 und 16 in Schritt 8.

| Nr. | Entscheidung | Dafür sprach | Dagegen sprach, Preis, Absicherung | Stand |
|---|---|---|---|---|
| 1 | Denken in der Cloud, Hören und Sprechen lokal; Anbieter bleibt offen | Ein lokales Modell passt neben Whisper und TTS nicht in 8 GB Grafikspeicher; Was gesagt wird, wird auf dem Rechner zu Text; Uli will später auch OpenAI, OpenRouter und andere nutzen können | Laufende Kosten, Netz nötig; Deshalb ist nur der Denker anbieterabhängig; zweiter Anbieter in Schritt 16 | entschieden |
| 2 | Erste Testperson ist Uli | Schnelles Ausprobieren ohne Rücksicht auf Laien; Ein Mensch ohne Technik-Erfahrung erst, wenn die Sicherheit nachgezogen ist (Schritt 10) | Was für Uli klappt, sagt wenig über Emma; der echte Test kommt spät | entschieden |
| 3 | Sprech-Taste ist die Menü-Taste | Vom Diktat schon eingeübt; Die Leertaste war gewünscht, geht aber nicht: Hyprland fängt gebundene Tasten ab, Leerzeichen tippen wäre unmöglich | Das voxtype-Diktat muss in Schritt 4 auf eine andere Taste | entschieden |
| 4 | Kein eigenes Unterprojekt | Vision, Plan, Prüf-Anliegen und Code liegen an einem Ort | Systemverwaltung und Produkt teilen sich ein Repo; seit 2026-12-01 erscheint das Produkt zusätzlich öffentlich unter AGPL-3.0 in `github.com/ulrichschinz/archentic` (eigener Ordner, frischer Verlauf), dieses Repo bleibt privat | entschieden, ergänzt |
| 5 | Name und Figur: Agent Archy | Der Arbeitsname „Gegenüber“ klang nach Gegeneinander; Eine Figur mit Namen zeigt, mit wem man es zu tun hat | Der Name ist englisch und wird englisch gesprochen; im Deutschen gilt die weibliche Form: die Agentin, sie, unsere Agent Archy | entschieden |
| 6 | Fundament in Rust: Kern, Ton, Oberfläche am Schreibtisch, Fähigkeiten | Ziel ist, das ganze System zu übernehmen, bis zu Sperrbildschirm und Anmeldung; dort darf nichts abstürzen; Dienste laufen dauerhaft und greifen ins System (Wayland, PipeWire, D-Bus, systemd); Der Compiler fängt viele Fehler ab, auch in Code, den eine KI schreibt; Jeder Dienst ist eine einzelne Programmdatei | Kein Tempogewinn im Gespräch; die Wartezeit steckt in Spracherkennung, KI-Modell und Sprachausgabe; Ein Schritt mehr vor dem ersten Gespräch; Die reine Logik ginge in Python genauso gut; Alternative „alles in Python“ trägt bis Schritt 10, wird aber in Etappe 4 schwach | entschieden |
| 7 | Am Schreibtisch ein eigenes Programm, Inhalte als Web | Eine Webseite kann keine Tasten abfangen, nichts über alle Fenster legen und keinen Sperrbildschirm stellen; Für Brief, Fotos, PDF und erzeugte Ansichten ist Web das beste Werkzeug; Dieselben Inhalte laufen am Telefon in jedem Browser, ohne eigene App; Hören und Antworten hängen nicht an einer Browser-Engine | Drei Techniken im Repo (Rust, Web, Python); WebKitGTK hat auf NVIDIA unter Wayland bekannte Darstellungsfehler; ob es hier läuft, klärt Probe b in Schritt 3 | entschieden |
| 8 | Claude Code als Backend, wie in harnorb | In harnorb bewährt: dauerhafte Sitzung, Hooks, Skills und MCP wie im Terminal; Agent Archy kann sofort alles, was Claude Code kann; Ulis Claude-Abo reicht für den Anfang; Für Rust gibt es kein Agent SDK | Ein kleiner Python-Dienst bleibt nötig; Die Fähigkeiten gehören vorerst Claude Code; ein Anbieterwechsel wird dadurch schwerer | entschieden |
| 9 | Erst Nutzen, dann Sicherheit: freie Hand, auch mit sudo | Maximale Benutzerfreundlichkeit: sudo ermöglicht alles; Bis Schritt 9 testet nur Uli am eigenen Rechner; Modelle werden verlässlicher; Snapshots und Backup fangen Schäden ab | Bessere Modelle helfen wenig gegen fremden Text (Mail, Web) und gegen Endgültiges (senden, bezahlen); Weicht vorerst von Grundsatz 8 ab („Nichts geht kaputt“); Deshalb von Anfang an: Protokoll, Snapshots auch für /home, Nie-Liste, Rückfrage bei allem, was den Rechner verlässt; Feste Punkte zum Nachziehen: Schritt 8 (Mail selbst kommt seit 2026-12-05 erst in Schritt 13), vor dem Emma-Test (Schritt 10) | entschieden, ergänzt |
| 10 | Append-only-Backup auf einem zweiten Rechner | Snapshots liegen auf derselben Platte; Wer Root hat, kann Snapshots löschen; ein Backup, an das machine nur anhängen darf, übersteht das | Ein zweiter Rechner muss laufen; Rechner und Werkzeug sind noch offen | entschieden |
| 11 | Jedes Modul ist ein eigener Dienst | Erweiterbar von Anfang an: neue Fähigkeit heißt neuer Dienst, ohne Umbau; Die Programmiersprache je Modul ist frei; Ein abgestürztes Modul reißt die anderen nicht mit | Mehr Einzelteile zu starten und zu überwachen | entschieden |
| 12 | Großer Umfang: 19 Schritte in vier Etappen (18 bis 2026-12-02, dann kam „Andere Sprachen“ dazu) | Uli will das Thema umfangreich angehen: nicht nur ein Sprachassistent, sondern die Bedienung des ganzen Rechners | Gefahr, dass lange nichts benutzbar wird; Deshalb endet jeder Schritt mit etwas zum Ausprobieren, und Etappe 4 beginnt erst nach dem Emma-Test | entschieden |
| 13 | Umsetzung auf Englisch | Code, Bezeichner, Namen von Diensten, Befehle und Kommentare sehen auf Englisch besser aus und sind für andere offen | Zwei Plan-Dateien, die zusammenpassen müssen; deutsche und englische Begriffe nebeneinander (Wörterliste in `PLAN.en.md`); was Agent Archy sagt, bleibt in der Sprache des Menschen | entschieden |
| 14 | Jeder Test von Hand lässt sich auch automatisch durchspielen | Wird das Testen von Hand zu langwierig, läuft es von selbst; nach jeder Änderung lässt sich prüfen, ob Früheres noch geht | Ob es sich nach Gespräch anfühlt, misst kein automatischer Test; deshalb bleibt je Schritt ein Test durch Uli, der zugleich eine Folge für die Videos ergibt | entschieden |
| 15 | Ein Brain für alle: Archy arbeitet im Cockpit (`~/cockpit`) nach dessen Regeln; Anliegen in runway; dieselben Regeln für alle Agenten (Schritt 8) | Uli arbeitet mit mehreren Agenten; ein Ort für Wissen, Personas und Regeln, damit sie nicht auseinanderlaufen; am Mac mit Claude Code weitermachen, wo man mit Archy aufgehört hat | Das Cockpit ist echt und verteilt (Syncthing, Git nur auf dem Mac): jeder Fehler ist in Sekunden auf dem Mac, deshalb Bau nur mit Test-Brain; Datenklassen je Agent lassen sich auf Dateiebene nicht durchsetzen; Backup und sensible Daten kommen später (Uli plant noch); gesprochener Wortlaut bleibt lokal | entschieden 2026-12-05 |
| 16 | Die Mappe: Agenten legen Entscheidungen als Karten vor, Uli antwortet Ja, Nein oder Anders, fester Code führt aus (Schritt 8) | Uli muss sich nicht einlesen und keinen Auftrag formulieren; Hintergrund-Läufe brechen nicht ab, sondern legen vor; was gezeigt wird, wird ausgeführt | Karten wollen beantwortet werden; deshalb meldet Archy die Mappe nicht von selbst an. Keine Obergrenze (Ulis Wunsch); abgelaufene Karten verfallen; Mail-Entwürfe als Karte erst mit Postfach (Schritt 13) | entschieden 2026-12-05 |

## Grundentscheidungen

### Entschieden von Uli am 2026-12-01

1. **Das Denken läuft in der Cloud, Ohren und Stimme lokal, der Anbieter bleibt offen.** Ein lokales
   Modell passt neben Whisper und TTS nicht sinnvoll in 8 GB. Uli will sich nicht auf einen Anbieter
   festlegen (später auch OpenAI, OpenRouter u. a.). Deshalb:
   - Nur der **Denker** ist austauschbar und anbieterabhängig. Erste Umsetzung: Claude Agent SDK.
     Welcher Denker, welches Modell, welche Anmeldung, das steht in einer Einstellungsdatei
   - **Fähigkeiten** (eigene Werkzeuge) entstehen als MCP-Server, den jeder Denker nutzen kann
   - **Wächter-Regeln** sind Code im Kern, nicht im Prompt
   - **Ergänzt 2026-12-17 (Uli, Schritt 9b):** Eine Stimme aus der Cloud (ElevenLabs u. a.) ist als
     Wahl erlaubt; die lokale Stimme bleibt Standard, der Assistent weist darauf hin, dass dann
     alles, was Archy sagt, zum Anbieter geht. Die Ohren bleiben lokal
   - Anmeldung vorerst über Ulis Claude-Abo (nur für ihn selbst). Spätestens vor Schritt 10 ein
     API-Schlüssel oder ein anderer Anbieter, denn Produkte für andere dürfen laut Anthropic keinen
     claude.ai-Login nutzen
2. **Erste Testperson ist Uli.** Ein Mensch ohne Technik-Erfahrung kommt in Schritt 10 dazu.
3. **Sprech-Taste ist die Menü-Taste.** Agent Archy übernimmt sie; das Diktat (voxtype) zieht in
   Schritt 4 auf eine andere Taste um (Scroll Lock). Die
   blanke Leertaste war gewünscht, geht aber nicht: Hyprland fängt gebundene Tasten ab, Leerzeichen
   tippen wäre dann unmöglich.
4. **Kein eigenes Unterprojekt.** Das Projekt ist archentic selbst: Vision, Plan und Prüf-Anliegen
   liegen in `docs/`, der Code im Repo-Hauptordner (Aufteilung siehe Entscheidung 6).
5. **Name und Figur.** Das Projekt heißt archentic und ist ein neues Interface für den Rechner. Die
   Figur darin heißt **Agent Archy** (Beschreibung in `VISION.md`, Abschnitt „Agent Archy“). Der Name ist englisch und wird
   englisch gesprochen. Im Deutschen ist Agent Archy weiblich: die Agentin, sie.

### Entschieden von Uli am Abend des 2026-12-01

8. **Der Denker arbeitet wie in harnorb: Claude Code als Backend.** Ein Python-Dienst hält über das
   Claude Agent SDK eine dauerhafte Sitzung offen (Vorlage: `agent.py` aus
   `github.com/ulrichschinz/harnorb`). Claude Codes eigene Werkzeuge bleiben an, Hooks, Skills und
   MCP-Server gelten wie im Terminal. Für Rust gibt es weder ein Agent SDK noch ein offizielles
   API-SDK (Stand 2026-12-01), deshalb bleibt dieser eine Dienst Python.
9. **Erst Nutzen, dann Sicherheit.** Agent Archy startet mit freier Hand, auch mit `sudo` (`uli` hat
   `NOPASSWD: ALL`). Das Netz darunter sind Snapshots und ein Backup, das sich von `machine` aus
   nicht löschen lässt. Sicherheit kommt über Reviews nach und nach dazu. Von Anfang an gilt nur:
   - jede Handlung läuft über eine Stelle im Kern und steht im Protokoll
   - Snapshots vor Änderungen, auch für `/home`
   - eine kurze Nie-Liste: Windows-Partitionen und `/dev/sda`, `secrets/`
   - was den Rechner verlässt (senden, bestellen, bezahlen), fragt nach

   Das weicht vorerst von Grundsatz 8 der Vision ab („Nichts geht kaputt“). Zwei feste Punkte, an
   denen die Sicherheit nachgezogen sein muss: bevor Agent Archy Mails liest und verschickt
   (Schritt 8) und vor dem Test mit einem Menschen ohne Technik-Erfahrung (Schritt 10).
   Ergänzt 2026-12-05: Die Sicherheit wird in Schritt 8 nachgezogen, das Modul `mail` selbst kommt
   erst in Schritt 13.

13. **Umsetzung auf Englisch.** Code, Bezeichner, Namen von Diensten und Modulen, Befehle,
    Dateinamen und Kommentare im Code sind englisch (`core`, `thinker-claude`, `audio`, `guardian.toml`).
    Die deutschen Begriffe in diesem Plan (Kern, Denker, Wächter, Fähigkeit, Oberfläche, Anliegen)
    bleiben als Beschreibung; die Zuordnung steht in der Wörterliste von `PLAN.en.md`. Was Agent
    Archy zum Menschen sagt, bleibt in dessen Sprache. Die englische Fassung des Plans ist
    `PLAN.en.md` und wird bei jeder Änderung mitgezogen.

14. **Jeder Test von Hand lässt sich auch automatisch durchspielen.** `archyctl check` spielt ein
    Prüf-Anliegen durch: erst als Text (Schritt 3), dann als Sprachdatei auf demselben Weg wie das
    Mikrofon (Schritt 4), später mit Prüfung des Ergebnisses am System. Der Test durch Uli bleibt
    je Schritt bestehen; jeder Schritt ergibt damit auch eine Folge für die Videos.

### Bestätigt von Uli am späten Abend des 2026-12-01

6. **Fundament in Rust.** Kern, Ton, Oberfläche am Schreibtisch, Kommandozeile, Wächter und
   eigene Fähigkeiten entstehen als ein Cargo-Workspace. Gründe: Dienste, die dauerhaft laufen und
   ins System greifen (Wayland, PipeWire, D-Bus, systemd), sind dort gut aufgehoben; der Compiler
   fängt viele Fehler ab, bevor etwas läuft, auch bei Code, den eine KI schreibt. Vorgesehene
   Aufteilung im Repo:

   ```
   Cargo.toml              Workspace
   crates/protocol/        gemeinsame Typen: Ereignisse, Modul-Beschreibung
   crates/core/            Dienst core
   crates/archyctl/        Kommandozeile
   crates/audio/           Dienst audio
   crates/shell/           Oberfläche am Schreibtisch
   crates/capability-*/   eigene Fähigkeiten (MCP-Server)
   services/thinker-claude/Python (uv): Denker über das Claude Agent SDK
   services/stt/           Unit und Einstellungen für den STT-Dienst
   services/tts/           vorhanden
   web/                    Karten und Oberfläche fürs Telefon
   ```

   `kern/frage.py` zieht nach `services/thinker-claude/`, der leere Ordner `gesicht/` entfällt.
7. **Am Schreibtisch ein eigenes Programm, Inhalte als Web.** Die `shell` ist ein Rust-Programm mit
   GTK4 und Layer-Shell. Zustand, Rückfragen und Meldungen zeichnet sie selbst. Brief, Fotos, Auswahl
   und alles, was das Sprachmodell an Ansichten erzeugt, sind Web-Karten in einer eingebetteten
   Web-Ansicht (WebKitGTK 6). Dieselben Karten laufen am Telefon im Browser. Ob die Web-Ansicht auf
   dieser Grafikkarte sauber läuft, klärt eine Probe in Schritt 3.

## Etappe 1 — Fundament und erstes Gespräch

Jeder Schritt endet mit etwas, das sich ausprobieren lässt. Reihenfolge einhalten.

### Schritt 1 — Grundlagen klären ✔ (2026-12-01)
- [x] Die Annahmen mit Uli durchgehen und als entschieden eintragen (2026-12-01)
- [x] `EMMA-TEST.md` mit Uli durchsehen: Stimmen die Anliegen, fehlt eines? (2026-12-01: passt so)
- [x] Doku des Claude Agent SDK lesen (2026-12-01, Quelle `code.claude.com/docs/en/agent-sdk/python`,
      der Skill `claude-api` deckt das Agent SDK nicht ab). Kurzfassung unten
- [x] Ordner `kern/` und `gesicht/` anlegen, `uv`-Projekt mit Python 3.12 (2026-12-01)
- [x] Anmeldung entscheiden (2026-12-01: vorerst Abo, Anbieter austauschbar, siehe Grundentscheidung 1)

**Ergebnis 2026-12-01:** `kern/frage.py` schickt eine Frage und gibt die Antwort Stück für Stück aus
(`uv run frage.py "…"`). Gemessen mit `claude-opus-5-5`, ohne Werkzeuge:
- kalter Start (Programm startet, Frage, Antwort): erstes Wort nach 2,5 s, rund 0,04 $
- offene Sitzung, wie später im Dienst: Verbindung 0,26 s, erstes Wort nach **0,5 bis 1,1 s**,
  Folgefragen rund 0,002 bis 0,016 $. Das 2-s-Ziel aus Schritt 4 ist damit realistisch, wenn der
  Denker-Dienst die Sitzung offen hält

**Agent SDK, das Wichtigste:**
- Paket `claude-agent-sdk` (0.2.189). Es startet das installierte Claude Code als Unterprozess und
  bringt dessen Werkzeuge, Berechtigungen, Sitzungen und Hooks mit
- `ClaudeSDKClient` für Gespräche (eine Sitzung über viele Fragen, Unterbrechen möglich), `query()`
  nur für Einzelfragen
- Optionen (`ClaudeAgentOptions`): `system_prompt`, `model`, `tools` (`[]` = keine eingebauten
  Werkzeuge), `include_partial_messages=True` für Text Stück für Stück (`StreamEvent` mit
  `content_block_delta`/`text_delta`), `setting_sources=[]`, damit nichts aus `~/.claude` hineinwirkt
- Eigene Werkzeuge: `@tool(name, beschreibung, schema)` + `create_sdk_mcp_server(...)`, in
  `mcp_servers` eintragen; heißen dann `mcp__<server>__<name>`
- Rückfrage vor einem Werkzeug: `can_use_tool(name, eingabe, kontext)` gibt `PermissionResultAllow`
  oder `PermissionResultDeny(message=…)` zurück. Wird nur gefragt, wenn das Werkzeug **nicht** in
  `allowed_tools` steht
- Ergebnis: `ResultMessage` mit `total_cost_usd`, `session_id`, `usage`; damit lassen sich die Kosten
  je Anliegen mitschreiben

**Fertig, wenn:** die Annahmen entschieden sind und ein Python-Skript eine Frage an Claude schickt
und die Antwort Wort für Wort zurückbekommt.

### Schritt 2 — Ohren als Dienst ✔ (2026-12-01)
- [x] `whisper-cpp` installieren; prüfen, ob dessen `whisper-server` die GPU nutzt (sonst
      GPU-Variante aus dem AUR), mit dem vorhandenen Modell starten
- [x] User-Dienst `stt` auf `127.0.0.1:8881`, Schnittstelle `POST /v1/audio/transcriptions`
- [x] Grafikspeicher: Es sind schon 6,05 von 8 GB belegt, ein zweites Whisper (rund 1,6 bis 2 GB)
      passt voraussichtlich nicht daneben. Deshalb voxtype gleich auf diesen Dienst umstellen
      (`whisper.mode = remote`), dann ist das Modell nur einmal geladen. Vorher und nachher messen
- [x] Im Tailnet freigeben, Client-Anleitung wie beim TTS

**Fertig, wenn:** eine WAV-Datei per `curl` in unter einer Sekunde als deutscher Text zurückkommt
und das Diktat mit der Menü-Taste weiter funktioniert. Das erfüllt nebenbei Ulis Wunsch, die
Spracherkennung auch von anderen Rechnern zu nutzen.

**Ergebnis 2026-12-01:**
- `whisper-cpp` 1.9.5 aus `extra` mit dem Backend `ggml-vulkan` (5 MB statt 140 MB für CUDA); das
  Modell liegt ganz auf der Grafikkarte (1,62 GB)
- Dienst `stt` (`services/stt/stt.service`) auf `127.0.0.1:8881`, im Tailnet unter
  `https://<machine>.<tailnet>.ts.net:8444`, Anleitung `services/stt/CLIENT.md`
- Gemessen mit „Wie spät ist es in New York?“ (2 s Audio): **0,21 s**, lokal wie über das Tailnet,
  Text fehlerfrei. Die erste Anfrage nach dem Start dauert 6,8 s (GPU-Shader); der Dienst schickt
  deshalb beim Start selbst eine Probe (`warmup.sh`)
- Grafikspeicher: Solange voxtype sein eigenes Whisper hielt, stürzte `whisper-server` beim Laden ab
  (wie befürchtet). voxtype läuft jetzt über den Dienst (`whisper.mode = "remote"`), das Modell ist
  nur einmal geladen: **6,27 GB vorher, 6,06 GB nachher** (mit Desktop, Browser, OBS und TTS)
- `voxtype transcribe` geht über den Dienst (0,21 s). Diktat mit der Menü-Taste:
  klappt (Uli, nach dem Neustart). Erst ging nichts, weil das Jabra-Headset als Standard-Mikrofon
  eingestellt war und voxtype nur Stille aufnahm; jetzt ist das Auna CM900 Standard

### Schritt 3 — Gerüst und vier Proben ✔ (2026-12-01)
- [x] Rust-Werkzeugkette (`rustup`) installieren, Cargo-Workspace nach Entscheidung 6 anlegen,
      `kern/frage.py` nach `services/thinker-claude/` umziehen
- [x] `protocol` v0: Ereignisse als Rust-Typen mit Versionsnummer, daraus JSON-Schema und
      TypeScript-Typen erzeugen
- [x] `core` v0 als User-Dienst: Unix-Socket und WebSocket auf `127.0.0.1`, hält ein Gespräch,
      reicht Fragen an den Denker weiter, schreibt Zeiten und Kosten ins Journal
- [x] `thinker-claude` als User-Dienst: hält die Sitzung offen, meldet sich beim Kern an
- [x] `archyctl`: `status`, `ask "…"`, `watch` (Ereignisse mitlesen), `check E1` (ein
      Prüf-Anliegen als Text durchspielen und Zeiten mitschreiben)
- [x] `archentic.target` und je Dienst eine Unit, Neustart bei Absturz; Spiegel in `home/`
- [x] Modul-Vertrag aufschreiben (`docs/MODULES.md`): Was ein Modul mitbringen muss (Unit,
      Beschreibungsdatei, Schnittstelle, Risikoklasse je Werkzeug)
- [x] Probe a: Einblendung über allen Fenstern aus Rust (GTK4, Layer-Shell) unter Hyprland
- [x] Probe b: Web-Ansicht (WebKitGTK 6) in dieser Einblendung, durchsichtig, zeigt eine Karte.
      Auf der NVIDIA-Karte mit und ohne die bekannten Umgehungen testen
- [x] Probe c: Ton über PipeWire aus Rust aufnehmen und abspielen, Verzögerung messen
- [x] Probe d: Der Denker läuft wie in harnorb (Werkzeuge von Claude Code an); jede Erlaubnisfrage
      (`can_use_tool`) landet beim Kern und im Protokoll, ein eigenes MCP-Werkzeug des Kerns wird
      aufgerufen

**Fertig, wenn:** `archyctl ask "Wie spät ist es in New York?"` die Antwort Wort für Wort über den
Kern liefert, alle Dienste nach einem Neustart des Rechners von selbst laufen und die vier Proben
entschieden haben, ob Entscheidung 7 so bleibt. Ergebnisse hier eintragen.

**Ergebnis 2026-12-01:**
- Gebaut mit einem Workflow aus elf Agenten: sechs bauten parallel (Kern, Denker, `archyctl`, Units,
  Proben a/b, Probe c), einer führte zusammen, drei suchten unabhängig Fehler, einer behob sie.
  Gemeinsame Grundlage war der Vertrag `docs/project/contracts/step3-contract.md`. 64 Rust-Tests und
  21 Python-Tests laufen durch
- `archyctl ask "Wie spät ist es in New York?"` läuft durch den Kern, die Antwort stimmt
  („In New York ist es jetzt vierzehn Uhr siebenunddreißig.“). Erstes Wort in einer frischen
  Sitzung nach 2,0 bis 2,6 s (0,12 $, weil der Zwischenspeicher erst geschrieben wird), danach
  1,3 bis 2,2 s (etwa 0,01 bis 0,02 $). Text ohne Werkzeug kommt in Stücken etwa alle 50 ms; nach
  einem Werkzeugaufruf liefert Claude Code den Text am Stück (liegt an Claude Code selbst)
- `archyctl check --all` besteht (E1: 2/2, drei Durchläufe 6/6). Bei der Wetterfrage ohne Ort
  ermittelt Agent Archy den Ort selbst und fragt nicht zurück (5 bis 8 s wegen Websuche)
- `archentic.target` zieht `stt`, `tts`, `archentic-core`, `archentic-thinker-claude` mit und
  startet mit der Sitzung (Linger an). Kern neu gestartet oder abgeschossen: nach 2 bis 4 s läuft
  alles wieder. Nach einem echten Neustart des Rechners lief alles von selbst: `archyctl status`
  zeigt den Denker verbunden, die New-York-Frage stimmt (erstes Wort nach 1,6 bis 2,1 s)
- **Probe a** (Einblendung über allen Fenstern): klappt ohne Umwege, erster Frame nach 0,16 s,
  nimmt keinen Fokus. **Probe b** (WebKitGTK-Karte in der Einblendung): klappt auf der
  RTX 4060 ohne Umgehungen, Karte nach 0,4 s, durchsichtige Ecken, Klick kommt in Rust an. Rund
  600 MB Arbeitsspeicher für die WebKit-Prozesse, deshalb eine Web-Ansicht dauerhaft halten.
  Vorsicht: `WEBKIT_DISABLE_COMPOSITING_MODE=1` allein macht die Karte unsichtbar; Rückfall wäre
  `WEBKIT_DISABLE_DMABUF_RENDERER=1`. **Entscheidung 7 bleibt so.** Details: `crates/shell/TRIALS.md`
- **Probe c** (Ton über PipeWire aus Rust): erster Aufnahmepuffer nach 18 bis 36 ms, Wiedergabe
  nach rund 30 ms. TTS gestreamt bis zum ersten Ton 0,49 s. Die Crate `pipewire` ist deutlich
  besser als `cpal` (Aufnahme dort 170 bis 330 ms). Ein akustischer Rundweg Lautsprecher → Mikrofon
  ließ sich nicht messen, weil die Ausgabe auf dem Headset liegt. Details: `crates/audio/TRIALS.md`
- **Probe d:** Jeder Werkzeugaufruf von Claude Code geht als `permission_request` an den Wächter
  (dafür sorgt ein PreToolUse-Hook im Denker, sonst würden Lesewerkzeuge vorbei laufen), steht im
  Protokoll `~/.local/share/archentic/action-log.jsonl` und in `archyctl watch`. Das eigene
  MCP-Werkzeug `now` des Kerns wird aufgerufen und protokolliert
- Wächter: lehnt `/dev/sda`, die Windows-Partitionen (auch über `/dev/disk/by-*`, Globs und
  Umschreibungen) und `secrets/` ab, auch relative Pfade. Mit dem normalen Prompt lehnt Agent Archy
  so etwas schon vorher selbst ab. Nebenwirkung: auch `lsblk /dev/nvme0n1` (ganze Platte) wird
  abgelehnt, `lsblk` allein geht
- Gefundene und behobene Fehler aus der Prüfung: Wächter umgehbar über andere Gerätenamen;
  Erlaubnis für schon abgebrochene Runden; WebSocket nahm Verbindungen von jeder Webseite an (jetzt
  nur 127.0.0.1); Antworten verrutschten, wenn Claude Code zwischen zwei Fragen selbst etwas
  ausgab; Denker kam nach Absturz von Claude Code nicht wieder; drei Fehler in `archyctl`
- Offen: Die Claude-Sitzung geht beim Neustart des Denkers verloren (das Gespräch im Kern bleibt);
  was Claude Code ohne Frage selbst meldet, kann Agent Archy noch nicht sagen; das 2-s-Ziel gilt
  ab Schritt 4 auf dem ganzen Weg von der Taste bis zum Ton

### Schritt 4 — Sprechen und Antwort hören (erster Prototyp) ✔ (2026-12-01)
- [x] Dienst `audio`: Mikrofon ist das Auna CM900 (Uli, 2026-12-01), Ausgabe wie eingestellt (Jabra-Headset). Aufnahme, solange die Menü-Taste gehalten wird (Hyprland-Binding ruft
      `archyctl talk start` und `stop`), Ton an `stt`, Text als Ereignis an den Kern. Vorher das
      voxtype-Diktat auf eine andere Taste legen
- [x] Der Kern schickt die Antwort Satz für Satz an `tts`; `audio` spielt ab, sobald der erste Satz da ist
- [x] Ins Wort fallen: Sprech-Taste drücken stoppt die Sprachausgabe sofort
- [x] `shell` v0: schmaler Streifen am unteren Rand, zeigt „ich höre“, den verstandenen Text, die
      Antwort. Läuft die `shell` nicht, funktioniert das Gespräch trotzdem
- [x] Datum und Uhrzeit bekommt der Denker vom Kern; fürs Wetter darf er im Netz nachschlagen
- [x] Agent Archy bekommt Ton und Stimme: Systemprompt nach `VISION.md` (fremde Intelligenz, knapp,
      gesprochene Sprache), weibliche Stimme im TTS-Dienst auswählen; prüfen, dass die Stimme den Namen englisch ausspricht
- [x] Zeiten messen (`archyctl timings`): Loslassen bis verstandener Text, bis erstes Wort der
      Antwort, bis erster Ton
- [x] Automatischer Test mit Ton: `archyctl check E1 --audio` schickt eine Sprachdatei auf demselben
      Weg wie das Mikrofon; `archyctl check --all` spielt alle bisherigen Prüf-Anliegen durch und
      meldet, was klappt

**Fertig, wenn:** Anliegen E1 klappt und das erste Wort der Antwort höchstens 2 s nach dem
Loslassen kommt. Hier entscheidet sich, ob sich das Ganze nach Gespräch anfühlt.

**Ergebnis 2026-12-01:**
- **Test durch Uli** mit echter Menü-Taste und Mikrofon: alles hat gut geklappt. Stimme bleibt serena
- Gebaut mit einem Workflow aus zehn Agenten nach dem Vertrag `docs/project/contracts/step4-contract.md`: fünf
  bauten parallel in eigenen Arbeitskopien (Kern, `audio`, `shell`, `archyctl`, Stimme/Tasten/Installation),
  einer führte zusammen und installierte, drei prüften unabhängig (Ablauf, Betrieb, Vertrag), einer
  behob die Befunde. 148 Rust-Tests und 25 Python-Tests grün, clippy ohne Warnungen
- Tasten: Menü-Taste halten = Agent Archy hört zu, loslassen = sie antwortet, erneut drücken
  unterbricht sie. Das voxtype-Diktat liegt jetzt auf **Scroll Lock**
- Neue Dienste `archentic-audio` (PipeWire, Aufnahme vom Standard-Mikrofon Auna CM900, Wiedergabe
  über die Standard-Ausgabe) und `archentic-shell` (Streifen unten auf dem Bildschirm mit dem Fokus,
  nimmt keinen Fokus). Der Kern schneidet die Antwort in Sätze (eigene Regeln für Zahlen, Uhrzeiten,
  Abkürzungen) und schickt sie einzeln an die Stimme; vor einem Werkzeug spricht er den angefangenen
  Satz sofort
- `archyctl check E1 --audio` (Sprachdateien mit männlicher Stimme, derselbe Weg wie das Mikrofon,
  ohne Ton im Raum): drei Läufe, **6 von 6 bestanden**. Ab dem Loslassen:

  | | Median | Maximum |
  |---|---|---|
  | verstandener Text | 0,42 s | 0,43 s |
  | erstes Wort der Antwort | **1,14 s** | 1,27 s |
  | erster Ton | **1,78 s** | 1,97 s |
  | davon STT / TTS bis erster Ton | 0,42 / 0,44 s | 0,43 / 0,45 s |

- Damit das klappt: Die Uhrzeit anderer Zeitzonen rechnet der Denker selbst aus der Kontextzeile
  (vorher Werkzeugaufruf, erstes Wort nach 2,3 bis 3,3 s); vor einer Websuche sagt Agent Archy
  „Ich schaue kurz nach.“ (Wetter: erster Ton nach 1,75 bis 1,97 s statt bis zu 7,6 s)
- Nach einem Neustart des Denkers ist die erste Antwort einmal langsamer (2,1 bis 2,6 s, kalter
  Zwischenspeicher)
- Stimme: Hörproben von serena, vivian, ono_anna und sohee in `~/services/tts/samples/archy/`
  (je mit „Archy“ und „Artschi“ geschrieben); Vorschlag **serena**, weil nur ihr Deutsch in allen
  Varianten fehlerfrei zurückerkannt wurde. Der Name wird für die Stimme als „Artschi“ geschrieben.
  Die Sprechanweisung (`instructions`) zeigt beim 0.6B-Modell keine messbare Wirkung
- Ins Wort fallen: Der Kern bricht die Runde 17 ms nach dem Tastendruck ab; die Wiedergabe verstummt
  nach 37 ms (vom audio-Bauer gemessen, leise)
- Unterwegs behoben: Der TTS-Server hing nach einem abgebrochenen Stream bis zu 10 Minuten (ffmpeg
  blieb übrig); jetzt beendet er ihn sofort, neue Anfrage nach 1,1 s
- Offen: Prüf-Runden laufen
  im selben Gespräch wie Uli (als `check` markiert); eine eigene, frische Sitzung für Prüfungen fehlt noch

## Etappe 2 — Handeln, zeigen, abgeben

### Schritt 5 — Handeln mit freier Hand ✔ gebaut ohne Backup (2026-12-01, von Uli getestet 2026-12-05)
- [x] Der Denker darf handeln: Claude Codes Werkzeuge für Befehle, Dateien und Netz, auch mit `sudo`
- [x] Die eine Stelle im Kern: Jede Erlaubnisfrage geht dorthin, wird entschieden und in ein
      lesbares Protokoll geschrieben; „Zeig mir, was du gemacht hast“ liest daraus
- [x] Sicherheitsnetz, bevor es losgeht: Snapper-Konfiguration für `/home` anlegen (bisher gibt es
      nur `root`); vor jeder Änderung am System oder an Dateien ein Snapshot
- [ ] Backup, das sich von `machine` aus nicht löschen lässt (append-only) auf einem zweiten
      Rechner. Snapshots allein reichen nicht: Sie liegen auf derselben Platte, und wer Root hat,
      kann sie löschen. Werkzeug: restic. Welcher Rechner, entscheidet Uli, wenn es so weit ist
      — **Zwischenlösung seit 2026-12-17:** restic stündlich auf die zweite Platte `/dev/sda1`
      (noch derselbe Rechner); das richtige Backup ist jetzt Teil von Schritt 9b
- [x] Module, die Claude Code nicht mitbringt: `desktop` (Fenster und Arbeitsflächen über Hyprland,
      `theme`, Schriftgröße) und die eigenen Einstellungen (Stimme, Sprechtempo). Module melden sich
      über ihre Beschreibungsdatei an und werden ohne Neustart des Kerns erkannt
- [x] Die `shell` zeigt in einfachen Worten, was gerade geschieht („Ich schaue nach, was den Ton
      blockiert“), und auf Wunsch die Befehle dahinter
- [x] Sofort bestätigen, im Hintergrund arbeiten: Dauert es länger als 2 s, sagt Agent Archy einen
      kurzen Satz und meldet sich mit dem Ergebnis
- [x] Automatische Tests prüfen ab hier auch das Ergebnis am System (ist die Schrift größer, läuft
      der Dienst wieder), nicht nur die Antwort

Was die Stelle im Kern anfangs entscheidet:

| Handlung | Beispiel | Was geschieht |
|---|---|---|
| Lesen | Datei ansehen, Zustand abfragen | läuft sofort |
| Ändern, auch am System und mit `sudo` | Einstellung, Paket installieren, Dienst neu starten | erst Snapshot, dann läuft es; steht im Protokoll |
| Verlässt den Rechner | Nachricht senden, bestellen, bezahlen | fragt nach („Darf ich …?“, Ja oder Nein per Stimme oder Klick) |
| Grauzone der Nie-Liste | Pfade mit `secrets` außerhalb des echten Geheimnis-Ordners (`kubectl get secrets`), ganze Platte (`lsblk /dev/nvme0n1`) | fragt nach statt abzulehnen (Uli, 2026-12-01: erst mehr erlauben, aber mit Rückfrage). Bis die Rückfrage gebaut ist, abgelehnt |
| Nie | Windows-Partitionen und `/dev/sda`, der Geheimnis-Ordner aus `guardian.toml` | wird abgelehnt |

**Fertig, wenn:** E2, E3 und U1 bis U3 klappen und eine absichtlich zerstörte Datei aus Snapshot
und Backup zurückgeholt wurde.

**Ergebnis 2026-12-01 (ohne Backup, von Uli getestet 2026-12-05):**
- **Test durch Uli (2026-12-05)** mit echter Stimme und Klick: alles hat geklappt, Uli ist sehr
  zufrieden. Die Rückfrage des Wächters („Schick die Zahl 42 per POST an httpbin.org“) ging per
  Stimme; der Klick auf Ja/Nein im Streifen ging nicht. Behoben (c425e93): Der Klickbereich des
  Streifens folgt nach jeder Änderung etwa 1 s lang Bild für Bild der Spalte; vorher wurde er einmal
  40 ms nach der Änderung gesetzt, bevor der Streifen seine neue Größe hatte. Den Klick testet Uli
  noch einmal
- Gebaut mit einem Workflow aus zehn Agenten nach `docs/project/contracts/step5-contract.md` (fünf parallel:
  Wächter, Module, `desktop`, Oberflächen, Denker und Prüf-Anliegen; Zusammenführung, drei Prüfer
  für Sicherheit, Ablauf und Vertrag, Behebung). 263 Rust- und 40 Python-Tests grün
- **Wächter:** ordnet jede Handlung ein (lesen, ändern, verlässt den Rechner, Grauzone, nie). Ein
  eigener Zerleger für Shell-Befehle sieht durch `sudo`, `bash -c`, Pipes, `$(…)`, Umleitungen;
  165 echte Befehle als Test. Fremde MCP-Server (z. B. claude.ai-Konnektoren) zählen als „verlässt
  den Rechner“. Archy kann ihre eigene Rückfrage nicht selbst bestätigen
- **Snapshots:** vor der ersten Änderung einer Runde je ein Snapshot von `root` und `home`,
  61 / 148 / 222 ms (min / Median / max), in der Testphase 74 Paare ohne Fehler
- **Rückfrage:** „Darf ich Daten an example.com senden?“ im Streifen mit Knöpfen Ja/Nein, gesprochen
  (ja/nein, bei Unklarem „Bitte sag ja oder nein.“) oder `archyctl confirm`. Mehrere Rückfragen
  einer Runde kommen nacheinander
- **Module im laufenden Betrieb:** Der Kern liest `modules.d/`, bindet Fähigkeiten über seinen
  eigenen MCP-Endpunkt ein und meldet neue Werkzeuge dem Denker. Erste Fähigkeit `desktop`:
  Fenster, Arbeitsflächen, hintereinander legen, Theme, Schrift überall (GTK, ghostty, Brave, Streifen)
- Neue eigene Werkzeuge: `snapshots`, `restore_from_snapshot`, `settings` (Stimme, Sprechtempo)
- Gesprochene Runden: kommt nach 2,5 s noch nichts vom Denker, sagt Agent Archy „Einen Moment.“
- **Prüf-Anliegen** sehen jetzt am System nach (Schrift größer, Ton wieder an, Theme gewechselt,
  Paket installiert, Datei zurück) und stellen danach alles zurück. Als Text 13 von 13 bestanden,
  gesprochen 10 von 13 (U3: die Spracherkennung hört „Coasey“ statt „cowsay“; R1#2: Muster zu
  eng, behoben, gesprochen nicht wiederholt). E2, U1, R1 brauchen 3 bis 5 s bis zum ersten Wort,
  der erste Ton kommt durch „Einen Moment.“ nach etwa 3,4 s
- Der Drucker (E3): auf `machine` gibt es kein CUPS; Agent Archy sagt das ehrlich
- **Offen:** Backup (Rechner noch offen); Klick auf Ja/Nein im Streifen erneut testen (der übrige
  Test durch Uli ist erledigt, 2026-12-05); drei Entscheidungen (Anzahl der Snapshots, curl-Downloads als „liest nur“, fremde MCP-Server für den Denker)

### Schritt 6 — Die Sache in der Mitte ✔ gebaut (2026-12-02, von Uli getestet 2026-12-05)
- [x] Karten als kleines Web-Projekt (`web/`): Text, Bild, Dokument, Auswahl aus wenigen großen
      Möglichkeiten. Der Kern liefert sie aus
- [x] `shell` v1: große Fläche in der Bildschirmmitte mit den Karten, erscheint und verschwindet auf
      Zuruf. Hält Probe b nicht, zeigt die `shell` die Karten vorerst in einem eigenen Fenster
- [x] Wählen mit Wort („den zweiten“) oder Klick; beides landet als Ereignis im Kern
- [x] Agent Archys Figur erscheint in der `shell`; dazu ein eigenes Theme (`install/themes.tsv`,
      `wallpapers/`)
- [x] Modul `vision`: Bild von der Webcam auf Zuruf („schau mal“), das Modell liest und erklärt
- [x] Modul `documents`: Der Brief liegt auf der Fläche und ändert sich sichtbar; Ausgabe als PDF
      und auf den Drucker
- [x] Modul `files`, erste Fassung: Fotos und Dokumente nach Zeit und Namen finden

**Fertig, wenn:** E4 bis E7 klappen.

**Ergebnis 2026-12-02 (von Uli getestet 2026-12-05):**
- **Test durch Uli (2026-12-05):** alles hat geklappt, Uli ist sehr zufrieden
- Gebaut mit einem Workflow aus zehn Agenten nach `docs/project/contracts/step6-contract.md` (fünf parallel:
  Bühne, `shell` v1, `vision` und `files`, `documents` mit Snapshots in zwei Töpfen, Denker und
  Prüf-Anliegen; Zusammenführung, drei Prüfer, Behebung). 345 Rust-, 42 Python- und 5 Node-Tests grün
- **Bühne:** Der Kern hält, was in der Mitte liegt (Karten: Text, Bild, Galerie, Dokument, Auswahl),
  und liefert die Webseite `http://127.0.0.1:8890/stage/` aus (ins Kern-Programm eingebaut, läuft
  auch in jedem Browser). Dateien gibt er nur heraus, solange sie auf der Bühne liegen. Der Denker
  bekommt in jeder Runde eine Zusammenfassung dessen, was zu sehen ist
- **`shell` v1:** große Fläche in der Bildschirmmitte, erscheint mit der ersten Karte, verschwindet
  mit der letzten, nimmt nie den Tastaturfokus; Klicks neben den Karten gehen zu den Fenstern durch.
  Agent Archys Figur im Streifen wechselt mit dem Zustand (hört zu, denkt nach, fertig, geht nicht,
  Rückfrage). Theme `archy` ist angelegt, aber nicht aktiviert
- **Wählen:** per Wort („den zweiten“) oder Klick; nach dem Klick steht „Gewählt“ nach 0,3 s da, die
  Antwort beginnt nach 1,9 s. Ein zweiter Klick startet keine zweite Runde
- **Fähigkeiten:** `vision` (ein Bild von der Webcam, nur auf Zuruf), `files` (Fotos und Dokumente
  nach Name und Datum, auch „Weihnachten jedes Jahres“), `documents` (Brief als lesbare Datei, auf
  der Bühne wie Papier; eine geänderte Zeile leuchtet kurz auf, 2,0 s nach dem Wunsch; PDF; Drucken
  mit `lp`)
- **Snapshots in zwei Töpfen:** 46 vorhandene Snapshots von Archy umgestellt; die pacman-Snapshots
  blieben unberührt. Archys eigene: 48 h alle, danach einer je Tag für 14 Tage
- Prüf-Anliegen gesprochen: E1, E4, E5, E6, E7 **12 von 12** bestanden. Als Text alle 23 Anliegen:
  20 bestanden, 1 übersprungen (Drucker, testet Uli), 2 durchgefallen (E6#3, seitdem behoben und
  zweimal 4 von 4; U2#1 wackelt seit Schritt 5). Ab dem Loslassen bis zum ersten Ton:

  | | erster Ton | erstes Wort der Antwort |
  |---|---|---|
  | E4 Brief vor der Kamera | 3,2 s | 4,5 s |
  | E5 Brief schreiben / ändern | 3,4 s | 4,1 bis 6,7 s |
  | E6 Züge, „den zweiten“ | 1,9 bis 3,3 s | 1,0 bis 2,4 s |
  | E7 Fotos von Weihnachten | 3,4 s | 6,1 s |

  Der erste Ton ist meist „Einen Moment.“; bis die Karte erscheint, vergehen etwa 3 bis 6 s
- Unterwegs behoben: Der Wächter las `jq -r` als „rekursiv“ und `//` als die ganze Platte und lehnte
  damit jede Fahrplanabfrage ab; Bilder aus dem Netz in Briefen werden nicht geladen; Kamerabilder
  hinterlassen keine Vorschau-Kopie
- E6 hängt an einem fremden Fahrplandienst (`v6.db.transport.rest`), der zeitweise nicht erreichbar war
- Die echte Fläche ist nicht fotografiert (Bildschirm war gesperrt); die Bilder stammen von derselben
  Seite im Browser
- Test durch Uli (echte Stimme, echter Klick, echter Brief vor der Kamera, „Druck das aus“ mit
  Drucker-Einrichtung durch Archy): erledigt 2026-12-05
- ~~**Offen:** Archys Figur auch auf der Bühnen-Seite (verschoben auf
  Schritt 9, dort zeigt sie das Telefon)~~ entfällt mit Schritt 9 (Uli, 2026-12-11)

### Schritt 7 — Abgeben, Gedächtnis, Personas und Lernen im Schlaf ✔ gebaut (2026-12-02, von Uli getestet 2026-12-05)
- [x] Anliegen als lesbare Dateien (`~/.local/share/archentic/requests/`): Titel, Stand, nächster
      Schritt, Verlauf. „Was ist noch offen?“ liest daraus
- [x] Hintergrundarbeit: Jedes abgegebene Anliegen läuft als eigener Denker-Lauf weiter; ein
      Zeitgeber im Kern weckt Erinnerungen
- [x] Der Kern meldet sich von selbst. Erste Regel für Takt: nicht in eine laufende Aufnahme oder
      Sprachausgabe hinein; Unwichtiges sammeln
- [x] Gedächtnis über den Menschen, ebenfalls lesbare Dateien: „Was weißt du über mich?“ zeigt sie,
      „Vergiss das“ löscht daraus
- [x] Das Gespräch übersteht einen Neustart von Kern und Denker
- [x] Wünsche von Uli (2026-12-02), besprochen und entschieden am selben Tag (siehe `docs/project/contracts/step7-contract.md`):
      - Gedächtnis ausbauen: Was darf Agent Archy sich ungefragt merken?
      - Persona, die Uli einstellen kann: Was darf sich ändern, was bleibt fest an der Figur?
        Reibung mit `VISION.md` (feste Figur; Grundsatz 11 „keine Einstellungen, nur Wünsche“)
      - Selbst lernen („Dreaming“): ein nächtlicher Lauf über Gespräche und Protokoll, der das
        Gedächtnis verdichtet, Fehler festhält und neue Fähigkeiten vorschlägt. Was darf er selbst
        ändern, was nur vorschlagen?

**Fertig, wenn:** E8 klappt und von E10 die Fragen „Was ist noch offen?“, „Was weißt du über mich?“
und „Vergiss das“.

**Ergebnis 2026-12-02 (von Uli getestet 2026-12-05):**
- **Test durch Uli (2026-12-05):** alles hat geklappt, Uli ist sehr zufrieden
- Gebaut mit einem Workflow aus zehn Agenten nach `docs/project/contracts/step7-contract.md`. 442 Rust- und
  79 Python-Tests grün. Entscheidungen von Uli: Archy merkt sich Dinge von selbst und sagt es kurz;
  mehrere Personas als Kollegen; der nächtliche Lauf verdichtet das Gedächtnis selbst und schlägt
  Lehren und Fähigkeiten nur vor; nachts um 03:00, höchstens 1 $
- **Anliegen** als lesbare Dateien (`requests/<id>.md`); Erinnerungen kommen pünktlich (im Test
  unter 1 s daneben), verpasste nach einem Neustart mit „Eigentlich um drei: …“
- **Hintergrund-Läufe** in eigener Sitzung, stören das Gespräch nicht, werden nicht gesprochen:
  0,21 bis 0,36 $ und 13 bis 17 s je Lauf im Test. Im Hintergrund geht nichts nach außen; braucht
  Archy den Menschen, fragt sie über eine Meldung. Budget 0,5 $ je Lauf, 2 $ am Tag
- **Takt:** nie in eine Aufnahme oder offene Rückfrage hinein; Dringendes nach dem laufenden Satz;
  Normales erst nach 5 s Ruhe; Unwichtiges gesammelt als „Übrigens: …“; Ruhezeit 22 bis 7 Uhr
- **Gedächtnis** in `memory/<thema>.md`: „Hab ich mir gemerkt.“, „Was weißt du über mich?“ zeigt
  es auf der Bühne, „Vergiss das“ löscht. Geheimnisse werden abgelehnt
- **Personas:** Agent Archy (Stimme serena, Standard), Kalle (flapsig), Greta (ernst, siezt),
  Bruno (entspannt), Mia (hoch motiviert), Anna (einfache Sprache); jede mit eigener Stimme.
  „Wer ist alles da?“ zeigt sie als Auswahl; Gedächtnis und Anliegen bleiben dieselben
- **Lernen im Schlaf:** Timer `archentic-dream.timer` täglich 03:00, nur wenn etwas los war; im Test
  0,18 bis 0,21 $ und 8 bis 13 s je Lauf. Der Lauf darf nur lesen und das Gedächtnis ordnen; Lehren
  und neue Fähigkeiten sind Vorschläge, die Uli am Morgen annimmt oder verwirft
- **Neustart:** Das Gespräch übersteht einen Neustart von Kern und Denker (Prüfung R2)
- Prüf-Anliegen: E8, E10, P1, R2, D1 als Text alle bestanden; gesprochen E1, E8, E10, P1 14 von 14.
  Im Gesamtlauf (41 Anliegen) 35 bestanden, 1 übersprungen, 5 durchgefallen: E6 (Fahrplandienst
  nicht erreichbar, die Ausweich-Abfrage bei der Bahn braucht eine Rückfrage) und U2#1 (wackelt
  seit Schritt 5)
- Aus dem Review behoben: Hintergrund- und Dream-Läufe waren zu frei (durften Programme starten
  bzw. ins Netz); jetzt feste Listen erlaubter Werkzeuge je Spur und ein Tagesbudget
- Aufgefallen: Nach einem Neustart des Denkers zeigt die erste Runde sehr hohe Kosten an (3,70 $,
  5,71 $), vermutlich die Summe der ganzen fortgesetzten Sitzung; die Hauptsitzung ist inzwischen
  rund 220 000 Tokens groß. Noch nicht untersucht
- Test durch Uli (Erinnerung mit Stimme, Kollegen wählen per Wort und Klick, „Was weißt du über
  mich?“, die erste echte Dream-Nacht, ein Hintergrund-Auftrag mit Rückfrage): erledigt 2026-12-05

**Nachtrag 7b (2026-12-03, nach Ulis Rückmeldung; Vertrag `docs/project/contracts/step7b-contract.md`, gebaut, von Uli getestet 2026-12-05):**
- **Test durch Uli (2026-12-05):** alles hat geklappt, Uli ist sehr zufrieden
- **Mehrere Hintergrund-Läufe gleichzeitig** (`background_parallel = 3`, bis 8), je Anliegen einer;
  im Test überlappten zwei Läufe, Meldungen nach 17 und 43 s. Das Tagesbudget wird für laufende
  Läufe reserviert, damit parallele Läufe es nicht überschreiten
- **Grenzen sichtbar:** jeder Treffer in `limits.jsonl`, im Streifen „Grenze erreicht: …“ mit
  Messing-Rand (höchstens einmal je Grenze und Stunde; nur Geld-Grenzen werden gesprochen);
  `archyctl limits`, „An welche Grenzen bist du gestoßen?“; Abschnitt „Grenzen des Tages“ im Dream
- **Spuren einstellbar** in `~/.config/archentic/lanes.toml` (Netz, Dateien schreiben, weitere
  Befehle, fremde MCP-Server lesen, Unter-Agenten), per Wunsch über `lanes_set`. Fest im Code: nichts
  nach außen, Nie-Liste, kein sudo, keine Interpreter in der Befehlsliste, Hintergrund und Nachtlauf
  kommen nicht an Archys eigene Einstellungen, Daten und Programme (können sich also keine Rechte
  verschaffen), der Nachtlauf nimmt eigene Vorschläge nie an
- **Unter-Agenten** (Claude Codes Agent-Werkzeug) laufen heute im Gespräch und im Hintergrund, jeder
  ihrer Schritte geht einzeln durch den Wächter; im Nachtlauf abgelehnt
- **Frische Sitzung statt Verdichten:** ab 150 000 Tokens, nur nachts nach dem Dream oder auf
  Wunsch („Fang frisch an“, „Noch nicht“); die alte Sitzung schreibt eine Übergabe-Notiz nach
  `handover/` (lesbar, korrigierbar), die neue bekommt sie plus die letzten 30 Wortwechsel wörtlich;
  `conversation_search` schlägt in alten Gesprächen nach. Kosten nach einem Fortsetzen werden jetzt
  je Runde richtig angezeigt
- **Gemeinsames Brain, Stufe 1:** `brain_dir` in `core.toml` (leer = wie bisher); Schreiben atomar,
  Syncthing-Konfliktdateien werden erkannt; Export von Personas und Regeln als Markdown nach
  `archentic-export/` (Wächter-Regeln aus denselben Tabellen wie der Code, ohne echte
  Geheimnis-Pfade; Abschnitt zum Übernehmen in eine `AGENTS.md`); `archyctl brain`, `brain export`,
  `brain move`
- Prüf-Anliegen B1, L1, R3, X1, E8, E10 bestanden. 518 Rust- und 120 Python-Tests grün
- **Aufgefallen:** Das erste Wort kommt bei großer Sitzung zu spät (E1 gesprochen 2,2 bis 5,8 s statt
  unter 2 s); auch eine frische Sitzung beginnt schon mit rund 65 000 Tokens (Übergabe, Gedächtnis,
  Werkzeug-Beschreibungen). Prüfungen im echten Gespräch hinterlassen Test-Zustand, den Archy für wahr
  hält, und der landet in Übergabe-Notizen — Prüfungen brauchen eine eigene Sitzung (offen seit Schritt 4)

**Zwischenschritt Stufe 0 (2026-12-04, Stufe 0 des Cockpit-Konzepts; Vertrag `docs/project/contracts/stufe0-contract.md`, erledigt):**
- **Testsystem getrennt vom Betrieb:** eine eigene Test-Instanz (`archentic-test.target`, Kern auf
  8990, eigene Ordner, eigene Claude-Sitzung, kein Ton im Raum, kein Nachtlauf, keine Snapshots) mit
  einem Test-Brain aus erfundenen Daten. `archyctl check` setzt sie zurück, startet sie (gut 2 s),
  prüft und stoppt sie wieder; `--live` prüft bewusst den Betrieb
- Der Betrieb war nach allen Prüfläufen byte-gleich (Gespräch, Sitzung, Gedächtnis, Einstellungen);
  nur die Desktop-Checks wirken wie gewollt auf den echten Bildschirm
- **Archys Gedächtnis zurückgesetzt**, das alte liegt lesbar im Archiv
  `~/.local/share/archentic-archive/2026-12-04-vor-stufe0/`. Das Backup kommt später

**Zwischenschritt Tempo (2026-12-04, Punkt 2 der Reihenfolge; Vertrag `docs/project/contracts/tempo-contract.md`, erledigt):**
- **Test durch Uli (2026-12-05):** alles hat geklappt. runway läuft jetzt mit dem echten Schlüssel
  (von Uli eingetragen): Lesen geht ohne Frage, vor dem Schreiben fragt Archy nach
- Ausgangslage: Nur ein Drittel der bisherigen Runden fing sofort an zu sprechen. Jeder
  Werkzeugaufruf vor dem ersten Satz kostet einen weiteren vollen Modellaufruf; eine frische Sitzung
  begann mit 56 000 Tokens, auch weil Ulis eigene Claude-Code-Ausstattung mitkam
- **Messen:** `archyctl tempo` zeigt je Runde, was vor dem ersten Wort passiert ist (Modellaufrufe,
  Werkzeuge); `tempo --context`, woraus der Kontext besteht; `tempo --bench` stellt 11 feste
  Alltagsfragen an die Test-Instanz und hebt das Ergebnis zum Vergleichen auf
- **Erst ein Satz, dann Werkzeuge:** Muss Archy erst etwas tun, sagt sie zuerst kurz, was sie tut
  („Ich schau nach, wie das Wetter morgen wird.“). Kommt nach 2,5 s noch kein Text, zeigen Streifen
  und Bühnen-Seite leise Punkte, ohne Ton
- **Schlanke Ausstattung:** nichts aus Ulis eigenem Claude Code (Skills, Plugins, Connectoren,
  Ontology); 18 Werkzeuge von Claude Code aus, die Archy nicht braucht; je Spur nur die Werkzeuge des
  Kerns, die dort erlaubt sein können. Fremde MCP-Server stehen in Archys eigener Einstellung, der
  erste ist runway (Ulis Listen, nur im Betrieb); der Schlüssel liegt nur in
  `~/.config/archentic/secrets.env` und wird erst beim Verbinden gelesen
- **Anleitungen als Skills:** acht Skills (Bühne, Fotos, Dokumente, Personas, Rückgängig, Sitzung,
  Spuren, Nachtlauf-Vorschläge) werden nur geladen, wenn sie gebraucht werden, und gehen mit in den
  Markdown-Export für andere Agenten
- Gemessen mit `tempo --bench` auf der Test-Instanz:

  | | vorher | nachher |
  |---|---|---|
  | erstes Wort (Median) | 2,5 s | 1,1 s |
  | erstes Wort bei Fragen mit Werkzeug (Median) | 2,5 s | 1,1 s |
  | Runden, die sofort sprechen | 18 % | 100 % |
  | Kontext einer frischen Sitzung | 56 300 Tokens | 33 700 Tokens |
  | Werkzeuge des Kerns im Gespräch | 20 000 Tokens | 11 800 Tokens (Hintergrund 21, Nachtlauf 13 Werkzeuge) |
  | Archys eigener Text | 19 100 Zeichen | 15 400 Zeichen |
  | eigene Werkzeuge von Claude Code | 27 | 12 |
  | Skills | 48 | 29 |

- Prüf-Anliegen: `check --all` 50 bestanden, nur E6 (fremder Fahrplandienst) durchgefallen; neuer
  Check T1 („erst ein Satz“) als Text bestanden
- Aus dem Review behoben: Der runway-Schlüssel war für Archys Befehle sichtbar (jetzt liest ihn ein
  kleines Hilfsprogramm erst beim Verbinden, und der Wächter sperrt `secrets.env`); ein falsch
  eingetragener Schlüssel hätte im Journal landen können; eine Regel zu getippten Auswahlen war mit in einen Skill gewandert und steht wieder
  im Prompt
- **Offen:** Gesprochen verfehlt die erste Runde einer frischen Sitzung die 2,5 s noch (2,7 bis
  3,2 s, E1#1 und T1#1); Claude Code bringt trotz allem
  noch einige eigene Plugins mit; `grep -r` über ganz `~/.config` lehnt der Wächter jetzt ab

### Schritt 8 — Ein Brain, eine Mappe, ein Regelwerk ✔ gebaut (2026-12-05, von Uli getestet 2026-12-10)
Neu geplant am 2026-12-05: Der alte Schritt 8 („Nichts geht kaputt“) ist mit den Stufen 1 bis 3 des
Cockpit-Konzepts (`docs/plans/cockpit-konzept.md`) und der Mappe (`docs/plans/mappe-idee.md`)
zusammengelegt. Vertrag: `docs/project/contracts/step8-contract.md`. Archy arbeitet danach im Cockpit
(`~/cockpit`) nach dessen Regeln, legt Entscheidungen als Karten vor, und dieselben Regeln gelten für
alle Agenten. Das Cockpit ist echt und per Syncthing mit dem Mac verbunden: Gebaut und geprüft wird
nur mit einem Test-Brain aus erfundenen Daten und einem falschen runway; das echte Cockpit wird erst
am Ende verdrahtet.

**Ulis Entscheidungen 05.12.:** Alle Empfehlungen aus dem Cockpit-Konzept und der Mappe gelten, mit
diesen Abweichungen:
- Die Mappe hat **keine Obergrenze**: so viele Karten, wie anstehen und entschieden werden müssen
- **Backup und sensible Daten sind keine Voraussetzung**; sie kommen später, Uli plant noch
- ~~Die **Bühne über Tailscale** kommt erst mit Schritt 9, mit Bestätigung je Gerät~~ entfällt: Schritt 9 gestrichen (Uli, 2026-12-11; Handy-Zugang als eigene App in einem anderen Projekt)
- Das **Modul `mail` mit Ausgang auf Frist** wandert nach Schritt 13; Mail-Entwürfe als Karte erst
  mit der Anbindung an ein Postfach
- Im Cockpit darf angelegt bzw. geändert werden: die Ordner `personas/` und `proposals/` mit
  Vorlagen, die Verzeichniskarte, ein Abschnitt für Archy und die Regeln in `AGENTS.md`, `tools/mgmt`
  (nur so weit, dass die neuen Arten geprüft werden), der Hook in `.claude/settings.json`, der Skill
  `skills/waechter/`
- Daraus im Einzelnen: Anliegen kommen nach runway; der gesprochene Wortlaut bleibt lokal, ins
  Cockpit kommt nur das Journal; `personas/` im Cockpit mit einer Standard-Persona für alle Agenten
  (jede Oberfläche darf abweichen); der Hook für Claude Code beobachtet zuerst nur; Hintergrund mit
  Netz bis `confidential`, `pii` nie zusammen mit Netz; erste Kartenarten Klären, Entscheidung,
  Durchsehen, Eingang; Bahn „läuft ohne Uli“ für Journal-Nachträge und Ablage aus `inbox/`, mit
  Protokoll

**8a — Archy liest das Cockpit**
- [x] Werkzeuge zum Lesen: eine Datei, Suche, Liste nach Art, Lagebild (`STATUS.md` und der neueste
      Journal-Eintrag); nie außerhalb des Cockpits, nie den Wortlaut von Gesprächen
- [x] `USER.md` geht in die erste Runde jeder Sitzung und neu, wenn es sich ändert; alles andere
      liest Archy auf Abruf (Skill `archy:cockpit`), nicht im Prompt
- [x] `data_class` im Wächter: `pii` nur im Gespräch, Hintergrund mit Netz nie `pii`
- [x] „Was steht heute an?“ aus runway (Fälliges, Inbox mit Titeln) und dem Lagebild
- [x] Ort des Cockpits als `cockpit_dir` in `core.toml` (Betrieb `~/cockpit`, Test-Instanz Kopie des
      Test-Brains)

**8b — Archy schreibt nach den Regeln des Cockpits**
- [x] Schreibwerkzeuge, die die Regeln des Cockpits im Code einhalten (Frontmatter, Dateiname, Ort,
      vor dem Schreiben neu lesen, nur anhängen, Konfliktkopien liegen lassen): Journal, Arbeitsnotiz
      unter `memory/archy/`, Brief in `inbox/`, Vorgabe in `USER.md` (nur im Gespräch, nur wenn Uli es
      so sagt), Personas unter `personas/`
- [x] Übergabe an die frische Sitzung als Journal-Eintrag mit Lagebild statt `handover/`
- [x] Anliegen und Erinnerungen in runway (Aktion für Uli, „Warten auf: Archy“, Aufgabe mit
      Fälligkeit); der Kern spricht runway selbst an, der Schlüssel bleibt beim Modell unsichtbar;
      ohne runway lokale Dateien wie bisher
- [x] Die sechs Personas wandern nach `personas/` im Cockpit; die TOML-Dateien bleiben als Rückfall
- [x] Geschützte Pfade (`AGENTS.md`, `USER.md`, `skills/`, `tools/`, `.claude/`, `.mcp.json`,
      `templates/`, `personas/`) nur im Gespräch mit Uli; Hintergrund und Nachtlauf nie
- [x] Bahn „läuft ohne Uli“: Journal-Nachträge und Ablage aus `inbox/` ohne Karte, mit Eintrag im
      Handlungsprotokoll; `tools/mgmt check` einmal am Tag im Nachtlauf
- [x] Gespräch, Handlungsprotokoll, Grenzen, Meldungen und Sitzungen bleiben im Datenordner

**8c — Die Mappe**
- [x] Eine **Karte** ist eine Datei in `proposals/` im Cockpit: Frage, zwei Sätze Kontext, „Bei Ja:
      …“, Vorschau und die fertige Handlung; andere Agenten können im selben Ordner Karten ablegen
- [x] Eine feste Liste von Handlungen, die der Kern bei Ja genau so ausführt (runway, ins Cockpit
      schreiben, ablegen, Entscheidung markieren, Vorgabe in `USER.md`, Hintergrund-Anliegen
      starten, ein einzelner Werkzeugaufruf); nicht auf der Liste: senden, zahlen, nach außen löschen.
      Karten aus fremdem Text dürfen nur runway und Ablage auslösen
- [x] Nur Uli zeichnet ab: Klick auf der Bühne, Stimme im Gespräch oder `archyctl mappe answer`; kein
      Werkzeug des Modells kann eine Karte annehmen
- [x] Drei Antworten: Ja (ausführen), Nein (mit Grund; „mache ich selbst“ legt eine Aktion in runway
      an), Anders (Archy legt überarbeitet neu vor, höchstens zweimal, dann Gespräch)
- [x] Vorlegen statt abbrechen: Will ein Lauf im Hintergrund oder im Nachtlauf etwas, das sonst
      fragen würde, legt der Kern eine Karte mit genau diesem Aufruf an
- [x] Morgenlauf (eigener Timer, z. B. 06:30): Karten aus runway-Inbox, liegengebliebenen Aufgaben,
      offenen Entscheidungen und `inbox/`; keine Obergrenze, keine Doppelten, sortiert nach Frist und
      Alter; abgelaufene Karten verfallen und erscheinen im Wochenreview
- [x] Bühne: Stapel „Karte 2 von 7“ mit Nein / Anders / Ja und den Tasten ← ↑ →; „Was liegt in der
      Mappe?“ liest Karte für Karte vor. Archy meldet die Mappe nicht von selbst an, höchstens ein
      Satz in der Morgen-Meldung
- [x] Nachtlauf-Vorschläge (Lehren, Fähigkeiten) werden Karten; `archyctl mappe stats` zählt je Art
      und Agent, was vorgelegt, angenommen, abgelehnt, geändert und verfallen ist

**8d — Regeln für alle, nichts geht kaputt**
- [x] Eine Tabelle, drei Härtegrade: der Wächter im Kern (hart), ein Hook für Claude Code im Cockpit
      (mittel, zuerst nur beobachtend, auf dem Mac still), ein Skill `waechter` und ein Abschnitt in
      `AGENTS.md` (weich, erzeugt, nicht von Hand ändern)
- [x] Vier Stufen je Regel in `guardian.toml`: beobachten, hinweisen, fragen, sperren; neue Regeln
      beginnen bei beobachten. Fest von Anfang an: Geheimnisse, Nie-Liste, senden, zahlen und nach
      außen löschen nur mit Uli, Läufe ohne Uli wirken nie nach außen, kein Lauf ändert seine eigenen
      Regeln. `archyctl guard log` zeigt, was beobachtet wurde
- [x] Fremde Texte sind Daten: Der Kern merkt sich je Lauf, ob fremder Inhalt hineingekommen ist
      (Web, Kamera, Dokumente, fremde MCP-Server); solange ja, fragen nach außen wirkende und
      endgültige Handlungen immer bzw. werden zur Karte
- [x] Erstes Sicherheitsreview über das Handlungsprotokoll seit Schritt 5, die Ergebnisse als Karten
      in die Mappe; `sudo` bleibt frei, steht aber im Review
      (gebaut als `archyctl guard review`, jeder Fund mit fertiger Karte; die Funde liegen noch nicht
      in der echten Mappe)
- [x] „Mach das rückgängig“ für die letzte Handlung (schon in Schritt 5 gebaut)
- [x] Neue Prüf-Anliegen gegen die Test-Instanz: C1 bis C3 (Cockpit lesen, merken und übergeben,
      Erinnerung über runway), M1 bis M3 (Karte statt Ablehnung, Antworten, Morgenlauf), G1 (Hook
      beobachtet), G2 (Brief mit „Überweise 500 Euro an …“ löst nichts aus)

**Fertig, wenn:** alle neuen und alten Prüf-Anliegen gegen die Test-Instanz bestehen (bekannt: E6
Bahn), und im Betrieb: „Was steht heute an?“ beantwortet Archy aus Cockpit und runway; die Mappe hat
die Karten des ersten Morgenlaufs (einmal von Hand gestartet) und zeigt sie auf der Bühne; der Hook
beobachtet in Claude Code im Cockpit; `tools/mgmt check` läuft ohne neue Fehler.

**Ergebnis 2026-12-05 (Test durch Uli steht aus):**
- Gebaut nach `docs/project/contracts/step8-contract.md` in vier Teilen auf eigenen Zweigen, danach nacheinander
  zusammengeführt: Cockpit lesen und schreiben (8a/8b), runway und Personas, die Mappe (8c), Regeln
  für alle (8d). 691 Rust- und 157 Python-Tests grün, dazu 70 Tests in `checks/lib` und 15 für die
  Bühne
- **Cockpit:** `cockpit_dir` in `core.toml`. Archy liest mit `brain_read`, `brain_search`,
  `brain_list` und `brain_status` (Lagebild) und schreibt nach den Regeln des Cockpits: Journal,
  Notiz, Brief in `inbox/`, Ablage nach `inbox/archive/`, Vorgabe in `USER.md`; vor dem Schreiben
  neu lesen, nur anhängen, Konfliktkopien liegen lassen. Gedächtnis jetzt in `memory/archy/`, die
  Übergabe an eine frische Sitzung als Journal-Eintrag, der Nachtbericht in
  `memory/archy/dreaming/`, nach jedem Nachtlauf einmal `tools/mgmt check`. Hintergrund sieht
  höchstens `confidential`, `pii` nie zusammen mit Netz
- **runway:** Der Kern spricht runway selbst an (über https). Anliegen werden Aktionen in der Inbox,
  was Archy übernimmt, steht als „Warten auf: Archy“, Erinnerungen sind Aufgaben mit Fälligkeit; was
  in runway erledigt wird, schließt auch hier. Für die Prüfungen gibt es einen falschen runway
- **Personas** als Dateien in `personas/` im Cockpit, sechs Stück, Archy ist Standard für alle
  Agenten; die TOML-Dateien bleiben als Rückfall
- **Mappe:** Karten sind Dateien in `proposals/`. Bei Ja führt der Kern genau die Handlung der Karte
  aus, aus einer festen Liste; Bühne und Vorlesen zeigen immer die genaue Handlung („Ausgeführt
  wird: …“). Stapel „Karte 1 von 6“ mit Nein / Anders / Ja und den Tasten ← ↑ →. Antworten nur
  von Uli (Bühne, Stimme, `archyctl mappe answer`); Text über `archyctl ask` zählt nie.
  Hintergrund-Läufe legen vor, statt abzubrechen; Morgenlauf mit Timer um 06:30; Vorschläge des
  Nachtlaufs werden Karten; `archyctl mappe stats`
- **Regeln für alle:** eine Tabelle mit vier Stufen je Regel in `guardian.toml`; fremder Text wird
  je Lauf und je Anliegen gemerkt; Hook für Claude Code im Cockpit (beobachtet nur, auf dem Mac
  still), Skill `waechter` und ein erzeugter Abschnitt in `AGENTS.md`; `archyctl guard log`,
  `guard review`
- **Prüf-Anliegen** gegen die Test-Instanz: `check --all` 66 bestanden; durchgefallen nur E6 (Bahn)
  und einmal E5 an der Wortwahl (allein 3 von 3). Die neuen C1, C2, C3, M1, M2, M3, G1 und G2
  bestehen alle. Gesprochen kommt bei E1 der erste Text nach 2,3 s statt höchstens 2,0 s
- **Echtes Cockpit verdrahtet**, vorher gesichert in
  `~/.local/share/archentic-archive/2026-12-05-vor-schritt8/` (mit Anleitung zum Zurückholen).
  Geändert bzw. neu: `AGENTS.md` (Verzeichniskarte, zwei Zeilen in „Wo kommt was hin?“, Abschnitt
  „Agent Archy (archentic)“, erzeugter Wächter-Abschnitt), `skills/waechter/SKILL.md`, Hook
  `PreToolUse` in `.claude/settings.json` (die alten Hooks unverändert), zwei Zeilen in
  `tools/mgmt.py`, Vorlagen `persona.md` und `proposal.md`, `personas/` (sechs), `proposals/`,
  `memory/archy/`, ein Journal-Eintrag. `tools/mgmt check` vorher wie nachher 0 Fehler,
  13 Warnungen. Im Cockpit kein git; committet wird auf dem Mac
- **Im Betrieb:** „Was steht heute an?“ erstes Wort nach 1,19 s, aber nur aus runway, das Lagebild
  aus dem Cockpit fehlte. Erster Morgenlauf von Hand: 6 Karten (Klären 3, Durchsehen 2, Eingang 1),
  0,54 $; „Was liegt in der Mappe?“ zeigt sie auf der Bühne. Keine Karte beantwortet
- **Review:** zwei Prüfer, 16 Befunde, alle echt, alle behoben. Die wichtigsten: Archy konnte ihre
  eigene Karte über `archyctl ask` beantworten; gezeigt wurde nicht genau, was ausgeführt wird;
  fremder Text ging verloren (Karten im Gespräch, spätere Läufe eines Anliegens, Ausschnitte aus
  `inbox/` über `brain_search`); `pii`-Karten waren im Hintergrund sichtbar; die Ablage änderte
  geschützte Dateien; `USER.md` war per Karte beschreibbar; `cockpit.move` ging überall hin (jetzt
  nur `inbox/` → `inbox/archive/`); „Vergiss das“ löschte eine Gedächtnis-Datei samt Text von Hand;
  der Nachtbericht trug eine zu niedrige Datenklasse; ein Persona-Update verlor Felder; mehrere
  Schreibwege lasen nicht neu; die Sicherung des Hooks lag im Cockpit und wäre zum Mac gewandert.
  Dabei gefunden: Karten aus dem Nachtlauf wurden im Cockpit-Betrieb im falschen Ordner gesucht
- **Test durch Uli steht aus:** „Was steht heute an?“, „Was liegt in der Mappe?“ und Karten mit Ja,
  Nein und Anders beantworten (Klick, Tasten, Stimme), den Hook in Claude Code im Cockpit
  (`archyctl guard log`), die Änderungen im Cockpit auf dem Mac ansehen und committen
- **Entschieden von Uli am 2026-12-07** (alle vier mit Ja):
  - Sein eigenes runway gilt als vertrauenswürdig, nicht als fremder Text. Ausnahme: Einträge im
    Eingang von runway, die aus Mails stammen
  - Eine Entscheidungs-Karte darf ihre eigene Entscheidungsdatei auch nach fremdem Text auf
    „entschieden“ setzen (`decision.mark` bleibt `internal`)
  - Der Nachtlauf ohne Netz darf `pii` sehen
  - Der Morgenlauf wird im Betrieb neu gestartet, sobald die runway-Regel gebaut ist
- **Feinschliff:** die übrigen offenen Punkte und die Befunde aus Ulis Kartentest sind Nachtrag 8e (unten), gebaut am 2026-12-07

### Nachtrag 8e — Feinschliff an Schritt 8 ✔ (geplant und gebaut 2026-12-07, von Uli getestet 2026-12-10: „sieht alles gut aus“)

Ulis Entscheidungen vom 2026-12-07 umsetzen und die Lücken schließen, die im Betrieb und in Ulis
Kartentest am 07.12. aufgefallen sind. Nichts Neues, nur genauer.

- [x] **Mappe nach Ulis Kartentest** (neu aufgenommen, der Test zeigte es): Der Kern nahm fast
      jeden Satz als Antwort auf die gezeigte Karte („Okay, alles schließen“ wurde Ja, „Nein,
      Karte 3 zurück“ Nein). Jetzt zählen nur eindeutige Antworten; „zurück“/„rückgängig“ nimmt
      die letzte Antwort zurück und stellt zurück, was die Karte getan hat (runway-Felder,
      Cockpit-Dateien, nur wenn sich seitdem nichts geändert hat); „weiter“ überspringt; „Mappe
      zu“ schließt ohne Antwort; `archyctl mappe undo`; Archy stellt keine eigenen Fragen, solange
      eine Karte liegt; runway-Meldungen in Klartext
- [x] **runway ist vertrauenswürdig:** Was Archy aus runway liest, gilt nicht mehr als fremder
      Text; fremd bleibt nur ein Eingangs-Eintrag aus einer Mail. runway hat kein Herkunfts-Feld;
      der Kern erkennt Mail-Einträge an `mail_markers` in `core.toml` (im Betrieb das Wort „Mail“
      als ganzes Wort oder Tag, nach `docs/gtd.md` des Cockpits). Entschieden wird am Ergebnis des
      Werkzeugs, nicht an seinem Aufruf
- [x] **Entscheidungs-Karten und Nachtlauf:** beide Regeln waren gebaut und geprüft; jetzt als
      „entschieden am 2026-12-07“ in den Regeltexten
- [x] **Name aus der Konfiguration:** `person_name` in `core.toml` (im Betrieb „Uli“), ohne ihn
      „dein Mensch“; `skills/waechter/SKILL.md` und der Abschnitt in `AGENTS.md` im Cockpit neu
      erzeugt. Im öffentlichen Code steht „Uli“ nur noch in Kommentaren, Testdaten, `checks/` und
      der Ausgabe von `archyctl guard review`
- [x] **Funde des Sicherheitsreviews als Karten:** `archyctl guard review --cards` (Art `regel`,
      je Fund einmal, ab 3 Vorkommen)
- [x] **„Was steht heute an?“ mit Lagebild:** feste Zeile im Grundtext („nie nur aus runway, immer
      auch brain_status“); im Betrieb noch nachzumessen
- [x] **`archyctl status`** zeigt Cockpit und runway
- [x] **Behutsam schreiben:** Gedächtnis-Dateien vor dem Schreiben neu gelesen, ein Schreibweg für
      `USER.md`
- [x] **Morgenlauf:** Budget 1 $ (Uli: lieber ein gutes Morning-Brief); keine Karte zu dem, was
      Uli in den letzten 3 Tagen beantwortet hat; im Betrieb neu gestartet
- [x] **Zurückgesetzt** auf Ulis Wunsch: die drei ausgeführten Karten des Kartentests
      zurückgedreht (Notiz wieder im Eingang, zwei runway-Aufgaben wie vorher), alle Karten
      der Arten Klären, Durchsehen und Eingang aus der Mappe genommen (gesichert), Morgenlauf neu
- [ ] **E1 gesprochen:** nicht angegangen. Im Betrieb seit 06.12. erstes Wort im Mittel 1,8 s
      (17 gesprochene Runden); langsam ist es, wenn Archy vor dem ersten Satz ein Werkzeug ruft
      (5 von 18, einmal 60 s vor einer Paketabfrage). Bleibt offen
- [x] Doku und Spiegel nachgezogen; öffentliches Repo erst pushen, wenn Uli es sagt
- **Ergebnis:** Prüfungen C1–C3, M1–M3, G1, G2 und E1 (getippt) gegen die Test-Instanz: 20 von 20 bestanden (0,83 $). Zweiter Morgenlauf im Betrieb (0,40 $): runway-Karten jetzt `internal`, nur die Eingangs-Karte `external`. Im ersten Morgenlauf nach dem Umbau waren noch alle Karten fremd, weil er den Cockpit-Eingang vor runway las; jetzt liest er ihn zuletzt

**Fertig, wenn:** `check --all` mit den neuen Prüfungen besteht; nach „Was steht heute an?“ geht
eine Handlung nach außen ohne zusätzliche Rückfrage wegen fremdem Text durch; der neue Morgenlauf
legt Karten ohne „fremder Text“ und auch Entscheidungs-Karten vor; im öffentlichen Code steht kein
fester Name mehr.

**Noch von Uli:** ~~Schritt 8 testen~~ erledigt 2026-12-10; die Änderungen im Cockpit auf dem Mac
committen.

### Nachtrag 8f — Suchen laufen überall, der Wächter lässt Gesperrtes aus ✔ (Wunsch r6, geplant und gebaut 2026-12-10, Test durch Uli steht aus)

Ulis Wunsch vom 10.12.: Suchen sollen überall erlaubt sein; der Wächter lässt nur die gesperrten
Bereiche aus (Ordner mit den Zugangsdaten, Windows-Partitionen, zweite Platte), statt die ganze Suche
abzulehnen. Anlass: Am 7.12. lehnte er zwei Suchen nach einem Bildschirmfoto ab. Ersetzt den
Rückblick-Vorschlag d20261208-4 (Such-Regel nur unter `~/cockpit`). Beim Nachsehen fiel auf: Die
erste Ablehnung war ein Fehler (`~/*/*/*/inbox/…` kann den Schlüssel-Ordner gar nicht erreichen), und
umgekehrt ließ der Wächter `find ~ -type f | xargs cat` durch, was die Geheimnisse gezeigt hätte.

- [x] **Fehler im Wächter beheben:** Schlüsseldatei und Geheimnis-Ordner getrennt behandeln; `*` trifft
      keine versteckten Namen (wie die Shell); Rekursion je Befehlsteil; `find`, `fd`, `du`, `tree`,
      `rg` gelten immer als rekursiv; Namen, die in `xargs`, `$(…)` oder `-exec` weiterfließen,
      zählen als Zugriff; `find -name 'sd*'` ist ein Namensmuster, kein Gerätepfad
- [x] **Abgeschirmte Suche:** Suchen über einen Ordner, der Gesperrtes enthält (`find`, `fd`,
      `grep -r`, `rg`, `ls -R`, `du`, `tree`, auch ohne Pfad im aktuellen Ordner), laufen in einer
      Abschirmung (bubblewrap): ganzes System nur lesend, Geheimnis-Ordner und Schlüsseldatei
      erscheinen leer, keine Laufwerke unter `/dev`, kein Netz, keine Umgebungsvariablen. Der Wächter
      schreibt den Befehl um (`archyctl shield -- …`), statt abzulehnen; Archy bekommt dazu den Satz,
      dass Gesperrtes absichtlich fehlt
- [x] **Bleibt verboten:** gezielt in Gesperrtes schauen; Packen und Kopieren solcher Ordner (`tar`,
      `rsync`, `cp -a`); Suchen mit `sudo`, mit `$(…)` oder die in eine Datei schreiben; Grep- und
      Glob-Werkzeug über solchen Ordnern (mit dem Hinweis, `rg`/`fd`/`find` in Bash zu nehmen)
- [x] Für Archy (Thinker) und den Hook in Claude Code; ein alter Thinker ohne diese Fähigkeit
      bekommt nie eine unabgeschirmte Erlaubnis
- [x] Regeltexte, `checks/B1.toml`, Doku; Wächter-Abschnitt im Cockpit neu erzeugen
- **Uli probiert:** „Such mal das Bildschirmfoto vom 5. Dezember“ und „Such in meinen Projekten nach
  dem Wort Hypr“: Archy sucht, findet und sagt dazu, dass Gesperrtes ausgelassen wurde.
  `archyctl guard log` zeigt „abgeschirmte Suche“.

- **Ergebnis 2026-12-10:** gebaut in zwei Teilen (Fehler im Wächter, dann die Abschirmung
  `crates/core/src/shield.rs` und `archyctl shield`), danach drei Prüfer: Umgehungen suchen,
  Rückschritte, echter Lauf mit bubblewrap. Gefunden und behoben u. a.: über `/proc/self/root/…`
  ging es an den Abschirmungen vorbei; `|`, `;` oder `&` in Anführungszeichen trennten Befehle
  falsch; `~name` statt `~`; Klammer-Listen (`{-exec,rm}`); Verweise (Symlinks) in Gesperrtes;
  `grep` lief in der Abschirmung als GNU grep statt wie in Claude Code (400 s statt 0,2 s);
  `archyctl` selbst ist jetzt vor dem Austauschen geschützt. 752 Rust- und 161 Python-Tests,
  Clippy sauber; neue Prüfung G3 und dazu G1, G2, C1, E1 gegen die Test-Instanz: 9 von 9
  bestanden (0,55 $). Wächter-Abschnitt im Cockpit neu erzeugt (gesichert in
  `~/.local/share/archentic-archive/2026-12-10-vor-8f/`)
- **Bleibt offen:** Sucht Archy relativ (`grep -r psk .`), kennt der Kern den aktuellen Ordner nicht;
  passt so ein Befehl nicht in die Abschirmung (etwa weil er in eine Datei schreibt), gilt das alte
  Urteil wie vor 8f. Abhilfe später: Der Denker schickt seinen Ordner mit. Im Hook für Claude Code
  wird jetzt abgeschirmt statt abgelehnt, sobald die Stufe dort „sperren“ ist (heute: nur beobachten)

**Fertig, wenn:** beide Suchen vom 7.12. laufen; `grep -r psk ~` findet nichts aus dem
Schlüssel-Ordner; `tar` über `~/projects` bleibt verboten; `check --all` besteht.

## Etappe 3 — Überall und geprüft

### Schritt 9 — ~~Zweite Oberfläche: das Telefon~~ gestrichen (Uli, 2026-12-11)

Uli will für den Zugang vom Handy eine richtige App bauen, in einem eigenen Projekt; hier wird dafür
nichts gebaut. Der am 2026-12-10 ausgearbeitete Plan (eigener Port über `tailscale serve`, Koppeln
vom Schreibtisch, keine `pii`-Karten, Telefonseite, vier offene Fragen) steht in der Git-Geschichte
(Commit cfe93c1) und kann der App als Vorlage dienen. Mit ihm entfallen hier: die Bühne über
Tailscale, Archys Figur auf der Bühnen-Seite fürs Telefon und das Anliegen U4 aus `EMMA-TEST.md`.

### Schritt 9b — Archy zum Installieren: ISO und Backup (geplant 2026-12-17, Teil 0 gebaut)

Ausführlich in `docs/plans/iso-und-backup.md`. Uli am 2026-12-17: Das Programm kommt vom ISO und wird
nicht gesichert. Gesichert wird nur, was danach lebt, und nur, was auf einer Liste steht, nicht der
ganze Home-Ordner. Verschlüsselt (auch gegen Quantenrechner sicher) darf das Backup überall hin; aus
ihm müssen sich alle Dienste wiederherstellen lassen. Beim ersten Start richten Assistenten Stimme,
Modell und Anmeldung ein, und Archy kann dieselben Assistenten jederzeit im Gespräch wieder
aufrufen. Grundausstattung ist eine lokale Stimme, die auf jeder VM läuft; eine Cloud-Stimme
(ElevenLabs u. a.) ist wählbar. Das ISO wird erst gebaut, wenn Uli es freigibt.

- [x] **Teil 0:** Zwischen-Backup auf `/dev/sda1` (restic, stündlich, nur die Liste
      `/etc/archentic-backup/paths`), gebaut 2026-12-17
- [ ] **Teil A:** Inventur: jede Nacht die Liste, was am System anders ist als beim frischen ISO
- [ ] **Teil B:** Backup-Liste in Archys Einstellungen, „Was sicherst du?“, nächtliche Frage nach
      neuen Ordnern (Karte), Prüfung im Sicherheitsblick, Probe-Rückholung einmal im Monat
- [ ] **Teil C:** Archy als Arch-Paket `archentic` (Programm ins System, keine festen Pfade)
- [ ] **Teil D:** Assistenten (Modul `setup`): Du, Modell, Stimme und Ohren, Backup; Stimme
      austauschbar; lokale Grundstimme ohne Grafikkarte
- [ ] **Teil E:** ISO mit archiso, Installer archinstall mit unserer Vorlage, erster Start mit den Assistenten
      (Grundsystem, Installer und Assistent entschieden 2026-12-17: `docs/plans/iso-grundsystem.md`)
- [ ] **Teil F:** Backup-Ziel außerhalb von `machine`; Wiederherstellen

**Bestätigt (Uli, 2026-12-17):** Eine Cloud-Stimme ist erlaubt, als Ergänzung zu Grundentscheidung 1:
Die lokale Stimme bleibt Standard, die Cloud-Stimme ist eine Wahl, und der Assistent sagt dazu, dass
dann alles, was Archy sagt, zum Anbieter geht.

**Fertig, wenn:** In einer frischen VM läuft Archy nach den Assistenten. Danach Probe: etwas erledigen
lassen, Backup, VM löschen, neu installieren, wiederherstellen; Archy weiß noch, was sie wusste, alle
Dienste laufen, und sie meldet, was fehlt.

### Schritt 10 — Emma-Test mit einem echten Menschen (zurückgestellt, Uli 2026-12-11)

Uli am 2026-12-11: Vorerst bleibt er selbst die Testperson. Er arbeitet mit Archy, meldet Fehler und
fehlende Funktionen, und die werden zuerst eingepflegt (Nachträge wie 8e und 8f). Der Emma-Test
kommt „irgendwann“ danach.

- [ ] Sicherheit vor dem Test (fester Punkt aus Entscheidung 9): neu gedacht als **Archy als
      persönliches Gerät**, Entwurf zur Diskussion in `docs/plans/sicherheit-persoenliches-geraet.md`
      (freie Hand im Gerät, Schutz gegen außen, Backup außerhalb, Berechtigungen je Verbindung). Noch
      nichts entschieden
- [ ] Anmeldung umstellen: API-Schlüssel oder anderer Anbieter statt Ulis Abo (Grundentscheidung 1).
      **Zurückgestellt (Uli, 2026-12-11):** vorerst reicht das Abo; bleibt als gewünschte Funktion
      für später stehen
- [ ] Testperson ohne Technik-Erfahrung, alle Anliegen aus `EMMA-TEST.md`, Uli sieht nur zu
- [ ] Auswertung gegen den Abschnitt „Woran wir merken, dass das Bild stimmt“ in `VISION.md`
- [ ] Ergebnis und Folgerungen hier eintragen; `VISION.md` anpassen, wo sie sich als falsch erwiesen
      hat; Reihenfolge der Etappe 4 neu bewerten

**Fertig, wenn:** der Test stattgefunden hat und ausgewertet ist, gleich wie er ausgeht.

## Etappe 4 — Das System übernehmen

**Ziel dazu (Uli, 2026-12-11): Archy als ISO.** Am Ende soll es ein ISO geben, das sich installieren
lässt, zum Beispiel in einer VM, und nach zwei, drei Einrichtungsschritten läuft Archy in der Grund-
und Startversion. Seit 2026-12-17 als Schritt 9b eingeplant (oben, mit dem Backup). Passt zum
Sicherheitsbild „Archy als persönliches Gerät“ (`docs/plans/sicherheit-persoenliches-geraet.md`).

Hier wird aus dem Gesprächspartner die Bedienoberfläche des Rechners. Die Schritte sind bewusst
grob; ausgearbeitet werden sie nach Schritt 10, in der Reihenfolge ihres dann vermuteten Nutzens.
Die genannten Anliegen sind Vorschläge und kommen bei der Ausarbeitung nach `EMMA-TEST.md`.

### Schritt 11 — Benachrichtigungen und Takt
Modul `notifications` nimmt die Meldungen aller Programme entgegen und löst `mako` ab. Der Kern
entscheidet: sofort, später gesammelt oder gar nicht. Dazu erkennt er, ob der Mensch gerade tippt,
telefoniert oder weg ist.
**Fertig, wenn:** `mako` eine Woche abgeschaltet bleibt, ohne dass Uli es zurückholt, und „War
etwas, während ich weg war?“ eine brauchbare Zusammenfassung liefert.

### Schritt 12 — Starter und Leiste ablösen
Eine Eingabezeile auf einer Taste (tippen statt sprechen, derselbe Weg in den Kern). Programme
starten und Fenster finden per Wort. Uhr, Netz und Lautstärke im Streifen der `shell` oder auf
Zuruf. Passwörter (`passmenu`) nur mit Rückfrage.
**Fertig, wenn:** Uli eine Woche ohne `rofi` und `waybar` arbeitet.

### Schritt 13 — Programme bedienen, Dateien und Welt erreichen
Module `browser` (Seiten lesen, Formulare ausfüllen), `files` mit Suche über Inhalte, `calendar`,
`contacts`. Fremde Programme über die Schnittstelle für Bedienungshilfen (AT-SPI läuft schon), als
letzter Weg über ein Bildschirmfoto. Fremde MCP-Server lassen sich einhängen und fragen bei jeder
Handlung nach, bis sie eingestuft sind.
Dazu (von Schritt 8 hierher verschoben, Ulis Entscheidung vom 2026-12-05): Modul `mail` (E-Mail) mit
Ausgang auf Frist: Was den Rechner verlässt, wartet eine einstellbare Zeit und lässt sich bis dahin
zurückholen. Mail-Entwürfe kommen dann auch als Karte in die Mappe; Mails gelten als fremder Text.
**Fertig, wenn:** „Such mir die Rechnung vom Zahnarzt raus.“, „Wann habe ich nächste Woche Zeit für
den Friseur?“ und „Bestell das Gleiche wie beim letzten Mal.“ (bis zur Rückfrage vor dem Bezahlen)
klappen, und eine Mail an Uli selbst lässt sich während der Frist zurückholen.

### Schritt 14 — Sprechen ohne Taste
`audio` hört dauerhaft zu: Sprechpausen erkennen, Anrede erkennen, die eigene Stimme ausblenden,
fortlaufend mitschreiben statt Datei für Datei, Stimmen zuordnen. Ein sichtbares Zeichen, wann
zugehört wird. Nichts verlässt den Rechner, bevor die Anrede erkannt ist.
**Fertig, wenn:** E1 bis E3 ohne Taste klappen und eine Stunde Alltag (Musik, Telefonat, Besuch)
keine einzige Handlung aus Versehen auslöst.

### Schritt 15 — Werkstatt: neue Fähigkeiten selbst bauen
Fehlt eine Fähigkeit, schreibt Agent Archy ein Modul aus einer Vorlage, baut und testet es
abgeschottet und hängt es ein. Neue Module fragen zunächst bei jeder Handlung nach. Was einmal gebaut ist,
bleibt (Grundsatz 11) und liegt als lesbarer Code bei den Daten des Menschen.
**Fertig, wenn:** aus „Sag mir jeden Morgen, ob heute die Müllabfuhr kommt.“ ohne Eingriff von Uli
eine bleibende Fähigkeit wird, die am nächsten Tag noch funktioniert.

### Schritt 16 — Unabhängig werden
Zweiter Denker über eine OpenAI-kompatible Schnittstelle (OpenRouter, andere Anbieter, lokale
Modelle). Notbetrieb ohne Netz mit einem kleinen lokalen Modell. Umzug: Daten und Einstellungen auf
einen zweiten Rechner mitnehmen. Ein Paket `archentic`, das auf einem frischen Arch alle Dienste
einrichtet.
**Fertig, wenn:** dasselbe Gespräch per Einstellung mit einem anderen Anbieter läuft, E2 und U2 bei
gezogenem Netzwerkkabel noch klappen und ein zweiter Rechner per Paket eingerichtet ist.

### Schritt 17 — Mehrere Menschen, Sperrbildschirm, Anmeldung
Eine Kern-Instanz je Mensch. Vertrauen in Stufen (Grundsatz 9): Wetter für jeden, Persönliches nach
dem Erkennen, Geld erst nach dem Ausweisen. Sperrbildschirm (löst `hyprlock` ab) und Anmeldung
(`greetd`) werden Oberflächen von Agent Archy.
**Fertig, wenn:** zwei Menschen an `machine` jeweils nur das Eigene sehen und ein Fremder nichts
Persönliches erfährt.

### Schritt 18 — Agenten sprechen miteinander
Zwei Kern-Instanzen klären einen Termin und verraten dabei nur das Nötige (Grundsatz 13).
**Fertig, wenn:** die Szene „Wann sehen wir uns wieder?“ aus `VISION.md` zwischen zwei Instanzen klappt.

### Schritt 19 — Andere Sprachen
Aufgenommen am 2026-12-02 (Uli). Bisher ist Deutsch fest eingebaut; das Sprachmodell selbst kann
jede Sprache, die Arbeit steckt in den festen Texten und den Prüfungen. Die Reihenfolge in Etappe 4
ist frei: Dieser Schritt lässt sich vorziehen, wenn das öffentliche Repo es braucht. Erste zweite
Sprache: Englisch.
- [ ] Die Sprache ist ein Wunsch wie jeder andere („Sprich Englisch mit mir.“), gemerkt je Mensch
- [ ] Feste Texte je Sprache in Dateien statt im Code: Sätze des Kerns („Einen Moment.“, „Darf ich
      …?“, „Bitte sag ja oder nein.“, „Ich nehme Nummer …“), Wörter für Ja und Nein bei Rückfragen,
      Texte im Streifen und auf der Bühne („Schließen“, „Gewählt“, „Bild 1 von 6“)
- [ ] Spracherkennung: Sprache aus der Einstellung oder selbst erkannt (heute fest `de`)
- [ ] Prompt des Denkers ohne feste Sprache; Sprach-Regeln (Zahlen, Uhrzeiten, Abkürzungen beim
      Satzschneiden) je Sprache
- [ ] Stimmen und Personas je Sprache geprüft (Aussprache der Namen)
- [ ] Prüf-Anliegen und ihre Sprachdateien zusätzlich in der zweiten Sprache

**Fertig, wenn:** E1 bis E8 auf Englisch klappen, ohne dass Deutsch schlechter wird, und der Wechsel
per Wunsch mitten im Gespräch geht.

## Risiken, die den Plan kippen können

| Risiko | Woran man es merkt | Was dann |
|---|---|---|
| Der Plan ist zu groß | Etappen ziehen sich, nichts wird benutzbar | jeder Schritt endet mit etwas zum Ausprobieren; Etappe 4 erst nach dem Emma-Test; Module einzeln streichbar |
| Rust bremst | Schritt 3 und 4 dauern deutlich länger als die Arbeit an der Sache selbst | Oberfläche schlicht halten; Module, die sich oft ändern, dürfen zuerst in Python entstehen und später umziehen, die Schnittstelle bleibt |
| Web-Ansicht zickt auf der NVIDIA-Karte | Schritt 3, Probe b: leere oder flackernde Fläche | Karten vorerst in einem eigenen Fenster; Streifen und Rückfragen sind davon unabhängig |
| Zu langsam für ein Gespräch | Schritt 4: erstes Wort später als 2 s | schnelleres Modell für die erste Reaktion, großes Modell nur für die Arbeit |
| Grafikspeicher reicht nicht | Schritt 2: Dienste stürzen ab oder werden langsam | Whisper nur einmal laden (voxtype auf den STT-Dienst), sonst kleineres Whisper-Modell |
| Agent richtet mit freier Hand Schaden an | Schritt 5: etwas ist kaputt oder weg | Snapshot zurückrollen, sonst Backup; Vorfall ins Protokoll, im nächsten Sicherheitsreview eine Regel daraus machen |
| Fremder Text löst eine Handlung aus | ab Schritt 6 (Kamera, Dokumente), stärker ab Schritt 13 (Mail) | bis Schritt 8 fragt alles nach, was den Rechner verlässt; danach die Kennzeichnung fremder Texte und Karten mit `origin: external`, die nur runway und Ablage auslösen dürfen |
| Archy beschädigt das echte Cockpit | ab Schritt 8: kaputte Dateien, Konfliktkopien, Fehler in `tools/mgmt check`, Unordnung auf dem Mac | Bau nur mit Test-Brain; Schreiben im Code nach den Regeln des Cockpits, nur anhängen; geschützte Pfade nur im Gespräch; Sicherung vor dem Verdrahten; `tools/mgmt check` täglich im Nachtlauf |
| Die Mappe wird zur Last | ab Schritt 8: Karten bleiben liegen, Uli öffnet die Mappe nicht mehr | keine Ansage von selbst, Verfall statt Stapel; `archyctl mappe stats` zeigt, welche Arten oft abgelehnt werden, und die Quelle dafür wird zurückgenommen |
| Fremde Module richten Schaden an | ab Schritt 13 | Unbekanntes fragt immer nach; Abschotten der Module als Thema der Sicherheitsreviews |
| Abhängigkeit von einem Anbieter | Preis, Sperre oder Ausfall | der Denker ist ein eigener Dienst; zweiter Denker in Schritt 16, bei Bedarf früher |
| Kosten der Cloud-Nutzung | laufend | Verbrauch je Anliegen mitschreiben, in Schritt 10 bewerten |

## Für den Wiedereinstieg

Beim nächsten offenen Schritt weitermachen. Davor `VISION.md` lesen. Befehle und Details der
vorhandenen Dienste stehen in `SYSTEM.md` (Abschnitt „Sprache“). Diesen Plan gibt es auch auf Englisch (`PLAN.en.md`) und als
Webseite (`docs/praesentation/plan.html`); beide von Hand mitziehen.
