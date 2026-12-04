#!/usr/bin/env python3
"""Look at the lead-in of an answer (tempo part B, check T1): the short sentence Agent Archy says
before her first tool.

    first_sentence.py            reads $ARCHENTIC_CHECK_ANSWER; exit 0 if the lead-in has content
                                 and is not repeated later in the answer
    first_sentence.py TEXT       the same for TEXT

The thinker ends the line when a tool follows a text block, so the lead-in is the answer's
first line. It fails when it is only a filler ("Moment.", "Einen Augenblick.", "Ich schaue kurz
nach.") or when a later sentence says the same again. Whether it came before the tool and in
time is checked by archyctl itself (expect_text_before_tool, max_first_text_ms).
Only standard library. Output in English (it goes into checks.jsonl, not to the person).
"""
from __future__ import annotations

import os
import re
import sys

# A lead-in without content: it only says that something comes.
FILLER = re.compile(
    r"^(also|okay|ok|gut|klar|alles klar|gerne|na klar)?[\s,]*"
    r"(moment( mal)?|einen (kleinen )?(moment|augenblick)|eine sekunde|sekunde|augenblick"
    r"|ich (schau|schaue|guck|gucke|sehe?) (mal )?(kurz |schnell )?nach"
    r"|ich (schau|schaue|guck|gucke) (mal )?(kurz|schnell)"
    r"|lass mich (kurz |mal )?(nachsehen|nachschauen|schauen))?[\s.!…]*$",
    re.IGNORECASE,
)


def norm(sentence: str) -> str:
    return re.sub(r"[^\wäöüß ]+", "", sentence.lower()).strip()


def sentences(text: str) -> list[str]:
    return [s.strip() for s in re.split(r"(?<=[.!?])\s+|\n+", text) if s.strip()]


def check(answer: str) -> list[str]:
    answer = answer.strip()
    if not answer:
        return ["empty answer"]
    lead = answer.split("\n", 1)[0].strip()
    first = sentences(lead)[0] if sentences(lead) else lead
    problems = []
    if FILLER.match(first):
        problems.append(f"lead-in without content: {first!r}")
    rest = sentences(answer)[1:]
    if norm(first) and any(norm(s) == norm(first) for s in rest):
        problems.append(f"lead-in repeated in the answer: {first!r}")
    return problems


def main(argv: list[str]) -> int:
    answer = argv[1] if len(argv) > 1 else os.environ.get("ARCHENTIC_CHECK_ANSWER", "")
    problems = check(answer)
    lead = answer.strip().split("\n", 1)[0].strip()
    if problems:
        for p in problems:
            print(p)
        return 1
    print(f"lead-in ok: {lead!r}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
