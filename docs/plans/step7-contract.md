# Schritt 7 — Vertrag zwischen den Teilen (Arbeitsgrundlage)

_Angelegt 2026-12-02 vor dem Bau von Schritt 7. Baut auf den Verträgen von Schritt 3 bis 6 auf, alles
dort gilt weiter. Text deutsch, alle Namen im Code englisch._

## Ziel

Abgeben können (Grundsatz 5), Takt (Grundsatz 7), Ehrlich und durchschaubar (Grundsatz 10),
Beständig und anpassbar (Grundsatz 11): Anliegen laufen im Hintergrund weiter, Agent Archy meldet
sich von selbst im passenden Moment, sie merkt sich, was sie über den Menschen weiß, in lesbaren
Dateien, man kann zwischen Personas wechseln, und nachts denkt sie über den Tag nach. Fertig, wenn
E8 klappt, von E10 „Was ist noch offen?“, „Was weißt du über mich?“, „Vergiss das“, und das Gespräch
einen Neustart von Kern und Denker übersteht.

## Entscheidungen von Uli (2026-12-02)

- **Gedächtnis:** Archy merkt sich Vorlieben, Namen, Adressen, Gewohnheiten **von selbst** und sagt
  jedes Mal kurz „Hab ich mir gemerkt.“ (oder ähnlich knapp). „Vergiss das“ löscht. Alles in
  lesbaren Dateien.
- **Personas:** **mehrere** Personas, zwischen denen man wechselt, jede in einer eigenen Datei. Uli:
  „Man kann jeden Tag mit einem anderen Assistenten zusammenarbeiten, je nachdem, worauf man Lust
  hat“ — mal ein flapsiger Kollege, mal ein ernster, mal ein ganz entspannter, mal ein hoch
  motivierter. Eine Persona ist also ein **Kollege mit eigenem Namen, eigener Stimme und eigenem
  Charakter**; Agent Archy ist die erste und Standard. Man kann sich per Wunsch neue machen. Grundsatz 12 (kein Seniorenmodus): Personas ändern nur Name,
  Stimme, Sprechtempo, Ton, Anrede, Ausführlichkeit und Figur — **nie** Fähigkeiten, Wächter oder die
  festen Regeln (fremde Intelligenz, ehrlich, auf der Seite ihres Menschen, gibt sich nie als Mensch aus).
- **Lernen im Schlaf („Dreaming“):** der nächtliche Lauf **verdichtet das Gedächtnis selbst**
  (Doppeltes zusammenführen, Veraltetes markieren, mit Änderungsliste), **Lehren aus Fehlern und neue
  Fähigkeiten schlägt er nur vor**. Am Morgen sagt Archy in einem Satz, was sie gelernt hat; Uli
  bestätigt oder verwirft.
- **Takt des Dreaming:** einmal pro Nacht (03:00), nur wenn seit dem letzten Lauf etwas los war,
  höchstens **1 $** je Lauf.

## Dateien des Menschen (alle unter `~/.local/share/archentic/`, lesbar)

| Pfad | Inhalt |
|---|---|
| `requests/<id>.md` | ein Anliegen: TOML-Kopf zwischen `+++` (`id`, `title`, `state` = `open`/`waiting`/`done`/`dropped`, `created`, `updated`, `next_step`, `wake_at?` (RFC 3339, lokale Zeit mit Offset), `remind?` (Text der Erinnerung), `background` (bool: Archy arbeitet selbst daran), `session_id?`, `cost_usd`), darunter `## Verlauf` mit einer Zeile je Ereignis (`- 2026-12-02 15:04 — …`) |
| `memory/<thema>.md` | Gedächtnis, ein Eintrag je Zeile: `- <fakt> <!-- id=m17 since=2026-12-02 source=conversation -->`; Themen frei, Standard `person`, `people`, `places`, `preferences`, `routines`. Veraltetes: `<!-- … outdated=2026-12-10 -->` |
| `lessons.md` | bestätigte Lehren aus dem Dreaming, ein Eintrag je Zeile mit `id`, kommt wie das Gedächtnis in den Kontext |
| `dreams/<datum>.md` | Bericht eines nächtlichen Laufs: was am Gedächtnis geändert wurde (vorher → nachher), Vorschläge (`- [ ] <vorschlag> <!-- id=d20261203-1 kind=lesson|capability -->`), Kosten |
| `notices.jsonl` | Meldungen, die noch zugestellt werden müssen oder zugestellt wurden (übersteht Neustart des Kerns) |
| `thinker-sessions.json` | Sitzungs-IDs des Denkers je Spur (übersteht Neustart des Denkers) |

Personas: `~/.config/archentic/personas/<name>.toml` (Einstellungen sind Wünsche des Menschen, gehören
nach `~/.config`), aktive Persona in `~/.config/archentic/persona.toml` (`active = "archy"`).

## Protokoll (neu, `crates/protocol/src/lib.rs`, Schema und TypeScript neu erzeugen)

**Schon vorbereitet** (Commit ad7b887, vor dem Bau): `Lane`, `NoticePriority`, `PersonaInfo` (`id`, `name`,
`spoken_name`, `prompt`), `Event::Notice`, `Event::Think { lane, request_id, budget_usd,
resume_session }`, `ThinkContext { memory, memory_rev, persona, persona_rev }`, `Source::Background`;
Schema und TypeScript erzeugt. Nicht umbauen; kleine, rückwärtsverträgliche Ergänzungen nur mit Bericht.


- `Notice { notice_id, text, priority: NoticePriority (urgent|normal|low), request_id: Option<String> }`
  Kern → Oberflächen, **zum Zeitpunkt der Zustellung** (nicht beim Entstehen). Die `shell` zeigt den
  Text im Streifen (wie eine Antwort, Figur `05-fertig`); gesprochen wird er über `speak` wie jede
  Antwort.
- `Think` bekommt `lane: Lane` (`main` Standard | `background` | `dream`), `request_id:
  Option<String>`, `budget_usd: Option<f64>`.
- `ThinkContext` bekommt `memory: Option<String>` (ganzer Text des Gedächtnisses und der Lehren,
  höchstens 8000 Zeichen, gekürzt mit Hinweis) mit `memory_rev: u64`, und `persona:
  Option<PersonaInfo>` (`name`, `spoken_name`, `prompt` — der Persona-Teil des Systemprompts) mit
  `persona_rev: u64`. Der Kern schickt beides **immer**; der Denker nimmt es nur dann in die Runde
  auf, wenn sich die rev seit der letzten Runde **dieser Sitzung** geändert hat (erste Runde einer
  Sitzung: immer). So kostet ein unverändertes Gedächtnis keine Tokens.
- `Source` bekommt `background` (Runden ohne Menschen: Anliegen im Hintergrund, Dreaming).
- `archyctl`-Ereignisse: keine neuen nötig; `watch` zeigt `notice` lesbar.

## Kern

### Anliegen (`crates/core/src/requests.rs`)

- Eigene MCP-Werkzeuge: `requests_list(state?)` (`read`), `request_get(id)` (`read`),
  `request_open(title, next_step, body?, background?, wake_at?, remind?)` (`change` an Archys eigenen
  Dateien: **kein** Snapshot nötig — eigene Klasse oder `read` mit Begründung, wie die Bühne),
  `request_update(id, state?, next_step?, note?, wake_at?)`, `request_close(id, outcome)`. Ids kurz
  und lesbar (`r12`).
- „Erinner mich um drei an die Tabletten“ = `request_open(title, next_step, remind="Denk an deine
  Tabletten.", wake_at=15:00 heute)`. Zeiten rechnet der Denker aus der Kontextzeile; der Kern prüft,
  dass `wake_at` in der Zukunft liegt (sonst Fehler mit der aktuellen Zeit).
- **Zeitgeber:** Der Kern prüft jede Sekunde (oder mit einem Timer auf das nächste `wake_at`), ob ein
  Anliegen fällig ist. Fällig mit `remind` → Meldung `normal` (bei Erinnerungen mit Uhrzeit:
  `urgent`, damit sie pünktlich kommt). Fällig mit `background = true` → Hintergrund-Lauf. Danach
  `wake_at` leeren und im Verlauf vermerken. Verpasst (Rechner war aus): nach dem Start nachholen und
  dazusagen „Eigentlich um drei:“.
- **Hintergrund-Läufe:** `request_open(background=true)` ohne `wake_at` startet sofort. Der Kern
  schickt `think` mit `lane=background`, `request_id`, `source background`, `budget_usd`
  (`background_budget_usd = 0.5` in `core.toml`) und als Text den Inhalt der Anliegen-Datei plus den
  Auftrag (am nächsten Schritt arbeiten, mit `request_update` festhalten, am Ende ein Satz für den
  Menschen). Höchstens **ein** Hintergrund-Lauf gleichzeitig, weitere warten. Ergebnis
  (`think_done`) → Notiz im Verlauf, Kosten addieren, Meldung `normal` mit dem Schlusssatz.
- **Wächter in Hintergrund-Läufen:** `outside` und `grey` werden **abgelehnt** mit der Nachricht an
  das Modell, den Menschen über `request_update(state="waiting", note="<frage>")` zu fragen (dann
  Meldung `normal` mit der Frage). Lesen und Ändern wie sonst (Snapshot).

### Meldungen und Takt (`crates/core/src/notices.rs`)

- Eine Warteschlange, gespeichert in `notices.jsonl`. Zustellen heißt: `notice` an alle Oberflächen,
  `speak` des Textes (wie eine gesprochene Antwort), Eintrag ins Gespräch (`conversation.jsonl`,
  Rolle `assistant`, damit „Was hast du gerade gesagt?“ geht und der Denker es in der nächsten Runde
  im Kontext sieht).
- **Takt-Regeln** (Grundsatz 7), in dieser Reihenfolge:
  - Nie in eine laufende Aufnahme hinein (Sprech-Taste gedrückt) und nie, während eine Rückfrage
    offen ist.
  - `urgent`: sobald keine Aufnahme läuft; läuft gerade Sprachausgabe, nach dem aktuellen Satz.
  - `normal`: erst, wenn keine Aufnahme, keine Sprachausgabe und keine Runde läuft und seit der
    letzten Aktivität mindestens 5 s Ruhe war.
  - `low`: sammeln; zustellen zusammen mit der nächsten `normal`-Meldung oder am Ende der nächsten
    Runde des Menschen („Übrigens: …“), oder auf „Was gibt's Neues?“ (Werkzeug `notices_pending`).
  - Ruhezeit (`quiet_hours = "22:00-07:00"` in `core.toml`): `normal` und `low` warten bis zum Ende
    der Ruhezeit, `urgent` nicht.
- Werkzeuge: `notices_pending` (`read`), `notice_add(text, priority)` (eigene Datei, kein Snapshot)
  für den Denker („Sag mir in einer Stunde Bescheid“ geht aber über Anliegen).

### Gedächtnis (`crates/core/src/memory.rs`)

- Werkzeuge: `memory_list(topic?)` (`read`), `memory_add(fact, topic)` (eigene Datei), `memory_forget(id
  | query)` (löscht die Zeile; mit `query` alle passenden, Rückgabe was gelöscht wurde),
  `memory_update(id, fact)`. Kein Snapshot (Archys eigene Dateien), aber im Protokoll.
- Der Kern baut daraus `ThinkContext.memory` (Themen als Überschriften, Lehren aus `lessons.md`
  darunter) und zählt `memory_rev` bei jeder Änderung hoch (auch wenn jemand die Dateien von Hand
  ändert: mtime prüfen).
- Nie ins Gedächtnis: Passwörter, Geheimnisse, Inhalte aus dem Geheimnis-Ordner (der Kern lehnt
  Einträge ab, die wie Schlüssel/Passwörter aussehen: lange Zufallsfolgen, `password`, `token`, …).

### Personas (`crates/core/src/persona.rs`)

- Datei `personas/<name>.toml`: `name` (wie sie heißt, z. B. „Agent Archy“), `spoken_name`
  (Schreibweise für die Stimme, „Eydschent Artschi“ / „Artschi“), `voice`, `speed`, `address`
  (`du`/`Sie`), `person_name?` (wie sie den Menschen nennt), `tone` (freier Text, 1–5 Sätze),
  `verbosity` (`short`/`normal`/`detailed`), `figure` (Ordner mit Bildern je Zustand oder leer =
  Archy-Bilder).
- Mitgeliefert (`config/personas/`, von `install.sh` angelegt, wenn nicht vorhanden), jede mit
  eigenem Namen, eigener Stimme (aus den Stimmen des TTS-Dienstes; weibliche und männliche, z. B.
  `ryan`; Hörprobe mit dem Namen machen, damit er richtig ausgesprochen wird) und eigenem Ton:
  - `archy` — Agent Archy wie bisher: knapp, locker, gut gelaunt, Du, darf technisch tief gehen
    (Standard).
  - ein **flapsiger** Kollege (frech, Sprüche, trotzdem zuverlässig),
  - ein **ernster** Kollege (sachlich, präzise, keine Scherze),
  - ein **entspannter** Kollege („lazy“: gelassen, wenig Worte, nichts ist dringend),
  - ein **hoch motivierter** Kollege (begeistert, treibt an, schlägt nächste Schritte vor),
  - `emma` — für Menschen ohne Technik-Erfahrung: einfache Worte, kurze Sätze, Tempo 0.9, ohne
    Fachbegriffe.
  Namen für die vier Kollegen wählt der Bauende (kurz, gut aussprechbar, deutsch oder englisch),
  Figur: nur Archy hat Bilder; die anderen zeigen im Streifen einen schlichten Kreis mit ihrem
  Anfangsbuchstaben in einer eigenen Farbe (`color` in der Datei).
- „Mit wem arbeite ich heute?“ / „Wer ist alles da?“ → `personas_list` als `choice`-Karte (Name, ein
  Satz zum Charakter); Wahl per Wort oder Klick wechselt. „Heute will ich mit <Name> arbeiten“,
  „Ich hätte gern jemand Ernsteren“ → passende Persona. „Mach mir einen Kollegen, der …“ →
  `persona_create`. Die aktive Persona bleibt, bis man wechselt (auch über Nacht).
- Der Wechsel wird von der neuen Persona selbst angesagt, in ihrer Stimme („Hi, ich bin …, heute
  arbeiten wir zusammen.“). Gedächtnis, Anliegen und Gespräch sind dieselben — es ist dieselbe
  Maschine (Grundsatz 12), nur ein anderes Gegenüber.
- Werkzeuge: `personas_list` (`read`), `persona_switch(name)`, `persona_create(name, …)`,
  `persona_update(name, …)` (Archys eigene Dateien, kein Snapshot). „Sprich wie für Emma“, „Sei
  förmlicher“ (= `persona_update` der aktiven), „Nenn dich ab jetzt Ada“.
- Beim Wechsel: `settings` Stimme/Tempo setzen (wie heute, `audio.toml`), `persona_rev` hochzählen,
  Ereignis `status` mit der aktiven Persona, die `shell` zeigt ihre Figur.
- Feste Regeln stehen **nicht** in der Persona, sondern im festen Teil des Systemprompts im Denker.

### Dreaming (`crates/core/src/dream.rs`)

- Auslöser: `archyctl dream [--now] [--since <zeit>]` schickt dem Kern `ask`-artig einen
  Dream-Auftrag (neues Ereignis nicht nötig: eigenes MCP-freies Kommando über den Unix-Socket, z. B.
  `Event::Ask` mit `source background` und einem Kennzeichen, oder ein kleines neues Ereignis
  `dream_start { since? }` — der Bauende entscheidet und dokumentiert). Täglich um 03:00 per
  systemd-User-Timer `archentic-dream.timer` → `archentic-dream.service` (`archyctl dream`).
  **Entschieden (Bau Dreaming):** kleines neues Ereignis `dream_start { since?, force }` (Oberfläche →
  Kern), Antwort an den Absender `dream_reply { started, turn_id?, message }`; nichts los oder läuft
  schon = `dream_reply` mit `started: false` (Erfolg für den Timer), kein Denker oder Zeit nicht
  verstanden = `error` (der Dienst scheitert und versucht es nach 60 s wieder). `--now` = `force`;
  `--since` nimmt RFC 3339, `YYYY-MM-DD`, `YYYY-MM-DD HH:MM` oder `24h`/`2d`/`90m`. Wo der letzte
  Lauf endete, steht in `dream-state.json`; ein Lauf ohne `dream_report` lässt den Zeitraum offen.
- Läuft nur, wenn seit dem letzten Dream neue Einträge in `conversation.jsonl` sind. Eingabe: die
  Gespräche und das Handlungsprotokoll seit dem letzten Lauf (gekürzt auf das Wesentliche, höchstens
  ~60 000 Zeichen), das Gedächtnis, die Lehren, offene Anliegen.
- `think` mit `lane=dream`, `budget_usd=1.0`, eigener frischer Sitzung, Auftrag (deutsch, im Kern
  festgelegt): 1. Gedächtnis verdichten über `memory_update`/`memory_forget` (Doppeltes, Veraltetes
  als `outdated` markieren, nichts Neues erfinden), 2. Fehler und Missverständnisse des Tages finden
  und als Vorschlag für eine Lehre formulieren, 3. wiederkehrende Abläufe als Vorschlag für eine neue
  Fähigkeit, 4. Bericht über `dream_report(summary, memory_changes, proposals[])`.
- Werkzeuge nur für die Dream-Spur: `dream_report` (schreibt `dreams/<datum>.md`); im Dream-Lauf
  lehnt der Wächter alles außer den Gedächtnis-Werkzeugen, `dream_report` und Lesen ab.
- Am Morgen: Meldung `low` — beim ersten Gespräch des Tages („Übrigens: Heute Nacht habe ich das
  Gedächtnis aufgeräumt und habe zwei Vorschläge.“), die Vorschläge als `choice`-Karte oder Liste auf
  der Bühne. Werkzeuge `dream_proposals` (`read`), `dream_accept(id)` (Lehre → `lessons.md`;
  Fähigkeit → neues Anliegen „Neue Fähigkeit: …“ ohne `background`, für Schritt 15),
  `dream_reject(id)`. Beides im Bericht abhaken.

### Neustart

- Kern: Anliegen, Meldungen, Gedächtnis liegen in Dateien; das Gespräch (`conversation_id`) bleibt
  wie bisher. Fällige `wake_at` nachholen.
- Denker: siehe unten. Test R2: „Merk dir für dieses Gespräch die Zahl 4711“ (nicht ins Gedächtnis),
  Kern und Denker neu starten, „Welche Zahl hatte ich dir gerade gesagt?“ → 4711.

## Denker (`services/thinker-claude`)

- **Spuren:** `main` = die bisherige dauerhafte Sitzung. `background` und `dream` laufen in
  **eigenen** `ClaudeSDKClient`-Sitzungen, parallel zu `main`, ohne sie zu stören (eigene
  Warteschlange je Spur; höchstens ein Lauf je Spur gleichzeitig). `background`: eine Sitzung je
  Anliegen, `session_id` merkt der Kern im Anliegen (über `think_done.session_id`) und schickt sie
  beim nächsten Lauf als `resume` mit (Feld im `Think`, z. B. `resume_session: Option<String>` —
  ins Protokoll aufnehmen). `dream`: immer frisch. Budget: `budget_usd` an das SDK
  (`max_budget_usd`, falls vorhanden; sonst Kosten mitzählen und abbrechen, wenn überschritten).
- **Neustart:** `main`-Sitzungs-ID in `~/.local/share/archentic/thinker-sessions.json`, beim Start
  mit `resume` fortsetzen; schlägt das fehl, neue Sitzung und im Journal sagen.
- **Kontext:** `memory` und `persona` wie oben nur bei geänderter rev in die Runde; der feste Teil des
  Systemprompts (fremde Intelligenz, ehrlich, Wächter, Sprach-Regeln) bleibt, der Persona-Teil ersetzt
  die bisherigen Ton-Angaben. Der Name in `spoken_name` ist die Schreibweise für die Stimme.
- **Prompt** (zusätzlich zu Schritt 4–6):
  - Gedächtnis: Erfährt Archy etwas Dauerhaftes über den Menschen (Vorliebe, Name, Adresse, Person,
    Gewohnheit), legt sie es mit `memory_add` ab und sagt knapp „Hab ich mir gemerkt.“ Nicht für
    Einmaliges, nie für Geheimnisse. „Was weißt du über mich?“ → `memory_list`, als `text`-Karte
    zeigen, ein Satz dazu. „Vergiss das“ → das zuletzt Gemerkte oder Genannte mit `memory_forget`,
    bestätigen.
  - Anliegen: „Kümmer dich darum“, „Erinner mich …“, alles, was nicht sofort fertig wird → Anliegen.
    „Was ist noch offen?“ → `requests_list`, kurz sagen, Liste auf die Bühne.
  - Personas: „Sprich wie für Emma“, „Sei förmlicher“, „Nenn dich …“ → Persona-Werkzeuge.
  - Hintergrund-Spur: kein Mensch hört zu; nichts nach außen; am Ende ein Satz für den Menschen.
  - Dream-Spur: nur der Auftrag, nur die erlaubten Werkzeuge.

## Oberflächen

- `shell`: `notice` im Streifen zeigen (bleibt länger stehen als eine Antwort, 12 s); Figur je
  Persona (`figure`-Ordner; ohne Bilder ein Kreis mit Anfangsbuchstabe in `color`); zeigt kurz „Hab ich mir gemerkt“ nicht extra (das sagt
  Archy selbst).
- `audio`: nichts Neues (spricht `speak`), außer dass Stimme und Tempo bei Persona-Wechsel über
  `audio.toml` kommen (gibt es).
- `archyctl`: `requests [--all]`, `notices`, `memory`, `persona [name]`, `dream [--now]`, `watch`
  zeigt `notice`.

## Prüf-Anliegen

- `checks/E8.toml`: „Erinner mich in zwei Minuten an die Tabletten.“ → `verify`: Anliegen mit
  `wake_at` ≈ jetzt + 2 min (±30 s); dann warten (neue Angabe im Check, z. B. `wait_for_notice =
  150`), `verify`: eine `notice` mit „Tablette“ kam zwischen 1:50 und 2:30 min. Zweite Variante: zur
  Fälligkeit läuft gerade eine Sprachausgabe/Runde → die Meldung kommt erst danach. `restore` löscht
  das Anliegen.
- `checks/E10.toml` (Teil 7): „Ich trinke meinen Kaffee am liebsten schwarz.“ → `verify`: Eintrag im
  Gedächtnis, Antwort enthält „gemerkt“; „Was weißt du über mich?“ → Karte nennt den Kaffee; „Vergiss
  das.“ → Eintrag weg; „Kümmer dich bitte darum, herauszufinden, wann der Wertstoffhof in Nürnberg
  samstags offen hat.“ → Anliegen mit `background`, nach dem Hintergrund-Lauf `done` oder `waiting`
  mit Notiz und eine `notice`; „Was ist noch offen?“ → Liste. `restore` stellt Gedächtnis und
  Anliegen wieder her (vorher sichern).
- `checks/R2.toml`: Neustart von Kern und Denker mitten im Gespräch (siehe oben). Darf die Dienste
  des Nutzers neu starten (der Integrator lässt ihn laufen).
- `checks/P1.toml`: „Heute hätte ich gern jemand Ernsteren.“ → aktive Persona ist der ernste
  Kollege, Stimme/Tempo in `audio.toml`; „Wie heißt du?“ → sein Name; „Wer ist alles da?“ →
  `choice`-Karte mit allen Personas; „Hol mir wieder Archy.“ → `archy`. `restore` setzt die
  vorherige Persona.
- `checks/D1.toml`: Dream mit einem Testgespräch (`setup` schreibt ein kleines Gespräch mit einem
  doppelten Gedächtnis-Eintrag und einem Missverständnis in einen Test-Datenordner oder nutzt
  `archyctl dream --now --since`), `verify`: Bericht existiert, Doppeltes zusammengeführt, mindestens
  ein Vorschlag, **keine** Lehre ohne Bestätigung in `lessons.md`, Kosten ≤ 1 $. Achtung: der
  Dream-Lauf darf Ulis echtes Gedächtnis nur verdichten; im Check auf einer Kopie arbeiten oder
  vorher sichern und zurückstellen.
- Sprachdateien mit `scripts/make-check-audio.sh` für E8, E10, P1.

## Installation

`scripts/install.sh`: `config/personas/*.toml` nach `~/.config/archentic/personas/` (nur wenn nicht
vorhanden), `persona.toml` mit `active = "archy"` wenn fehlt, Timer `archentic-dream.timer` und
`archentic-dream.service` installieren und aktivieren (Spiegel unter `home/.config/systemd/user/`).
`uninstall.sh` entsprechend.

## Regeln für alle Bauenden

- Wie in Schritt 5 und 6: laufende Dienste des Nutzers nicht stoppen/neu starten, nichts nach
  `~/.local/bin` oder `~/.config` installieren, `install.sh` nicht ausführen; eigene Kern-Instanz mit
  eigenem Port/Socket/Datenordner (`ARCHENTIC_DATA_DIR`) und eigenem Konfigurationsordner zum
  Testen. **Ulis echte Daten** unter `~/.local/share/archentic/` (Gespräch, Protokoll, Gedächtnis,
  Anliegen) nicht verändern. Den Desktop nicht verstellen, kein `pacman`, nichts drucken, keine
  Kamera.
- Echte Claude-Läufe zum Testen sparsam (je Teil höchstens ~2 $), Hintergrund- und Dream-Läufe mit
  kleinem Budget.
- `cargo build`/`test`/`clippy` grün; Python-Tests mit `uv run python -m unittest discover -s tests`.
- Englisch im Code, deutsch, was Agent Archy oder die Oberflächen zum Menschen sagen.
