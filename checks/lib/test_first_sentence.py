"""Tests of lib/first_sentence.py (check T1).

    python3 -m unittest discover -s checks/lib -p 'test_*.py'
"""
from __future__ import annotations

import os
import subprocess
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import first_sentence  # noqa: E402


class FirstSentenceTests(unittest.TestCase):
    def test_good_lead_ins(self):
        for answer in (
            "Ich schau nach, was den Grafikspeicher belegt.\nGerade belegt Firefox etwa zwei Gigabyte.",
            "Ich schau nach, wie das Wetter morgen wird.\nMorgen wird es sonnig bei zwölf Grad.",
            "Ich stell das Theme auf hell.\nIch habe das Theme auf hell gestellt.",
            "Ich schaue kurz nach, wie voll die Platte ist.\nEs sind zweihundert Gigabyte frei.",
        ):
            self.assertEqual(first_sentence.check(answer), [], answer)

    def test_fillers_fail(self):
        for answer in ("Moment.\nEs sind zwei Gigabyte.", "Einen Augenblick.\nSonnig.",
                       "Ich schaue kurz nach.\nSonnig.", "Okay, Moment …\nSonnig.",
                       "Lass mich kurz nachsehen.\nSonnig."):
            problems = first_sentence.check(answer)
            self.assertTrue(problems and "without content" in problems[0], answer)

    def test_repetition_fails(self):
        problems = first_sentence.check(
            "Ich schau nach, wie das Wetter morgen wird.\nIch schau nach, wie das Wetter morgen wird. Sonnig.")
        self.assertEqual(len(problems), 1)
        self.assertIn("repeated", problems[0])

    def test_reads_the_answer_from_the_environment(self):
        env = dict(os.environ, ARCHENTIC_CHECK_ANSWER="Moment.\nSonnig.")
        r = subprocess.run([sys.executable, str(HERE / "first_sentence.py")], env=env,
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 1)
        self.assertIn("without content", r.stdout)
        env["ARCHENTIC_CHECK_ANSWER"] = "Ich schau nach dem Wetter.\nSonnig."
        r = subprocess.run([sys.executable, str(HERE / "first_sentence.py")], env=env,
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout)


if __name__ == "__main__":
    unittest.main()
