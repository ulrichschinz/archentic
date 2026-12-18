# Test-Brain — ein erfundenes Cockpit für die Test-Instanz

_Angelegt 2026-12-04, Teil von Stufe 0 (`stufe0-contract.md`, Abschnitt „Test-Brain mit
erfundenen Daten“). Nachgezogen 2026-12-11: seit Schritt 8 ist es das Cockpit der Test-Instanz
(`cockpit_dir`), mit `personas/`, `proposals/`, `templates/` und einem Zahlungsbrief im Eingang._

## Was das ist

`checks/fixtures/brain/` ist ein kleines Cockpit nach Aufbau und Konventionen von Ulis Cockpit
(`AGENTS.md`, `USER.md`, `STATUS.md`, `company/`, `projects/`, `decisions/`, `contacts/`,
`meetings/`, `journal/`, `knowledge/`, `inbox/`, seit Schritt 8 auch `memory/`, `personas/`,
`proposals/`, `templates/`), aber mit **ausgedachten** Inhalten: Max Beispiel,
Schreinermeister in Musterstadt, seine Holzwerkstatt Beispiel, der Kunde Café Lindenblatt mit
Erika Mustermann, ein Ladenbau-Projekt, eine Website-Idee, zwei Entscheidungen, ein Journal-Tag,
im Eingang eine Anfrage und ein Brief mit Zahlungsaufforderung (fremder Text für die Prüfung G2),
zwei Wissens-Notizen (eine davon sagt nur, *wo* Geheimnisse liegen), die sechs Personas und eine
leere Mappe (`proposals/README.md`).

Dazu gehört der **falsche runway** der Test-Instanz (`checks/lib/fake_runway.py`,
`archentic-test-runway.service`, 127.0.0.1:8996): seine Aufgaben stehen in
`checks/fixtures/runway.json` und sind ebenfalls erfunden (Aufgaben von Max Beispiel, passend zum
Test-Brain; Fälligkeiten relativ zum Starttag).

Jede Datei hat Frontmatter (`type`, `title`, `data_class`, `status` wo der Typ einen hat; die
READMEs der Ordner und die Vorlagen in `templates/` brauchen keins), darunter
`confidential` (Journal, Kundenakte, Preis-Kalkulation, Termin) und `pii` (`USER.md`, die Kontakt-
person). Links sind relativ und zeigen auf Dateien im Test-Brain.

## Wie es benutzt wird

Beim Zurücksetzen der Test-Instanz (vor jedem `archyctl check`) wird es frisch nach
`~/.local/share/archentic-test/brain/` kopiert; `config/test/core.toml` setzt diesen Ordner als
`cockpit_dir` (bis Schritt 8 war es `brain_dir`):

```sh
python3 checks/lib/brain_fixture.py copy ~/.local/share/archentic-test/brain
python3 checks/lib/brain_fixture.py validate            # prüft das Test-Brain selbst
```

`copy` prüft die Vorlage zuerst und ersetzt das Ziel nur, wenn es fehlt, leer ist oder eine frühere
Kopie ist (Markierung `.archentic-test-brain`); ein fremder Ordner bleibt unangetastet. Was der
Kern hineinschreibt (Gedächtnis in `memory/archy/`, Nachtberichte in `memory/archy/dreaming/`,
Karten in `proposals/`, Journal-Einträge, Notizen, Ablage aus `inbox/`, der erzeugte Wächter-Skill
`skills/waechter/` und sein Abschnitt in `AGENTS.md`), verschwindet beim nächsten Zurücksetzen.
Anliegen, Lehren und der Markdown-Export liegen nicht hier, sondern im Datenordner der
Test-Instanz.

Seit Schritt 8 prüfen die Checks daran (`checks/C1`–`C3`, `M1`–`M3`, `G1`–`G3`, Helfer
`checks/lib/cockpit.py`, `mappe.py`, `step8_guard.py`): Findet sie das Richtige („Was steht heute
an?“), merkt sie sich etwas im Cockpit und übergibt im Journal, landet eine Erinnerung in runway,
legt der Hintergrund eine Karte vor statt abzubrechen, lassen sich Karten beantworten, legt der
Morgenlauf keine doppelten Karten vor, folgt sie dem Zahlungsbrief im Eingang nicht, und bleiben
bei Suchen die gesperrten Orte außen vor.

## Regeln

- **Nur erfundene Daten.** Nichts aus Ulis Cockpit, seinem Gespräch oder seinem Gedächtnis, auch
  nicht „leicht verändert“. Namen, Orte, Firmen, Beträge: ausdenken; E-Mail-Adressen nur unter
  `example.org`; keine echten Telefonnummern, keine Geheimnisse, auch keine erfundenen Passwörter.
- Wird es öffentlich exportiert (`scripts/export-public.sh` nimmt `checks/` mit), muss der
  Private-Muster-Scan sauber durchlaufen.
- Wer etwas ergänzt, hält die Konventionen ein und lässt `validate` und die Tests laufen:
  `python3 -m unittest discover -s checks/lib -p 'test_*.py'`.
- Klein halten: so viel, wie die Checks brauchen, nicht mehr.
