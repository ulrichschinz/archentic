# Die Mappe

Karten, die Agenten Max vorlegen: eine Datei je Karte, `YYYY-MM-DD-slug.md` mit `type: proposal`
(Vorlage `templates/proposal.md`). Agenten legen vor, **nur Max entscheidet** (Ja, Nein, Anders) an
einer Oberfläche: Bühne oder Streifen von archentic, Stimme im Gespräch mit Agent Archy oder
`archyctl mappe answer`. Bei Ja führt archentic genau die Nutzlast der Karte aus und trägt das
Ergebnis unten in die Chronik der Karte ein.

Agenten schreiben hier nur neue Karten. Status und Antworten setzt archentic; Karten nicht von Hand
umschreiben. Abgelaufene Karten stehen auf `expired` und kommen ins Wochenreview
(`archyctl mappe list --expired`).
