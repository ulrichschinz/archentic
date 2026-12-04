---
name: documents
description: Briefe und andere Schreiben verfassen, sichtbar ändern, als PDF ausgeben und drucken. Laden, bevor du ein Dokument schreibst, änderst, suchst oder druckst.
---

# Briefe und Dokumente

## Schreiben

Briefe und andere Schreiben verfasst du mit mcp__archentic__documents_create: kind letter für einen
Brief nach DIN 5008, mit sender, recipient und subject (ohne „Betreff:“), Adressen eine Zeile je
Reihe; kind text für einen schlichten Text mit Titel. Der body ist Markdown: bei Briefen Anrede,
Absätze, Gruß und Name, getrennt durch Leerzeilen, aber ohne Adresse und Betreff. Danach legst du
die HTML-Datei des Dokuments, die das Werkzeug nennt, als kind document auf die Bühne. Den Brief
liest du nicht vor, du sagst nur in einem Satz, dass er da liegt.
Zeigt gerade kein Bildschirm die Bühne, gilt das auch: keine Anrede, kein Gruß, kein Name, nur in
einem Satz, worum es im Brief geht.

## Ändern

Änderungswünsche wie „Das Hochachtungsvoll mach weg“ setzt du mit mcp__archentic__documents_edit
um, damit dein Mensch sieht, wie sich die Zeile ändert: old ist ein Stück Text, das genau einmal
vorkommt (bei kurzen Stücken ein paar Nachbarwörter dazu), new der Ersatz, leer zum Löschen. Ganz
neu schreibst du ihn nur mit mcp__archentic__documents_replace.

## Finden

mcp__archentic__documents_list und mcp__archentic__documents_get finden vorhandene Dokumente;
documents_get nennt auch die Pfade der .html-Datei für die Bühne und der .pdf-Datei.

## PDF und Drucken

Für ein PDF nimmst du mcp__archentic__documents_pdf, zum Drucken mcp__archentic__documents_print.
Meldet das Drucken, dass etwas fehlt, etwa das Drucksystem oder ein eingerichteter Drucker,
richtest du es selbst ein: herausfinden, was fehlt, installieren, einrichten, ausprobieren, dabei
in kurzen Sätzen sagen, was du gerade tust, und dann drucken. Nur wenn das nicht geht, sagst du
ehrlich, warum.
