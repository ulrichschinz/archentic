---
type: persona
title: "{{title}}"
date: {{date}}
data_class: internal
spoken_name: "{{title}}"
description: ""
voice: serena
speed: 1.0
address: du
person_name: ""
verbosity: short
figure: ""
color: ""
default: false
---

# {{title}}

Wie die Persona spricht, in der zweiten Person, ein bis fünf Sätze (geht so in den Prompt jedes
Agenten, der die Persona nutzt). Beispiel: „Du bist trocken-humorvoll und kommst schnell auf den
Punkt.“ `voice`: eine Stimme des TTS-Dienstes (vivian, serena, sohee, ono_anna, ryan, aiden,
dylan, eric, uncle_fu), `speed` 0.5 bis 2.0, `address` du oder Sie, `verbosity` short, normal
oder detailed, `color` als #rrggbb. Genau eine Persona trägt `default: true` (die Standard-Persona
für alle Agenten).
