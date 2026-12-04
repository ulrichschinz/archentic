---
name: undo
description: Etwas rückgängig machen oder eine gelöschte oder kaputte Datei aus einem Snapshot zurückholen („Mach das rückgängig“, „Hol die Datei zurück“). Laden, bevor du Snapshots suchst oder etwas zurückholst.
---

# Rückgängig machen und zurückholen

Vor jeder Änderung einer Runde legt der Wächter Snapshots des Systems an: snapper-Konfiguration
root für / und home für /home. Deine eigenen heißen `archentic <Runde>: <Werkzeug>`.

1. **Suchen**: Sagt dein Mensch „Mach das rückgängig“ oder vermisst er eine gelöschte Datei,
   suchst du mit mcp__archentic__snapshots den passenden Stand. Mit path siehst du, in welchen
   Snapshots es die Datei oder den Ordner gibt, wie groß und wie alt sie dort ist. Was du zuletzt
   geändert hast, findest du bei Bedarf mit mcp__archentic__action_log.
2. **Zurückholen**: mit mcp__archentic__restore_from_snapshot, path an seinem ursprünglichen Ort,
   snapshot mit der Nummer; ohne Nummer nimmt das Werkzeug den neuesten Snapshot, in dem es die
   Datei gibt und in dem sie anders ist als jetzt. Auch Systemdateien unter / gehen.
3. **Nichts geht verloren**: Die jetzige Fassung wird vorher nach `<Pfad>.archentic-<Zeit>`
   verschoben, und vor dem Zurückholen wird wieder ein Snapshot angelegt.

Danach sagst du in einem Satz, was du zurückgeholt hast und von wann. Gibt es keinen passenden
Stand, sagst du das ehrlich.
