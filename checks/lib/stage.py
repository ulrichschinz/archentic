#!/usr/bin/env python3
"""Look at the stage (the cards in the middle of the screen) from a check's `verify`.

Used by checks/E4 to E7 (they run in checks/). Reads the stage with `archyctl stage --json`
(`$ARCHENTIC_CHECK_ARCHYCTL`, else `archyctl` from PATH; `archyctl check` puts its own binary
first in PATH and sets ARCHENTIC_CORE, so it is the core the check talks to).

    stage.py show                         print the cards (for the record)
    stage.py expect KIND [options]        exit 0 if a card of KIND is on the stage
        --items N          it has exactly N items
        --min-items N      … at least N
        --max-items N      … at most N
        --chosen I         its `chosen` is I (0-based; `none`: nothing chosen yet)
        --paths FILE       the items under the directory of the paths in FILE are exactly those
                           paths (one per line; items elsewhere are reported, not failed)
        --save FILE        remember the card (card_id, version, page, …) for `grew`
    stage.py grew FILE FIELD              the remembered card (same card_id, else the same kind)
                                          now has a bigger FIELD (version, page)
    stage.py path KIND                    print items[0].path of the card of KIND
    stage.py answer-names-chosen          $ARCHENTIC_CHECK_ANSWER names the chosen possibility of
                                          the choice card (a time, a number or a word that only
                                          it has; digits or spoken German number words)
    stage.py empty                        exit 0 if the stage is empty
    stage.py clear                        archyctl stage clear

`archyctl stage --json` may print `{"cards": [...], ...}`, `{"stage": {"cards": [...]}}` or a
bare list of cards (fields as `Card` in crates/protocol). The last card of a kind counts.
Only standard library. Output in English (it goes into checks.jsonl, not to the person).
"""
from __future__ import annotations

import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Any


def archyctl() -> str:
    return os.environ.get("ARCHENTIC_CHECK_ARCHYCTL") or "archyctl"


def fail(msg: str) -> None:
    print(msg)
    sys.exit(1)


def cards_of(data: Any) -> list[dict[str, Any]]:
    if isinstance(data, dict) and isinstance(data.get("stage"), dict):
        data = data["stage"]
    if isinstance(data, dict):
        data = data.get("cards", [])
    if not isinstance(data, list):
        raise ValueError(f"no cards in {str(data)[:200]}")
    return [c for c in data if isinstance(c, dict)]


def read_stage() -> list[dict[str, Any]]:
    try:
        out = subprocess.run([archyctl(), "stage", "--json"], capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired) as e:
        fail(f"archyctl stage --json failed: {e}")
    if out.returncode != 0:
        fail(f"archyctl stage --json: exit {out.returncode}: {(out.stderr or out.stdout).strip()[-300:]}")
    try:
        return cards_of(json.loads(out.stdout))
    except (json.JSONDecodeError, ValueError) as e:
        fail(f"archyctl stage --json: cannot read the output: {e}")
    return []


def describe(c: dict[str, Any]) -> str:
    items = c.get("items") or []
    labels = ", ".join(str(i.get("label") or Path(str(i.get("path") or "?")).name) for i in items[:6])
    more = f" (+{len(items) - 6})" if len(items) > 6 else ""
    return (f"{c.get('kind')} {c.get('card_id', '?')} {c.get('title') or ''!r} items={len(items)} "
            f"[{labels}{more}] page={c.get('page', 0)} chosen={c.get('chosen')} version={c.get('version', 0)}")


def card(cards: list[dict[str, Any]], kind: str) -> dict[str, Any]:
    found = [c for c in cards if c.get("kind") == kind]
    if not found:
        fail(f"no {kind} card on the stage; cards: {[describe(c) for c in cards] or 'none'}")
    return found[-1]


def opt(args: list[str], name: str) -> str | None:
    if name in args:
        i = args.index(name)
        if i + 1 >= len(args):
            fail(f"{name} needs a value")
        return args[i + 1]
    return None


def same_file(a: str, b: str) -> bool:
    try:
        return os.path.realpath(a) == os.path.realpath(b)
    except OSError:
        return a == b


def expect(kind: str, args: list[str]) -> None:
    c = card(read_stage(), kind)
    print(describe(c))
    items = c.get("items") or []
    n = len(items)
    if (v := opt(args, "--items")) is not None and n != int(v):
        fail(f"{n} items, expected {v}")
    if (v := opt(args, "--min-items")) is not None and n < int(v):
        fail(f"{n} items, expected at least {v}")
    if (v := opt(args, "--max-items")) is not None and n > int(v):
        fail(f"{n} items, expected at most {v}")
    if (v := opt(args, "--chosen")) is not None and c.get("chosen") != (None if v == "none" else int(v)):
        fail(f"chosen is {c.get('chosen')}, expected {v}")
    if (v := opt(args, "--paths")) is not None:
        want = [line.strip() for line in Path(v).read_text().splitlines() if line.strip()]
        dirs = {os.path.realpath(os.path.dirname(w)) for w in want}
        got = [str(i.get("path") or "") for i in items]
        inside = [g for g in got if os.path.realpath(os.path.dirname(g)) in dirs]
        outside = [g for g in got if g not in inside]
        missing = [w for w in want if not any(same_file(w, g) for g in inside)]
        extra = [g for g in inside if not any(same_file(w, g) for w in want)]
        if outside:
            print(f"note: {len(outside)} item(s) from elsewhere: {[Path(o).name for o in outside[:10]]}")
        if missing or extra:
            fail(f"missing {[Path(m).name for m in missing]}, not expected {[Path(e).name for e in extra]}")
        if len(inside) != len(want):
            fail(f"{len(inside)} items from the test folder, expected {len(want)} (duplicates?)")
        print(f"exactly the {len(want)} expected files")
    if (v := opt(args, "--save")) is not None:
        Path(v).write_text(json.dumps(c, ensure_ascii=False))


def grew(saved: str, field: str) -> None:
    old = json.loads(Path(saved).read_text())
    cards = read_stage()
    now = [c for c in cards if c.get("card_id") == old.get("card_id")]
    if not now:
        now = [c for c in cards if c.get("kind") == old.get("kind")]
    if not now:
        fail(f"the {old.get('kind')} card {old.get('card_id')} is gone; cards: {[describe(c) for c in cards]}")
    c = now[-1]
    before, after = int(old.get(field) or 0), int(c.get(field) or 0)
    print(f"{field}: {before} -> {after} ({describe(c)})")
    if after <= before:
        fail(f"{field} did not grow")


# ---- German number words, so a spoken answer ("sechs Uhr dreizehn") matches "6:13" ----------

ONES = ["null", "eins", "zwei", "drei", "vier", "fünf", "sechs", "sieben", "acht", "neun", "zehn", "elf",
        "zwölf", "dreizehn", "vierzehn", "fünfzehn", "sechzehn", "siebzehn", "achtzehn", "neunzehn"]
TENS = ["", "", "zwanzig", "dreißig", "vierzig", "fünfzig", "sechzig", "siebzig", "achtzig", "neunzig"]


def number_words(n: int) -> str:
    """German words for 0 … 9999, written together: 512 → fünfhundertzwölf."""
    if n < 20:
        return ONES[n]
    if n < 100:
        t, o = divmod(n, 10)
        return TENS[t] if o == 0 else ("ein" if o == 1 else ONES[o]) + "und" + TENS[t]
    if n < 1000:
        h, r = divmod(n, 100)
        head = ("ein" if h == 1 else ONES[h]) + "hundert"
        return head if r == 0 else head + ("eins" if r == 1 else number_words(r))
    th, r = divmod(n, 1000)
    head = ("ein" if th == 1 else number_words(th)) + "tausend"
    return head if r == 0 else head + number_words(r)


def clock_words(h: int, m: int) -> set[str]:
    """How a time is said in everyday German: 5:48 → „zwölf vor sechs“, 6:16 → „sechzehn nach
    sechs“, 6:30 → „halb sieben“, 6:15 → „viertel nach sechs“, 6:45 → „viertel vor sieben“."""
    h12 = h % 12 or 12
    nxt = h12 % 12 + 1
    hw = "eins" if h12 == 1 else number_words(h12)
    nw = "eins" if nxt == 1 else number_words(nxt)
    out = set()
    if 0 < m < 30:
        out.add(f"{number_words(m)} nach {hw}")
    if 30 < m < 60:
        out.add(f"{number_words(60 - m)} vor {nw}")
    if m == 15:
        out.add(f"viertel nach {hw}")
    if m == 30:
        out.add(f"halb {nw}")
    if m == 45:
        out.add(f"viertel vor {nw}")
    return out


def norm(s: str) -> str:
    return " ".join(re.sub(r"[^\w:]+", " ", s.lower()).split())


def tokens(item: dict[str, Any]) -> set[str]:
    """Distinctive bits of a possibility: times, numbers, longer words, in digits and in words."""
    text = f"{item.get('label') or ''} {item.get('detail') or ''}"
    out: set[str] = set()
    for h, m in re.findall(r"\b(\d{1,2})[:.](\d{2})\b", text):
        h, m = int(h), int(m)
        out.add(f"{h}:{m:02d}")
        out.add(f"{h} {m:02d}")  # 6.13 Uhr
        out.add(f"{h} uhr {m}" if m else f"{h} uhr")
        out.add(f"{number_words(h)} uhr" + (f" {number_words(m)}" if m else ""))
        out.update(clock_words(h, m))
    for d in re.findall(r"(?<![\d:.])\d{2,4}(?![\d:])", text):
        out.add(d)
        out.add(number_words(int(d)))
    for w in re.findall(r"[^\W\d_]{4,}", text.lower()):
        out.add(w)
    return {norm(t) for t in out if norm(t)}


def answer_names_chosen() -> None:
    answer = norm(os.environ.get("ARCHENTIC_CHECK_ANSWER", ""))
    c = card(read_stage(), "choice")
    items = c.get("items") or []
    chosen = c.get("chosen")
    if not isinstance(chosen, int) or not 0 <= chosen < len(items):
        fail(f"no possibility chosen: {describe(c)}")
    mine = tokens(items[chosen])
    others = set().union(*(tokens(i) for k, i in enumerate(items) if k != chosen)) if len(items) > 1 else set()
    own = mine - others
    hits = sorted(t for t in own if re.search(rf"(?<!\w){re.escape(t)}(?!\w)", answer))
    print(f"chosen #{chosen + 1}: {items[chosen].get('label')!r}; its own words {sorted(own)[:12]}")
    if not hits:
        fail("the answer names nothing that only the chosen possibility has")
    print(f"the answer names {hits}")


def main(argv: list[str]) -> None:
    if not argv:
        print(__doc__)
        sys.exit(2)
    cmd, args = argv[0], argv[1:]
    if cmd == "show":
        for c in read_stage():
            print(describe(c))
    elif cmd == "expect" and args:
        expect(args[0], args[1:])
    elif cmd == "grew" and len(args) == 2:
        grew(args[0], args[1])
    elif cmd == "path" and len(args) == 1:
        items = card(read_stage(), args[0]).get("items") or []
        if not items or not items[0].get("path"):
            fail(f"the {args[0]} card has no path")
        print(items[0]["path"])
    elif cmd == "answer-names-chosen":
        answer_names_chosen()
    elif cmd == "empty":
        cards = read_stage()
        if cards:
            fail(f"the stage is not empty: {[describe(c) for c in cards]}")
        print("stage empty")
    elif cmd == "clear":
        out = subprocess.run([archyctl(), "stage", "clear"], capture_output=True, text=True, timeout=30)
        if out.returncode != 0:
            fail(f"archyctl stage clear: exit {out.returncode}: {(out.stderr or out.stdout).strip()[-300:]}")
        print("stage cleared")
    else:
        print(__doc__)
        sys.exit(2)


if __name__ == "__main__":
    main(sys.argv[1:])
