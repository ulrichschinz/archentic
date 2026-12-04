# Schritt 7b — Nachtrag: mehrere Hintergrund-Läufe, Grenzen sichtbar, Spuren einstellbar, frische Sitzung

_Angelegt 2026-12-03 nach Ulis Rückmeldung zu Schritt 7. Baut auf `step7-contract.md` auf, alles dort
gilt weiter. Text deutsch, alle Namen im Code englisch._

## Entscheidungen von Uli (2026-12-03)

- **Mehrere Hintergrund-Läufe gleichzeitig**: Ziel ist, wirklich mehrere Agenten im Hintergrund
  laufen zu lassen.
- **Grenzen sichtbar machen**: Jedes Mal, wenn eine Grenze greift, wird das festgehalten und der
  Oberfläche gemeldet, „damit wir ein Gefühl bekommen, wo die Grenzen liegen sollten“.
- **Werkzeuge der Hintergrund- und Nachtläufe müssen einstellbar sein** (z. B. Recherche im Netz).
  Was der Sicherheit dient und fest im Code steht, bleibt fest.
- **Kosten** sind wegen des Abos kein Problem; die Kostenanzeige bleibt.
- **Kontext**: nicht verdichten, sondern **frisch beginnen mit kuratierter Übergabe** (Vorschlag
  angenommen, „können wir später anpassen“).
- Noch **nicht** in diesem Nachtrag: das gemeinsame Verzeichnis („Cockpit“, gemeinsames Brain für
  alle Agenten). Das wird erst mit Uli besprochen.

## 1. Mehrere Hintergrund-Läufe gleichzeitig

- `core.toml`: `background_parallel = 3` (1 bis 8). Der Kern startet bis zu so viele
  Hintergrund-Läufe gleichzeitig (je Anliegen höchstens einer), weitere warten. Dream bleibt einzeln.
- Denker: die Spur `background` führt mehrere Sitzungen parallel (eine je `request_id`), jede mit
  eigenem `ClaudeSDKClient`; die Zahl begrenzt der Kern. Unterbrechen trifft nur den gemeinten Lauf.
- Snapshots: ein Paar je Lauf wie bisher; gleichzeitige Läufe teilen sich kein Paar.
- Meldungen der Läufe kommen einzeln, nach den Takt-Regeln; fertig gewordene nicht bündeln.
- `archyctl requests` zeigt, welche Läufe gerade arbeiten (seit wann, Kosten bisher soweit bekannt).
- Unter-Agenten **innerhalb** eines Laufs (Claude Codes eigenes Agent-Werkzeug) sind etwas anderes:
  Sie gehen durch denselben Wächter und zählen zum Budget des Laufs. Prüfen und dokumentieren, ob sie
  in der Haupt-Spur und im Hintergrund heute funktionieren (Wächter-Einstufung von `Agent`/`Task`).

**Befund Unter-Agenten (geprüft 2026-12-03, Stand vor `lanes.toml`):** Der Wächter stuft `Agent`
(früher `Task`) als **lesen** ein (`READ_TOOLS` in `crates/core/src/risk.rs`), weil die Werkzeuge
des Unter-Agenten einzeln geprüft werden. Folge: In der Haupt-Spur und im Hintergrund läuft der
Aufruf ohne Rückfrage durch; im nächtlichen Lauf wird er abgelehnt (nicht in `DREAM_READ_TOOLS`)
und als Grenze `lane_tool_denied` mit Wert `Agent` festgehalten (Test
`sub_agents_today_main_and_background_yes_dream_no`). Live mit eigenem Kern geprüft (Haupt-Spur):
Der Unter-Agent ruft `Read` auf, dieser Aufruf kommt über `can_use_tool` beim Kern an, wird
einzeln eingestuft und unter der `turn_id` der Runde ins Handlungsprotokoll geschrieben; die
Kosten des Unter-Agenten stecken in den Kosten der Runde (0,12 $ inkl. Unter-Agent). Im
Hintergrund sollte dasselbe mit den Regeln der Spur gelten (seine Aufrufe tragen die `turn_id`
des Laufs); live nicht geprüft, nur im Unit-Test.

## 2. Grenzen festhalten und melden

- Neue Datei `~/.local/share/archentic/limits.jsonl`, ein Eintrag je Treffer: `ts`, `limit` (Name),
  `value` (die Grenze), `wanted` (was gebraucht worden wäre, wenn bekannt), `lane`, `request_id?`,
  `turn_id?`, `detail` (ein deutscher Satz).
- Grenzen, die gemeldet werden (Namen englisch, fest): `background_budget_usd` (Lauf-Budget
  aufgebraucht), `background_daily_usd`, `background_parallel` (ein Lauf musste warten; `wanted` =
  Wartezeit erst beim Start nachtragen), `dream_budget_usd`, `lane_tool_denied` (Werkzeug in der Spur
  nicht erlaubt: welches), `lane_outside_denied`, `background_self_wake` (früher als 30 min),
  `memory_context_chars` (Gedächtnis für den Kontext gekürzt), `stage_limits` (mehr als 6
  Möglichkeiten/60 Bilder/6 Karten gewollt), `confirm_timeout` (Rückfrage lief ab),
  `session_tokens` (Schwelle für die frische Sitzung erreicht).
- Meldung an die Oberfläche: `notice` mit Priorität `low`, Text „Grenze erreicht: <satz>“, höchstens
  **eine je Grenze und Stunde** (weitere nur in die Datei); Budget-Grenzen `normal`. Neues optionales
  Feld im `Notice`-Ereignis: `kind: Option<String>` (`"limit"`), damit die `shell` es anders
  einfärben kann (Messing-Rand) und nicht als Antwort spricht — **Grenz-Meldungen der Priorität `low`
  werden nicht gesprochen**, nur gezeigt; `normal` werden gesprochen.
- Werkzeug `limits(since?)` (`read`) für den Denker („An welche Grenzen bist du gestoßen?“) und
  `archyctl limits [--since <zeit>] [--json]`: je Grenze Zahl der Treffer, letzter Treffer, Wert.
- Der Dream-Bericht bekommt einen Abschnitt „Grenzen des Tages“ aus dieser Datei.

## 3. Spuren einstellbar (`~/.config/archentic/lanes.toml`)

```toml
[background]
web = true            # WebSearch, WebFetch und curl/wget nur lesend
write_files = true    # Write/Edit und die Datei-Befehle aus Schritt 7
commands = []         # weitere Bash-Befehle, die nur im Hintergrund erlaubt sind (Name, ohne sudo)
core_tools = []       # weitere eigene Werkzeuge über die feste Liste hinaus
mcp_read = true       # lesende Werkzeuge fremder MCP-Server (Namensregel aus Schritt 6)
agents = true         # Claude Codes Unter-Agenten

[dream]
web = false           # Uli: später z. B. „was gibt es Neues zu …“ → true
write_files = false
commands = []
core_tools = []
mcp_read = false
agents = false
```

- Fehlt die Datei, gelten diese Werte (= heutiges Verhalten, außer dass es jetzt eine Datei gibt);
  `install.sh` legt sie mit Kommentaren an, wenn sie fehlt; der Kern liest sie bei Änderung neu.
- **Fest im Code, nicht einstellbar:** In `background` und `dream` wird nichts bestätigt, was den
  Rechner verlässt (`outside`, `grey` → abgelehnt), die Nie-Liste gilt, kein `sudo`, kein
  `archyctl`, kein Zugriff auf Kern-Socket/-Port; `dream` nimmt eigene Vorschläge nie selbst an und
  schreibt keine Lehren; `core_tools` kann die Werkzeuge `dream_accept`, `dream_reject`,
  `persona_*` (schreibend), `request_open(background=true)` aus dem Hintergrund **nicht** freigeben
  (wird ignoriert und im Journal gewarnt). Ungültige Einträge: WARN, überspringen.
- Agent Archy kann die Datei auf Wunsch ändern („Lass den Nachtlauf auch im Netz nachsehen“) über
  ein Werkzeug `lanes_get` / `lanes_set(lane, key, value)` — **nur in der Haupt-Spur** und mit
  Snapshot wie jede Änderung.

## 4. Frische Sitzung mit kuratierter Übergabe (statt Verdichten)

- **Wann:** nur in der Haupt-Spur, nie mitten im Gespräch. Der Kern merkt sich die Größe der Sitzung
  aus `think_done.usage` (Eingabe inkl. Cache). Ab `session_fresh_tokens = 150000` (`core.toml`) ist
  sie „fällig“ (`limits`: `session_tokens`). Gewechselt wird, wenn sie fällig ist **und** entweder der
  nächtliche Dream-Lauf fertig ist oder seit 30 min Ruhe war und es Nacht ist (Ruhezeit). Dazu
  jederzeit auf Wunsch: „Fang frisch an“ → Werkzeug `session_fresh()`; „Noch nicht“ / „Behalte das
  Gespräch“ → `session_keep(days)` schiebt es auf (höchstens 7 Tage).
- **Übergabe:** 1. Der Kern schickt der **alten** Sitzung eine letzte Runde (Quelle `background`,
  nicht gesprochen, nicht gezeigt) mit dem Auftrag, die Übergabe-Notiz zu schreiben, über das
  Werkzeug `handover_write(note)`: woran wir gerade arbeiten, offene Fäden, was vereinbart wurde,
  Ton und Besonderheiten der letzten Tage, was sie selbst unsicher findet — deutsch, höchstens
  ~1500 Wörter, nichts erfinden. Datei `~/.local/share/archentic/handover/<datum>-<zeit>.md`
  (lesbar, von Uli korrigierbar). 2. Die nächste Runde der Haupt-Spur geht mit
  `Think.fresh_session = true` hinaus; `ThinkContext.handover` enthält die **jüngste** Notiz (neu
  von der Platte gelesen, also mit Ulis Korrekturen) plus die letzten 30 Wortwechsel **wörtlich** aus
  `conversation.jsonl` (ungekürzt bis 20 000 Zeichen, dann vom ältesten her kürzen mit Hinweis).
  Gedächtnis, Persona, Lehren, Bühne kommen wie in jeder ersten Runde einer Sitzung.
- Schreibt die alte Sitzung keine Notiz (Fehler, Zeitlimit 120 s): **nicht wechseln**, WARN, in 24 h
  erneut. Die alte Sitzungs-ID bleibt in `thinker-sessions.json` unter `previous` stehen.
- **Nichts geht verloren:** Werkzeug `conversation_search(query, from?, to?, limit = 20)` (`read`)
  sucht in `conversation.jsonl` (Wörter, ohne Groß/Klein), gibt Treffer mit Datum und zwei
  Wortwechseln Umgebung zurück. Prompt: Weiß Archy etwas aus einem älteren Gespräch nicht mehr,
  schlägt sie nach, statt zu raten, und sagt das ehrlich.
- Am Morgen nach einem Wechsel: Meldung `low` „Übrigens: Ich habe heute Nacht frisch angefangen.
  Meine Notiz dazu liegt in …“ (einmal).
- Protokoll (rückwärtsverträglich): `Think.fresh_session: bool` (default false),
  `ThinkContext.handover: Option<String>`, `Notice.kind: Option<String>`. `archyctl session` zeigt
  Größe, fällig ja/nein, letzte Übergabe; `archyctl session fresh|keep <tage>`.
- Denker: bei `fresh_session` die Haupt-Sitzung schließen, eine neue ohne `resume` öffnen, alte ID
  als `previous` merken, Übergabe in die erste Runde.
- Kostenanzeige: Die Kosten einer Runde nach einem Fortsetzen (`resume`) richtig ausweisen: prüfen,
  ob das SDK die Summe der Sitzung meldet, und dann die Differenz zur vorher bekannten Summe nehmen.

## Prüf-Anliegen

- `checks/B1.toml`: zwei Hintergrund-Anliegen direkt nacheinander → beide Läufe überlappen zeitlich
  (aus dem Protokoll: Start des zweiten vor Ende des ersten), beide melden sich; währenddessen eine
  normale Frage wird beantwortet.
- `checks/L1.toml`: `setup` setzt `background_budget_usd` sehr klein (und stellt es zurück) → Lauf
  stößt an die Grenze → Eintrag in `limits.jsonl`, `notice` mit `kind = "limit"`, Anliegen
  `waiting`; `archyctl limits --json` zeigt den Treffer. Zweiter Teil: Dream mit `web = false`
  versucht nichts im Netz bzw. ein verbotenes Werkzeug wird als `lane_tool_denied` festgehalten
  (mit einem kleinen gestellten Lauf oder Unit-Test, wenn live zu teuer).
- `checks/R3.toml`: „Wir planen gerade eine Wanderung auf den Brocken am Samstag, merk dir das
  nur für dieses Gespräch.“ → `archyctl session fresh` → Notiz existiert und nennt die Wanderung →
  „Woran waren wir gerade?“ → Antwort nennt den Brocken; `conversation_search` findet einen älteren
  Satz. `restore`: Notiz-Datei des Tests löschen.
- Alle Prüfungen stellen `core.toml`, `lanes.toml` und die Daten des Menschen wieder her.

## Regeln für alle Bauenden

- Wie in Schritt 7: laufende Dienste nicht anfassen, nichts installieren, eigene Kern-Instanz mit
  eigenem Daten- und Konfigurationsordner, Ulis echte Daten nicht verändern, echte Claude-Läufe
  sparsam.
- `cargo build`/`test`/`clippy`/`fmt` grün; Python-Tests mit `uv run python -m unittest discover -s tests`.
- Englisch im Code, deutsch, was Agent Archy oder die Oberflächen zum Menschen sagen.

## 5. Gemeinsames Brain, Stufe 1: Ort einstellbar, Personas und Regeln als Markdown

Entscheidungen von Uli (2026-12-03): Archentic soll später mit seinem Cockpit (Wissenssystem in
Markdown, per git verwaltet und mit Syncthing auf mehrere Rechner verteilt, mehrere Agenten arbeiten
darin) ein gemeinsames Brain teilen. **Stufe 1 jetzt:** archentic bekommt eine Einstellung, wo das
Brain liegt; bis sie gesetzt ist, bleibt alles am heutigen Ort. **Stufe 2 später:** gemeinsames
Format mit Uli erarbeiten. Ein Daemon nur als Idee für später. Regeln, die archentic fest im Code
erzwingt (Railguards), sind gewollt — sie sollen aber **als Markdown exportiert** werden, damit
Claude Code, OpenClaw und andere Agenten sie verstehen und befolgen; ebenso die Personas.

- `core.toml`: `brain_dir` (Standard: leer = wie heute, also `~/.local/share/archentic/` für
  Gedächtnis/Anliegen/Lehren/Träume/Übergaben und `~/.config/archentic/personas/` für Personas).
  Ist `brain_dir` gesetzt, liegen dort: `memory/`, `lessons.md`, `requests/`, `dreams/`,
  `handover/`, `personas/` (Personas: zuerst `brain_dir/personas/`, sonst wie heute). **Auf dem
  Rechner bleiben** (nicht synchronisieren): `conversation.jsonl`, `action-log.jsonl`,
  `notices.jsonl`, `limits.jsonl`, `state.json`, `thinker-sessions.json`, Zwischenspeicher.
  Wechsel von `brain_dir` wirkt nach Neustart des Kerns; der Kern zieht nichts selbst um, sondern
  `archyctl brain move <ziel>` kopiert die Dateien (ohne zu löschen) und sagt, was zu tun ist.
- Viele Schreiber, Syncthing: Schreiben immer über temporäre Datei + `rename` (atomar), Dateien
  beim Lesen tolerant (Syncthing-Konfliktdateien `*.sync-conflict-*` erkennen, nicht als Einträge
  lesen, im Journal und als Grenze `brain_conflict` melden).
- **Export als Markdown** nach `<brain_dir oder Datenordner>/archentic-export/` (Ordner mit
  `README.md`: „Erzeugt von archentic, nicht von Hand ändern; Quelle: …“):
  - `personas/<id>.md` je Persona: Name, wie man ihn/sie anspricht, Ton, Ausführlichkeit, Anrede
    des Menschen — so geschrieben, dass ein anderer Agent danach sprechen kann; plus
    `personas/README.md` mit der aktiven Persona und wie man wechselt.
  - `rules/guardian.md`: Risikoklassen und was jeweils geschieht, die Lese-Liste der Befehle,
    was als „verlässt den Rechner“ gilt, die Grauzone, die Nie-Liste (Kategorien, **ohne** die
    echten Pfade des Geheimnis-Ordners), Downloads, fremde MCP-Server. **Aus denselben Tabellen
    erzeugt, die der Code benutzt** (keine zweite Liste von Hand), damit Export und Verhalten nie
    auseinanderlaufen.
  - `rules/lanes.md`: was Hintergrund- und Nachtläufe dürfen (aus `lanes.toml`) und der feste Boden.
  - `rules/memory.md`, `rules/requests.md`, `rules/tact.md`: Formate der Dateien (Eintrag je Zeile
    mit Kommentar, TOML-Kopf der Anliegen), was nie ins Gedächtnis darf, wie man ein Anliegen anlegt
    und abschließt, die Takt-Regeln — so, dass ein anderer Agent dieselben Dateien richtig pflegt.
  - `AGENTS.md`-Abschnitt als `agents-section.md`: ein kurzer Text, den Uli in die `AGENTS.md` des
    Cockpits übernehmen kann (wo die Dateien liegen, welche Regeln gelten, Verweis auf `rules/`).
- Wann exportiert wird: nach jeder Änderung an Personas, nach `lanes.toml`-Änderungen, nach jedem
  Dream-Lauf, beim Start des Kerns, und auf Wunsch `archyctl brain export`. Nur schreiben, wenn sich
  der Inhalt geändert hat (sonst gäbe es bei Syncthing/git ständig Änderungen).
- `archyctl brain` zeigt: `brain_dir`, wo welche Datei liegt, letzter Export.
- Prüf-Anliegen `checks/X1.toml`: Export in einen Test-Ordner → Dateien vorhanden, `rules/guardian.md`
  nennt z. B. `curl -d` als „verlässt den Rechner“ und enthält **keinen** echten Geheimnis-Pfad;
  `personas/kalle.md` beschreibt den flapsigen Ton; zweiter Export ohne Änderung schreibt nichts.
