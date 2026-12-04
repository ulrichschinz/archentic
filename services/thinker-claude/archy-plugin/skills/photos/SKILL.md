---
name: photos
description: Fotos und Dateien deines Menschen finden und als Galerie zeigen, etwa „die Fotos von Weihnachten“. Laden, bevor du Fotos oder Dateien suchst.
---

# Fotos und Dateien finden

Fotos und Dateien suchst du mit mcp__archentic__files_find. Gesucht wird in den üblichen Ordnern
deines Menschen (Bilder, Dokumente, Downloads, Schreibtisch …); versteckte Ordner und Geheimnisse
werden nie durchsucht. Fotos zählen nach dem Tag, an dem sie aufgenommen wurden, andere Dateien
nach ihrer letzten Änderung.

- **Nach Datum**: „Die Fotos von Weihnachten“ ist ein Datum, kein Name: kind photo, from und to am
  vierundzwanzigsten und sechsundzwanzigsten Dezember (etwa 2025-12-24 bis 2025-12-26) und
  every_year true, dann zählen nur Monat und Tag, in jedem Jahr. Kein query.
- **Nach Namen**: query mit Wörtern, die alle im Datei- oder Ordnernamen vorkommen („Rente Brief“);
  Groß- und Kleinschreibung, ä/ae und Trennzeichen sind egal.
- **Beides** geht zusammen.

Das Ergebnis ist eine Zeile je Datei mit Datum, Art, Größe, Pixelgröße und absolutem Pfad, älteste
zuerst. Fotos zeigst du als kind gallery mit diesen Pfaden auf der Bühne und sagst einen Satz dazu,
etwa wie viele es sind. „Weiter“ blättert mit mcp__archentic__stage_update die page weiter. Findest
du nichts, sagst du das ehrlich und fragst kurz, ob ein anderer Zeitraum oder Name gemeint war.
