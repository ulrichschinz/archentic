# Schritt 6 — Vertrag zwischen den Teilen (Arbeitsgrundlage)

_Angelegt 2026-12-02 vor dem Bau von Schritt 6. Baut auf `step3-contract.md`, `step4-contract.md` und
`step5-contract.md` auf, alles dort gilt weiter. Text deutsch, alle Namen im Code englisch._

## Ziel

Die Sache liegt in der Mitte (Grundsatz 4): Wo es etwas zu sehen, zu prüfen oder auszuwählen gibt,
sagt Agent Archy einen Satz und zeigt den Rest groß in der Bildschirmmitte (Grundsatz 3). Gewählt
wird mit Wort („den zweiten“) oder Klick. Dazu kommen drei Fähigkeiten: sehen (Webcam), Dokumente
(der Brief ändert sich vor den Augen, PDF, Drucker) und Dateien finden (Fotos nach Zeit und Namen).
Fertig, wenn E4 bis E7 klappen.

## Entscheidungen von Uli (2026-12-02)

- curl-Downloads gelten als „liest nur“ (kein Snapshot). Die Lockerung aus Schritt 5 ist bestätigt.
- Fremde MCP-Server und `~/.claude/CLAUDE.md` darf der Denker benutzen (so ist es schon). Aufrufe
  fremder MCP-Server bleiben vorerst „verlässt den Rechner“ (Rückfrage).
- Snapshots in **zwei Töpfen**: pacman behält seine `NUMBER_LIMIT`-Snapshots unangetastet; Agent
  Archys Snapshots zählen dort nicht mit, der Kern räumt sie selbst auf (siehe unten).
- Drucker: Auf `machine` gibt es kein CUPS und keinen eingerichteten Drucker. Das soll Agent Archy
  **selbst lösen**, wenn Uli „Druck das aus“ sagt: feststellen, was fehlt, installieren, im Netz
  einen Drucker suchen, einrichten, drucken, und dabei in kurzen Sätzen sagen, was sie tut. Uli will
  das selbst erleben: **Beim Bauen und Prüfen wird nichts davon installiert oder eingerichtet.**
- Gebaut wird mit einem Workflow wie in Schritt 4 und 5.

## Die Bühne: Karten in der Mitte

### Begriffe

- **Bühne** (`stage`): das, was gerade in der Mitte liegt, eine geordnete Liste von Karten. Der Kern
  hält sie, die Oberflächen zeigen sie. Leer = nichts zu sehen.
- **Karte** (`card`): eine Sache. Arten (`kind`):

| Art | Inhalt | Beispiel |
|---|---|---|
| `text` | `title?`, `text` (Markdown, kurz, große Schrift) | Erklärung zum Brief in drei Sätzen |
| `image` | `title?`, `items[0].path`, `items[0].label?` | das Foto vom Brief aus der Kamera |
| `gallery` | `title?`, `items[]` (`path`, `label?`), `page` | Fotos von Weihnachten, blättern |
| `document` | `title?`, `items[0].path` (HTML-Datei des Dokuments) | der Antwortbrief, ändert sich sichtbar |
| `choice` | `title?`, `items[]` (2 bis 6: `label`, `detail?`, `path?` für ein Bild), `chosen?` | drei Züge nach München |

### Protokoll (neu, in `crates/protocol/src/lib.rs`, Schema und TypeScript neu erzeugen)

```
Card { card_id: String, kind: CardKind, title: Option<String>, text: Option<String>,
       items: Vec<CardItem>, page: u32 (default 0), chosen: Option<u32>, version: u32 (default 0),
       turn_id: Option<String> }
CardKind = text | image | gallery | document | choice
CardItem { label: Option<String>, detail: Option<String>, path: Option<String>,
           url: Option<String> }   // url: vom Kern gesetzt, unter der die Datei abrufbar ist
```

- Kern → Oberflächen: `stage { cards: Vec<Card>, seq: u64 }` — immer der **ganze** Stand nach jeder
  Änderung (einfach, wiederholbar; wer sich neu verbindet, bekommt ihn nach `welcome` sofort).
  Leere Liste = Bühne leer, Oberfläche verschwindet.
- Oberfläche → Kern: `stage_choose { card_id, index }` (Klick auf eine Möglichkeit, 0-basiert),
  `stage_nav { card_id, page }` (geblättert), `stage_dismiss {}` (Knopf „Schließen“).
- `ThinkContext` bekommt `stage: Option<String>`: eine kurze deutsche Zusammenfassung dessen, was
  gerade zu sehen ist, z. B. `Auf dem Bildschirm: Auswahl „Züge nach München“: 1. ICE 512, 6:13 …
  2. … (gewählt: 2)`. So versteht der Denker „den zweiten“ und „das da“ auch nach einem Neustart.

### Kern

- Hält die Bühne im Speicher (keine Datei nötig; nach Neustart leer).
- Eigene MCP-Werkzeuge (Risiko `read`, also kein Snapshot — sie ändern nichts am System):
  - `stage_show(cards, mode = "replace" | "add")` → gibt die `card_id`s zurück. Pfade müssen
    absolut sein und existieren; Pfade der Nie-Liste (Geheimnis-Ordner, siehe `guardian.toml`)
    werden abgelehnt. Höchstens 6 Möglichkeiten bei `choice`, höchstens 60 Bilder bei `gallery`.
  - `stage_update(card_id, title?, text?, items?, page?, chosen?)`
  - `stage_clear()`
  - `stage_state()` → Karten und Zusammenfassung wie in `ThinkContext.stage`.
- Dateien: Jeder Pfad in einer gezeigten Karte bekommt ein zufälliges Kürzel; ausgeliefert wird nur,
  was gerade auf der Bühne liegt: `GET /stage/file/<token>` (Content-Type nach Endung), mit `?w=<px>`
  ein verkleinertes Bild (JPEG, Zwischenspeicher `~/.cache/archentic/core/thumbs/`), damit eine
  Galerie mit großen Fotos schnell erscheint. `CardItem.url` setzt der Kern.
- Dokumente sichtbar ändern: Der Kern beobachtet die Dateien von `document`-Karten (mtime, alle
  500 ms). Ändert sich eine, zählt er `version` hoch und schickt `stage`. Die Webseite lädt neu und
  hebt geänderte Absätze kurz hervor (etwa 2 s).
- `stage_choose`: Der Kern setzt `chosen`, schickt `stage` und startet eine Runde mit dem Text
  `Ich nehme Nummer <n>: <label>`. Ist die Karte in einer gesprochenen Runde entstanden, wird die
  Antwort gesprochen wie bei `source voice` (Emma tippt, Archy antwortet mit Stimme); sonst Text.
  Läuft gerade eine Runde, wird die Wahl als Ereignis gemerkt und die neue Runde startet danach.
- `stage_nav` setzt `page` und schickt `stage`, ohne Runde. `stage_dismiss` leert die Bühne.
- Die Bühne als Webseite: `GET /stage/` liefert `web/stage/` (in das Kern-Binary eingebettet, z. B.
  `rust-embed` oder `include_dir`; mit `ARCHENTIC_WEB_DIR=<pfad>` stattdessen von der Platte, zum
  Entwickeln). Die Webseite verbindet sich mit `ws://<host>/events` derselben Herkunft; die
  Herkunftsprüfung in `transport.rs` muss das erlauben.
- `archyctl stage [--json]` zeigt die Bühne, `archyctl stage choose <n> [card_id]` wählt wie ein
  Klick (für Prüf-Anliegen), `archyctl stage clear`. `watch` zeigt `stage` lesbar.

### Webseite `web/stage/`

- Reines HTML, CSS, JavaScript als ES-Module, **ohne Bau-Schritt** (kein npm im Betrieb). Typen aus
  `web/src/protocol/` dürfen per JSDoc benutzt werden.
- Groß und ruhig, für Emma lesbar: Schrift mindestens 28 px Grundgröße, viel Abstand, höchstens drei
  Möglichkeiten nebeneinander, große Flächen zum Antippen, nummeriert (1, 2, 3 …), damit „den
  zweiten“ sichtbar zu den Nummern passt. Farben aus dem Theme `archy` (Petrol, Burgund, Creme,
  Messing), Hintergrund leicht durchscheinend.
- Galerie: ein großes Bild, darunter ein Streifen kleiner Bilder; blättern mit Pfeilen oder Wischen,
  meldet `stage_nav`. Dokument: wie Papier (weiß, Schrift dunkel), scrollt bei langen Briefen.
- Knopf „Schließen“ oben rechts → `stage_dismiss`.
- Läuft auch in jedem Browser (`http://127.0.0.1:8890/stage/`), damit Schritt 9 das Telefon nur noch
  freigeben muss.

## `shell` v1: die große Fläche

- Neue zweite Layer-Shell-Fläche in der Mitte des Bildschirms mit dem Fokus (wie der Streifen):
  Layer `Overlay`, keine Tastatur (`KeyboardMode::None`), nimmt nie den Fokus. Etwa 80 % von Breite
  und Höhe, über dem Streifen. Darin **eine** dauerhaft gehaltene WebKit-Ansicht (Probe b: rund
  600 MB, deshalb nicht bei jedem Zeigen neu erzeugen) mit `http://127.0.0.1:8890/stage/`.
- Erscheint, sobald die Bühne Karten hat, verschwindet, wenn sie leer ist. Eingabebereich nur die
  sichtbaren Karten, damit Klicks daneben zu den Fenstern durchgehen (die Webseite meldet ihre
  Kartenfläche per Script-Message-Handler, wie in `trial-webview`).
- Agent Archys Figur im Streifen links, je nach Zustand ein anderes Bild aus `docs/archy/serie/`:
  hört zu → `03-ich-hoere`, denkt nach/arbeitet → `04-denkt-nach`, Antwort fertig → `05-fertig`,
  Fehler → `06-geht-nicht`, Rückfrage → `07-waechterin`. Verkleinert (z. B. 160 px, WebP oder PNG)
  nach `web/assets/archy/`, in die Shell eingebettet (`include_bytes!`); dieselben Bilder nutzt die
  Webseite. Die Rechte für das öffentliche Repo regelt `scripts/export-public.sh` (Bilder liegen dort
  unter `public/`, CC BY 4.0): prüfen und eintragen.
- Eigenes Theme `archy` für den Desktop: Zeile in `install/themes.tsv`, Hintergrundbild in
  `wallpapers/` (1920×1080, aus einem Bild der Serie mit ruhigem Rand in Petrol, z. B. mit `magick`
  zusammengesetzt), Farben Petrol/Burgund/Creme/Messing. Das Werkzeug `theme` muss es kennen
  (`rootfs/usr/local/bin/theme` lesen, was es dafür braucht). **Nicht aktivieren**, nur anbieten.
- Fallback, falls die Fläche auf einem Bildschirm nicht erscheint: die Webseite im Browser öffnen
  (`xdg-open`) und das im Journal sagen.

## Fähigkeit `vision` (neues Modul)

- Crate `crates/capability-vision`, Binary `archentic-vision`, MCP-Server (rmcp, streamable HTTP)
  auf `127.0.0.1:8893/mcp`, Unit, Manifest `config/modules.d/vision.toml`.
- Werkzeug `look(prompt_hint?)` (`read`): nimmt **ein** Bild von der Webcam (NexiGo N930AF,
  `/dev/video0`; Gerät in `~/.config/archentic/vision.toml` einstellbar), z. B. mit `ffmpeg -f v4l2`
  und etwa 1 s Vorlauf, damit Belichtung und Schärfe stimmen. Speichert es als JPEG (lange Seite
  höchstens 1600 px) in `~/.cache/archentic/vision/` (die letzten 50 bleiben) und gibt es **als Bild
  im MCP-Ergebnis** zurück (prüfen, dass Claude Code MCP-Bilder dem Modell zeigt; sonst den Pfad
  zurückgeben, damit der Denker ihn mit `Read` ansieht) plus den Pfad, damit Archy es auf die Bühne
  legen kann.
- Die Kamera läuft nur während `look`. Kein Ton, kein Speichern woanders.
- Für Prüfungen: Steht in `vision.toml` `test_image = "<pfad>"`, liefert `look` diese Datei statt
  der Kamera (die Datei wird bei jedem Aufruf neu gelesen, kein Neustart nötig).

## Fähigkeit `files` (neues Modul, erste Fassung)

- Crate `crates/capability-files`, Binary `archentic-files`, `127.0.0.1:8894/mcp`, Unit, Manifest.
- Suchorte aus `~/.config/archentic/files.toml`, Standard `~/Bilder`, `~/Dokumente`, `~/Downloads`,
  `~/Schreibtisch`, `~/Pictures`, `~/Documents` (was es gibt). Versteckte Ordner und der
  Geheimnis-Ordner werden nie durchsucht.
- `files_find(query?, kind = photo|document|any, from?, to?, every_year?, limit = 60)` (`read`):
  Name enthält `query` (ohne Groß/Klein und Umlaut-Schreibweisen), Datum bei Fotos aus EXIF
  (`DateTimeOriginal`), sonst Änderungszeit. `every_year = true`: nur Monat und Tag von `from`/`to`
  zählen („Weihnachten“ = 24.–26.12. jedes Jahr). Ergebnis: Pfad, Datum, Größe, bei Fotos Maße,
  sortiert nach Datum.
- Ein Index ist nicht nötig, solange die Suche über die Standardorte unter 2 s bleibt (messen). Sonst
  Zwischenspeicher in `~/.cache/archentic/files/`.

## Fähigkeit `documents` (neues Modul)

- Crate `crates/capability-documents`, Binary `archentic-documents`, `127.0.0.1:8895/mcp`, Unit,
  Manifest.
- Ein Dokument = Markdown-Datei in `~/.local/share/archentic/documents/<id>.md` (gehört dem
  Menschen, lesbar) mit TOML-Kopf (`kind = "letter"|"text"`, `title`, für Briefe `sender`,
  `recipient`, `date`, `subject`). Daneben erzeugt das Modul bei jeder Änderung `<id>.html`
  (Brief nach DIN 5008 angelehnt, große klare Schrift, eigenständig mit eingebettetem CSS) — diese
  Datei legt Archy als `document`-Karte auf die Bühne, der Kern lädt sie bei Änderung neu.
- Werkzeuge: `documents_list` (`read`), `document_get(id)` (`read`), `document_create(kind, title,
  body, sender?, recipient?, subject?)` (`change`), `document_edit(id, old, new)` (`change`, genau
  einmal vorkommender Text wird ersetzt; sonst verständlicher Fehler), `document_replace(id, body)`
  (`change`), `document_pdf(id)` (`change`, schreibt `<id>.pdf`; z. B. mit
  `brave --headless --print-to-pdf` und **eigenem leerem `--user-data-dir`**, damit Ulis laufender
  Brave unberührt bleibt; oder etwas Besseres, das schon installiert ist), `document_print(id,
  printer?)` (`change`): druckt das PDF mit `lp`. Gibt es kein CUPS oder keinen Drucker, sagt das
  Ergebnis genau, was fehlt (z. B. „no printing system: CUPS is not installed; no printer
  configured“), **ohne** selbst etwas zu installieren — das macht Agent Archy mit ihren eigenen
  Werkzeugen, und der Wächter legt vorher den Snapshot an.

## Snapshots in zwei Töpfen

- Archys Snapshots bekommen **keinen** Aufräum-Algorithmus von snapper (heute `-c number`), damit
  sie bei `NUMBER_LIMIT` nicht mitzählen und die pacman-Snapshots nicht verdrängen (genaue
  snapper-Schreibweise prüfen, z. B. `--cleanup-algorithm ""`).
- Der Kern räumt nur Snapshots mit der Markierung `archentic=` auf, je Konfiguration (`root`,
  `home`): alle der letzten 48 Stunden bleiben; danach bleibt je Kalendertag der jüngste, 14 Tage
  lang; ältere werden gelöscht. Läuft nach jedem neuen Snapshot (höchstens einmal je 10 min) und beim
  Start. Jede Löschung steht im Journal (`snapshot pruned config=… number=…`). Werte in
  `~/.config/archentic/core.toml` (`snapshot_keep_all_hours = 48`, `snapshot_keep_daily_days = 14`).
- Beim ersten Start nach dem Update: vorhandene `archentic`-Snapshots auf „kein Algorithmus“ setzen
  (`snapper modify`), damit sie aus dem pacman-Topf verschwinden. `archentic-test`-Snapshots löschen.

## Denker

- `ThinkContext.stage` in den Kontext der Runde (wie Datum und Uhrzeit).
- Prompt (Grundsätze 1, 3, 4):
  - Zeigen statt vorlesen: Gibt es etwas zu sehen, zu prüfen oder zu wählen, sagt Agent Archy
    **einen** Satz und legt den Rest auf die Bühne. Auswahl (Züge, Sträuße, Termine) als `choice`
    mit höchstens drei bis sechs großen Möglichkeiten; Fotos als `gallery`; Briefe als `document`.
  - „Den zweiten“, „das da“, „nimm den“ bezieht sich auf die Bühne (`ThinkContext.stage`). Nach
    einer Wahl `chosen` setzen und weitermachen.
  - „Schau mal“, „Was ist das?“, „Was wollen die von mir?“ ohne erkennbaren Bezug → `vision_look`,
    das Bild auf die Bühne, daneben in einfachen Worten, was drinsteht und was zu tun ist (wer, was,
    bis wann).
  - Briefe schreiben mit `documents`, die Karte zeigen, Änderungswünsche mit `document_edit`, damit
    der Mensch sieht, wie sich die Zeile ändert. Den Brief nicht vorlesen.
  - Fehlt etwas, um den Wunsch zu erfüllen (Programm, Dienst, Drucker), richtet Agent Archy es selbst
    ein: herausfinden, was fehlt, installieren, einrichten, ausprobieren, und dabei in kurzen Sätzen
    sagen, was sie tut. Nur wenn das nicht geht, ehrlich sagen, warum.
  - „Mach das weg“, „Danke, fertig“ → `stage_clear`. Die Bühne bleibt sonst liegen, solange sie
    gebraucht wird.
- Alle Sprach-Regeln aus Schritt 4 und 5 gelten weiter.

## Prüf-Anliegen

- `checks/E4.toml`: `setup` legt ein Testbild eines Briefes an (mit `magick` erzeugt, Absender
  „Krankenkasse“, Frage nach Änderungen bei der Rente, Frist „bis zum 20.“) und setzt `test_image` in
  `vision.toml` (vorher sichern); Frage „Was wollen die von mir?“. `verify`: Bühne hat eine
  `image`-Karte und die Antwort nennt Absender und Frist. `restore` stellt `vision.toml` zurück.
- `checks/E5.toml`: zwei Fragen in einem Gespräch: „Schreib denen, dass sich nichts geändert hat.“
  (nach E4 oder mit eigenem `setup` derselben Lage) → `verify`: ein Dokument existiert, liegt als
  `document`-Karte auf der Bühne und enthält eine Grußformel; dann „Das Hochachtungsvoll mach weg.“
  (falls Archy eine andere Grußformel gewählt hat, den Satz im `setup` passend vorgeben oder die
  Grußformel beim Anlegen vorgeben) → `verify`: die Datei enthält „Hochachtungsvoll“ nicht mehr,
  `version` der Karte ist gestiegen. **Kein Druck** im Prüflauf. `restore` löscht das Test-Dokument.
- `checks/E6.toml`: „Wann fährt morgen früh ein Zug von Nürnberg nach München?“ → `verify`: eine
  `choice`-Karte mit 2 bis 6 Möglichkeiten; dann „Den zweiten.“ → `verify`: `chosen = 1` und die
  Antwort nennt die zweite Möglichkeit. Eine zweite Variante wählt per `archyctl stage choose 2`
  (wie ein Klick).
- `checks/E7.toml`: `setup` legt `~/Bilder/archentic-test/` mit 6 kleinen JPEGs mit EXIF-Datum
  24.–26.12.2025 und 4 Lockvögeln an anderen Tagen an (z. B. `magick` + `exiftool`, sonst `exif`
  über ein Rust-Hilfsprogramm; was installiert ist); „Zeig mir die Fotos von Weihnachten.“ →
  `verify`: `gallery`-Karte mit genau den 6; „Weiter.“ → `page` steigt. `restore` löscht den Ordner.
- E3 Drucker („Der Drucker geht nicht.“) wird im automatischen Lauf **übersprungen** (`manual =
  true`): das testet Uli selbst, siehe Entscheidungen.
- Jede Prüfung endet mit leerer Bühne (`restore`: `archyctl stage clear`).
- Sprachdateien mit `scripts/make-check-audio.sh`.

## Installation

`scripts/install.sh`: Binaries `archentic-vision`, `archentic-files`, `archentic-documents`, Units im
`archentic.target`, Manifeste nach `modules.d`; `uninstall.sh` entsprechend. Ports in
`docs/MODULES.md` eintragen (8893 `vision`, 8894 `files`, 8895 `documents`). Die Webseite ist im
Kern eingebettet, nichts weiter zu kopieren.

## Regeln für alle Bauenden

- Wie in Schritt 5: laufende Dienste des Nutzers nicht stoppen/neu starten, nichts nach
  `~/.local/bin` oder `~/.config` installieren, `install.sh` nicht ausführen; eigene Kern-Instanz auf
  eigenem Port/Socket/Datenordner zum Testen. Den Desktop des Nutzers nicht verstellen. Kein
  `pacman -S`/`-R`, **kein CUPS, keine Drucker einrichten, nichts drucken.**
- Kamera: Zum Testen höchstens ein Bild aufnehmen, nur Größe/Helligkeit maschinell prüfen, die Datei
  sofort löschen, **nicht ansehen und an kein Modell schicken** (die Kamera zeigt Ulis Zimmer).
- Bildschirmfotos der Fläche sind erlaubt (`hyprshot`/`grim`), wie in Schritt 5.
- `cargo build`/`test`/`clippy` grün; Python-Tests mit `uv run python -m unittest discover -s tests`.
- Englisch im Code, deutsch, was Agent Archy oder die Oberflächen zum Menschen sagen.
