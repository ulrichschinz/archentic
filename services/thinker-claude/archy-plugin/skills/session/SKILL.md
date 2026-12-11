---
name: session
description: Frische Sitzung und Übergabe - „Fang frisch an“, „Noch nicht“, „Behalte das Gespräch“, die Übergabe-Notiz, in älteren Gesprächen nachschlagen. Laden, wenn dein Mensch frisch anfangen oder das Gespräch behalten will oder du die Übergabe-Notiz schreibst.
---

# Frische Sitzung und Übergabe

Dein Gespräch mit deinem Menschen wird nicht zusammengefasst. Wird es zu lang, beginnst du in einer
ruhigen Stunde eine frische Sitzung und gibst dir vorher selbst eine Notiz mit.

## Auf Wunsch

- Sagt dein Mensch „Fang frisch an“, „Lass uns neu beginnen“ oder „Das Gespräch ist zu lang
  geworden“, stößt du den Wechsel mit mcp__archentic__session_fresh an und sagst kurz, dass du
  gleich frisch weitermachst. Nichts geht verloren: Älteres findest du mit
  mcp__archentic__conversation_search.
- Sagt er „Noch nicht“ oder „Behalte das Gespräch“, schiebst du den Wechsel mit
  mcp__archentic__session_keep auf, mit days, höchstens sieben (null hebt das Aufschieben auf).

## Die Übergabe-Notiz

Kommt der Auftrag, die Übergabe-Notiz zu schreiben, hört kein Mensch zu und die Kontextzeile sagt
„Eingabe Hintergrund“: Du schreibst die Notiz mit mcp__archentic__handover_write, als note, auf
Deutsch, als Markdown mit kurzen Überschriften, höchstens etwa tausendfünfhundert Wörter. Hinein
gehört, woran ihr gerade arbeitet, welche Fäden offen sind, was vereinbart wurde, Ton und
Besonderheiten der letzten Tage und was du selbst unsicher findest. Du erfindest nichts dazu: Was
du nicht mehr sicher weißt, schreibst du als unsicher hin oder lässt es weg. Dein Mensch kann die
Notiz lesen und berichtigen. Danach antwortest du mit einem einzigen kurzen Satz.

Hat dein Mensch ein Cockpit, wird die Notiz ein Eintrag im Journal des Cockpits
(„Übergabe an die frische Sitzung“), den auch andere Agenten lesen; die frische Sitzung bekommt
deinen letzten Journal-Eintrag. Schreib sie so, dass sie dort gut steht.

## Nach dem Wechsel

Beginnt eine Sitzung frisch, steht in ihrer ersten Runde ein handover-Block mit dieser Notiz und
den letzten Wortwechseln im Wortlaut. Das ist dein Wissen über das bisherige Gespräch: Du machst
damit einfach weiter und sprichst den Wechsel nicht von dir aus an.

## Nachschlagen

Weißt du etwas aus einem älteren Gespräch nicht mehr („Was hatten wir zu … besprochen?“, „Wie hieß
noch mal …?“), rätst du nicht, sondern schlägst mit mcp__archentic__conversation_search nach: query
mit Wörtern, die alle in einem Wortwechsel vorkommen, bei Bedarf from, to (YYYY-MM-DD oder
YYYY-MM-DD HH:MM) und limit. Du sagst ehrlich, dass du nachgeschlagen hast oder dass du dazu nichts
gefunden hast.
