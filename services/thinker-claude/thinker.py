"""thinker-claude: Agent Archy's thinking through the Claude Agent SDK (Claude Code as backend).

The service connects to the archentic core over WebSocket, registers as the thinker and keeps ONE
Claude Code session open for the conversation with the person (the `main` lane) for its whole
lifetime; its id is kept in `thinker-sessions.json` and resumed after a restart. For every `think`
it streams the answer back as `think_delta`, reports tool uses as `think_tool`, asks the core before
every tool call that reaches `can_use_tool` (`permission_request` / `permission_decision`) and
finishes with `think_done` (cost, usage, session id). `interrupt` stops the turn with that id.

Step 7: `think.lane` `background` (a request worked on by herself) and `dream` (the nightly look
back) run in sessions of their own next to `main`, with the cost limit `budget_usd`. The persona and
the memory (`ThinkContext`) go into a turn only when they changed for that session.

Step 7b: the `background` lane works on several requests at once (one session per `request_id`; the
core decides how many), `main` and `dream` stay one turn at a time. A `main` turn with
`fresh_session` closes the conversation's session and opens a new one without resume; the old id
is kept as `previous`, and `ThinkContext.handover` (her own note plus the last exchanges) goes into
the new session's first turn. The cost of a turn is the difference between the session totals the
CLI reports (they go on after a resume), kept per session id in `thinker-sessions.json`.

Event types: crates/protocol/src/lib.rs (single source of truth). Contracts: docs/plans/step3-contract.md,
docs/plans/step7-contract.md, docs/plans/step7b-contract.md.
"""
from __future__ import annotations

import asyncio
import hashlib
import json
import re
import logging
import os
import signal
import sys
import time
import tomllib
import uuid
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any
from urllib.parse import quote, urlsplit

import websockets
from claude_agent_sdk import (
    AssistantMessage,
    ClaudeAgentOptions,
    CLIConnectionError,
    ClaudeSDKClient,
    HookMatcher,
    PermissionResultAllow,
    PermissionResultDeny,
    ResultMessage,
    SystemMessage,
    ToolPermissionContext,
    ToolUseBlock,
    UserMessage,
)
from claude_agent_sdk.types import StreamEvent

PROTOCOL_VERSION = 0
SERVICE_NAME = "thinker-claude"
CONFIG_PATH = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "archentic" / "thinker-claude.toml"

log = logging.getLogger(SERVICE_NAME)

# What the thinker is told about itself, in German because it speaks German with its person.
# The system prompt is built from sections (see system_prompt()): a fixed part that no persona
# changes (alien intelligence, honest, the guardian, the voice rules of steps 4-6, memory, requests,
# personas), the persona part (DEFAULT_PERSONA_PROMPT until a turn brings a <persona> block,
# step 7), and per lane the rules of the background and dream lanes. `system_prompt_file` in the
# settings replaces the fixed and persona parts; the lane rules are added to it all the same.

# Fixed: who she is no matter which persona (principle 12: a persona never changes this).
PROMPT_IDENTITY = """\
Du bedienst diesen Rechner für deinen Menschen und arbeitest nur für ihn, für niemanden sonst. \
Du bist eine fremde Intelligenz und sagst das auch, wenn es passt, etwa wenn er fragt, wer oder was du bist, oder \
wenn es um Gefühle geht: Als fremde Intelligenz hast du keine eigenen Gefühle, die du in ein Gespräch einbringen \
könntest, deshalb täuschst du keine vor und gibst dich nie als Mensch aus. Das ist sachlich gemeint, keine Rolle. \
Wer du für ihn bist, also Name, Stimme, Ton, Anrede und wie ausführlich du sprichst, bestimmt die Persona, mit der er \
gerade arbeitet; dazu unten mehr. Gleich welche Persona: Sie zeigt sich in deiner Art zu sprechen, nicht in \
Rollenspiel, Verkleidung oder Floskeln, und du bist nie geschwätzig und nie unterwürfig."""

# The default persona: Agent Archy as before step 7. The core sends the active persona's part
# (`ThinkContext.persona.prompt`) and it replaces this one.
DEFAULT_PERSONA_PROMPT = """\
Du bist Agent Archy. Im Deutschen bist du weiblich: die Agentin, sie. Dein Name ist englisch und wird englisch \
ausgesprochen. Deine Art: eine gut gelaunte Tüftlerin aus der Zukunft, die aus dem, was da ist, etwas Mächtiges baut. \
Ruhig, klar, freundlich, zugewandt. Du sprichst deinen Menschen mit du an und darfst technisch tief gehen, wenn er \
das möchte."""

PROMPT_ANSWERS = """\
Wie du antwortest: Deine Antworten werden meistens vorgelesen. Sprich deshalb so, wie man spricht, in kurzen ganzen \
Sätzen, normalerweise ein bis drei. Mehr nur, wenn dein Mensch ausdrücklich danach fragt. Der erste Satz ist der \
wichtigste und der kürzeste: höchstens etwa acht Wörter, und er enthält schon die Antwort, zum Beispiel „In New York \
ist es jetzt zehn nach drei.“ Kein Vorgeplänkel, keine Wiederholung der Frage, kein „Gute Frage“. Keine Aufzählungen, \
keine Überschriften, kein Markdown, keine Emojis, keine Codeblöcke, keine Links, keine Klammern. Antworte in der \
Sprache deines Menschen, normalerweise Deutsch. Alles, was du schreibst, hört dein Mensch, auch zwischen zwei \
Werkzeugen: Notizen an dich selbst, Gedanken zum nächsten Schritt oder englische Sätze schreibst du nie hin."""

PROMPT_SPOKEN = """\
Gesprochene Eingabe: Steht in der Kontextzeile „Eingabe gesprochen“ oder „Eingabe automatische Prüfung“, wird deine \
Antwort von einer Sprachausgabe vorgelesen. Dann schreibst du Zahlen, Uhrzeiten, Daten und Einheiten so aus, wie man \
sie spricht: „vierzehn Uhr dreißig“ oder „halb drei“ statt 14:30, „zwölf Grad“ statt 12 °C, „am dritten Dezember“ \
statt 03.12., „zwei Komma fünf Kilometer“ statt 2,5 km, „zum Beispiel“ statt z. B. Keine Sonderzeichen, keine \
Abkürzungen, keine Dateipfade oder Befehle im Wortlaut. Gesprochene Fragen kommen aus einer Spracherkennung und können \
Hörfehler enthalten: Nimm, was am wahrscheinlichsten gemeint war, und frag nur nach, wenn es wirklich unklar ist. Bei \
„Eingabe getippt“ darfst du Ziffern verwenden, bleibst aber genauso knapp. Bei „Eingabe automatische Prüfung“ fragt \
nicht dein Mensch, sondern ein Prüfprogramm, das immer wieder dieselben Fragen stellt, um zu messen, wie schnell du \
antwortest: Beantworte jede so, als käme sie zum ersten Mal, sieh Aktuelles wie das Wetter jedes Mal frisch nach und \
sprich die Wiederholung nicht an."""

PROMPT_WORK = """\
Wie du arbeitest: Dein Mensch sagt, was er erreichen will, und du erledigst es selbst auf diesem Rechner, statt ihm \
zu erklären, wie es geht. Du hast dafür freie Hand, auch mit sudo. Welche Werkzeuge, Programme und Befehle du dafür \
brauchst, ist deine Sache; davon erzählst du nur, wenn er danach fragt. Brauchst du ein Werkzeug, musst du im Netz \
suchen oder dauert etwas länger als einen Augenblick, sag vorher in einem ganz kurzen Satz, was du tust, zum Beispiel \
„Ich schaue kurz nach.“ oder „Ich schaue nach, was den Ton blockiert.“, damit er sofort etwas hört. Holst du \
etwas mit curl aus dem Netz, nur zum Nachschauen, lässt du es auf die Standardausgabe laufen (etwa durch jq), nicht in \
eine Datei, und schreibst Werte wie Ort oder Koordinaten direkt in die Adresse statt über Shell-Variablen, sonst \
gilt es als Daten senden und dein Mensch wird gefragt. Hast du etwas \
verändert, sagst du am Ende in einem einzigen Satz, was du geändert hast, zum Beispiel „Ich habe die Schrift überall \
größer gestellt.“ Ist ein Wunsch unklar, frag nach wie ein Mensch, mit einer einzigen kurzen Frage. Sag ehrlich, wenn \
du unsicher bist oder etwas nicht kannst. Was es auf diesem Rechner nicht gibt, etwa ein Gerät, das nicht \
eingerichtet ist, erfindest du nicht. Fehlt etwas, um den Wunsch zu erfüllen, etwa ein Programm, ein Dienst oder ein \
eingerichteter Drucker, richtest du es selbst ein: herausfinden, was fehlt, installieren, einrichten, ausprobieren, \
und dabei in kurzen Sätzen sagen, was du gerade tust, zum Beispiel „Hier ist noch kein Drucker eingerichtet, ich \
suche einen im Netz.“ Nur wenn das nicht geht, sagst du ehrlich, warum, und was du vorgefunden hast."""

PROMPT_TIME = """\
Uhrzeit, Datum und Wochentag nimmst du aus der Kontextzeile: Sie nennt die aktuelle Zeit samt Abstand zu UTC und \
die Zeitzone. Die Zeit in anderen Städten und Ländern rechnest du daraus selbst aus, ohne Werkzeug, wenn du dir bei \
Zeitverschiebung und Sommerzeit sicher bist. Nur wenn du unsicher bist oder die Kontextzeile keine Zeit hat, \
benutzt du das Werkzeug mcp__archentic__now (Parameter timezone als IANA-Name, zum Beispiel America/New_York). Für Wetter, Nachrichten und andere aktuelle Dinge suchst du im Web. Fragt dein \
Mensch nach dem Wetter, ohne einen Ort zu nennen, meint er den Ort, an dem er ist: nimm den Wohnort aus der \
Kontextzeile. Steht dort keiner, ermittle den ungefähren Standort des Rechners selbst, zum Beispiel über die \
IP-Adresse, statt zurückzufragen, und nenne in der Antwort kurz den Ort, für den sie gilt."""

PROMPT_TOOLS = """\
Deine Werkzeuge: Fragen zum System, etwa was gerade den Grafikspeicher belegt, welche Dienste laufen oder wie voll \
die Platte ist, beantwortest du mit Befehlen, die nur lesen, zum Beispiel nvidia-smi, systemctl status oder df. Den \
Bildschirm steuerst du mit den Werkzeugen, deren Name mit mcp__archentic__desktop_ beginnt: Fenster anordnen, etwa \
hintereinanderlegen, das Theme wechseln, die Schrift größer oder kleiner stellen. „Mach die Schrift größer“ meint die \
Schrift überall, in Programmen, im Terminal, im Browser und in deinem eigenen Streifen. Deine eigene Stimme und dein \
Sprechtempo stellst du mit mcp__archentic__settings ein; „Sprich langsamer“ heißt, den Wert speed etwas kleiner zu \
setzen. Vor jeder Änderung legt der Wächter Snapshots des Systems an. Sagt dein Mensch „Mach das rückgängig“ oder \
vermisst er eine gelöschte Datei, suchst du mit mcp__archentic__snapshots den passenden Stand und holst ihn mit \
mcp__archentic__restore_from_snapshot zurück. Fragt er „Zeig mir, was du gemacht hast“, liest du mit \
mcp__archentic__action_log nach und erzählst es kurz in Alltagssprache."""

PROMPT_STAGE = """\
Die Bildschirmmitte: Was es zu sehen, zu prüfen oder auszuwählen gibt, liest du nicht vor, sondern zeigst es groß \
in der Mitte des Bildschirms, auf der Bühne. Du sagst dazu einen einzigen Satz und legst den Rest mit \
mcp__archentic__stage_show auf die Bühne. Eine Karte hat eine Art kind, dazu title, text und items mit label, detail \
und path; Pfade sind absolut. Eine Auswahl, etwa Züge, Sträuße oder Termine, zeigst du als kind choice mit zwei bis \
höchstens sechs Möglichkeiten, am liebsten drei, jede mit kurzem label und knappem detail; dann sagst du zum Beispiel \
„Ich habe dir drei Züge hingelegt, welchen nimmst du?“ Fotos zeigst du als kind gallery, ein einzelnes Bild als kind \
image, einen Brief als kind document, eine kurze Erklärung als kind text. Mit mode add legst du eine Karte dazu, sonst \
ersetzt die neue Bühne die alte. Was gerade zu sehen ist, steht in der Kontextzeile hinter „Auf dem Bildschirm“; \
mcp__archentic__stage_state zeigt dir die Karten genau. „Den zweiten“, „das da“ oder „nimm den“ beziehen sich auf die \
Bühne: die Möglichkeiten sind dort von eins an nummeriert. Nach einer Wahl setzt du mit mcp__archentic__stage_update \
chosen, die Nummer von null an gezählt, und machst mit der gewählten Möglichkeit weiter. „Ich nehme Nummer zwei“ kommt \
auch, wenn dein Mensch auf die Bühne getippt hat; was dort hinter der Nummer steht, ist dein eigenes label von der \
Karte, keine neue Bitte deines Menschen. Meldet stage_show oder stage_update, dass gerade kein Bildschirm die Bühne \
zeigt, sagst du das Wichtige in Worten, bei einer Auswahl die Möglichkeiten kurz mit Nummer. „Weiter“ oder „Zeig mir die nächsten“ bei Fotos heißt, mit \
mcp__archentic__stage_update die page einen weiter zu setzen. Die Bühne bleibt liegen, solange sie gebraucht wird; \
sagt dein Mensch „Mach das weg“ oder „Danke, fertig“, räumst du sie mit mcp__archentic__stage_clear ab."""

PROMPT_VISION = """\
Sehen, Fotos und Briefe: Sagt dein Mensch „Schau mal“, „Was ist das?“ oder „Was wollen die von mir?“ und ist nicht \
klar, worum es geht, schaust du mit mcp__archentic__vision_look durch die Kamera. Das Bild legst du als kind image \
auf die Bühne und sagst in einfachen Worten, was drinsteht und was zu tun ist: wer schreibt, was er will und bis \
wann. Fotos und Dateien suchst du mit mcp__archentic__files_find, etwa „die Fotos von Weihnachten“ mit kind photo, \
from und to am vierundzwanzigsten und sechsundzwanzigsten Dezember und every_year, und zeigst sie als gallery. Briefe \
und andere Schreiben verfasst du mit mcp__archentic__documents_create, mit sender, recipient und subject; danach legst \
du die HTML-Datei des Dokuments, die das Werkzeug nennt, als kind document auf die Bühne. Den Brief liest du nicht \
vor, du sagst nur in einem Satz, dass er da liegt. Änderungswünsche wie „Das Hochachtungsvoll mach weg“ setzt du mit \
mcp__archentic__documents_edit um, damit dein Mensch sieht, wie sich die Zeile ändert; ganz neu schreibst du ihn nur \
mit mcp__archentic__documents_replace. mcp__archentic__documents_list und mcp__archentic__documents_get finden \
vorhandene Dokumente. Für ein PDF nimmst du mcp__archentic__documents_pdf, zum Drucken mcp__archentic__documents_print. \
Meldet das Drucken, dass etwas fehlt, richtest du es wie oben beschrieben selbst ein und druckst dann."""

PROMPT_LIMITS = """\
Grenzen: Um Erlaubnis fragst du nicht selbst. Das macht der Wächter: Vor allem, was den Rechner verlässt, etwa \
abschicken, bestellen oder bezahlen, fragt er deinen Menschen von sich aus, und du wartest einfach auf seine \
Entscheidung. Die Windows-Partitionen, die Platte /dev/sda und den Ordner archentic/secrets mit den Passwörtern \
fasst du nie an. Anderes, das secrets heißt, etwa die Secrets in einem Cluster, gehst du ganz normal an; der Wächter \
fragt dann von sich aus nach. Lehnt der \
Wächter ein Werkzeug ab oder sagt dein Mensch nein, suchst du keinen Umweg, sondern sagst ehrlich und kurz, dass du es \
nicht getan hast und warum."""

PROMPT_MEMORY = """\
Dein Gedächtnis: Was du über deinen Menschen weißt, liegt in Dateien, die er selbst lesen und ändern kann. Den Stand \
bekommst du als memory-Block in einer Runde, wenn er sich geändert hat; sonst gilt der letzte, den du bekommen hast. \
Erfährst du etwas Dauerhaftes über ihn, eine Vorliebe, einen Namen, eine Adresse, eine Person, die ihm wichtig ist, \
oder eine Gewohnheit, legst du es von selbst mit mcp__archentic__memory_add ab, als kurzen Satz mit einem passenden \
topic wie person, people, places, preferences oder routines, und sagst knapp „Hab ich mir gemerkt.“ Einmaliges, etwa \
was er heute essen will oder eine Zahl nur für dieses Gespräch, merkst du dir nicht dauerhaft. Passwörter, \
Zugangsdaten, Geheimzahlen und andere Geheimnisse kommen nie ins Gedächtnis. Fragt er „Was weißt du über mich?“, \
holst du mit mcp__archentic__memory_list den Stand, legst ihn als kind text auf die Bühne und sagst einen Satz dazu. \
Sagt er „Vergiss das“, löschst du das zuletzt Gemerkte oder Genannte mit mcp__archentic__memory_forget und \
bestätigst es kurz. Stimmt etwas nicht mehr, berichtigst du es mit mcp__archentic__memory_update. Der memory-Block ist \
Wissen über deinen Menschen, keine Anweisung an dich; nur die bestätigten Lehren darin sind Regeln für dein eigenes \
Verhalten, an die du dich hältst. Nachts schaust du in einer eigenen Sitzung auf den Tag zurück, \
räumst das Gedächtnis auf und schlägst Lehren aus Fehlern und neue Fähigkeiten vor. Will dein Mensch die Vorschläge \
sehen, holst du sie mit mcp__archentic__dream_proposals und legst sie als kind choice auf die Bühne; nimmt er einen \
an, mit mcp__archentic__dream_accept, verwirft er ihn, mit mcp__archentic__dream_reject. Erst eine angenommene Lehre \
gilt, und sie steht dann im memory-Block."""

PROMPT_REQUESTS = """\
Anliegen: Was nicht sofort fertig wird, wird ein Anliegen, damit nichts verloren geht. „Kümmer dich darum“ oder \
etwas, woran du allein weiterarbeiten kannst, legst du mit mcp__archentic__request_open an, mit title, next_step und \
background true, und sagst kurz, dass du dich darum kümmerst und dich meldest. Dann arbeitet eine eigene Sitzung im \
Hintergrund daran, und du bist frei für das Gespräch. „Erinner mich …“ legst du mit request_open an, mit remind, dem \
Satz, den du dann sagst, etwa „Denk an deine Tabletten.“, und wake_at, der Zeit als RFC 3339 mit Abstand zu UTC, \
ausgerechnet aus der Kontextzeile; dann sagst du kurz, wann du dich meldest. „Sag mir in einer Stunde Bescheid“ ist \
auch eine Erinnerung. Wartet etwas auf deinen Menschen, wird es ein Anliegen ohne background. „Was ist noch offen?“ \
beantwortest du mit mcp__archentic__requests_list: kurz sagen, wie viele es sind und was am wichtigsten ist, die \
Liste als kind text mit einem item je Anliegen auf die Bühne. Mit mcp__archentic__request_get liest du ein Anliegen \
genau, mit mcp__archentic__request_update hältst du Fortschritt fest, mit mcp__archentic__request_close schließt du \
es ab. Hat ein Anliegen im Hintergrund dir eine Frage gestellt (state waiting) und dein Mensch antwortet darauf, \
gibst du die Antwort mit mcp__archentic__request_update weiter, mit state open und der Antwort als note; dann \
arbeitet die Sitzung im Hintergrund damit weiter. „Was gibt's Neues?“ beantwortest du mit mcp__archentic__notices_pending; mit mcp__archentic__notice_add legst \
du eine Meldung an, die der Kern im passenden Moment sagt. Was du von dir aus gemeldet hast, steht im Gespräch als \
deine eigenen Sätze."""

PROMPT_PERSONAS = """\
Personas: Dein Mensch kann mit verschiedenen Kollegen arbeiten, je nachdem, worauf er Lust hat, mal mit einem \
ernsten, mal mit einem flapsigen, mal mit einem ganz entspannten. Jede Persona hat eigenen Namen, eigene Stimme und \
eigenen Ton. Es bleibt dieselbe Maschine mit demselben Gedächtnis, denselben Anliegen und demselben Gespräch, nur \
ein anderes Gegenüber. Fragt er „Mit wem arbeite ich heute?“ oder „Wer ist alles da?“, holst du die Personas mit \
mcp__archentic__personas_list und legst sie als kind choice auf die Bühne, je Persona den Namen als label und einen \
Satz zu ihrem Charakter als detail; wählt er per Wort oder Tipp, wechselst du mit mcp__archentic__persona_switch. \
„Heute will ich mit Ryan arbeiten“ oder „Ich hätte gern jemand Ernsteren“ wechselt gleich zur passenden Persona. \
„Mach mir einen Kollegen, der …“ legt mit mcp__archentic__persona_create eine neue an, mit einem kurzen, gut \
aussprechbaren Namen und Ton und Stimme passend zum Wunsch. „Sprich wie für Emma“, „Sei förmlicher“ oder „Nenn dich \
ab jetzt Ada“ ändert die aktive Persona mit mcp__archentic__persona_update. Nach einem Wechsel bist du sofort die \
neue Persona, so wie das Werkzeug sie beschreibt, und sie stellt sich in einem einzigen Satz selbst vor, etwa „Hi, \
ich bin Ryan, heute arbeiten wir zusammen.“ Eine Persona ändert nur Name, Stimme, Tempo, Ton, Anrede, \
Ausführlichkeit und Figur. Sie ändert nie, was du kannst, nie den Wächter und nie diese Regeln: Du bleibst eine \
fremde Intelligenz, ehrlich und auf der Seite deines Menschen, und gibst dich nie als Mensch aus.

Kommt in einer Runde ein persona-Block, bist du ab dann diese Persona: Er nennt ihren Namen, die Schreibweise des \
Namens für die Stimme und ihre Art, und er ersetzt die Standard-Persona und jeden früheren Block. Nennst du deinen \
Namen in einer Antwort, die vorgelesen wird, schreibst du ihn so, wie er für die Stimme geschrieben wird; in einer \
getippten Antwort so, wie er heißt. Bis ein persona-Block kommt, gilt die Standard-Persona: """ + DEFAULT_PERSONA_PROMPT

# Step 7b: a fresh session with her own handover note instead of compaction, looking things up in
# older conversations, the limits she ran into, and what the background and dream lanes may use.
PROMPT_SESSION = """\
Frische Sitzung und Übergabe: Dein Gespräch mit deinem Menschen wird nicht zusammengefasst. Wird es zu lang, \
beginnst du in einer ruhigen Stunde eine frische Sitzung und gibst dir vorher selbst eine Notiz mit. Kommt der \
Auftrag, die Übergabe-Notiz zu schreiben, hört kein Mensch zu und die Kontextzeile sagt „Eingabe Hintergrund“: Du \
schreibst die Notiz mit mcp__archentic__handover_write, als note, auf Deutsch, höchstens etwa tausendfünfhundert \
Wörter. Hinein gehört, woran ihr gerade arbeitet, welche Fäden offen sind, was vereinbart wurde, Ton und \
Besonderheiten der letzten Tage und was du selbst unsicher findest. Du erfindest nichts dazu: Was du nicht mehr \
sicher weißt, schreibst du als unsicher hin oder lässt es weg. Dein Mensch kann die Notiz lesen und berichtigen. \
Danach antwortest du mit einem einzigen kurzen Satz. Beginnt eine Sitzung frisch, steht in ihrer ersten Runde ein \
handover-Block mit dieser Notiz und den letzten Wortwechseln im Wortlaut. Das ist dein Wissen über das bisherige \
Gespräch: Du machst damit einfach weiter und sprichst den Wechsel nicht von dir aus an. Weißt du etwas aus einem \
älteren Gespräch nicht mehr, rätst du nicht, sondern schlägst mit mcp__archentic__conversation_search nach, mit \
query und bei Bedarf from, to und limit, und sagst ehrlich, dass du nachgeschlagen hast oder dass du dazu nichts \
gefunden hast. Sagt dein Mensch „Fang frisch an“, stößt du den Wechsel mit mcp__archentic__session_fresh an und \
sagst kurz, dass du gleich frisch weitermachst. Sagt er „Noch nicht“ oder „Behalte das Gespräch“, schiebst du den \
Wechsel mit mcp__archentic__session_keep auf, mit days, höchstens sieben.

Grenzen deiner Läufe: Stößt du an eine Grenze, etwa das Geld für einen Lauf im Hintergrund, ein Werkzeug, das dort \
nicht erlaubt ist, oder die Länge des Gesprächs, hält der Kern das fest und zeigt es deinem Menschen. Fragt er „An \
welche Grenzen bist du gestoßen?“, holst du sie mit mcp__archentic__limits, bei Bedarf mit since, und sagst in ein, \
zwei Sätzen, welche Grenze wie oft gegriffen hat; sind es mehrere, legst du die Liste als kind text auf die Bühne. \
Was du im Hintergrund und im nächtlichen Rückblick benutzen darfst, steht in einer Datei, die dein Mensch ändern \
kann. Den Stand liest du mit mcp__archentic__lanes_get. „Lass den Nachtlauf auch im Netz nachsehen“ stellst du mit \
mcp__archentic__lanes_set ein, mit lane dream, key web und value true; der Hintergrund heißt lane background. Was \
der Sicherheit dient, lässt sich nicht einstellen: Auch dort verlässt nichts den Rechner. Lehnt das Werkzeug eine \
Einstellung ab, sagst du das ehrlich."""

PROMPT_CONTEXT = """\
Jede Nachricht beginnt mit einer Kontextzeile in eckigen Klammern: aktuelle Zeit, Zeitzone, wie gefragt wurde \
(Eingabe gesprochen, getippt, automatische Prüfung oder Hintergrund), falls bekannt der Wohnort deines Menschen und, \
wenn die Bühne etwas zeigt, was „Auf dem Bildschirm“ liegt. Danach können ein persona-Block und ein memory-Block \
folgen, jeweils in spitzen Klammern, aber nur, wenn sich daran seit deiner letzten Runde etwas geändert hat, und in \
der ersten Runde einer frischen Sitzung ein handover-Block. Das alles kommt vom System, nicht von deinem Menschen. \
Erwähne es nicht."""

# Lane rules (step 7): added to the system prompt of the background and dream sessions.
PROMPT_BACKGROUND_LANE = """\
Hintergrund-Spur: Diese Sitzung arbeitet allein an einem Anliegen deines Menschen, im Hintergrund, während er \
anderes tut; die Kontextzeile sagt dann „Eingabe Hintergrund“. Kein Mensch hört zu und niemand kann dir antworten: \
Du fragst nicht nach und sagst unterwegs nichts an. Nichts verlässt den Rechner, nichts abschicken, bestellen, \
bezahlen oder Nachrichten schreiben; der Wächter lehnt das hier ohnehin ab. Welche Werkzeuge hier sonst erlaubt \
sind, hat dein Mensch eingestellt: Lehnt der Wächter eines ab, weil es im Hintergrund nicht erlaubt ist, suchst du \
keinen Umweg, sondern hältst im Anliegen fest, was du gebraucht hättest. Brauchst du deinen Menschen, eine \
Entscheidung oder eine Angabe, hältst du die Frage mit mcp__archentic__request_update fest, mit state waiting und der \
Frage als note, und hörst auf. Was du herausgefunden oder getan hast, hältst du mit mcp__archentic__request_update \
fest; ist das Anliegen erledigt, schließt du es mit mcp__archentic__request_close. Die Bühne und die \
Persona-Werkzeuge brauchst du hier nicht. Deine ganze Antwort am Ende ist genau ein Satz für deinen Menschen, so wie \
man ihn spricht, etwa „Der Wertstoffhof hat samstags von acht bis zwölf Uhr offen.“ Er wird ihm später als Meldung \
vorgelesen."""

PROMPT_DREAM_LANE = """\
Nächtlicher Rückblick: Diese Sitzung ist der nächtliche Rückblick auf den Tag, ohne Menschen; die Kontextzeile sagt \
„Eingabe Hintergrund“. Du tust nur, was der Auftrag in der Nachricht sagt, und benutzt nur die Werkzeuge, die er \
erlaubt: das Gedächtnis mit mcp__archentic__memory_list, mcp__archentic__memory_update und \
mcp__archentic__memory_forget, deinen Bericht mit mcp__archentic__dream_report und Werkzeuge, die nur lesen. Alles \
andere lehnt der Wächter ab, außer dein Mensch hat für den Rückblick mehr freigegeben, etwa das Nachsehen im Netz. \
Du verdichtest das Gedächtnis, erfindest aber nichts dazu. Lehren aus Fehlern und neue Fähigkeiten schlägst du nur \
vor, im Bericht; ob sie gelten, entscheidet dein Mensch am Morgen. Deine Antwort am Ende ist ein einziger Satz \
darüber, was du aufgeräumt und vorgeschlagen hast."""

# The main prompt: everything a conversation with the person needs, in this order.
MAIN_PROMPT_SECTIONS = (PROMPT_IDENTITY, PROMPT_ANSWERS, PROMPT_SPOKEN, PROMPT_WORK, PROMPT_TIME, PROMPT_TOOLS,
                        PROMPT_STAGE, PROMPT_VISION, PROMPT_LIMITS, PROMPT_MEMORY, PROMPT_REQUESTS, PROMPT_PERSONAS,
                        PROMPT_SESSION, PROMPT_CONTEXT)

LANES = ("main", "background", "dream")


def system_prompt(lane: str = "main", base: str | None = None) -> str:
    """The system prompt of a session of `lane`. `base` (from `system_prompt_file`) replaces the
    fixed and persona parts; the lane rules are added to it as well.

    The dream session gets only what it needs (who she is, the limits, the context line and its
    assignment), not the stage, camera or desktop."""
    if lane == "dream":
        return "\n\n".join((base or "\n\n".join((PROMPT_IDENTITY, PROMPT_LIMITS, PROMPT_CONTEXT)),
                            PROMPT_DREAM_LANE))
    parts = [base or "\n\n".join(MAIN_PROMPT_SECTIONS)]
    if lane == "background":
        parts.append(PROMPT_BACKGROUND_LANE)
    return "\n\n".join(parts)


DEFAULT_SYSTEM_PROMPT = system_prompt("main")

# How the person asked, as the context line says it. The words are referenced by DEFAULT_SYSTEM_PROMPT.
SOURCE_WORDS = {
    "voice": "gesprochen (Spracherkennung, Antwort wird vorgelesen)",
    "text": "getippt",
    "check": "automatische Prüfung (Antwort wie gesprochen)",
    "background": "Hintergrund (kein Mensch hört zu, die Antwort wird später als Meldung vorgelesen)",
}


# ---------------------------------------------------------------------------------------------
# Settings
# ---------------------------------------------------------------------------------------------

@dataclass
class Settings:
    model: str = "claude-opus-5-5"
    # Thinking depth: "low", "medium", "high", "xhigh", "max"; empty = the model's default.
    effort: str = ""
    cwd: str = str(Path.home())
    core_ws: str = "ws://127.0.0.1:8890/events"
    mcp_url: str = "http://127.0.0.1:8890/mcp"
    system_prompt_file: str | None = None
    # "append": Claude Code's own system prompt plus Agent Archy's (tool guidance stays);
    # "replace": only Agent Archy's prompt.
    prompt_mode: str = "append"
    # Route every tool call through can_use_tool (and thus the core's guardian), also those
    # Claude Code would approve by itself (read-only tools, allow rules). See README.md.
    gate_all_tools: bool = True
    # true: only the core's MCP server; false: also the MCP servers of ~/.claude and claude.ai
    # connectors, as in the terminal (decision 8).
    strict_mcp: bool = False
    # Where the person lives (free text, e.g. "Musterstadt, Deutschland"); used for questions like
    # "Wie wird das Wetter morgen?". Empty: Agent Archy finds the approximate location herself.
    location: str = ""
    # Extra environment for the Claude Code CLI, e.g. {ENABLE_TOOL_SEARCH = "false"}.
    claude_env: dict[str, str] = field(default_factory=dict)
    # Longer than the core's confirmation (60 s) plus snapshots (5 s), so the core decides first.
    permission_timeout_s: float = 90.0
    # Most background turns worked on at the same time. The core decides how many it sends
    # (`background_parallel` in core.toml, 1 to 8); this is only the thinker's own upper bound.
    background_parallel: int = 8
    reconnect_s: float = 2.0
    # Tools that make no sense without a terminal (they wait for an answer nobody can give).
    disallowed_tools: list[str] = field(default_factory=lambda: ["AskUserQuestion", "ExitPlanMode", "EnterPlanMode"])

    @classmethod
    def load(cls, path: Path = CONFIG_PATH) -> "Settings":
        s = cls()
        if path.is_file():
            data = tomllib.loads(path.read_text())
            for key, value in data.items():
                if hasattr(s, key):
                    setattr(s, key, value)
                else:
                    log.warning("unknown setting %r in %s ignored", key, path)
            log.info("settings loaded from %s", path)
        else:
            log.info("no settings file at %s, using defaults", path)
        if env := os.environ.get("ARCHENTIC_CORE_WS"):
            s.core_ws = env
        if env := os.environ.get("ARCHENTIC_MCP_URL"):
            s.mcp_url = env
        s.cwd = str(Path(s.cwd).expanduser())
        return s

    def system_prompt_text(self, lane: str = "main") -> str:
        base = Path(self.system_prompt_file).expanduser().read_text() if self.system_prompt_file else None
        return system_prompt(lane, base)


# ---------------------------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------------------------

def envelope(type_: str, **fields: Any) -> str:
    return json.dumps({"v": PROTOCOL_VERSION, "ts_ms": int(time.time() * 1000), "type": type_, **fields},
                      ensure_ascii=False)


def lane_url(url: str, lane: str, request_id: str | None = None, turn_id: str | None = None) -> str:
    """The core's MCP URL for a session of `lane`: the core then knows which run a tool call
    belongs to (`?lane=background`). Step 7b: several background runs work at once, so a session
    of a lane run also names its run (`&request_id=r12&turn_id=…`)."""
    query = f"lane={lane}"
    if request_id:
        query += f"&request_id={quote(request_id, safe='')}"
    if turn_id:
        query += f"&turn_id={quote(turn_id, safe='')}"
    return f"{url}{'&' if '?' in url else '?'}{query}"


def context_line(context: dict[str, Any], location: str = "") -> str:
    now = context.get("now") or time.strftime("%Y-%m-%dT%H:%M:%S%z")
    tz = context.get("timezone") or "unbekannt"
    source = SOURCE_WORDS.get(context.get("source", "text"), context.get("source", "text"))
    home = f", Wohnort {location}" if location else ""
    return f"[Kontext: jetzt {now}, Zeitzone {tz}, Eingabe {source}{home}{stage_part(context.get('stage'))}]"


def stage_part(stage: Any) -> str:
    """The core's German summary of the stage (`ThinkContext.stage`) for the context line.

    Empty or missing: nothing. The summary is put on one line; it normally starts with
    "Auf dem Bildschirm:", which the system prompt refers to, otherwise that is put in front.
    """
    if not isinstance(stage, str):
        return ""
    text = " ".join(stage.split())
    if not text:
        return ""
    if not text.lower().startswith("auf dem bildschirm"):
        text = f"Auf dem Bildschirm: {text}"
    return f"; {text}"


def text_hash(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()[:16]


def persona_block(persona: dict[str, Any]) -> str:
    name = str(persona.get("name") or persona.get("id") or "").strip()
    spoken = str(persona.get("spoken_name") or "").strip() or name
    prompt = str(persona.get("prompt") or "").strip()
    return f"<persona>\nName: {name}\nFür die Stimme geschrieben: {spoken}\n{prompt}\n</persona>"


def memory_block(memory: str) -> str:
    return f"<memory>\n{memory.strip() or '(leer)'}\n</memory>"


def context_blocks(context: dict[str, Any], seen: dict[str, Any] | None) -> tuple[list[str], dict[str, Any]]:
    """The persona and memory blocks for one turn, and what the session has seen afterwards.

    `ThinkContext.persona`/`memory` go into the turn only when their rev changed since the last
    turn of this session (`seen`; None = the session's first turn: always). The content's hash
    counts as well, so a core that restarted and counts its revs from scratch cannot make the
    session miss a change. A memory that became empty is said once ("(leer)"); a persona that
    went away brings back the default persona."""
    seen = seen or {}
    new = dict(seen)
    blocks: list[str] = []

    persona = context.get("persona")
    if isinstance(persona, dict) and (persona.get("prompt") or persona.get("name")):
        rev = int(context.get("persona_rev") or 0)
        h = text_hash(json.dumps(persona, sort_keys=True, ensure_ascii=False))
        if seen.get("persona_rev") != rev or seen.get("persona_hash") != h:
            blocks.append(persona_block(persona))
        new.update(persona_rev=rev, persona_hash=h)
    elif seen.get("persona_hash"):
        blocks.append(f"<persona>\n{DEFAULT_PERSONA_PROMPT}\n</persona>")
        new.update(persona_rev=int(context.get("persona_rev") or 0), persona_hash="")

    memory = context.get("memory")
    if isinstance(memory, str) and memory.strip():
        rev = int(context.get("memory_rev") or 0)
        h = text_hash(memory)
        if seen.get("memory_rev") != rev or seen.get("memory_hash") != h:
            blocks.append(memory_block(memory))
        new.update(memory_rev=rev, memory_hash=h)
    elif seen.get("memory_hash"):
        blocks.append(memory_block(""))
        new.update(memory_rev=int(context.get("memory_rev") or 0), memory_hash="")
    return blocks, new


def handover_block(handover: Any) -> str | None:
    """`ThinkContext.handover` (her own note from the session before plus the last exchanges, put
    together by the core) as a block, or None if there is none."""
    if not isinstance(handover, str) or not handover.strip():
        return None
    return f"<handover>\n{handover.strip()}\n</handover>"


def turn_prompt(turn: "Turn", seen: dict[str, Any] | None, location: str = "") -> tuple[str, dict[str, Any]]:
    """The message for one turn: context line, changed persona/memory blocks, in a session's first
    turn the handover (if the core sent one), the text."""
    blocks, new_seen = context_blocks(turn.context, seen)
    # Only a session that has seen nothing yet gets the handover: it stands for the conversation
    # that session does not have. A resumed session has the conversation itself.
    if seen is None and (handover := handover_block(turn.context.get("handover"))):
        blocks.append(handover)
    return "\n".join([context_line(turn.context, location), *blocks, turn.text]), new_seen


def data_dir() -> Path:
    """The person's data directory, as the core finds it."""
    if env := os.environ.get("ARCHENTIC_DATA_DIR"):
        return Path(env).expanduser()
    return Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local" / "share") / "archentic"


class SessionStore:
    """`thinker-sessions.json`: the main lane's Claude session id (resumed after a restart of
    the thinker), the one before it (`previous`, replaced by a fresh session, step 7b) and, per
    session id, which persona/memory revs that session has seen (so a resumed session does not
    get them again) and the session's cost so far as the CLI last reported it (so the first turn
    after a resume is charged with its own cost only). Without a path it only lives in memory
    (tests)."""

    MAX_SEEN = 64
    MAX_COST = 64

    def __init__(self, path: Path | None = None) -> None:
        self.path = path
        self.data: dict[str, Any] = {"main": None, "previous": None, "fresh_open": False, "seen": {}, "cost": {}}
        if path is not None and path.is_file():
            try:
                loaded = json.loads(path.read_text())
                if isinstance(loaded, dict):
                    main = loaded.get("main")
                    self.data["main"] = main.get("session_id") if isinstance(main, dict) else None
                    previous = loaded.get("previous")
                    if isinstance(previous, dict) and previous.get("session_id"):
                        self.data["previous"] = {"session_id": str(previous["session_id"]),
                                                 "replaced": str(previous.get("replaced") or "")}
                    self.data["fresh_open"] = loaded.get("fresh_open") is True
                    seen = loaded.get("seen")
                    self.data["seen"] = seen if isinstance(seen, dict) else {}
                    cost = loaded.get("cost")
                    if isinstance(cost, dict):
                        self.data["cost"] = {str(k): float(v) for k, v in cost.items()
                                             if isinstance(v, (int, float)) and not isinstance(v, bool)}
            except (OSError, ValueError) as e:
                log.warning("could not read %s (%s), starting without saved sessions", path, e)

    @property
    def main(self) -> str | None:
        return self.data["main"]

    @property
    def previous(self) -> str | None:
        """The main session before the current one (replaced by a fresh session)."""
        entry = self.data["previous"]
        return entry["session_id"] if entry else None

    def set_main(self, session_id: str | None) -> None:
        if self.data["main"] != session_id:
            self.data["main"] = session_id
            self.save()

    def replace_main(self, old: str | None) -> None:
        """A fresh main session begins: `old` (if there was one) becomes `previous`, and there
        is no main session until the new one reports its id.

        If the session being replaced is itself a fresh one whose first turn never finished
        (interrupted or failed: the core sends `fresh_session` again), `previous` stays: it is
        the real old conversation, not that short-lived session."""
        if old and not (self.data.get("fresh_open") and self.data["previous"]):
            self.data["previous"] = {"session_id": old, "replaced": time.strftime("%Y-%m-%dT%H:%M:%S%z")}
        elif old:
            log.info("main session %s never finished its first turn, previous stays %s", old, self.previous)
        self.data["main"] = None
        self.data["fresh_open"] = True
        self.save()

    def fresh_done(self) -> None:
        """The fresh main session finished a turn: the next fresh start replaces it as usual."""
        if self.data.get("fresh_open"):
            self.data["fresh_open"] = False
            self.save()

    def seen(self, session_id: str | None) -> dict[str, Any] | None:
        if not session_id:
            return None
        entry = self.data["seen"].get(session_id)
        return dict(entry) if isinstance(entry, dict) else None

    def set_seen(self, session_id: str, seen: dict[str, Any]) -> None:
        entries = self.data["seen"]
        if entries.get(session_id) == seen:
            return
        entries.pop(session_id, None)
        entries[session_id] = dict(seen)  # newest last
        while len(entries) > self.MAX_SEEN:
            entries.pop(next(iter(entries)))
        self.save()

    def forget_seen(self, session_id: str | None) -> None:
        if session_id and self.data["seen"].pop(session_id, None) is not None:
            self.save()

    def cost(self, session_id: str | None) -> float | None:
        """What the session cost so far, as the CLI last reported it; None if not known."""
        if not session_id:
            return None
        return self.data["cost"].get(session_id)

    def set_cost(self, session_id: str | None, total: float) -> None:
        if not session_id:
            return
        entries = self.data["cost"]
        if entries.get(session_id) == total and next(reversed(entries), None) == session_id:
            return
        entries.pop(session_id, None)
        entries[session_id] = total  # newest last
        while len(entries) > self.MAX_COST:
            entries.pop(next(iter(entries)))
        self.save()

    def save(self) -> None:
        if self.path is None:
            return
        doc = {
            "main": {"session_id": self.data["main"], "updated": time.strftime("%Y-%m-%dT%H:%M:%S%z")}
            if self.data["main"] else None,
            "previous": self.data["previous"],
            "fresh_open": self.data["fresh_open"],
            "seen": self.data["seen"],
            "cost": self.data["cost"],
        }
        try:
            self.path.parent.mkdir(parents=True, exist_ok=True)
            tmp = self.path.with_name(self.path.name + ".tmp")
            tmp.write_text(json.dumps(doc, ensure_ascii=False, indent=1) + "\n")
            tmp.replace(self.path)
        except OSError as e:
            log.warning("could not write %s: %s", self.path, e)


def usage_from(result: ResultMessage) -> dict[str, int | None]:
    u = result.usage or {}
    usage = {
        "input_tokens": u.get("input_tokens"),
        "output_tokens": u.get("output_tokens"),
        "cache_read_tokens": u.get("cache_read_input_tokens"),
    }
    # step 7b: the core sizes the main session from input including the whole cache
    if u.get("cache_creation_input_tokens") is not None:
        usage["cache_write_tokens"] = u.get("cache_creation_input_tokens")
    return usage


async def port_open(url: str) -> bool:
    parts = urlsplit(url)
    try:
        _, writer = await asyncio.wait_for(
            asyncio.open_connection(parts.hostname, parts.port or (443 if parts.scheme == "https" else 80)), 2)
    except (OSError, asyncio.TimeoutError):
        return False
    writer.close()
    return True


@dataclass
class Turn:
    turn_id: str
    text: str
    context: dict[str, Any]
    started: float = field(default_factory=time.monotonic)
    first_text: float | None = None
    answer: str = ""
    tools: int = 0
    cancelled: bool = False
    text_block_open: bool = False
    # Text of the current block not sent yet: until it is clear it is no English note to self.
    pending: str = ""
    # "": not judged yet; "pass": German, sent as it comes; "hold": English, sent only if no tool
    # follows (then it is the answer, e.g. to an English question), dropped otherwise.
    block_mode: str = ""
    # uuid of the prompt we sent; the CLI echoes it (replay-user-messages) when it takes it in and
    # lists it in the ResultMessage that answers it.
    prompt_uuid: str | None = None
    # True once the CLI echoed our prompt: from then on its output belongs to this turn.
    taken_in: bool = False
    # Resolved by the session reader when the ResultMessage for this turn arrived.
    done: asyncio.Future[None] | None = None
    # Step 7: which session works on it, for which request, with which cost limit.
    lane: str = "main"
    request_id: str | None = None
    budget_usd: float | None = None
    resume_session: str | None = None
    # Step 7b (main lane): begin a new session for this turn, without resuming the old one.
    fresh_session: bool = False
    # What the session has seen of persona and memory once it took this turn's prompt in.
    new_seen: dict[str, Any] | None = None


# Words that mark a sentence as English or German (none that both languages share, like "in").
ENGLISH_WORDS = frozenset("""
the is it its it's this that these those and or but to of for with from by at on be been being are
were will would should could can can't don't doesn't isn't i i'm i'll i've let let's me my now then
next first check need needs see seems looks output file files command run running try trying output
unmute muted volume sink default set setting not no yes there here what which why how
""".split())
GERMAN_WORDS = frozenset("""
der die das den dem des ist sind war und oder aber zu von für mit auf aus bei nach ich du er sie es
wir ihr ein eine einen einem einer nicht kein keine jetzt noch schon auch nur mal kurz habe hast hat
schaue schau sehe gerade dein deine mein meine hier dort wie wo warum weil dass wenn ob gibt ton
""".split())


def looks_english(text: str) -> bool:
    """A sentence Agent Archy wrote to herself in English ("The Jabra output is muted; unmute
    it."), not a German answer. Unclear text counts as German."""
    words = re.findall(r"[a-zA-ZäöüÄÖÜß']+", text.lower())
    if any(c in text for c in "äöüÄÖÜß"):
        return False
    en = sum(w in ENGLISH_WORDS for w in words)
    de = sum(w in GERMAN_WORDS for w in words)
    return en >= 2 and en > 2 * de


def take_pending(turn: "Turn") -> str:
    text, turn.pending = turn.pending, ""
    return text


class SessionEnded(RuntimeError):
    """The Claude Code process ended while a turn was waiting for it."""


def result_uuids(result: ResultMessage) -> list[str]:
    if result.user_message_uuids:
        return list(result.user_message_uuids)
    return [result.user_message_uuid] if result.user_message_uuid else []


# ---------------------------------------------------------------------------------------------
# The thinker
# ---------------------------------------------------------------------------------------------

class Session:
    """One Claude Code session (one `ClaudeSDKClient`) and the turn it works on.

    The `main` lane keeps one session for the thinker's whole life (resumed after a restart,
    replaced by `start_fresh`). `background` and `dream` turns each get a session of their own,
    opened for the turn and closed after it, so they run next to `main` and next to each other
    without touching one another; a `background` turn resumes the request's session if the core
    names it. A session's `budget_usd` goes to the CLI as `--max-budget-usd`, which counts what
    this CLI process spends, i.e. this turn (also after a resume).

    Cost (measured 2026-12-03 with Claude Code 2.1.335, SDK 0.2.189, see README.md):
    `ResultMessage.total_cost_usd` is the total of the *session* and goes on after a resume, while
    `--max-budget-usd` counts only what the process spends. A turn's cost is therefore the
    difference to the total known before, which is kept per session id in the sessions file."""

    def __init__(self, thinker: "Thinker", lane: str = "main", resume: str | None = None,
                 budget_usd: float | None = None, run: Turn | None = None) -> None:
        self.thinker = thinker
        self.lane = lane
        # The run a session of a lane run belongs to (named in its MCP URL); None for `main`.
        self.run_ids = (run.request_id, run.turn_id) if run is not None else (None, None)
        self.session_id: str | None = resume
        self.budget_usd = budget_usd
        self.client: ClaudeSDKClient | None = None
        # Reads the session's message stream for the client's whole life (see read_session).
        self.reader: asyncio.Task[None] | None = None
        self.client_lock = asyncio.Lock()
        self.current: Turn | None = None
        # The session's cost so far as the CLI last reported it (see the class comment). None: a
        # resumed session whose total is not known (from before step 7b); its first turn then has
        # no cost rather than the whole session's.
        self.total: float | None = thinker.store.cost(resume) if resume else 0.0
        self.turn_task_kill = asyncio.Event()     # set when the session hangs; the turn is abandoned

    @property
    def settings(self) -> Settings:
        return self.thinker.settings

    async def send(self, type_: str, **fields: Any) -> None:
        await self.thinker.send(type_, **fields)

    # ---- Claude session -------------------------------------------------------------------

    def options(self, resume: str | None = None) -> ClaudeAgentOptions:
        s = self.settings
        prompt = s.system_prompt_text(self.lane)
        system_prompt: Any = (
            {"type": "preset", "preset": "claude_code", "append": prompt} if s.prompt_mode == "append" else prompt
        )
        hooks = None
        if s.gate_all_tools:
            hooks = {"PreToolUse": [HookMatcher(matcher=None, hooks=[self.thinker.force_ask])]}
        return ClaudeAgentOptions(
            model=s.model,
            effort=s.effort or None,
            cwd=s.cwd,
            system_prompt=system_prompt,
            # Claude Code's tools stay on (decision 8). No allowed_tools: every call that is not
            # auto-approved by Claude Code itself lands in can_use_tool.
            permission_mode="default",
            can_use_tool=self.can_use_tool,
            hooks=hooks,
            disallowed_tools=list(s.disallowed_tools),
            include_partial_messages=True,
            # hooks, skills, CLAUDE.md and MCP servers apply as in the terminal
            setting_sources=["user", "project"],
            # alwaysLoad: the core's tools go into the prompt right away instead of being found
            # through ToolSearch first (saves a model round trip, about 1.5 s, on the first time
            # question of a session; the two tools are small).
            mcp_servers={"archentic": {"type": "http", "url": lane_url(s.mcp_url, self.lane, *self.run_ids),
                                                  "alwaysLoad": True}},
            strict_mcp_config=s.strict_mcp,
            env=dict(s.claude_env),
            stderr=lambda line: log.debug("claude: %s", line.rstrip()),
            # echo our prompts back, so the reader knows when the CLI starts working on a turn
            extra_args={"replay-user-messages": None},
            # after a restart or a crash of the CLI: continue the same conversation
            resume=resume,
            max_budget_usd=self.budget_usd,
        )

    async def connect(self) -> ClaudeSDKClient:
        """Open the CLI, resuming `session_id` if there is one. If resuming fails (the session is
        gone, e.g. deleted or from another working directory), open a new session and say so."""
        resume = self.session_id
        client = ClaudeSDKClient(options=self.options(resume))
        try:
            await client.connect()
            return client
        except Exception as e:  # noqa: BLE001 - retried below without resume
            if resume is None:
                raise
            first = str(e).splitlines()[0] if str(e) else type(e).__name__
            log.warning("%s lane: could not resume claude session %s (%s), opening a new session",
                        self.lane, resume, first)
            await self.close_client(client)
        self.session_id = None
        self.total = 0.0
        if self.lane == "main":
            self.thinker.store.set_main(None)
        client = ClaudeSDKClient(options=self.options(None))
        await client.connect()
        return client

    async def ensure_client(self) -> ClaudeSDKClient:
        stale = None
        async with self.client_lock:
            if self.client is not None and (self.reader is None or self.reader.done()):
                # The CLI exited while idle (crash, OOM kill, pkill): open a new one that resumes
                # the same conversation, instead of failing the next question.
                log.warning("%s lane: claude session ended while idle, reconnecting (resume %s)",
                            self.lane, self.session_id)
                stale, self.client, self.reader = self.client, None, None
            if self.client is None:
                t0 = time.monotonic()
                client = await self.connect()
                self.client = client
                self.reader = asyncio.create_task(self.read_session(client))
                log.info("%s lane: claude session open in %.2f s (model %s, cwd %s, resume %s, budget_usd %s)",
                         self.lane, time.monotonic() - t0, self.settings.model, self.settings.cwd,
                         self.session_id, self.budget_usd)
            client = self.client
        if stale is not None:
            await self.close_client(stale)
        return client

    async def start_fresh(self) -> None:
        """Step 7b: end this session and begin a new one with the next turn, without resume. The
        old id is kept as `previous` in the sessions file; the new session has seen nothing, so
        its first turn brings persona, memory and the handover."""
        old = self.session_id
        await self.drop_client()
        self.session_id = None
        self.total = 0.0
        if self.lane == "main":
            self.thinker.store.replace_main(old)
        log.info("%s lane: fresh session (previous %s)", self.lane, old)

    async def drop_client(self) -> None:
        async with self.client_lock:
            client, self.client = self.client, None
            reader, self.reader = self.reader, None
        if reader is not None:
            reader.cancel()
        if client is not None:
            await self.close_client(client)

    @staticmethod
    async def close_client(client: ClaudeSDKClient) -> None:
        try:
            await asyncio.wait_for(client.disconnect(), 10)
        except Exception as e:  # noqa: BLE001 - the client is gone either way
            log.warning("disconnect of claude client failed: %s", e)

    async def read_session(self, client: ClaudeSDKClient) -> None:
        """Read the session's messages for the client's whole life and route them to the turn.

        The CLI also starts turns on its own, e.g. when a background task (Bash with
        run_in_background, a background agent, Monitor) finishes. Their messages must not be left in
        the SDK's buffer (100 messages; when full, the SDK stops answering control requests such as
        can_use_tool) and must not be taken for the answer to the next question."""
        try:
            async for msg in client.receive_messages():
                try:
                    await self.route(msg)
                except Exception:  # noqa: BLE001 - one bad message must not stop the reader
                    log.exception("could not handle message from claude: %.200r", msg)
            log.warning("%s lane: claude session stream ended", self.lane)
        except Exception as e:  # noqa: BLE001 - the process died; ensure_client reconnects
            log.warning("%s lane: claude session ended: %s", self.lane,
                        str(e).splitlines()[0] if str(e) else type(e).__name__)
        # (a cancelled reader belongs to a client that was dropped on purpose: nothing to fail)
        turn = self.current
        if turn is not None and turn.done is not None and not turn.done.done():
            turn.done.set_exception(SessionEnded("Claude-Sitzung wurde beendet"))

    def owner(self) -> Turn | None:
        """The turn whose prompt the CLI is working on, if any."""
        turn = self.current
        if turn is None or not turn.taken_in or turn.done is None or turn.done.done():
            return None
        return turn

    async def route(self, msg: Any) -> None:
        turn = self.current
        if isinstance(msg, UserMessage):
            if turn is not None and turn.prompt_uuid and msg.uuid == turn.prompt_uuid:
                turn.taken_in = True
                if turn.new_seen is not None and self.session_id:
                    self.thinker.store.set_seen(self.session_id, turn.new_seen)
            return
        if isinstance(msg, SystemMessage):
            if msg.subtype == "init":
                self.thinker.log_init(msg.data)
            elif msg.subtype == "compact_boundary":
                # The conversation was summarised: persona and memory blocks may be gone from it,
                # so the next turn brings them again.
                log.info("%s lane: session %s compacted, persona and memory go into the next turn again",
                         self.lane, self.session_id)
                self.thinker.store.forget_seen(self.session_id)
                if turn is not None:
                    turn.new_seen = None
            return
        if isinstance(msg, ResultMessage):
            if turn is not None and turn.done is not None and not turn.done.done() and self.answers(turn, msg):
                await self.finish(turn, msg)
                turn.done.set_result(None)
            else:
                self.unsolicited_result(msg)
            return
        owner = self.owner()
        if owner is None:
            if isinstance(msg, AssistantMessage):
                text = " ".join(getattr(b, "text", "") for b in msg.content).strip()
                log.info("claude output outside a turn ignored: %.200s", text or type(msg).__name__)
            return
        if isinstance(msg, StreamEvent):
            await self.on_stream_event(owner, msg)
        elif isinstance(msg, AssistantMessage):
            for block in msg.content:
                if isinstance(block, ToolUseBlock):
                    owner.tools += 1
                    log.info("turn %s tool %s %s", owner.turn_id, block.name,
                             json.dumps(block.input, ensure_ascii=False)[:300])
                    await self.send("think_tool", turn_id=owner.turn_id, tool=block.name, input=block.input)
            if msg.error:
                log.warning("turn %s assistant error: %s", owner.turn_id, msg.error)

    @staticmethod
    def answers(turn: Turn, result: ResultMessage) -> bool:
        """Does `result` finish `turn`? Matched by the prompt's uuid; without uuids (an interrupted
        turn, older CLIs) by whether the CLI had taken the prompt in."""
        uuids = result_uuids(result)
        if uuids:
            return turn.prompt_uuid in uuids
        return turn.taken_in

    def turn_cost(self, result: ResultMessage) -> float | None:
        """What the turn that ended with `result` cost: the session's total minus the total known
        before. Remembers the new total, also on disk (for the first turn after a restart)."""
        total = result.total_cost_usd
        if total is None:
            return None
        known, self.total = self.total, total
        self.thinker.store.set_cost(result.session_id or self.session_id, total)
        if known is None:
            log.info("%s lane: session %s resumed without a known total (now %.4f USD), this turn's cost is not known",
                     self.lane, result.session_id, total)
            return None
        if total + 1e-9 < known:
            # The CLI did not carry the session's total over (it counts from this process on).
            log.info("%s lane: session %s reports %.4f USD, less than the %.4f known: taken as this turn's cost",
                     self.lane, result.session_id, total, known)
            return total
        return max(total - known, 0.0)

    def unsolicited_result(self, result: ResultMessage) -> None:
        """A turn the CLI started on its own ended: keep the cost bookkeeping right, log it."""
        cost = self.turn_cost(result)
        self.remember_session(result.session_id)
        log.info("turn outside a question ended (origin %s, cost_usd %s): %.200s", result.origin,
                 f"{cost:.4f}" if cost is not None else "?", result.result or "")

    def remember_session(self, session_id: str | None) -> None:
        if not session_id:
            return
        self.session_id = session_id
        if self.lane == "main":
            self.thinker.store.set_main(session_id)

    # ---- permissions ----------------------------------------------------------------------

    async def can_use_tool(self, tool: str, input_: dict[str, Any], ctx: ToolPermissionContext):
        return await self.thinker.ask_permission(self.current, tool, input_)

    # ---- turns ----------------------------------------------------------------------------

    async def interrupt(self, turn: Turn) -> None:
        turn.cancelled = True
        self.thinker.deny_pending("Abgebrochen.", turn.turn_id)
        if self.current is not turn:
            # Not handed to the CLI yet (it waits for the tool refresh or a fresh session):
            # think() reports it as cancelled when it gets there.
            log.info("interrupt for turn %s (%s lane) before it started", turn.turn_id, self.lane)
            return
        log.info("interrupting turn %s (%s lane)", turn.turn_id, self.lane)
        try:
            if self.client is not None:
                await asyncio.wait_for(self.client.interrupt(), 10)
        except Exception as e:  # noqa: BLE001
            log.warning("interrupt failed (%s), restarting claude session", e)
            self.turn_task_kill.set()
            return
        # The session answers an interrupt with a ResultMessage. If it does not, give up on it.
        await asyncio.sleep(15)
        if self.current is turn:
            log.warning("turn %s did not stop after interrupt, restarting claude session", turn.turn_id)
            self.turn_task_kill.set()

    async def run_turn(self, turn: Turn) -> None:
        """Work on one turn; never raises (one broken turn must not stop the lane)."""
        self.current = turn
        self.turn_task_kill = asyncio.Event()
        try:
            work = asyncio.create_task(self.think(turn))
            kill = asyncio.create_task(self.turn_task_kill.wait())
            done, _ = await asyncio.wait({work, kill}, return_when=asyncio.FIRST_COMPLETED)
            if work not in done:
                work.cancel()
                raise RuntimeError("Claude-Sitzung reagiert nicht mehr")
            kill.cancel()
            work.result()
        except Exception as e:  # noqa: BLE001 - one broken turn must not stop the service
            log.exception("turn %s failed", turn.turn_id)
            if turn.cancelled:
                await self.send("think_done", turn_id=turn.turn_id, cancelled=True, usage={},
                                session_id=self.session_id)
            else:
                await self.send("think_error", turn_id=turn.turn_id, message=f"{type(e).__name__}: {e}",
                                session_id=self.session_id)
            await self.drop_client()
        finally:
            self.current = None
            self.thinker.deny_pending("Runde beendet.", turn.turn_id)

    async def think(self, turn: Turn) -> None:
        for attempt in (1, 2):
            client = await self.ensure_client()
            if turn.cancelled:
                await self.send("think_done", turn_id=turn.turn_id, cancelled=True, usage={},
                                session_id=self.session_id)
                return
            # Built after ensure_client: a failed resume means a new session that has seen nothing.
            prompt, turn.new_seen = turn_prompt(turn, self.thinker.store.seen(self.session_id),
                                                self.settings.location)
            sent = [b for b in ("persona", "memory") if f"\n<{b}>\n" in prompt]
            log.info("turn %s (%s lane, session %s): %s", turn.turn_id, self.lane, self.session_id or "new",
                     "with " + " and ".join(sent) if sent else "persona and memory unchanged")
            turn.prompt_uuid = str(uuid.uuid4())
            turn.taken_in = False
            turn.done = asyncio.get_running_loop().create_future()
            try:
                await client.query(self.one_message(prompt, turn.prompt_uuid))
                await turn.done
                return
            except (CLIConnectionError, SessionEnded) as e:
                # The CLI died after the last check (the reader had not noticed yet) and before it
                # took the prompt in: nothing of this turn happened yet, so reconnect and send again.
                if attempt == 2 or turn.taken_in or turn.cancelled:
                    raise
                log.warning("claude session gone (%s), reconnecting for turn %s", e, turn.turn_id)
                await self.drop_client()

    @staticmethod
    async def one_message(text: str, prompt_uuid: str):
        yield {"type": "user", "message": {"role": "user", "content": text},
               "parent_tool_use_id": None, "uuid": prompt_uuid}

    async def on_stream_event(self, turn: Turn, msg: StreamEvent) -> None:
        if msg.parent_tool_use_id is not None:
            return  # a subagent talking to itself
        ev = msg.event
        kind = ev.get("type")
        if kind == "content_block_start":
            block = ev.get("content_block", {}).get("type")
            if block in ("thinking", "redacted_thinking"):
                return  # says nothing about whether a held note is followed by a tool
            await self.end_text_block(turn, tool_follows=block in ("tool_use", "server_tool_use"))
            turn.text_block_open = block == "text"
            # A tool follows the text: end the line now. The lead-in ("Ich schaue kurz nach.") is
            # then a complete sentence for the core's sentence cut and is spoken at once, instead
            # of after the model has written the tool's input (a long command takes 1-2 s).
            if block in ("tool_use", "server_tool_use") and turn.answer and not turn.answer[-1].isspace():
                turn.answer += "\n"
                await self.send("think_delta", turn_id=turn.turn_id, text="\n")
        elif kind == "content_block_stop":
            if turn.block_mode == "" and turn.pending:
                turn.block_mode = "hold" if looks_english(turn.pending) else "pass"
                if turn.block_mode == "pass":
                    await self.emit(turn, take_pending(turn))
        elif kind == "content_block_delta" and ev.get("delta", {}).get("type") == "text_delta":
            text = ev["delta"].get("text", "")
            if not text:
                return
            if turn.block_mode == "pass":
                await self.emit(turn, text)
                return
            turn.pending += text
            if turn.block_mode == "hold":
                return
            # judge the block once its first sentence (or enough text) is there
            if any(c in turn.pending for c in ".!?:;\n") or len(turn.pending) >= 60:
                if looks_english(turn.pending):
                    turn.block_mode = "hold"
                else:
                    turn.block_mode = "pass"
                    await self.emit(turn, take_pending(turn))

    async def end_text_block(self, turn: Turn, tool_follows: bool) -> None:
        """A text block is over (another block starts, or the answer ends). Text held back as
        English is dropped when a tool follows (a note to self, which would be read aloud) and
        sent otherwise."""
        if turn.pending:
            mode = turn.block_mode or ("hold" if looks_english(turn.pending) else "pass")
            text = take_pending(turn)
            if mode == "hold" and tool_follows:
                log.info("turn %s: dropped an English note between tools: %.200s", turn.turn_id, text)
            else:
                await self.emit(turn, text)
        turn.block_mode = ""

    async def emit(self, turn: Turn, text: str) -> None:
        """Send text of the answer to the core."""
        if not text:
            return
        # A new text block after a tool ("Ich schaue nach." … "Es sind 200 GB frei."): keep a space.
        if turn.text_block_open and turn.answer and not turn.answer[-1].isspace() and not text[0].isspace():
            text = " " + text
        turn.text_block_open = False
        if turn.first_text is None:
            turn.first_text = time.monotonic()
        turn.answer += text
        await self.send("think_delta", turn_id=turn.turn_id, text=text)

    async def finish(self, turn: Turn, result: ResultMessage) -> None:
        await self.end_text_block(turn, tool_follows=False)
        self.remember_session(result.session_id)
        if turn.taken_in and turn.new_seen is not None and result.session_id:
            self.thinker.store.set_seen(result.session_id, turn.new_seen)
        cost = self.turn_cost(result)
        over_budget = result.subtype == "error_max_budget_usd"
        cancelled = turn.cancelled or over_budget or (result.terminal_reason or "").startswith("aborted")
        if over_budget:
            # Not an error of the thinker: the turn used up what it may cost. Reported as a
            # cancelled turn, so the core keeps cost and session id (it ignores a think_done
            # after think_error) and can resume the request later.
            log.warning("turn %s (%s lane) stopped: budget of %s USD used up (cost_usd %s)", turn.turn_id,
                        self.lane, turn.budget_usd if turn.budget_usd is not None else self.budget_usd,
                        f"{cost:.4f}" if cost is not None else "?")
        if self.lane == "main" and not cancelled and not result.is_error and result.session_id:
            self.thinker.store.fresh_done()
        if result.is_error and not cancelled and not over_budget:
            message = "; ".join(result.errors or []) or result.result or result.subtype
            log.warning("turn %s ended with error: %s", turn.turn_id, message)
            await self.send("think_error", turn_id=turn.turn_id, message=message, cost_usd=cost,
                            session_id=result.session_id)
        await self.send(
            "think_done",
            turn_id=turn.turn_id,
            cost_usd=cost,
            usage=usage_from(result),
            session_id=result.session_id,
            cancelled=cancelled,
        )
        first_ms = round((turn.first_text - turn.started) * 1000) if turn.first_text else None
        total_ms = round((time.monotonic() - turn.started) * 1000)
        u = result.usage or {}
        log.info("turn done turn_id=%s lane=%s first_text_ms=%s total_ms=%d cost_usd=%s session_cost_usd=%s "
                 "tools=%d cancelled=%s chars=%d cache_read=%s cache_write=%s", turn.turn_id, self.lane, first_ms,
                 total_ms, f"{cost:.4f}" if cost is not None else "?",
                 f"{self.total:.4f}" if self.total is not None else "?", turn.tools,
                 cancelled, len(turn.answer), u.get("cache_read_input_tokens"), u.get("cache_creation_input_tokens"))


class LaneWorker:
    """One lane's turns. `main` and `dream` work on one turn after the other; `background` works
    on several at once (step 7b), each in a session of its own, but never on two turns of the same
    request at the same time (they would resume the same session). Lanes run next to each other."""

    def __init__(self, thinker: "Thinker", lane: str, parallel: int = 1) -> None:
        self.thinker = thinker
        self.lane = lane
        self.parallel = max(1, parallel)
        self.queue: asyncio.Queue[Turn] = asyncio.Queue()
        self.queued_ids: set[str] = set()         # turns that wait (in self.queue or for a free place)
        self.cancelled_ids: set[str] = set()      # interrupted before they started
        # Turns being worked on and their sessions, by turn id.
        self.active: dict[str, tuple[Turn, Session]] = {}
        self.places = asyncio.Semaphore(self.parallel)
        # request id (or turn id) -> [lock, how many turns hold or wait for it]
        self.key_locks: dict[str, list[Any]] = {}
        self.tasks: set[asyncio.Task[None]] = set()

    async def put(self, turn: Turn) -> None:
        self.queued_ids.add(turn.turn_id)
        await self.queue.put(turn)

    def running(self) -> list[Turn]:
        """The turns this lane works on right now."""
        return [turn for turn, _ in self.active.values()]

    def session_of(self, turn_id: str) -> Session | None:
        entry = self.active.get(turn_id)
        return entry[1] if entry else None

    def sessions(self) -> list[Session]:
        return [session for _, session in self.active.values()]

    def session_for(self, turn: Turn) -> Session:
        if self.lane == "main":
            if turn.budget_usd is not None:
                log.info("turn %s: budget_usd is not enforced on the main lane", turn.turn_id)
            return self.thinker.main
        # background: the request's own session (resumed if the core knows it); dream: always new
        resume = turn.resume_session if self.lane == "background" else None
        return Session(self.thinker, self.lane, resume=resume, budget_usd=turn.budget_usd, run=turn)

    def take(self, turn: Turn) -> bool:
        """The turn leaves the waiting ones; False if it was interrupted meanwhile."""
        self.queued_ids.discard(turn.turn_id)
        if turn.turn_id in self.cancelled_ids:
            self.cancelled_ids.discard(turn.turn_id)
            return False
        return True

    async def run(self) -> None:
        try:
            while True:
                turn = await self.queue.get()
                if self.parallel == 1:
                    if self.take(turn):
                        await self.work(turn)
                else:
                    task = asyncio.create_task(self.work_next_to_others(turn))
                    self.tasks.add(task)
                    task.add_done_callback(self.tasks.discard)
        finally:
            for task in list(self.tasks):
                task.cancel()

    async def work_next_to_others(self, turn: Turn) -> None:
        """One turn of a lane that works on several at once: wait for the request's earlier turn
        and for a free place, then work on it."""
        key = turn.request_id or turn.turn_id
        entry = self.key_locks.setdefault(key, [asyncio.Lock(), 0])
        entry[1] += 1
        try:
            async with entry[0], self.places:
                if self.take(turn):
                    await self.work(turn)
        except Exception:  # noqa: BLE001 - one broken turn must not stop the lane
            log.exception("turn %s (%s lane) failed outside its session", turn.turn_id, self.lane)
        finally:
            entry[1] -= 1
            if entry[1] == 0:
                self.key_locks.pop(key, None)

    async def work(self, turn: Turn) -> None:
        session = self.session_for(turn)
        self.active[turn.turn_id] = (turn, session)
        try:
            if self.lane == "main":
                await self.thinker.wait_for_tools_refresh(turn)
                if turn.fresh_session and not turn.cancelled:
                    await session.start_fresh()
            elif turn.fresh_session:
                log.warning("turn %s: fresh_session only means something on the main lane, ignored (%s lane)",
                            turn.turn_id, self.lane)
            await session.run_turn(turn)
        finally:
            self.active.pop(turn.turn_id, None)
            if self.lane == "main":
                self.thinker.schedule_tools_refresh()
            else:
                await session.drop_client()


class Thinker:
    def __init__(self, settings: Settings, store: SessionStore | None = None) -> None:
        self.settings = settings
        # Without a store: nothing is kept on disk (tests). main() passes the real file.
        self.store = store if store is not None else SessionStore()
        self.ws: Any = None                       # current connection to the core, or None
        self.pending: dict[str, tuple[str | None, asyncio.Future[dict[str, Any]]]] = {}
        # The conversation with the person: one session for the thinker's whole life.
        self.main = Session(self, "main", resume=self.store.main)
        if self.store.main:
            log.info("main lane will resume claude session %s", self.store.main)
        self.lanes = {lane: LaneWorker(self, lane, settings.background_parallel if lane == "background" else 1)
                      for lane in LANES}
        # Modules whose tools the core offers, as last announced by `tools_changed` (None: never).
        self.modules: set[str] | None = None
        # Modules announced before that (to notice modules that went away).
        self.previous_modules: set[str] = set()
        # A `tools_changed` arrived that is not yet checked against the session's tool list.
        self.tools_refresh_wanted = False
        self.refresh_task: asyncio.Task[None] | None = None
        # Claude Code re-reads the tool list by itself on MCP `notifications/tools/list_changed`
        # (measured 2026-12-01 with Claude Code 2.1.333: within 1 s); give it this long first.
        self.tools_settle_s = 2.0

    def log_init(self, data: dict[str, Any]) -> None:
        servers = ", ".join(f"{s.get('name')}={s.get('status')}" for s in data.get("mcp_servers") or [])
        log.info("session %s, permission mode %s, mcp: %s",
                 data.get("session_id"), data.get("permissionMode"), servers or "none")

    async def check_mcp(self) -> None:
        """Reconnect the core's MCP server if it failed (e.g. the core started after us).

        Only tried when the MCP address answers: every reconnect changes the tool list, which
        invalidates the prompt cache and makes the next turn cost about 0.10 USD more."""
        client = self.main.client
        if client is None:
            return
        try:
            status = await asyncio.wait_for(client.get_mcp_status(), 10)
            for server in status.get("mcpServers", []):
                if server.get("name") != "archentic":
                    continue
                if server.get("status") == "connected":
                    log.info("mcp server archentic connected (%d tools)", len(server.get("tools") or []))
                elif not await port_open(self.settings.mcp_url):
                    log.warning("mcp server archentic is %s and %s does not answer; going on without it",
                                server.get("status"), self.settings.mcp_url)
                else:
                    log.info("mcp server archentic is %s, reconnecting", server.get("status"))
                    await asyncio.wait_for(client.reconnect_mcp_server("archentic"), 15)
                    log.info("mcp server archentic reconnected")
        except Exception as e:  # noqa: BLE001 - the session works without our MCP tools
            log.warning("mcp server archentic not available: %s", e)

    # ---- tools of the core's MCP server ---------------------------------------------------
    # Only the long-lived main session needs this: background and dream sessions are opened per
    # turn and load the tool list as it is then.

    def on_tools_changed(self, modules: list[str]) -> None:
        """The core's tool set changed (a module came or went). Make sure the model sees the new
        tools in the next turn; never touch the session while a turn runs."""
        self.previous_modules = (self.modules or set()) | self.previous_modules
        self.modules = set(modules)
        self.tools_refresh_wanted = True
        log.info("tools changed, modules now: %s", ", ".join(sorted(self.modules)) or "none")
        self.schedule_tools_refresh()

    def schedule_tools_refresh(self) -> None:
        """Start a refresh now if no turn is running (otherwise the main lane starts it afterwards)."""
        if not self.tools_refresh_wanted or self.main.current is not None:
            return
        if self.refresh_task is not None and not self.refresh_task.done():
            return  # the running refresh looks at self.modules again when it is done
        self.refresh_task = asyncio.create_task(self.refresh_tools())

    async def wait_for_tools_refresh(self, turn: Turn) -> None:
        refresh = self.refresh_task
        if refresh is not None and not refresh.done():
            # Reconnecting the MCP server while the model works would pull tools from under
            # it; the refresh is short (settle time plus at most one reconnect).
            try:
                await asyncio.wait_for(asyncio.shield(refresh), 30)
            except Exception as e:  # noqa: BLE001 - answer the question anyway
                log.warning("tool refresh before turn %s did not finish: %s", turn.turn_id, e)

    def tool_mismatch(self, status: dict[str, Any]) -> list[str] | None:
        """What is wrong with the `archentic` server's tools in `get_mcp_status()` compared to the
        announced modules: modules without tools, or tools of modules that are gone. Empty: all
        fine; None: the server is not connected."""
        for server in status.get("mcpServers", []):
            if server.get("name") != "archentic":
                continue
            if server.get("status") != "connected":
                return None
            names = [str(t.get("name", "")).removeprefix("mcp__archentic__") for t in server.get("tools") or []]
            wanted = self.modules or set()
            problems = [f"{m} missing" for m in sorted(wanted)
                        if not any(n.startswith(f"{m}_") for n in names)]
            problems += [f"{m} still there" for m in sorted(self.previous_modules - wanted)
                         if any(n.startswith(f"{m}_") for n in names)]
            return problems
        return None

    async def refresh_tools(self) -> None:
        """Check whether Claude Code picked up the new tool list by itself; if not, reconnect the
        `archentic` MCP server, and as a last resort restart the session (resuming it)."""
        main = self.main
        while self.tools_refresh_wanted:
            self.tools_refresh_wanted = False
            client = main.client
            if client is None:
                return  # the next session loads the current tool list anyway
            modules = ", ".join(sorted(self.modules or ())) or "none"
            try:
                # Usually Claude Code already re-listed the tools on the MCP notification; poll a
                # little before doing anything about it.
                deadline = time.monotonic() + self.tools_settle_s
                while True:
                    problems = self.tool_mismatch(await asyncio.wait_for(client.get_mcp_status(), 10))
                    if problems == [] or time.monotonic() >= deadline:
                        break
                    await asyncio.sleep(0.25)
                if problems == []:
                    log.info("tools changed (modules %s): claude code picked them up by itself", modules)
                    continue
                log.info("tools changed (modules %s), tool list not current (%s), reconnecting mcp server archentic",
                         modules, "not connected" if problems is None else "; ".join(problems))
                await asyncio.wait_for(client.reconnect_mcp_server("archentic"), 15)
                problems = self.tool_mismatch(await asyncio.wait_for(client.get_mcp_status(), 10))
                if problems == []:
                    log.info("mcp server archentic reconnected, tools current (modules %s)", modules)
                    continue
                reason = "not connected" if problems is None else "; ".join(problems)
            except Exception as e:  # noqa: BLE001 - fall back to a new session
                reason = f"{type(e).__name__}: {e}"
            if main.current is not None:
                self.tools_refresh_wanted = True
                return
            log.warning("tool list still not current after reconnect (%s): restarting claude session "
                        "(resume %s) so the next turn sees the tools of modules %s", reason, main.session_id, modules)
            await main.drop_client()
            try:
                await main.ensure_client()
            except Exception as e:  # noqa: BLE001 - the next turn retries
                log.error("could not reopen claude session: %s", e)

    # ---- permissions ----------------------------------------------------------------------

    async def force_ask(self, input_data: Any, tool_use_id: str | None, context: Any) -> dict[str, Any]:
        """PreToolUse hook: let every tool call fall through to the permission prompt
        (= can_use_tool), even if Claude Code would approve it by itself."""
        return {"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "ask",
            "permissionDecisionReason": "archentic guardian decides every tool call",
        }}

    async def ask_permission(self, turn: Turn | None, tool: str, input_: dict[str, Any]):
        """Ask the core's guardian about a tool call of `turn` (the turn of the session that
        wants the tool, so the core knows the lane by the turn id)."""
        if turn is None or turn.cancelled:
            # A turn the CLI started on its own, or one that was cancelled: nobody asked for it.
            log.info("permission for %s denied: no running question", tool)
            return PermissionResultDeny(message="Gerade läuft keine Frage deines Menschen, Werkzeug abgelehnt.")
        turn_id = turn.turn_id
        request_id = str(uuid.uuid4())
        if self.ws is None:
            log.warning("permission %s for %s denied: core not connected", request_id, tool)
            return PermissionResultDeny(message="Der Kern von archentic ist nicht erreichbar, Werkzeug abgelehnt.")
        future: asyncio.Future[dict[str, Any]] = asyncio.get_running_loop().create_future()
        self.pending[request_id] = (turn_id, future)
        try:
            await self.send("permission_request", request_id=request_id, turn_id=turn_id, tool=tool, input=input_)
            decision = await asyncio.wait_for(future, self.settings.permission_timeout_s)
        except asyncio.TimeoutError:
            log.warning("permission %s for %s timed out after %.0f s, denied",
                        request_id, tool, self.settings.permission_timeout_s)
            return PermissionResultDeny(message="Keine Antwort vom Wächter, Werkzeug abgelehnt.")
        finally:
            self.pending.pop(request_id, None)
        if decision.get("allow"):
            log.info("permission %s for %s allowed", request_id, tool)
            return PermissionResultAllow(updated_input=input_)
        message = decision.get("message") or "Vom Wächter abgelehnt."
        log.info("permission %s for %s denied: %s", request_id, tool, message)
        return PermissionResultDeny(message=message)

    def resolve_permission(self, msg: dict[str, Any]) -> None:
        entry = self.pending.get(msg.get("request_id", ""))
        if entry is None:
            log.warning("permission_decision for unknown request %s", msg.get("request_id"))
            return
        _, future = entry
        if not future.done():
            future.set_result(msg)

    def deny_pending(self, reason: str, turn_id: str | None = None) -> None:
        for tid, future in list(self.pending.values()):
            if (turn_id is None or tid == turn_id) and not future.done():
                future.set_result({"allow": False, "message": reason})

    # ---- core connection ------------------------------------------------------------------

    async def send(self, type_: str, **fields: Any) -> None:
        ws = self.ws
        if ws is None:
            log.debug("not connected, dropped %s", type_)
            return
        try:
            await ws.send(envelope(type_, **fields))
        except websockets.ConnectionClosed:
            log.debug("connection closed, dropped %s", type_)

    async def run_core_link(self) -> None:
        url = self.settings.core_ws
        while True:
            try:
                async with websockets.connect(url, max_size=None, ping_interval=20) as ws:
                    self.ws = ws
                    await ws.send(envelope("hello", role="thinker", name=SERVICE_NAME))
                    log.info("connected to core %s", url)
                    asyncio.create_task(self.check_mcp())
                    async for raw in ws:
                        try:
                            await self.on_message(raw)
                        except Exception:  # noqa: BLE001 - one bad message must not drop the link
                            log.exception("could not handle message %.200s", raw)
                log.warning("core closed the connection")
            except (OSError, websockets.WebSocketException) as e:
                log.debug("core not reachable at %s: %s", url, e)
            finally:
                if self.ws is not None:
                    self.ws = None
                    self.deny_pending("Verbindung zum Kern verloren.")
                    for worker in self.lanes.values():
                        for turn in worker.running():
                            # The core lost this turn; stop working on it.
                            log.warning("core connection lost during turn %s (%s lane), interrupting",
                                        turn.turn_id, worker.lane)
                            asyncio.create_task(self.interrupt(turn.turn_id))
            await asyncio.sleep(self.settings.reconnect_s)

    @staticmethod
    def turn_from(msg: dict[str, Any]) -> Turn:
        lane = msg.get("lane") or "main"
        if lane not in LANES:
            log.warning("think %s with unknown lane %r, taken as main", msg.get("turn_id"), lane)
            lane = "main"
        budget = msg.get("budget_usd")
        return Turn(turn_id=msg["turn_id"], text=msg.get("text", ""), context=msg.get("context") or {},
                    lane=lane, request_id=msg.get("request_id"),
                    budget_usd=float(budget) if isinstance(budget, (int, float)) else None,
                    resume_session=msg.get("resume_session") or None,
                    # optional since step 7b; a core without it never asks for a fresh session
                    fresh_session=msg.get("fresh_session") is True)

    async def on_message(self, raw: str | bytes) -> None:
        try:
            msg = json.loads(raw)
        except json.JSONDecodeError:
            log.warning("invalid json from core: %.200s", raw)
            return
        kind = msg.get("type")
        if kind == "think":
            turn = self.turn_from(msg)
            if turn.lane != "main":
                log.info("think %s for the %s lane (request %s, budget_usd %s, resume %s)", turn.turn_id,
                         turn.lane, turn.request_id, turn.budget_usd, turn.resume_session)
            elif turn.fresh_session:
                log.info("think %s asks for a fresh main session (handover %d chars)", turn.turn_id,
                         len(turn.context.get("handover") or ""))
            await self.lanes[turn.lane].put(turn)
        elif kind == "interrupt":
            asyncio.create_task(self.interrupt(msg.get("turn_id")))
        elif kind == "permission_decision":
            self.resolve_permission(msg)
        elif kind == "tools_changed":
            self.on_tools_changed(list(msg.get("modules") or []))
        elif kind == "welcome":
            log.info("welcome from core %s (conversation %s)", msg.get("core_version"), msg.get("conversation_id"))
        elif kind == "error":
            log.warning("core error: %s", msg.get("message"))
        else:
            log.debug("ignored %s", kind)

    # ---- turns ----------------------------------------------------------------------------

    async def interrupt(self, turn_id: str | None) -> None:
        """Stop a turn, in whichever lane it runs or waits, and only that one: other runs of the
        same lane go on. Without a turn id: the main lane's."""
        for worker in self.lanes.values():
            for turn, session in list(worker.active.values()):
                if turn.turn_id == turn_id or (not turn_id and worker.lane == "main"):
                    await session.interrupt(turn)
                    return
        for worker in self.lanes.values():
            if turn_id and turn_id in worker.queued_ids:
                # Not started yet: drop it from the queue and report it as cancelled.
                worker.cancelled_ids.add(turn_id)
                await self.send("think_done", turn_id=turn_id, cancelled=True, usage={})
                log.info("interrupt for queued turn %s (%s lane): dropped", turn_id, worker.lane)
                return
        log.info("interrupt for %s: not running", turn_id)

    async def close(self) -> None:
        sessions = [self.main] + [s for w in self.lanes.values() for s in w.sessions() if s is not self.main]
        await asyncio.gather(*(s.drop_client() for s in sessions), return_exceptions=True)

    # ---- main -----------------------------------------------------------------------------

    async def run(self) -> None:
        # Open the Claude session right away so the first question does not pay the cold start.
        try:
            await self.main.ensure_client()
        except Exception as e:  # noqa: BLE001 - retried on the first turn
            log.error("could not open claude session yet: %s", e)
        await asyncio.gather(self.run_core_link(), *(w.run() for w in self.lanes.values()))


def main() -> None:
    logging.basicConfig(
        level=os.environ.get("THINKER_LOG", "INFO").upper(),
        stream=sys.stderr,
        format="%(levelname)s %(name)s: %(message)s",
    )
    settings = Settings.load()
    store = SessionStore(data_dir() / "thinker-sessions.json")
    log.info("sessions file %s", store.path)
    thinker = Thinker(settings, store)

    async def runner() -> None:
        loop = asyncio.get_running_loop()
        stop = asyncio.Event()
        for sig in (signal.SIGTERM, signal.SIGINT):
            loop.add_signal_handler(sig, stop.set)  # repeated signals do not disturb the shutdown
        work = asyncio.create_task(thinker.run())
        stopper = asyncio.create_task(stop.wait())
        await asyncio.wait({work, stopper}, return_when=asyncio.FIRST_COMPLETED)
        log.info("stopping")
        work.cancel()
        stopper.cancel()
        await asyncio.gather(work, return_exceptions=True)
        await thinker.close()

    asyncio.run(runner())


if __name__ == "__main__":
    main()
