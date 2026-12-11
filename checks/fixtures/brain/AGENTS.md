---
type: contract
title: "AGENTS.md — der Vertrag (Test-Brain)"
data_class: public
---

# AGENTS.md — der Vertrag

> **Erfundene Testdaten.** Dieses Cockpit gehört der erfundenen Person Max Beispiel. Es dient nur den
> automatischen Prüfungen von archentic. Alle Namen, Firmen, Zahlen und Ereignisse sind ausgedacht.

Lies das zuerst. Diese Datei beschreibt, wie **Max-Cockpit**, das persönliche Cockpit von Max
Beispiel, funktioniert, für jeden Agenten und jeden Menschen.

## Was das ist

Max-Cockpit ist das Cockpit für Max' Leben und seine kleine Schreinerei, die
[Holzwerkstatt Beispiel](company/profil.md). Hier liegen Lagebild, Projekte, Entscheidungen,
Kontakte, Termine, Wissen und das Journal.

**Leitsatz: Was nicht geschrieben ist, weiß kein Agent.**

## Lesereihenfolge für Neue

1. Diese Datei.
2. [USER.md](USER.md): Max' Profil und seine Vorgaben zur Arbeitsweise.
3. [STATUS.md](STATUS.md): Lagebild (Fokus, aktive Projekte, offene Punkte).
4. Der neueste Eintrag in `journal/`: [01.12.2026](journal/2026/2026-12-01.md).

## Rollen

- **Max** entscheidet. Alles.
- **Agent** (Agent Archy oder ein anderer): erfasst, ordnet, bereitet Entscheidungen vor, hält
  Lagebild und Journal aktuell. **Sendet, bucht, zahlt, veröffentlicht und löscht nichts nach
  außen ohne Max' ausdrückliche Freigabe.**

## Grundregeln

1. **Sofort ablegen.** Neue Information landet am richtigen Ort (Tabelle unten). Im Zweifel `inbox/`.
2. **Nichts erfinden.** Unbekanntes wird als `[OFFEN]` markiert.
3. **Eine Quelle der Wahrheit.** Jede Information hat genau einen Heimatort, andere Stellen verlinken.
4. **Deutsch** in allen Inhalten. Pfade, Dateinamen, Frontmatter-Schlüssel und Statuswerte englisch.
5. **Keine Secrets** im Cockpit, nur Verweise darauf, wo sie liegen
   (siehe [Zugänge und Geheimnisse](knowledge/2026-11-18-zugaenge-und-geheimnisse.md)).
6. **Vertraulichkeit** steht in jedem Dokument als `data_class` (`public | internal | confidential | pii`).

## Verzeichniskarte

<!-- dirs:start -->
```
company/        Stammdaten der Holzwerkstatt
projects/       ein Ordner je Projekt: YYYY-MM-DD-slug/ mit PROJECT.md + LOG.md
decisions/      eine Datei je Entscheidung: YYYY-MM-DD-slug.md
contacts/       organizations/ und people/
meetings/       Terminnotizen: YYYY/YYYY-MM-DD-slug.md
journal/        eine Datei pro Tag: YYYY/YYYY-MM-DD.md
inbox/          unverarbeitete Eingänge: YYYY-MM-DD-slug.md; archive/
knowledge/      dauerhaftes Wissen: Anleitungen, Erkenntnisse
memory/         Arbeitsgedächtnis der Agenten: archy/ (Agent Archy: Notizen, Rückblicke)
templates/      Vorlagen für die Dokumenttypen
personas/       Personas für alle Agenten: <id>.md (type: persona), eine mit default: true
proposals/      die Mappe: Karten, die Agenten vorlegen und Max entscheidet: YYYY-MM-DD-slug.md (type: proposal)
```
<!-- dirs:end -->

## Wo kommt was hin?

| Was | Wohin |
|---|---|
| Stichwort, Anfrage, noch unsortiert | `inbox/` |
| Vorhaben mit mehr als einem Schritt | `projects/` |
| Eine Weichenstellung | `decisions/` (`status: proposed → decided`) |
| Firma | `contacts/organizations/` |
| Person | `contacts/people/` (`data_class: pii`) |
| Termin | `meetings/` |
| Anleitung, Erkenntnis | `knowledge/` |
| Was an einem Tag geschah | `journal/` (Überschrift `## HH:MM — Thema (Agent)`, Zeile `- **Lagebild:** …`) |
| Persona (Name, Stimme, Ton eines Agenten) | `personas/` (`type: persona`) |
| Etwas, das Max entscheiden soll (Ja, Nein, Anders) | `proposals/` (`type: proposal`) |
| Veränderung des Gesamtbilds | `STATUS.md` |
| Vorgabe von Max zur Arbeitsweise der Agenten | `USER.md`, mit Datum und Anlass |
| Arbeitsnotiz eines Agenten (Hinweis, keine Tatsache) | `memory/<agent>/` |

Vorlagen für neue Dokumente liegen in `templates/` (`journal.md`, `brief.md`, `note.md`).

## Dateikonventionen

- Jedes Dokument beginnt mit YAML-Frontmatter: nur flache `key: value` und Inline-Listen `[a, b]`.
  Pflicht sind `type`, `title` und `data_class`; `status`, wo der Typ Statuswerte hat.
- Dateinamen: `YYYY-MM-DD-kebab-slug.md`, Umlaute transkribiert (ä→ae), keine Leerzeichen.
- Datumsangaben im Frontmatter ISO, im Fließtext gern `01.12.2026`.
- Links relativ (`../decisions/…md`).
- Chroniken (LOG, Journal): neueste Einträge **unten**.
