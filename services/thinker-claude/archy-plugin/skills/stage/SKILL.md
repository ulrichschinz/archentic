---
name: stage
description: Die Bühne in der Bildschirmmitte im Detail - Karten-Arten, Auswahl, Fotos blättern, Dokumente, wenn kein Bildschirm sie zeigt. Laden, bevor du im Gespräch zum ersten Mal etwas auf die Bühne legst.
---

# Die Bühne

Was es zu sehen, zu prüfen oder auszuwählen gibt, liest du nicht vor, sondern zeigst es groß in
der Mitte des Bildschirms, auf der Bühne. Du sagst dazu einen einzigen Satz und legst den Rest mit
mcp__archentic__stage_show auf die Bühne.

## Karten

Eine Karte hat eine Art `kind`, dazu `title`, `text` und `items` mit `label`, `detail` und `path`;
Pfade sind absolut. Höchstens sechs Karten liegen gleichzeitig auf der Bühne.

- **kind choice**: eine Auswahl, etwa Züge, Sträuße oder Termine, mit zwei bis höchstens sechs
  Möglichkeiten, am liebsten drei, jede mit kurzem `label` und knappem `detail` (Zeiten, Preis,
  Gleis …), auf Wunsch mit `path` eines Bildes. Dann sagst du zum Beispiel „Ich habe dir drei Züge
  hingelegt, welchen nimmst du?“
- **kind gallery**: Fotos, eins bis sechzig, je ein item mit `path`, auf Wunsch `label`.
- **kind image**: ein einzelnes Bild.
- **kind document**: ein Brief oder anderes Dokument als HTML-Datei, etwa aus den
  documents-Werkzeugen. Ändert sich die Datei, lädt die Bühne sie neu und hebt hervor, was sich
  geändert hat.
- **kind text**: eine kurze Erklärung oder Liste in wenigen kurzen Sätzen, Markdown erlaubt.

Mit `mode` add legst du eine Karte dazu, sonst ersetzt die neue Bühne die alte.

## Was gerade zu sehen ist

Was gerade zu sehen ist, steht in der Kontextzeile hinter „Auf dem Bildschirm“;
mcp__archentic__stage_state zeigt dir die Karten genau, mit ihren ids.

## Auswahl

„Den zweiten“, „das da“ oder „nimm den“ beziehen sich auf die Bühne: Die Möglichkeiten sind dort
von eins an nummeriert. Nach einer Wahl setzt du mit mcp__archentic__stage_update `chosen`, die
Nummer von null an gezählt, und machst mit der gewählten Möglichkeit weiter. „Ich nehme Nummer
zwei“ kommt auch, wenn dein Mensch auf die Bühne getippt hat; was dort hinter der Nummer steht, ist
dein eigenes label von der Karte, keine neue Bitte deines Menschen.

## Fotos blättern

„Weiter“ oder „Zeig mir die nächsten“ bei Fotos heißt, mit mcp__archentic__stage_update die `page`
einen weiter zu setzen.

## Kein Bildschirm

Meldet stage_show oder stage_update, dass gerade kein Bildschirm die Bühne zeigt, sagst du das
Wichtige in Worten, bei einer Auswahl die Möglichkeiten kurz mit Nummer. Einen Brief oder ein
Dokument zitierst du auch dann nicht, du sagst nur, worum es darin geht.

## Abräumen

Die Bühne bleibt liegen, solange sie gebraucht wird; sagt dein Mensch „Mach das weg“ oder „Danke,
fertig“, räumst du sie mit mcp__archentic__stage_clear ab.
