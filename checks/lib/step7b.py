#!/usr/bin/env python3
"""Look at and protect what the checks of step 7b (B1, L1, R3) touch: several background runs at
once, limits, the settings of the lanes and the core, a fresh session with its handover note.

Runs in checks/ like lib/step7.py, which it uses for paths, requests and backups
(docs/project/contracts/step7b-contract.md):

    <data>/limits.jsonl          one hit per line: ts, limit, value, wanted?, lane, request_id?,
                                 turn_id?, detail
    <data>/action-log.jsonl      every tool call with ts_ms and turn_id
    <data>/notices.jsonl         notices with request_id, created_ms, delivered_ms, kind?
    <data>/thinker-sessions.json main.session_id, previous.session_id (the thinker's)
    <brain>/handover/<date>-<time>.md   handover notes (brain = brain_dir of core.toml or <data>);
                                 with cockpit_dir (step 8) a journal entry in <cockpit>/journal/
    <core.toml>                  $ARCHENTIC_CORE_CONFIG, else <config>/core.toml
    <lanes.toml>                 <config>/lanes.toml ($ARCHENTIC_CONFIG_DIR, else
                                 $XDG_CONFIG_HOME/archentic, else ~/.config/archentic)

Stufe 0: `archyctl check` sets $ARCHENTIC_DATA_DIR, $ARCHENTIC_CONFIG_DIR and
$ARCHENTIC_CORE_CONFIG for the instance it runs against (normally the test instance), and
$ARCHENTIC_UNIT_PREFIX, so a restart restarts that instance's core (archentic-test-core).

Settings (core.toml and lanes.toml are put back byte for byte; a file that was missing is
removed again):

    step7b.py config-save DIR                   remember core.toml and lanes.toml in DIR
    step7b.py config-set FILE KEY VALUE [--section S]
                                                set KEY = VALUE (TOML, e.g. 0.01, false, "x")
                                                in FILE (core or lanes), in [S] if given
    step7b.py config-get FILE KEY [--section S] [--default V] [--at-least N]
                                                print the value; with --at-least fail if it is
                                                smaller than N
    step7b.py config-restore DIR [core|lanes …] [--restart]
                                                put them back; with --restart and a core.toml
                                                that changed, restart the core of the target
                                                instance ($ARCHYCTL_RESTART_COMMAND or systemctl
                                                --user restart ${ARCHENTIC_UNIT_PREFIX}core) and
                                                wait until it answers with a thinker
                                                (archyctl status --json)

Background runs (requests made since `step7.py save DIR`):

    step7b.py runs-overlap DIR --match RE --match RE [--wait S]
                                                the runs of the two requests worked at the same
                                                time: either seen live (both requests' last run
                                                line is "Hintergrund-Lauf gestartet" at one
                                                moment; polls up to S seconds, default 60) or in
                                                the action log (the time spans of their tool
                                                calls overlap)
    step7b.py runs-done DIR --match RE … [--state A,B] [--noticed]
                                                every request finished a run (a line after
                                                "gestartet") and is in one of the states; with
                                                --noticed a notice of it was delivered since DIR/t0

Limits:

    step7b.py limits-has DIR LIMIT [--lane L] [--cli]
                                                limits.jsonl has a hit of LIMIT since DIR/t0 (of
                                                lane L); with --cli `archyctl limits --json`
                                                names it as well

Fresh session:

    step7b.py wait-handover DIR [--match RE] [--wait S]
                                                a new handover note (not there at save) that
                                                matches RE, waiting up to S seconds (default 150)
    step7b.py session-switched DIR              thinker-sessions.json: the main session saved in
                                                DIR (part `sessions`) is now `previous`, and main
                                                is another one

Only standard library. Output in English (it goes into checks.jsonl, not to the person).
"""
from __future__ import annotations

import datetime as dt
import json
import os
import re
import subprocess
import sys
import time
import tomllib
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))

import step7  # noqa: E402
from step7 import fail, opt, rx  # noqa: E402

RUN_STARTED = "Hintergrund-Lauf gestartet"
RUN_ENDED = ("Hintergrund-Lauf fertig", "Hintergrund-Lauf abgebrochen", "Hintergrund-Lauf fehlgeschlagen")


# ---- paths ---------------------------------------------------------------------------------------


def settings_dir() -> Path:
    return step7.config_dir()


def config_file(name: str) -> Path:
    if name == "core":
        return step7.core_config_path()
    if name == "lanes":
        return settings_dir() / "lanes.toml"
    fail(f"unknown settings file {name!r} (core or lanes)")
    raise AssertionError


def opts(args: list[str], name: str) -> list[str]:
    """Every value of a repeated option."""
    return [args[i + 1] for i, a in enumerate(args[:-1]) if a == name]


def positional(args: list[str], with_values: tuple[str, ...] = ()) -> list[str]:
    out, skip = [], False
    for a in args:
        if skip:
            skip = False
        elif a in with_values:
            skip = True
        elif not a.startswith("--"):
            out.append(a)
    return out


# ---- settings ------------------------------------------------------------------------------------


def config_save(args: list[str]) -> None:
    if not args:
        fail("usage: step7b.py config-save DIR")
    backup = Path(args[0])
    backup.mkdir(parents=True, exist_ok=True)
    saved = {name: step7.text_snapshot(config_file(name)) for name in ("core", "lanes")}
    (backup / "config.json").write_text(json.dumps(saved))
    print("saved " + ", ".join(f"{n} ({config_file(n)}{'' if s is not None else ', missing'})"
                               for n, s in saved.items()))


HEADER = re.compile(r"\s*\[")
TABLE = re.compile(r"\s*\[([^\[\]]+)\]\s*(#.*)?$")


def set_key(text: str, key: str, value: str, section: str | None) -> str:
    """`key = value` in `text`, in `[section]` (or at the top), replacing an existing line."""
    lines = text.splitlines()
    headers = [i for i, line in enumerate(lines) if HEADER.match(line)]
    if section is None:
        start, end = 0, headers[0] if headers else len(lines)
    else:
        own = [i for i in headers if (m := TABLE.match(lines[i])) and m.group(1).strip() == section]
        if not own:
            if lines and lines[-1].strip():
                lines.append("")
            return "\n".join([*lines, f"[{section}]", f"{key} = {value}"]) + "\n"
        start = own[0] + 1
        end = next((i for i in headers if i > own[0]), len(lines))
    pat = re.compile(rf"\s*{re.escape(key)}\s*=")
    for i in range(start, end):
        if pat.match(lines[i]):
            lines[i] = f"{key} = {value}"
            return "\n".join(lines) + "\n"
    # after the last non-empty line of the section
    at = end
    while at > start and not lines[at - 1].strip():
        at -= 1
    lines.insert(at, f"{key} = {value}")
    return "\n".join(lines) + "\n"


def config_set(args: list[str]) -> None:
    pos = positional(args, ("--section",))
    if len(pos) != 3:
        fail("usage: step7b.py config-set FILE KEY VALUE [--section S]")
    name, key, value = pos
    section = opt(args, "--section")
    try:
        tomllib.loads(f"x = {value}")
    except tomllib.TOMLDecodeError:
        fail(f"{value!r} is no TOML value")
    path = config_file(name)
    text = path.read_text() if path.is_file() else ""
    new = set_key(text, key, value, section)
    try:
        tomllib.loads(new)
    except tomllib.TOMLDecodeError as e:
        fail(f"{path} would not be valid TOML any more: {e}")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(new)
    print(f"{path}: {'[' + section + '] ' if section else ''}{key} = {value}")


def config_value(name: str, key: str, section: str | None) -> Any:
    path = config_file(name)
    try:
        data = tomllib.loads(path.read_text()) if path.is_file() else {}
    except tomllib.TOMLDecodeError as e:
        fail(f"cannot read {path}: {e}")
        raise
    if section:
        data = data.get(section) or {}
    return data.get(key)


def config_get(args: list[str]) -> None:
    pos = positional(args, ("--section", "--default", "--at-least"))
    if len(pos) != 2:
        fail("usage: step7b.py config-get FILE KEY [--section S] [--default V] [--at-least N]")
    value = config_value(pos[0], pos[1], opt(args, "--section"))
    if value is None and (d := opt(args, "--default")) is not None:
        value = tomllib.loads(f"x = {d}")["x"]
    print(json.dumps(value))
    if (least := opt(args, "--at-least")) is not None:
        if not isinstance(value, (int, float)) or value < float(least):
            fail(f"{pos[1]} is {value!r}, this check needs at least {least}")


def core_restart() -> str | None:
    return step7.core_restart()


def config_restore(args: list[str]) -> None:
    if not args:
        fail("usage: step7b.py config-restore DIR [core|lanes …] [--restart]")
    backup = Path(args[0])
    f = backup / "config.json"
    if not f.is_file():
        fail(f"no settings saved in {backup} (did setup run config-save?)")
    saved = json.loads(f.read_text())
    names = positional(args[1:]) or ["core", "lanes"]
    changed: list[str] = []
    for name in names:
        changed += [f"{name}: {c}" for c in step7.put_back(config_file(name), saved.get(name))]
    print("\n".join(changed) if changed else "settings as before")
    if "--restart" in args and any(c.startswith("core:") for c in changed):
        why = core_restart()
        if why:
            fail(f"core.toml restored, but the core did not come back: {why}")
        print("core restarted with the restored core.toml")


# ---- background runs -----------------------------------------------------------------------------


def run_lines(r: dict[str, Any]) -> list[str]:
    return [h for h in r.get("history") or [] if "Hintergrund-Lauf" in str(h)]


def running(r: dict[str, Any]) -> bool:
    """The request's last run line says a run started and none ended since."""
    for line in reversed(run_lines(r)):
        if RUN_STARTED in line:
            return True
        if any(e in line for e in RUN_ENDED):
            return False
    return False


def finished_a_run(r: dict[str, Any]) -> bool:
    lines = run_lines(r)
    started = [i for i, line in enumerate(lines) if RUN_STARTED in line]
    return bool(started) and any(any(e in line for e in RUN_ENDED) for line in lines[started[0]:])


def requests_for(backup: Path, patterns: list[str]) -> list[dict[str, Any]]:
    """One new request per pattern (the newest that matches), failing if one is missing."""
    found: list[dict[str, Any]] = []
    for pat in patterns:
        hits = [r for r in step7.new_requests(backup, pat) if r.get("background") is True]
        hits = [r for r in hits if all(r["id"] != f["id"] for f in found)]
        if not hits:
            fail(f"no new background request matching {pat!r}; all: "
                 + "; ".join(step7.describe_request(r) for r in step7.all_requests()))
        found.append(hits[-1])
    return found


def action_spans(t0: float, request_ids: list[str]) -> dict[str, tuple[int, int, str]]:
    """Per request: (first, last ts_ms, turn ids) of the tool calls of the background turns
    that worked on it, from the action log since t0. A turn belongs to a request when one of its
    entries names the request's id (request_update/request_get/request_close)."""
    entries = []
    path = step7.data_dir() / "action-log.jsonl"
    for line in path.read_text().splitlines() if path.is_file() else []:
        try:
            e = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(e, dict) and e.get("turn_id") and (e.get("ts_ms") or 0) >= t0 * 1000:
            entries.append(e)
    by_turn: dict[str, list[dict[str, Any]]] = {}
    for e in entries:
        by_turn.setdefault(e["turn_id"], []).append(e)
    spans: dict[str, tuple[int, int, str]] = {}
    for rid in request_ids:
        names = re.compile(rf'"(id|request_id)"\s*:\s*"{re.escape(rid)}"')
        turns = [t for t, es in by_turn.items()
                 if any(names.search(json.dumps(e.get("input"), ensure_ascii=False)) for e in es)]
        # the background turns (their tool uses are logged "(background lane)"), if they are told
        turns = [t for t in turns
                 if any("background lane" in str(e.get("reason", "")) for e in by_turn[t])] or turns
        stamps = [e["ts_ms"] for t in turns for e in by_turn[t]]
        if stamps:
            spans[rid] = (min(stamps), max(stamps), ",".join(turns))
    return spans


def runs_overlap(args: list[str]) -> None:
    pos = positional(args, ("--match", "--wait"))
    patterns = opts(args, "--match")
    if not pos or len(patterns) != 2:
        fail("usage: step7b.py runs-overlap DIR --match RE --match RE [--wait S]")
    backup = Path(pos[0])
    t0 = step7.t0(backup)
    deadline = time.time() + float(opt(args, "--wait", "60") or 60)
    seen_live = None
    while True:
        reqs = requests_for(backup, patterns)
        if all(running(r) for r in reqs):
            seen_live = dt.datetime.now().strftime("%H:%M:%S")
            break
        if all(finished_a_run(r) for r in reqs) or time.time() >= deadline:
            break
        time.sleep(0.5)
    ids = [str(r["id"]) for r in reqs]
    if seen_live:
        listing = subprocess.run([step7.archyctl(), "requests"], capture_output=True, text=True,
                                 timeout=20, stdin=subprocess.DEVNULL)
        print(f"both runs ({', '.join(ids)}) worked at {seen_live}")
        print(listing.stdout.strip()[-1500:])
        return
    spans = action_spans(t0, ids)
    if len(spans) == 2:
        (a0, a1, ta), (b0, b1, tb) = spans[ids[0]], spans[ids[1]]
        if a0 <= b1 and b0 <= a1:
            print(f"the tool calls of both runs overlap: {ids[0]} {a0 - t0 * 1000:.0f}–{a1 - t0 * 1000:.0f} ms "
                  f"(turn {ta}), {ids[1]} {b0 - t0 * 1000:.0f}–{b1 - t0 * 1000:.0f} ms (turn {tb}) after save")
            return
    fail("the two runs did not work at the same time: "
         + "; ".join(f"{r['id']} runs {run_lines(r)}" for r in reqs)
         + f"; tool call spans {spans}")


def delivered_notices(t0: float) -> list[dict[str, Any]]:
    path = step7.data_dir() / "notices.jsonl"
    out = []
    for line in path.read_text().splitlines() if path.is_file() else []:
        try:
            n = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(n, dict) and (n.get("delivered_ms") or 0) >= t0 * 1000:
            out.append(n)
    return out


def runs_done(args: list[str]) -> None:
    pos = positional(args, ("--match", "--state"))
    patterns = opts(args, "--match")
    if not pos or not patterns:
        fail("usage: step7b.py runs-done DIR --match RE … [--state A,B] [--noticed]")
    backup = Path(pos[0])
    reqs = requests_for(backup, patterns)
    states = (opt(args, "--state") or "").split(",") if opt(args, "--state") else None
    notices = delivered_notices(step7.t0(backup)) if "--noticed" in args else []
    problems = []
    for r in reqs:
        why = []
        if not finished_a_run(r):
            why.append(f"no finished run ({run_lines(r)})")
        if states and str(r.get("state")) not in states:
            why.append(f"state {r.get('state')}, expected {','.join(states)}")
        if "--noticed" in args and not any(n.get("request_id") == r["id"] for n in notices):
            why.append("no notice of it delivered")
        if why:
            problems.append(f"{r['id']} {r.get('title')!r}: {', '.join(why)}")
        else:
            print("ok: " + step7.describe_request(r))
    if problems:
        fail("; ".join(problems))


# ---- limits --------------------------------------------------------------------------------------


def limit_entries(since: float) -> list[dict[str, Any]]:
    path = step7.data_dir() / "limits.jsonl"
    out = []
    for line in path.read_text().splitlines() if path.is_file() else []:
        try:
            e = json.loads(line)
        except json.JSONDecodeError:
            continue
        t = step7.parse_time(e.get("ts")) if isinstance(e, dict) else None
        if t is not None and t.timestamp() >= since - 1:
            out.append(e)
    return out


def names_limit(data: Any, limit: str) -> bool:
    """`archyctl limits --json` mentions `limit` with at least one hit, whatever its shape: a
    list of hits, a summary per limit ({limit|name, count, …}) or a map name → summary."""
    if isinstance(data, dict):
        name = data.get("limit") or data.get("name")
        if name == limit:
            count = data.get("count", data.get("hits", 1))
            return not isinstance(count, (int, float)) or count >= 1
        if limit in data:
            v = data[limit]
            if isinstance(v, (int, float)) and not isinstance(v, bool):
                return v >= 1
            if isinstance(v, dict):
                count = v.get("count", v.get("hits", 1))
                return not isinstance(count, (int, float)) or count >= 1
            return bool(v)
        return any(names_limit(v, limit) for v in data.values())
    if isinstance(data, list):
        return any(names_limit(v, limit) for v in data)
    return False


def limits_has(args: list[str]) -> None:
    pos = positional(args, ("--lane",))
    if len(pos) != 2:
        fail("usage: step7b.py limits-has DIR LIMIT [--lane L] [--cli]")
    backup, limit = Path(pos[0]), pos[1]
    lane = opt(args, "--lane")
    hits = [e for e in limit_entries(step7.t0(backup)) if e.get("limit") == limit
            and (lane is None or e.get("lane") == lane)]
    if not hits:
        others = [f"{e.get('limit')}/{e.get('lane')}" for e in limit_entries(step7.t0(backup))]
        fail(f"no hit of {limit}{' in lane ' + lane if lane else ''} in limits.jsonl since the start "
             f"(others: {others or 'none'})")
    h = hits[-1]
    print(f"{len(hits)} hit(s) of {limit}: value {h.get('value')!r}, wanted {h.get('wanted')!r}, "
          f"lane {h.get('lane')}, request {h.get('request_id')}: {h.get('detail')}")
    if "--cli" in args:
        data = step7.cli_json("limits")
        if data is None:
            fail("archyctl limits --json failed or printed no JSON")
        if not names_limit(data, limit):
            fail(f"archyctl limits --json does not name {limit}: {json.dumps(data, ensure_ascii=False)[:300]}")
        print(f"archyctl limits --json names {limit}")


# ---- fresh session -------------------------------------------------------------------------------


def handover_dir() -> Path:
    """`<brain>/handover`, or with a cockpit (step 8) its `journal/`."""
    return step7.handover_dir()


ARCHY_HEADING = re.compile(r"^## \d{1,2}:\d{2} [—–-] .+\((Agent )?Archy\)\s*$")


def new_journal_entries(before: dict[str, str], d: Path) -> list[tuple[Path, str]]:
    """Step 8: the journal sections Archy appended since `before` (a snapshot of `journal/`),
    oldest first, as (file, section text)."""
    out: list[tuple[Path, str]] = []
    for f in sorted(d.rglob("*.md")) if d.is_dir() else []:
        old = before.get(str(f.relative_to(d)), "")
        now = f.read_text()
        if now == old:
            continue
        added = now[len(old):] if now.startswith(old) else now
        sections = re.split(r"(?m)^(?=## )", added)
        for s in sections:
            first = s.splitlines()[0] if s.strip() else ""
            if ARCHY_HEADING.match(first):
                out.append((f, s.rstrip()))
    return out


def wait_handover(args: list[str]) -> None:
    pos = positional(args, ("--match", "--wait"))
    if not pos:
        fail("usage: step7b.py wait-handover DIR [--match RE] [--wait S]")
    backup = Path(pos[0])
    before = step7.saved_snapshot(backup, handover_dir()) or {}
    pat = rx(opt(args, "--match") or ".")
    deadline = time.time() + float(opt(args, "--wait", "150") or 150)
    d = handover_dir()
    in_journal = step7.cockpit_dir() is not None
    while True:
        if in_journal:
            entries = new_journal_entries(before, d)
            if entries:
                note, text = entries[-1]
                if "**Lagebild:**" not in text:
                    fail(f"the journal entry in {note} has no Lagebild line: {text[:300]!r}")
                if not pat.search(text):
                    fail(f"the handover entry in {note} does not match {pat.pattern!r}: {text[:300]!r}")
                print(f"handover entry in {note} ({len(text.split())} words) matches {pat.pattern!r}")
                return
            if time.time() >= deadline:
                fail(f"no new journal entry of Archy in {d} within the wait")
            time.sleep(1)
            continue
        new = [f for f in sorted(d.glob("*.md")) if f.name not in before] if d.is_dir() else []
        if new:
            note = new[-1]
            text = note.read_text()
            if not pat.search(text):
                fail(f"the handover note {note} does not match {pat.pattern!r}: {text[:300]!r}")
            words = len(text.split())
            print(f"handover note {note} ({words} words) matches {pat.pattern!r}")
            if words > 2000:
                fail(f"the handover note has {words} words, more than the ~1500 asked for")
            return
        if time.time() >= deadline:
            fail(f"no new handover note in {d} within the wait")
        time.sleep(1)


def session_switched(args: list[str]) -> None:
    if not args:
        fail("usage: step7b.py session-switched DIR")
    backup = Path(args[0])
    path = step7.data_dir() / "thinker-sessions.json"
    snap = step7.saved_snapshot(backup, path)

    def main_of(doc: Any) -> str | None:
        m = doc.get("main") if isinstance(doc, dict) else None
        return m.get("session_id") if isinstance(m, dict) else None

    old = main_of(json.loads(snap[""])) if snap else None
    try:
        now = json.loads(path.read_text())
    except (OSError, ValueError) as e:
        fail(f"cannot read {path}: {e}")
        raise
    prev = now.get("previous") if isinstance(now, dict) else None
    prev_id = prev.get("session_id") if isinstance(prev, dict) else None
    main = main_of(now)
    if not main:
        fail(f"no main session in {path}")
    if old and main == old:
        fail(f"the main session is still {old}")
    if old and prev_id != old:
        fail(f"previous is {prev_id}, expected the old main session {old}")
    print(f"main session {main}, previous {prev_id}")


# ---- main ----------------------------------------------------------------------------------------


COMMANDS = {
    "config-save": config_save,
    "config-set": config_set,
    "config-get": config_get,
    "config-restore": config_restore,
    "runs-overlap": runs_overlap,
    "runs-done": runs_done,
    "limits-has": limits_has,
    "wait-handover": wait_handover,
    "session-switched": session_switched,
}


def main(argv: list[str]) -> None:
    if not argv or argv[0] not in COMMANDS:
        print(__doc__)
        sys.exit(2)
    COMMANDS[argv[0]](argv[1:])


if __name__ == "__main__":
    main(sys.argv[1:])
