# Tempo — Vertrag: messen, erst ein Satz, schlanke Ausstattung, Anleitungen als Skills

_Angelegt 2026-12-04. Punkt 2 der von Uli bestätigten Reihenfolge (nach Stufe 0). Baut auf den
Verträgen der Schritte 3 bis 7b und Stufe 0 auf. Text deutsch, alle Namen im Code englisch._

## Ausgangslage (gemessen am 2026-12-04)

- **715 bisherige Runden** (Claude-Protokolle der Hauptsitzungen): Nur ein Drittel beginnt sofort.
  | Modellaufrufe vor dem ersten Text | Runden | erstes Wort (Median) |
  |---|---|---|
  | 1 (sofort Text) | 233 | 1,4 s |
  | 2 (ein Werkzeug davor) | 285 | 3,1 s |
  | 3 | 168 | 5,0 s |
  | 4 und mehr | 29 | 10,1 s |
  Häufigste erste Werkzeuge: Bash, request_open, now, desktop_theme_set, stage_update,
  persona_switch, vision_look, desktop_arrange, memory_list.
- **Kontext einer frischen Sitzung: 56 000 Tokens**, davon etwa:
  - Archys eigener Text (`system_prompt("main")`): 19 000 Zeichen, gut 5 000 Tokens
  - die 53 Werkzeuge des Kerns (`alwaysLoad`): 47 000 Zeichen, etwa 21 000 Tokens; die größten:
    stage_show 3 500, dream_report 2 600, desktop_arrange 1 900, persona_create 1 900 Zeichen;
    `dream_report` u. a. braucht das Gespräch gar nicht
  - Claude Code selbst (Grundtext, 25 eigene Werkzeuge): etwa 20 000 Tokens
  - Ulis eigene Claude-Code-Ausstattung, die über `setting_sources=["user","project"]` mitkommt
    (47 Skills wie Higgsfield, Plugins, claude.ai-Connectoren Docs und Ontology, globale CLAUDE.md):
    etwa 7 000 Tokens
- Die Größe des Kontexts kostet kaum Zeit (zwischengespeichert: „ok“ in 0,8–1,1 s, ob 9 000 oder
  35 000 Tokens). **Die Zeit kostet jeder Werkzeugaufruf vor dem ersten Satz**, weil danach ein
  weiterer voller Modellaufruf kommt (+1,7 s im Median). Weniger Kontext lohnt trotzdem: seltener
  Übergabe an eine frische Sitzung (150 000 Tokens), weniger Verbrauch der Grenzen, weniger Ablenkung.

## Ulis Entscheidungen (2026-12-04)

1. **Erster Satz mit Inhalt:** Muss Archy erst etwas tun, sagt sie zuerst kurz, was sie tut
   („Ich stell das Theme auf hell.“, „Ich schau nach, wie das Wetter wird.“), dann die Werkzeuge.
   Kein leeres „Moment“. Kommt nach 2,5 s trotzdem noch kein Text, zeigt der Streifen ein leises
   (sichtbares, nicht hörbares) Zeichen, dass sie arbeitet.
2. **Schlanke Ausstattung für Archy** (Betrieb und Test-Instanz gleich; Ulis eigenes Claude Code im
   Terminal bleibt unverändert): nichts aus Ulis globaler Claude-Code-Ausstattung. Fremde
   MCP-Server stehen ausdrücklich in Archys eigener Einstellung, lokal konfiguriert. Die Ontology
   kommt nicht drauf. **runway** (Ulis GTD-Server, Adresse in der lokalen Einstellung,
   Kopf `X-Api-Key`) ist das erste Beispiel, nur im Betrieb, nicht in der Test-Instanz.
3. **Archys Anleitungen als Skills** (in dieser Reihenfolge bestätigt), damit sie nur geladen
   werden, wenn sie gebraucht werden, und später auch andere Agenten sie lesen können (Cockpit).

## Teil A — Messwerkzeug

- Der Denker zählt je Runde: Modellaufrufe vor dem ersten Text, Werkzeuge vor dem ersten Text (Name
  und Dauer), Zeit bis zum ersten Text, Zeit bis zum Ende, Tokens des letzten Modellaufrufs
  (input + cache_creation + cache_read). Das kommt in die vorhandenen Messwerte (`timings.jsonl`,
  neue Felder z. B. `model_calls_before_text`, `tools_before_text`, `context_tokens`); der Weg dahin
  (Protokoll-Ereignis, Kern schreibt) folgt dem, was es schon gibt.
- `archyctl tempo` (auch mit `--test`): die letzten Runden als Tabelle (Zeit, Text gekürzt,
  stt, erstes Wort, erster Ton, Modellaufrufe, Werkzeuge), darunter Median je Zahl der Modellaufrufe
  und Anteil der Runden, die sofort sprechen. `--last N`, `--json`.
- `archyctl tempo --context`: woraus der Kontext besteht, je Bestandteil Zeichen und geschätzte
  Tokens: Archys Text je Abschnitt (der Denker legt dazu beim Öffnen einer Sitzung eine kleine
  Auskunftsdatei in seinen Datenordner, oder ein anderer einfacher Weg), Werkzeuge des Kerns je
  Gruppe und je Spur, fremde MCP-Server, Skills (nur Beschreibungen), und aus den Messwerten die
  tatsächliche Größe des ersten Aufrufs der laufenden Sitzung und die aktuelle Größe.
- `archyctl tempo --bench` (Standard: Test-Instanz): stellt eine feste Liste von Fragen aus
  `checks/tempo.toml` als Text, z. B. „Wie spät ist es?“, „Was weißt du über mich?“, „Stell das
  Theme auf hell“ und zurück, „Wie wird das Wetter morgen?“, „Was belegt gerade den
  Grafikspeicher?“, „Wechsel zu Kalle“ und zurück, „Mach die Schrift größer“ und zurück, eine
  Erinnerung als Anliegen. Ausgabe wie oben; Ergebnis zusätzlich in `tempo-bench.jsonl` im
  Datenordner der Instanz, damit vorher und nachher vergleichbar sind. Desktop-Änderungen stellt sie
  zurück wie die Checks.

## Teil B — Erst ein Satz, dann Werkzeuge

- Regel im Prompt (Abschnitt Antworten/Arbeiten): Braucht die Antwort ein Werkzeug, sagt Archy
  **zuerst** einen kurzen Satz mit Inhalt, was sie tut, und ruft dann das Werkzeug auf; die Antwort
  danach wiederholt den Satz nicht. Kann sie ohne Werkzeug antworten (Zeit aus der Kontextzeile,
  Gedächtnis aus dem memory-Block), antwortet sie sofort. Gilt nur im Gespräch (Spur `main`), nicht im
  Hintergrund und im Nachtlauf.
- Prüfen, dass der erste Satz wirklich vor dem Werkzeug gesprochen wird (Text-Block vor `tool_use`
  wird heute schon beim Ende des Blocks ausgegeben, siehe `end_text_block`); falls nicht, beheben.
- Zeichen im Streifen (`shell`) und auf der Bühnen-Seite, wenn 2,5 s nach dem Ende der Eingabe noch
  kein Text da ist: leise, sichtbar, kein Ton; verschwindet mit dem ersten Text. Was der Kern heute an
  Zuständen schickt, nutzen.
- Neuer Check `T1` in `checks/`: zwei Fragen, die ein Werkzeug brauchen; bestanden, wenn vor dem
  ersten Werkzeug ein Satz kam und das erste Wort höchstens 2,5 s nach der Eingabe kam (Text).

## Teil C — Schlanke Ausstattung

- Denker: `setting_sources=[]` (Achtung: `cwd` ist `~`, damit wäre `project` gleich Ulis
  `~/.claude`); einstellbar in `thinker-claude.toml`, Standard leer.
- Fremde MCP-Server in `thinker-claude.toml`, z. B.
  ```toml
  [mcp_servers.runway]
  type = "http"
  url = "https://runway.example.com/api/mcp"
  headers_env = { "X-Api-Key" = "RUNWAY_API_KEY" }
  ```
  Geheimnisse **nur** über Umgebungsvariablen aus `~/.config/archentic/secrets.env` (Rechte 600,
  per `EnvironmentFile=-` in der Unit des Denkers geladen, nie im Repo, nie im Spiegel `home/`, nie
  im Export, nie in Protokollen oder Fehlermeldungen). Fehlt die Variable, wird der Server
  weggelassen und das einmal gemeldet. Die Test-Instanz hat keine fremden Server.
  *Nachtrag nach dem Review (2026-12-04):* `secrets.env` wird **nicht** mehr per
  `EnvironmentFile` geladen. Sonst stünde der Schlüssel in der Umgebung jedes Bash-Befehls, den
  Archy ausführt (`printenv` gilt als lesend, ohne Frage). Stattdessen liest der `headersHelper`
  `services/thinker-claude/mcp_headers.py` die Datei beim Verbinden; der Wächter lehnt alles ab,
  was `secrets.env` nennt oder erreicht.
  Der Wächter behandelt runway wie jeden fremden Server (lesende Werkzeuge ohne Frage, alles
  andere fragt; im Hintergrund nach `lanes.toml`).
- Claude-Code-Werkzeuge, die Archy nicht braucht (z. B. NotebookEdit, Worktree-, Plan- und
  Cron-Werkzeuge; Liste aus dem `init` der Sitzung prüfen), über `disallowed_tools` ab; was sie
  braucht (Bash, Read, Write, Edit, Glob, Grep, WebFetch, WebSearch, Agent, Skill, ToolSearch),
  bleibt. Begründung je Werkzeug im Code-Kommentar.
- Werkzeuge des Kerns **je Spur**: Die Liste von `tools/list` richtet sich nach `lane=` in der
  MCP-Adresse; `dream_*`-Bericht nur im Nachtlauf, Bühne, Personas, `lanes_set` usw. nicht im
  Nachtlauf, und was der Hintergrund nicht darf, nicht im Hintergrund (das, was der Wächter
  dort ohnehin ablehnt). Der Wächter bleibt die eigentliche Schranke.
- Lange Werkzeug-Beschreibungen kürzen: Bedienwissen (wann, wie formulieren, Beispiele) wandert in
  die Skills (Teil D), die Beschreibung sagt, was das Werkzeug tut und welche Parameter es hat.

## Teil D — Anleitungen als Skills

- Archys Skills liegen im Repo als lokales Plugin (z. B. `services/thinker-claude/archy-plugin/`
  mit `skills/<name>/SKILL.md`), geladen über `plugins` in `ClaudeAgentOptions` (prüfen, dass das
  mit `setting_sources=[]` funktioniert; sonst den einfachsten Weg, der Ulis `~/.claude` nicht
  anfasst). Englische Ordnernamen, Inhalt deutsch wie heute der Prompt.
- Kandidaten (Abschnitte, die nur manchmal gebraucht werden): Personas anlegen und ändern, Sitzung
  und Übergabe, Spuren und Hintergrund-Regeln einstellen, Nachtlauf-Vorschläge, Kamera, Dokumente,
  Bühne im Detail (Karten-Arten, Beispiele), Snapshots und Rückgängig. Im Prompt bleibt, was jede
  Runde braucht: wer sie ist, Antworten, Sprechen, Arbeiten, Zeit, Grundregeln der Werkzeuge,
  Bühne in zwei Sätzen, Gedächtnis-Grundregeln, Kontextzeile, je ein Satz „Für X lade den Skill Y“.
- Der Bauende misst vorher und nachher (Teil A) und entscheidet je Abschnitt: Ein Skill kostet beim
  ersten Gebrauch einen Modellaufruf mehr; Abschnitte, die fast jede Runde braucht, bleiben im Prompt.
- Die Skills gehen mit in den Markdown-Export (`archentic-export/skills/`, Stufe 1), damit Claude
  Code und OpenClaw sie lesen können.

## Fertig, wenn

- `archyctl tempo`, `--context`, `--bench` laufen gegen Test-Instanz und Betrieb.
- Bench auf der Test-Instanz vorher (alter Stand) und nachher (neuer Stand), beide Ergebnisse im
  Bericht: Bei Fragen mit Werkzeug kommt das erste Wort im Median nach höchstens 2,5 s, der
  Kontext einer frischen Sitzung ist deutlich kleiner als 56 000 Tokens (Ziel unter 35 000).
- `archyctl check --all` und `check E1 E4 E5 E8 E10 P1 --audio` gegen die Test-Instanz ohne neue
  Fehler (bekannte: E6 Bahn, U2#1, B1#3), `T1` besteht.
- Im Betrieb: runway verbunden (Werkzeuge sichtbar, eine lesende Frage wie „Was steht heute auf
  meiner Liste?“ beantwortet), Schlüssel nirgends im Klartext außer in `secrets.env`.

## Regeln für alle Bauenden

- Wie in Stufe 0: Betrieb nicht stoppen/neu starten, nichts nach `~/.local/bin`/`~/.config`
  installieren, `install.sh` nicht ausführen (macht der Integrator), eigene Ports über 9000 und
  Scratchpad-Ordner; die Test-Instanz (8990–8995) nur über `archyctl --test`/`check` und nur, wenn
  der eigene Teil es braucht. Ulis Daten unter `~/.local/share/archentic/` und `~/.config/archentic/`
  nicht verändern.
- Nichts aus Ulis eigenem Cockpit lesen oder kopieren; den runway-Schlüssel überträgt nur der Integrator,
  ohne ihn auszugeben. `secrets/` im Repo nie lesen.
- Echte Claude-Läufe sparsam (Test-Instanz, kurze Fragen).
- `cargo build`/`test`/`clippy`/`fmt` grün; Python-Tests mit `uv run python -m unittest discover -s tests`.
- Englisch im Code, deutsch, was Archy oder die Oberflächen zum Menschen sagen.
