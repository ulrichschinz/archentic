"""Tests of the time patterns of check B1 (turn 3, „Wie spät ist es gerade?“).

    python3 -m unittest discover -s checks/lib -p 'test_*.py'

archyctl matches them case-insensitively with Rust's regex crate; they use only syntax that
Python's `re` reads the same way.
"""
from __future__ import annotations

import re
import tomllib
import unittest
from pathlib import Path

CHECK = Path(__file__).resolve().parent.parent / "B1.toml"


def names_a_time(answer: str) -> bool:
    asks = tomllib.loads(CHECK.read_text(encoding="utf-8"))["ask"]
    patterns = next(a["expect_any"] for a in asks if a["text"].startswith("Wie spät"))
    return any(re.search(p, answer, re.IGNORECASE) for p in patterns)


class TimePatternTests(unittest.TestCase):
    def test_spoken_times(self):
        for answer in (
            "Es ist siebzehn nach zwölf.", "Zwölf Uhr siebzehn.", "Es ist 12:17 Uhr.",
            "Es ist fünf vor halb drei.", "Fünf Minuten nach halb acht.", "Halb eins.",
            "Viertel nach zehn.", "Es ist Viertel vor 11.", "Drei viertel neun.", "Dreiviertel neun.",
            "Kurz nach zwölf.", "Es ist kurz vor halb drei.", "Zehn nach Mitternacht.",
            "Einundzwanzig nach neun.", "Eine Minute vor zwei.", "17 nach 12.",
        ):
            self.assertTrue(names_a_time(answer), answer)

    def test_no_time(self):
        for answer in (
            "Ich schaue nach den fünf Paketen.", "Beide Anliegen laufen noch.",
            "Das ist halb fertig.", "Ein Viertel ist geschafft.", "Kurz vor dem Ende.",
            "Ich melde mich kurz nach dem Lauf.", "Die drei Programme suche ich nach und nach.",
            "Einer nach dem anderen.", "Das weiß ich gerade nicht.",
        ):
            self.assertFalse(names_a_time(answer), answer)


if __name__ == "__main__":
    unittest.main()
