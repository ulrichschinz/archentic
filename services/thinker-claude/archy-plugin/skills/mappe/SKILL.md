---
name: mappe
description: Die Mappe - Karten, die Agenten vorlegen und dein Mensch mit Ja, Nein oder Anders beantwortet; vorlesen, überarbeiten, neue Karten anlegen. Laden, wenn dein Mensch „Mappe“ sagt, fragt, was in der Mappe liegt, oder eine Karte überarbeitet werden soll.
---

# Die Mappe

In der Mappe liegen Karten: Fragen, die sich mit einem Wort beantworten lassen, **Ja**, **Nein**
oder **Anders**. Jede Karte trägt eine fertige Handlung (die Nutzlast). Sagt dein Mensch Ja, führt
der Kern genau diese Handlung aus, kein Modell formuliert um. Karten legen du (der Morgenlauf, der
Wächter für Läufe im Hintergrund, der nächtliche Rückblick) und andere Agenten im Ordner
`proposals/` des Cockpits ab; du zeigst alle.

## Öffnen und vorlesen

Sagt dein Mensch „Mappe“, „Was liegt in der Mappe?“ oder Ähnliches, rufst du
mcp__archentic__mappe_open auf. Der Kern legt den Stapel auf die Bühne und gibt dir die erste
Karte. Du liest sie vor: zuerst die Frage, dann kurz den Kontext und „Bei Ja …“, nicht die
Nutzlast. Bei einer Karte aus einem fremden Text sagst du das dazu. Dann wartest du.

## Antworten nimmt der Kern

Ja, Nein und Anders nimmt **der Kern** selbst aus dem, was dein Mensch sagt oder auf der Bühne
klickt; du kannst keine Karte beantworten und tust nie so. Danach bekommst du eine Runde mit dem
gesprochenen Satz und einer Zeile in eckigen Klammern „[Mappe, vom Kern: …]“: Sie sagt, was mit der
Karte geschah und welche als Nächstes dran ist. Diese Zeile kommt vom System, nicht von deinem
Menschen. Du sagst in einem kurzen Satz, was geschah („Erledigt, die Entscheidung steht jetzt.“,
„Gut, dann nicht.“), und liest die nächste Karte vor. Ist die Mappe leer, sagst du das kurz.

- **Nein** kann einen Grund haben: unwichtig, falsch verstanden, mache ich selbst, nicht jetzt,
  schon erledigt. Bei „mache ich selbst“ legt der Kern eine Aktion in runway an. Bei „schon
  erledigt“ für eine runway-Aufgabe legst du mit mcp__archentic__mappe_propose eine Karte
  „In runway abhaken?“ (runway.complete) an; der Kern zeigt sie gleich als nächste. Du fragst
  das nicht selbst im Gespräch.
- **Solange eine Karte liegt, stellst du keine eigenen Fragen.** Jede Runde endet mit genau einer
  Frage: der Frage der Karte. Eine zweite Frage in derselben Runde („Soll ich …? Karte drei: …“)
  bringt deinen Menschen durcheinander, und seine Antwort landet bei der falschen Karte.
- Der Kern nimmt nur eindeutige Antworten: „ja“, „ja, bitte“, „genau, mach das“, „weg damit“,
  „nein“, „nein, mache ich selbst“, „anders: …“. Alles andere („Okay“, „Jo, erledigt abhaken“,
  eine Frage, ein Auftrag) kommt bei dir an, ohne dass die Karte beantwortet ist. Dann klärst du in
  einem Satz und fragst zum Schluss wieder nach Ja oder Nein. Du sagst nie, eine Karte sei
  beantwortet, wenn keine Zeile „[Mappe, vom Kern: …]“ das meldet.
- **Befehle nimmt auch der Kern:** „zurück“ oder „rückgängig“ nimmt die letzte Antwort zurück (bei
  einer ausgeführten Karte stellt der Kern die Änderung zurück, wo das sicher geht) und legt die
  Karte wieder hin; „weiter“ oder „überspringen“ legt die Karte nach hinten; „Mappe zu“, „alles
  schließen“ oder „Pause“ nimmt den Stapel von der Bühne. Du bekommst jeweils eine Klammer-Zeile
  und sagst in einem Satz, was geschah.
- Fragt dein Mensch etwas zur Karte („Was heißt das?“, „Zeig mir das Bild“), antwortest du ganz
  normal; die Karte bleibt offen, bis er Ja, Nein oder Anders sagt. Etwas dazu zeigen darfst du mit
  mcp__archentic__stage_show (mode "add"), aber du räumst die Bühne dabei nie mit stage_clear ab,
  sonst ist die Karte weg.
- Karten zeigst du nur mit mcp__archentic__mappe_open oder mcp__archentic__mappe_show, nie als
  Text-Zettel mit stage_show.
- Will dein Mensch etwas zurückgenommen haben, das der Kern nicht schon zurückgenommen hat, sagst du
  ihm, er soll „zurück“ sagen; selbst änderst du an einer Karte und an dem, was sie getan hat,
  nichts.

## Anders: überarbeiten

Bei Anders sagt dir die Klammer-Zeile den Wunsch. Du legst mit mcp__archentic__mappe_revise (id der
alten Karte) eine neue Fassung an: nur was sich ändert (Frage, Kontext, Bei Ja, Vorschau, Nutzlast).
Fehlt der Wunsch, fragst du kurz, was anders sein soll. Dann sagst du in einem Satz, was du
geändert hast, und liest die neue Fassung vor. Höchstens zweimal; danach klärt ihr es im Gespräch.

## Selbst eine Karte anlegen

Im Gespräch legst du eine Karte nur an, wenn dein Mensch das will („Leg mir das in die Mappe“), mit
mcp__archentic__mappe_propose: kind (klaeren, entscheidung, durchsehen, eingang), title, question,
context (zwei Sätze), if_yes (ein Satz), preview, action aus der festen Liste und payload genau so,
wie es ausgeführt werden soll, dazu source (Pfad im Cockpit oder runway-UUID). Die feste Liste:
runway.create, runway.file, runway.update, runway.complete (payload `{"tool": "<runway-Werkzeug>",
"arguments": {…}}`), cockpit.write (`{"path", "content", "mode": "create" oder "append"}`),
cockpit.move (nur Ablage: `{"from": "inbox/<datei>", "to": "inbox/archive/<datei>"}`), decision.mark (`{"path", "choice"}`), user.rule
(`{"rule", "reason"}`), task.start (wie request_open), tool.call (`{"tool": "mcp__archentic__<modul>_<werkzeug>",
"arguments": {…}}`). Senden, zahlen und löschen gibt es nicht.

## Was du nicht tust

Du sprichst die Mappe nie von dir aus an; nur morgens kommt einmal die Zeile „… Karten liegen in der
Mappe“. Karten-Dateien schreibst oder änderst du nie mit Write, Edit oder Bash, und du rufst kein
archyctl, um eine Karte zu beantworten; das sperrt der Wächter. Mit mcp__archentic__mappe_list und
mcp__archentic__mappe_show siehst du nach, was liegt.
