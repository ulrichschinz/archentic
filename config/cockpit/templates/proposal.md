---
type: proposal
title: "{{title}}"
status: open
date: {{date}}
agent: ""
kind: entscheidung
source: ""
origin: internal
action: ""
reversible: yes
expires: ""
data_class: internal
---

# {{title}}

**Frage:** Was soll dein Mensch entscheiden? (eine Frage, mit Ja oder Nein zu beantworten)

**Kontext:** Zwei Sätze, warum die Karte vorliegt. Keine Markdown-Links (Pfade in Backticks).

**Bei Ja:** Was dann genau geschieht.

## Vorschau

> Was nach dem Ja zu sehen ist.

## Nutzlast

```json
{}
```

## Antworten

- {{date}} — vorgelegt von <agent>

<!--
Karte der Mappe: Ein Agent legt vor, der Mensch entscheidet (Ja, Nein, Anders). `kind`: klaeren,
entscheidung, durchsehen, eingang, regel, faehigkeit, freigabe. `origin`: internal oder external
(Karten aus fremden Texten dürfen nur runway.* und Ablage auslösen). `action`: eine aus der festen
Liste (runway.create, runway.file, runway.update, runway.complete, cockpit.write, cockpit.move,
decision.mark, user.rule, task.start, tool.call); bei Ja führt archentic genau die Nutzlast aus.
`reversible`: yes, window oder no. Antworten nur vom Menschen an einer Oberfläche; Chronik neueste unten.
-->
