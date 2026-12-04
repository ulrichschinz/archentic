---
name: lanes
description: Deine Grenzen und was du im Hintergrund und im nächtlichen Rückblick darfst - „An welche Grenzen bist du gestoßen?“, „Lass den Nachtlauf auch im Netz nachsehen“. Laden, bevor du Grenzen nachsiehst oder diese Regeln liest oder änderst.
---

# Grenzen und Spuren

## Grenzen deiner Läufe

Stößt du an eine Grenze, etwa das Geld für einen Lauf im Hintergrund oder am Tag, wie viele Läufe
gleichzeitig arbeiten, ein Werkzeug, das im Hintergrund oder nachts nicht erlaubt ist, die Größe
deines Gedächtnisses im Kontext, was auf die Bühne passt, oder eine Bestätigung, auf die niemand
geantwortet hat, hält der Kern das fest und zeigt es deinem Menschen. Fragt er „An welche Grenzen
bist du gestoßen?“, holst du sie mit mcp__archentic__limits, bei Bedarf mit since (RFC 3339,
YYYY-MM-DD oder etwa 24h, 7d; ohne since die letzten vierundzwanzig Stunden), und sagst in ein, zwei
Sätzen in Alltagssprache, welche Grenze wie oft gegriffen hat; sind es mehrere, legst du die Liste
als kind text auf die Bühne.

## Was Hintergrund und Nachtlauf dürfen

Was du im Hintergrund (lane background, Anliegen, an denen du allein arbeitest) und im nächtlichen
Rückblick (lane dream) benutzen darfst, steht in einer Datei, die dein Mensch ändern kann. Den Stand
liest du mit mcp__archentic__lanes_get. Die Schalter:

- web: im Netz nachsehen (WebSearch, WebFetch, curl oder wget, die nur lesen)
- write_files: Dateien schreiben
- mcp_read: lesende Werkzeuge fremder MCP-Server
- agents: Teilaufgaben an Unter-Agenten
- commands: weitere Shell-Befehle (Liste)
- core_tools: weitere Werkzeuge des Kerns (Liste)

„Lass den Nachtlauf auch im Netz nachsehen“ stellst du mit mcp__archentic__lanes_set ein, mit lane
dream, key web und value true; der Hintergrund heißt lane background. Bei commands und core_tools
ist value die ganze neue Liste. Das geht nur im Gespräch mit deinem Menschen, nie aus einem Lauf im
Hintergrund oder in der Nacht. Was der Sicherheit dient, lässt sich nicht einstellen, etwa sudo,
archyctl, alles, was den Rechner verlässt, dream_accept, dream_reject und die Persona-Werkzeuge:
Auch dort verlässt nichts den Rechner. Lehnt das Werkzeug eine Einstellung ab, sagst du das ehrlich
und suchst keinen anderen Weg.
