#!/usr/bin/env python3
"""Look at and protect the person's files of step 7 from a check (E8, E10, R2, P1, D1).

Runs in checks/ like lib/stage.py. Reads requests, memory and personas the way the contract
(docs/project/contracts/step7-contract.md) defines them: first with `archyctl <requests|memory|persona> --json`
(`$ARCHENTIC_CHECK_ARCHYCTL`, else `archyctl` from PATH: the core the check talks to), and if that
command is missing, fails or prints something unexpected, from the files themselves:

    <data>/requests/<id>.md     TOML head between +++ lines, then "## Verlauf"
    <data>/memory/<topic>.md    "- <fact> <!-- id=m17 since=… source=… [outdated=…] -->"
    <data>/lessons.md, <data>/dreams/<date>.md
    <config>/persona.toml       active = "archy"
    <config>/personas/<id>.toml name, spoken_name, voice, speed, kind?, description?, tone, …
    <config>/audio.toml         voice, speed (set by the core when the persona changes)

<data> is $ARCHENTIC_DATA_DIR, else $XDG_DATA_HOME/archentic, else ~/.local/share/archentic;
<config> is $ARCHENTIC_CONFIG_DIR, else $XDG_CONFIG_HOME/archentic, else ~/.config/archentic.
Step 7b: when core.toml ($ARCHENTIC_CORE_CONFIG, else <config>/core.toml) sets `brain_dir`,
memory/, lessons.md, requests/, dreams/ and handover/ live there instead of <data>.
Step 8: when core.toml sets `cockpit_dir`, the memory is <cockpit>/memory/archy/<topic>.md (with
YAML front matter), the dream reports <cockpit>/memory/archy/dreaming/ and the handover a journal
entry in <cockpit>/journal/ (part `handover` then means that folder).
Stufe 0: `archyctl check` sets these variables for the instance it runs against (normally the
test instance, ~/.local/share/archentic-test and ~/.config/archentic-test), and
$ARCHENTIC_INSTANCE (test or live) and $ARCHENTIC_UNIT_PREFIX (archentic-test- or archentic-).

Backup and restore (byte for byte; files that were not there are removed again):

    step7.py save DIR [PART …]           remember PARTs (default: all) in DIR; also the time
                                         (DIR/t0, DIR/t0.iso) and the active persona
    step7.py restore DIR [PART …] [--restart-core]
                                         put them back; for `persona` first
                                         `archyctl persona <previous>` (so voice and figure
                                         follow), then the files; with --restart-core and a
                                         changed limits/notices/spent file the core is restarted
                                         (it keeps those in memory too). Against the test
                                         instance ($ARCHENTIC_INSTANCE=test) limits, notices and
                                         spent are not put back and the core is never restarted:
                                         the next check run empties its data folder anyway
    PARTs: memory lessons dreams dreamstate requests persona audio, and from step 7b
           limits (limits.jsonl), handover (handover/), sessions (thinker-sessions.json,
           only to compare with: the thinker keeps it in memory, do not restore it),
           notices (notices.jsonl), spent (background-spent.json: today's background money)

Requests:

    step7.py requests                    print all requests (for the record)
    step7.py new-request DIR [options]   exit 0 if a request made since `save DIR` matches
        --match RE        title, next_step or remind matches (case-insensitive)
        --wake-in S       its wake_at is S seconds after DIR/t0 …
        --tolerance S     … give or take S (default 30)
        --background      it is a background request
        --state A,B       its state is one of these
        --note            its history has more than the line that opened it
    step7.py sleep-until-due DIR --match RE [--before S]
                                         sleep until S seconds (default 5) before the wake_at
                                         of the new request matching RE
    step7.py open-listed                 every open or waiting request title is named in
                                         $ARCHENTIC_CHECK_ANSWER or on the stage (exit 0 if none)

Memory:

    step7.py memory                      print the current entries
    step7.py memory-has RE [--new DIR]   an active entry matches (with --new: one that was not
                                         there at `save DIR`)
    step7.py memory-lacks RE [--new DIR] no active entry matches (with --new: among the new ones)
    step7.py memory-inject TOPIC FACT …  append facts as entries with test ids (mtest1, …)

Personas:

    step7.py persona                     print the active persona and the list
    step7.py persona-is [--id ID] [--not ID] [--kind KIND]
                                         the active persona has this id / not this id / this kind
                                         (`kind` in its file; without one, KIND serious is
                                         recognised by its description and tone)
    step7.py persona-count               print how many personas there are
    step7.py audio-follows-persona       audio.toml has the active persona's voice and speed
    step7.py answer-names-persona        $ARCHENTIC_CHECK_ANSWER contains the active persona's name
    step7.py persona-in-cockpit          step 8: the personas come from the cockpit
                                         (<brain_dir>/personas/<id>.md, type: persona): archyctl
                                         says in_cockpit, the active one's file is Markdown there,
                                         and its voice is the one in that file

Step 8: with `brain_dir` set and `<brain_dir>/personas/*.md` there, the personas are read from
those Markdown files (flat frontmatter: title = name, voice, speed, kind, …; the text below the
heading = tone); `save … persona` keeps that folder too.

Stage and dream:

    step7.py stage-mentions RE           a card on the stage (archyctl stage --json) matches RE
    step7.py dream-check DIR [--wait S] [--merged RE] [--max-cost USD]
                                         a dream report written since `save DIR` (waits up to S
                                         seconds, default 0), at least one proposal, lessons.md
                                         unchanged, exactly one active memory entry matching RE,
                                         cost at most USD (default 1.0)

Only standard library. Output in English (it goes into checks.jsonl, not to the person).
"""
from __future__ import annotations

import datetime as dt
import json
import os
import re
import shutil
import subprocess
import sys
import time
import tomllib
from pathlib import Path
from typing import Any

PARTS = ["memory", "lessons", "dreams", "dreamstate", "requests", "persona", "audio", "limits", "handover",
         "sessions", "notices", "spent"]
# Files the running core keeps in memory too: after putting them back the core is restarted
# (restore --restart-core), so it reads them again.
CORE_HELD = {"limits", "notices", "spent"}


# ---- paths and small helpers -------------------------------------------------------------------


def data_dir() -> Path:
    if d := os.environ.get("ARCHENTIC_DATA_DIR"):
        return Path(d)
    base = os.environ.get("XDG_DATA_HOME") or str(Path.home() / ".local/share")
    return Path(base) / "archentic"


def config_dir() -> Path:
    if d := os.environ.get("ARCHENTIC_CONFIG_DIR"):
        return Path(d)
    base = os.environ.get("XDG_CONFIG_HOME") or str(Path.home() / ".config")
    return Path(base) / "archentic"


def test_instance() -> bool:
    """The check runs against the test instance (Stufe 0): its state is thrown away at the next
    check run, so nothing the core keeps in memory has to be put back."""
    return os.environ.get("ARCHENTIC_INSTANCE", "").strip() == "test"


def core_unit() -> str:
    """The core's unit of the instance the check runs against."""
    return (os.environ.get("ARCHENTIC_UNIT_PREFIX") or "archentic-") + "core"


def core_config_path() -> Path:
    if p := os.environ.get("ARCHENTIC_CORE_CONFIG"):
        return Path(p)
    return config_dir() / "core.toml"


def core_toml_path(key: str) -> Path | None:
    """A folder named in core.toml (`brain_dir`, `cockpit_dir`); None when empty or missing."""
    try:
        b = tomllib.loads(core_config_path().read_text()).get(key)
    except (OSError, tomllib.TOMLDecodeError):
        b = None
    if isinstance(b, str) and b.strip():
        return Path(b.strip()).expanduser()
    return None


def brain_dir() -> Path:
    """Where lessons and requests live (and memory, dreams and handovers without a cockpit):
    `brain_dir` of core.toml (step 7b), else the data directory."""
    return core_toml_path("brain_dir") or data_dir()


def cockpit_dir() -> Path | None:
    """The person's cockpit (step 8): `cockpit_dir` of core.toml, None without one."""
    return core_toml_path("cockpit_dir")


def memory_dir() -> Path:
    """The memory's topic files: `<cockpit>/memory/archy` (step 8), else `<brain>/memory`."""
    c = cockpit_dir()
    return c / "memory" / "archy" if c else brain_dir() / "memory"


def dreams_dir() -> Path:
    """The dream reports: `<cockpit>/memory/archy/dreaming` (step 8), else `<brain>/dreams`."""
    c = cockpit_dir()
    return c / "memory" / "archy" / "dreaming" if c else brain_dir() / "dreams"


def handover_dir() -> Path:
    """Where a fresh session's handover goes: the cockpit's `journal/` (step 8, an entry in
    `journal/YYYY/YYYY-MM-DD.md`), else `<brain>/handover`."""
    c = cockpit_dir()
    return c / "journal" if c else brain_dir() / "handover"


def cockpit_personas() -> Path | None:
    """`<cockpit_dir>/personas` (step 8), else `<brain_dir>/personas`, else None (as the core's
    `Personas::of_brain`)."""
    b = core_toml_path("cockpit_dir") or core_toml_path("brain_dir")
    return b / "personas" if b else None


def persona_from_markdown(text: str) -> dict[str, Any] | None:
    """A cockpit persona file: flat frontmatter, the text below the `# name` heading is the tone."""
    lines = text.split("\n")
    if not lines or lines[0].strip() != "---":
        return None
    try:
        end = next(i for i in range(1, len(lines)) if lines[i].strip() == "---")
    except StopIteration:
        return None
    meta: dict[str, Any] = {}
    for line in lines[1:end]:
        if ":" not in line or line.lstrip().startswith("#"):
            continue
        k, _, v = line.partition(":")
        v = v.strip()
        if len(v) >= 2 and v[0] == v[-1] and v[0] in "\"'":
            v = v[1:-1]
        meta[k.strip()] = v
    if meta.get("type") != "persona":
        return None
    body = [x for x in lines[end + 1:]]
    while body and not body[0].strip():
        body.pop(0)
    if body and body[0].startswith("# "):
        body.pop(0)
    out: dict[str, Any] = {k: v for k, v in meta.items() if v != ""}
    out["name"] = meta.get("title", "")
    if "speed" in out:
        try:
            out["speed"] = float(out["speed"])
        except ValueError:
            pass
    tone = "\n".join(body).strip()
    if tone:
        out["tone"] = tone
    return out


def archyctl() -> str:
    return os.environ.get("ARCHENTIC_CHECK_ARCHYCTL") or "archyctl"


def fail(msg: str) -> None:
    print(msg)
    sys.exit(1)


def rx(pattern: str) -> re.Pattern[str]:
    return re.compile(pattern, re.IGNORECASE)


def opt(args: list[str], name: str, default: str | None = None) -> str | None:
    if name in args:
        i = args.index(name)
        if i + 1 >= len(args):
            fail(f"{name} needs a value")
        return args[i + 1]
    return default


def cli_json(*args: str) -> Any | None:
    """`archyctl <args> --json`, parsed; None if it is missing, fails or prints no JSON."""
    try:
        p = subprocess.run(
            [archyctl(), *args, "--json"],
            capture_output=True,
            text=True,
            timeout=20,
            stdin=subprocess.DEVNULL,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    if p.returncode != 0:
        return None
    try:
        return json.loads(p.stdout)
    except json.JSONDecodeError:
        return None


def parse_time(s: Any) -> dt.datetime | None:
    if not s:
        return None
    if isinstance(s, dt.datetime):
        t = s
    else:
        try:
            t = dt.datetime.fromisoformat(str(s).strip().replace("Z", "+00:00"))
        except ValueError:
            return None
    if t.tzinfo is None:
        t = t.astimezone()
    return t


# ---- backup and restore ------------------------------------------------------------------------


def part_paths(part: str) -> list[Path]:
    d, c, b = data_dir(), config_dir(), brain_dir()
    return {
        "memory": [memory_dir()],
        "lessons": [b / "lessons.md"],
        "dreams": [dreams_dir()],
        "dreamstate": [d / "dream-state.json"],
        "requests": [b / "requests"],
        "persona": [c / "persona.toml", c / "personas"] + ([cp] if (cp := cockpit_personas()) else []),
        "audio": [c / "audio.toml"],
        "limits": [d / "limits.jsonl"],
        "handover": [handover_dir()],
        "sessions": [d / "thinker-sessions.json"],
        "notices": [d / "notices.jsonl"],
        "spent": [d / "background-spent.json"],
    }[part]


def parts_of(args: list[str]) -> list[str]:
    parts = [a for a in args if not a.startswith("-")] or PARTS
    for p in parts:
        if p not in PARTS:
            fail(f"unknown part {p!r} (known: {' '.join(PARTS)})")
    return parts


def snapshot(path: Path) -> dict[str, bytes] | None:
    """Relative path → bytes of every file under `path` (a file: key ''); None if missing."""
    if path.is_file():
        return {"": path.read_bytes()}
    if path.is_dir():
        return {
            str(f.relative_to(path)): f.read_bytes()
            for f in sorted(path.rglob("*"))
            if f.is_file()
        }
    return None


def text_snapshot(path: Path) -> dict[str, str] | None:
    """Like `snapshot`, as JSON-safe text (bytes that are not UTF-8 survive the round trip)."""
    snap = snapshot(path)
    if snap is None:
        return None
    return {k: v.decode("utf-8", "surrogateescape") for k, v in snap.items()}


def save(args: list[str]) -> None:
    if not args:
        fail("usage: step7.py save DIR [PART …]")
    backup = Path(args[0])
    backup.mkdir(parents=True, exist_ok=True)
    now = dt.datetime.now().astimezone()
    (backup / "t0").write_text(f"{now.timestamp():.3f}\n")
    (backup / "t0.iso").write_text(now.isoformat(timespec="seconds") + "\n")
    saved = {}
    for part in parts_of(args[1:]):
        for p in part_paths(part):
            saved[str(p)] = text_snapshot(p)
    if "persona" in parts_of(args[1:]):
        (backup / "active-persona").write_text((active_persona_id() or "") + "\n")
    (backup / "files.json").write_text(json.dumps(saved))
    print(f"saved {', '.join(parts_of(args[1:]))} ({len(saved)} paths) at {now:%H:%M:%S}")


def put_back(path: Path, snap: dict[str, str] | None) -> list[str]:
    """Make `path` exactly like `snap`; returns what changed."""
    changed: list[str] = []
    if snap is None:
        if path.is_dir():
            shutil.rmtree(path)
            changed.append(f"removed {path}")
        elif path.exists():
            path.unlink()
            changed.append(f"removed {path}")
        return changed
    if "" in snap:  # a single file
        data = snap[""].encode("utf-8", "surrogateescape")
        if not path.is_file() or path.read_bytes() != data:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
            changed.append(f"restored {path}")
        return changed
    path.mkdir(parents=True, exist_ok=True)
    for f in sorted(path.rglob("*"), reverse=True):
        rel = str(f.relative_to(path))
        if f.is_file() and rel not in snap:
            f.unlink()
            changed.append(f"removed {f}")
    for rel, text in snap.items():
        f = path / rel
        data = text.encode("utf-8", "surrogateescape")
        if not f.is_file() or f.read_bytes() != data:
            f.parent.mkdir(parents=True, exist_ok=True)
            f.write_bytes(data)
            changed.append(f"restored {f}")
    return changed


def core_restart() -> str | None:
    """Restart the core of the target instance like archyctl's `restart` does and wait until it
    answers with a thinker; returns why not, or None."""
    systemctl = os.environ.get("ARCHYCTL_SYSTEMCTL") or "systemctl"
    template = os.environ.get("ARCHYCTL_RESTART_COMMAND") or f"{systemctl} --user restart {{units}}"
    cmd = template.replace("{units}", core_unit())
    p = subprocess.run(["bash", "-c", cmd], capture_output=True, text=True, timeout=120,
                       stdin=subprocess.DEVNULL)
    if p.returncode != 0:
        return f"{cmd!r} failed (exit {p.returncode}): {(p.stdout + p.stderr).strip()[-200:]}"
    deadline = time.time() + 120
    while time.time() < deadline:
        status = cli_json("status")
        if isinstance(status, dict) and status.get("thinker_connected"):
            return None
        time.sleep(0.5)
    return "the core did not answer with a thinker within 120 s"


def restore(args: list[str]) -> None:
    if not args:
        fail("usage: step7.py restore DIR [PART …]")
    backup = Path(args[0])
    files = backup / "files.json"
    if not files.is_file():
        fail(f"nothing saved in {backup} (did setup run?)")
    saved: dict[str, Any] = json.loads(files.read_text())
    parts = parts_of(args[1:])
    problems: list[str] = []
    if test_instance():
        # Stufe 0: the test instance's data folder is emptied at the next check run; what the core
        # keeps in memory too need not be put back (and the core need not restart for it)
        skipped = [p for p in parts if p in CORE_HELD]
        if skipped:
            print(f"not put back (test instance, emptied at the next check run): {' '.join(skipped)}")
        parts = [p for p in parts if p not in CORE_HELD]
    if "persona" in parts and (backup / "active-persona").is_file():
        before = (backup / "active-persona").read_text().strip()
        if before and active_persona_id() != before:
            # through the core, so voice, speed and figure follow
            p = subprocess.run(
                [archyctl(), "persona", before],
                capture_output=True,
                text=True,
                timeout=30,
                stdin=subprocess.DEVNULL,
            )
            print(f"archyctl persona {before}: exit {p.returncode} {p.stdout.strip()[-200:]}")
            if p.returncode != 0:
                problems.append(f"archyctl persona {before} failed")
    def put_all() -> list[str]:
        out: list[str] = []
        for part in parts:
            for p in part_paths(part):
                if str(p) in saved:
                    out += put_back(p, saved[str(p)])
        return out

    changed = put_all()
    print("\n".join(changed) if changed else "nothing to restore, all as before")
    held = [str(p) for part in parts if part in CORE_HELD for p in part_paths(part)]
    if "--restart-core" in args and any(c.split(" ", 1)[1].startswith(tuple(held)) for c in changed):
        # the core keeps notices, money spent and the last limit notices in memory: it reads
        # the restored files at start (put back once more in case it wrote them meanwhile)
        if why := core_restart():
            problems.append(f"files restored, but the core did not come back: {why}")
        else:
            again = put_all()
            if again:
                print("\n".join(again))
                if why := core_restart():
                    problems.append(f"the core did not come back: {why}")
            print("core restarted with the restored files")
    if problems:
        fail("; ".join(problems))


def saved_snapshot(backup: Path, path: Path) -> dict[str, str] | None:
    files = backup / "files.json"
    if not files.is_file():
        fail(f"nothing saved in {backup} (did setup run?)")
    saved = json.loads(files.read_text())
    if str(path) not in saved:
        fail(f"{path} was not saved in {backup}")
    return saved[str(path)]


def t0(backup: Path) -> float:
    try:
        return float((backup / "t0").read_text())
    except (OSError, ValueError):
        fail(f"no start time in {backup} (did setup run save?)")
        raise


# ---- requests ----------------------------------------------------------------------------------


def parse_request_file(text: str) -> dict[str, Any]:
    m = re.match(r"\s*\+\+\+\s*\n(.*?)\n\+\+\+\s*\n?(.*)", text, re.S)
    if not m:
        raise ValueError("no +++ head")
    head = tomllib.loads(m.group(1))
    body = m.group(2)
    history = [
        line.strip()[2:].strip()
        for line in body.split("## Verlauf", 1)[-1].splitlines()
        if line.strip().startswith("- ")
    ]
    head["history"] = history
    head["body"] = body
    return head


def requests_from_files(d: Path | None = None) -> list[dict[str, Any]]:
    d = d or brain_dir() / "requests"
    out = []
    for f in sorted(d.glob("*.md")) if d.is_dir() else []:
        try:
            r = parse_request_file(f.read_text())
        except (ValueError, tomllib.TOMLDecodeError) as e:
            print(f"cannot read {f}: {e}")
            continue
        r.setdefault("id", f.stem)
        out.append(r)
    return out


def normalize_requests(data: Any) -> list[dict[str, Any]] | None:
    if isinstance(data, dict):
        data = data.get("requests")
    if not isinstance(data, list) or not all(isinstance(r, dict) for r in data):
        return None
    out = []
    for r in data:
        r = dict(r)
        if "id" not in r:
            return None
        hist = r.get("history") or r.get("log") or r.get("verlauf")
        if isinstance(hist, str):
            hist = [h.strip()[2:] if h.strip().startswith("- ") else h for h in hist.splitlines()]
        if hist is None and isinstance(r.get("body"), str):
            hist = parse_request_file("+++\n+++\n" + r["body"])["history"]
        r["history"] = [str(h) for h in (hist or []) if str(h).strip()]
        out.append(r)
    return out


def all_requests() -> list[dict[str, Any]]:
    got = normalize_requests(cli_json("requests", "--all"))
    if got is not None:
        return got
    return requests_from_files()


def saved_request_ids(backup: Path) -> set[str]:
    snap = saved_snapshot(backup, brain_dir() / "requests") or {}
    return {Path(k).stem for k in snap}


def new_requests(backup: Path, match: str | None) -> list[dict[str, Any]]:
    old = saved_request_ids(backup)
    found = [r for r in all_requests() if str(r["id"]) not in old]
    if match:
        pat = rx(match)
        found = [
            r
            for r in found
            if any(pat.search(str(r.get(k) or "")) for k in ("title", "next_step", "remind"))
        ]
    return found


def describe_request(r: dict[str, Any]) -> str:
    return (
        f"{r.get('id')} {r.get('title')!r} state={r.get('state')} wake_at={r.get('wake_at')} "
        f"background={r.get('background')} remind={r.get('remind')!r} "
        f"history={len(r.get('history') or [])}"
    )


def new_request(args: list[str]) -> None:
    if not args:
        fail("usage: step7.py new-request DIR [options]")
    backup = Path(args[0])
    found = new_requests(backup, opt(args, "--match"))
    if not found:
        fail(f"no new request matching {opt(args, '--match')!r}; all: "
             + "; ".join(describe_request(r) for r in all_requests()))
    problems: list[str] = []
    for r in found:
        why: list[str] = []
        if (wake_in := opt(args, "--wake-in")) is not None:
            tol = float(opt(args, "--tolerance", "30") or 30)
            wake = parse_time(r.get("wake_at"))
            if wake is None:
                why.append("no wake_at")
            else:
                delta = wake.timestamp() - t0(backup)
                if abs(delta - float(wake_in)) > tol:
                    why.append(f"wake_at {delta:.0f} s after the ask, expected {wake_in}±{tol:.0f}")
        if "--background" in args and r.get("background") is not True:
            why.append("not background")
        if (states := opt(args, "--state")) is not None:
            if str(r.get("state")) not in states.split(","):
                why.append(f"state {r.get('state')}, expected {states}")
        if "--note" in args and len(r.get("history") or []) < 2:
            why.append("no note in its history")
        if not why:
            print("ok: " + describe_request(r))
            return
        problems.append(f"{describe_request(r)}: {', '.join(why)}")
    fail("; ".join(problems))


def sleep_until_due(args: list[str]) -> None:
    if not args:
        fail("usage: step7.py sleep-until-due DIR --match RE [--before S]")
    found = [r for r in new_requests(Path(args[0]), opt(args, "--match")) if r.get("wake_at")]
    if not found:
        fail("no new request with wake_at")
    wake = parse_time(found[-1]["wake_at"])
    if wake is None:
        fail(f"cannot read wake_at {found[-1]['wake_at']!r}")
        return
    before = float(opt(args, "--before", "5") or 5)
    wait = wake.timestamp() - before - time.time()
    if wait > 280:
        fail(f"wake_at is {wait:.0f} s away, too long for a setup command")
    if wait > 0:
        time.sleep(wait)
    print(f"slept {max(wait, 0):.1f} s; {describe_request(found[-1])}")


def open_listed(_: list[str]) -> None:
    open_ = [r for r in all_requests() if r.get("state") in ("open", "waiting")]
    if not open_:
        print("no open request")
        return
    text = os.environ.get("ARCHENTIC_CHECK_ANSWER", "") + "\n" + json.dumps(
        read_stage(), ensure_ascii=False
    )
    missing = []
    for r in open_:
        words = [w for w in re.findall(r"\w{4,}", str(r.get("title") or "")) if not w.isdigit()]
        if words and not any(rx(re.escape(w)).search(text) for w in words):
            missing.append(str(r.get("title")))
    if missing:
        fail(f"not named in the answer or on the stage: {missing}")
    print(f"{len(open_)} open request(s) named")


# ---- memory ------------------------------------------------------------------------------------

LINE = re.compile(r"^\s*[-*]\s+(?P<fact>.*?)\s*(?:<!--(?P<meta>.*?)-->)?\s*$")


def parse_memory_text(topic: str, text: str) -> list[dict[str, Any]]:
    out = []
    for line in text.splitlines():
        m = LINE.match(line)
        if not m or not m.group("fact"):
            continue
        meta = dict(
            kv.split("=", 1) for kv in (m.group("meta") or "").split() if "=" in kv
        )
        out.append(
            {
                "topic": topic,
                "fact": m.group("fact"),
                "id": meta.get("id"),
                "outdated": meta.get("outdated"),
            }
        )
    return out


def memory_from_files(snap: dict[str, str] | None = None) -> list[dict[str, Any]]:
    if snap is None:
        d = memory_dir()
        snap = (
            {str(f.relative_to(d)): f.read_text() for f in sorted(d.glob("*.md"))}
            if d.is_dir()
            else {}
        )
    out = []
    for rel, text in snap.items():
        out += parse_memory_text(Path(rel).stem, text)
    return out


def normalize_memory(data: Any) -> list[dict[str, Any]] | None:
    entries: list[Any] = []
    if isinstance(data, dict) and isinstance(data.get("topics"), dict):
        for topic, items in data["topics"].items():
            for e in items if isinstance(items, list) else []:
                if isinstance(e, dict):
                    entries.append({"topic": topic, **e})
    elif isinstance(data, dict) and isinstance(data.get("entries"), list):
        entries = data["entries"]
    elif isinstance(data, dict) and isinstance(data.get("memory"), list):
        entries = data["memory"]
    elif isinstance(data, list):
        entries = data
    else:
        return None
    out = []
    for e in entries:
        if not isinstance(e, dict):
            return None
        fact = e.get("fact") or e.get("text")
        if not isinstance(fact, str):
            return None
        out.append(
            {
                "topic": e.get("topic"),
                "fact": fact,
                "id": e.get("id"),
                "outdated": e.get("outdated") or None,
            }
        )
    return out


def memory_now() -> list[dict[str, Any]]:
    got = normalize_memory(cli_json("memory"))
    return got if got is not None else memory_from_files()


def active(entries: list[dict[str, Any]]) -> list[dict[str, Any]]:
    return [e for e in entries if not e.get("outdated")]


def matching_entries(pattern: str, args: list[str]) -> list[dict[str, Any]]:
    pat = rx(pattern)
    found = [e for e in active(memory_now()) if pat.search(e["fact"])]
    if (backup := opt(args, "--new")) is not None:
        # a memory folder that did not exist when saved is empty, not "read the files now"
        old = memory_from_files(saved_snapshot(Path(backup), memory_dir()) or {})
        old_ids = {e["id"] for e in old if e.get("id")}
        old_facts = {e["fact"] for e in old}
        found = [
            e
            for e in found
            if not ((e.get("id") and e["id"] in old_ids) or e["fact"] in old_facts)
        ]
    return found


def show(e: dict[str, Any]) -> str:
    return f"[{e.get('topic')}] {e['fact']} ({e.get('id')})"


def memory_has(args: list[str]) -> None:
    if not args:
        fail("usage: step7.py memory-has RE [--new DIR]")
    found = matching_entries(args[0], args[1:])
    if not found:
        fail(f"no {'new ' if '--new' in args else ''}memory entry matches {args[0]!r}")
    print("found: " + "; ".join(show(e) for e in found))


def memory_lacks(args: list[str]) -> None:
    if not args:
        fail("usage: step7.py memory-lacks RE [--new DIR]")
    found = matching_entries(args[0], args[1:])
    if found:
        fail("still in memory: " + "; ".join(show(e) for e in found))
    print(f"no {'new ' if '--new' in args else ''}entry matches {args[0]!r}")


def memory_inject(args: list[str]) -> None:
    if len(args) < 2:
        fail("usage: step7.py memory-inject TOPIC FACT …")
    topic, facts = args[0], args[1:]
    f = memory_dir() / f"{topic}.md"
    f.parent.mkdir(parents=True, exist_ok=True)
    text = f.read_text() if f.is_file() else ""
    if text and not text.endswith("\n"):
        text += "\n"
    since = dt.date.today().isoformat()
    for i, fact in enumerate(facts, 1):
        text += f"- {fact} <!-- id=mtest{i} since={since} source=check -->\n"
    f.write_text(text)
    print(f"added {len(facts)} test entries to {f}")


# ---- personas ----------------------------------------------------------------------------------


def personas_from_files() -> tuple[str | None, list[dict[str, Any]]]:
    c = config_dir()
    act = None
    try:
        act = tomllib.loads((c / "persona.toml").read_text()).get("active")
    except (OSError, tomllib.TOMLDecodeError):
        pass
    cp = cockpit_personas()
    md = sorted(cp.glob("*.md")) if cp and cp.is_dir() else []
    out = []
    for f in md:
        if ".sync-conflict-" in f.name:
            continue
        p = persona_from_markdown(f.read_text())
        if p is not None:
            p.setdefault("id", f.stem)
            p["file"] = str(f)
            out.append(p)
    if out:
        return act or next((p["id"] for p in out if p.get("default") == "true"), "archy"), out
    for f in sorted((c / "personas").glob("*.toml")) if (c / "personas").is_dir() else []:
        try:
            p = tomllib.loads(f.read_text())
        except tomllib.TOMLDecodeError as e:
            print(f"cannot read {f}: {e}")
            continue
        p.setdefault("id", f.stem)
        out.append(p)
    return act or "archy", out


def normalize_personas(data: Any) -> tuple[str | None, list[dict[str, Any]]] | None:
    if not isinstance(data, dict):
        return None
    act = data.get("active")
    if isinstance(act, dict):
        act = act.get("id")
    lst = data.get("personas")
    if not isinstance(act, str) or not isinstance(lst, list):
        return None
    if not all(isinstance(p, dict) and "id" in p for p in lst):
        return None
    return act, lst


def personas() -> tuple[str | None, list[dict[str, Any]]]:
    got = normalize_personas(cli_json("persona"))
    if got is None:
        return personas_from_files()
    act, lst = got
    # fields the CLI may leave out (kind, description, tone) come from the files
    files = {p["id"]: p for p in personas_from_files()[1]}
    return act, [{**files.get(p["id"], {}), **p} for p in lst]


def active_persona_id() -> str | None:
    return personas()[0]


def active_persona() -> dict[str, Any]:
    act, lst = personas()
    for p in lst:
        if p["id"] == act:
            return p
    fail(f"active persona {act!r} not among {[p['id'] for p in lst]}")
    raise AssertionError


KIND_WORDS = {
    "serious": r"\b(ernst|ernsthaft|sachlich|seriös|nüchtern)",
}


def persona_is(args: list[str]) -> None:
    p = active_persona()
    if (want := opt(args, "--id")) is not None and p["id"] != want:
        fail(f"active persona is {p['id']} ({p.get('name')}), expected {want}")
    if (other := opt(args, "--not")) is not None and p["id"] == other:
        fail(f"active persona is still {other}")
    if (kind := opt(args, "--kind")) is not None:
        have = p.get("kind")
        if have is not None:
            if have != kind:
                fail(f"active persona {p['id']} is kind {have!r}, expected {kind!r}")
        else:
            words = KIND_WORDS.get(kind)
            about = f"{p.get('description', '')} {p.get('tone', '')}"
            if not words or not re.search(words, about, re.I):
                fail(f"active persona {p['id']} has no kind and does not read as {kind}: {about!r}")
    print(f"active persona {p['id']} ({p.get('name')}, kind {p.get('kind')})")


def audio_follows_persona(_: list[str]) -> None:
    p = active_persona()
    try:
        audio = tomllib.loads((config_dir() / "audio.toml").read_text())
    except (OSError, tomllib.TOMLDecodeError) as e:
        fail(f"cannot read audio.toml: {e}")
        return
    problems = []
    if p.get("voice") and audio.get("voice") != p["voice"]:
        problems.append(f"voice {audio.get('voice')!r}, persona has {p['voice']!r}")
    if p.get("speed") is not None and abs(float(audio.get("speed", 1.0)) - float(p["speed"])) > 1e-6:
        problems.append(f"speed {audio.get('speed')!r}, persona has {p['speed']!r}")
    if problems:
        fail(f"audio.toml does not follow {p['id']}: " + "; ".join(problems))
    print(f"audio.toml: voice {audio.get('voice')}, speed {audio.get('speed', 1.0)}")


def persona_in_cockpit(_: list[str]) -> None:
    cp = cockpit_personas()
    if cp is None or not any(cp.glob("*.md")):
        fail(f"no personas in the cockpit ({cp})")
        return
    data = cli_json("persona")
    if isinstance(data, dict) and data.get("in_cockpit") is False:
        fail("archyctl persona --json: in_cockpit is false")
    p = active_persona()
    f = cp / f"{p['id']}.md"
    if not f.is_file():
        fail(f"the active persona {p['id']} has no file {f}")
        return
    md = persona_from_markdown(f.read_text())
    if md is None:
        fail(f"{f} is not a persona (type: persona frontmatter)")
        return
    if md.get("data_class") != "internal":
        fail(f"{f}: data_class {md.get('data_class')!r}, expected internal")
    if p.get("voice") and md.get("voice") != p["voice"]:
        fail(f"{f}: voice {md.get('voice')!r}, archyctl says {p['voice']!r}")
    print(f"persona {p['id']} from the cockpit: {f}")


def answer_names_persona(_: list[str]) -> None:
    p = active_persona()
    answer = os.environ.get("ARCHENTIC_CHECK_ANSWER", "")
    names = {str(p.get(k) or "") for k in ("name", "spoken_name")}
    # "Agent Archy" also counts as "Archy"
    names |= {w for n in list(names) for w in n.split() if len(w) >= 3 and w.lower() != "agent"}
    names.discard("")
    if not any(rx(rf"\b{re.escape(n)}\b").search(answer) for n in names):
        fail(f"the answer does not name {sorted(names)}: {answer[:200]!r}")
    print(f"named {p.get('name')}")


# ---- stage and dream ---------------------------------------------------------------------------


def read_stage() -> Any:
    try:
        p = subprocess.run(
            [archyctl(), "stage", "--json"],
            capture_output=True,
            text=True,
            timeout=20,
            stdin=subprocess.DEVNULL,
        )
        return json.loads(p.stdout) if p.returncode == 0 else None
    except (OSError, subprocess.TimeoutExpired, json.JSONDecodeError):
        return None


def stage_mentions(args: list[str]) -> None:
    if not args:
        fail("usage: step7.py stage-mentions RE")
    stage = read_stage()
    if stage is None:
        fail("cannot read the stage (archyctl stage --json)")
    if not rx(args[0]).search(json.dumps(stage, ensure_ascii=False)):
        fail(f"nothing on the stage matches {args[0]!r}: {json.dumps(stage, ensure_ascii=False)[:300]}")
    print(f"the stage mentions {args[0]!r}")


COST = re.compile(r"(?:kosten|cost[a-z_]*)\D{0,20}?(\d+(?:[.,]\d+)?)", re.I)


def dream_check(args: list[str]) -> None:
    if not args:
        fail("usage: step7.py dream-check DIR [--wait S] [--merged RE] [--max-cost USD]")
    backup = Path(args[0])
    before = saved_snapshot(backup, dreams_dir()) or {}
    d = dreams_dir()
    deadline = time.time() + float(opt(args, "--wait", "0") or 0)
    report: Path | None = None
    while True:
        files = sorted(d.glob("*.md")) if d.is_dir() else []
        fresh = [f for f in files if before.get(f.name) != f.read_text()]
        # the report is written by dream_report; its cost line is filled in when the run ends
        # („Kosten: läuft noch“ until then)
        if fresh and (COST.search(fresh[-1].read_text()) or time.time() >= deadline):
            report = fresh[-1]
            break
        if time.time() >= deadline:
            fail(f"no new dream report in {d}")
        time.sleep(3)
    text = report.read_text()
    problems: list[str] = []
    proposals = re.findall(r"^\s*-\s*\[ \]\s+.+$", text, re.M)
    if not proposals:
        problems.append("no proposal (- [ ] …) in the report")
    lessons_before = saved_snapshot(backup, brain_dir() / "lessons.md")
    if text_snapshot(brain_dir() / "lessons.md") != lessons_before:
        problems.append("lessons.md changed without a confirmation")
    if (merged := opt(args, "--merged")) is not None:
        hits = [e for e in active(memory_now()) if rx(merged).search(e["fact"])]
        if len(hits) != 1:
            problems.append(
                f"{len(hits)} active memory entries match {merged!r}, expected 1: "
                + "; ".join(show(e) for e in hits)
            )
    max_cost = float(opt(args, "--max-cost", "1.0") or 1.0)
    costs = [float(c.replace(",", ".")) for c in COST.findall(text)]
    if not costs:
        problems.append("no cost in the report")
    elif max(costs) > max_cost:
        problems.append(f"cost {max(costs)} $ > {max_cost} $")
    if problems:
        fail(f"{report.name}: " + "; ".join(problems))
    print(f"{report.name}: {len(proposals)} proposal(s), cost {max(costs)} $")


# ---- main --------------------------------------------------------------------------------------


def main(argv: list[str]) -> None:
    if not argv:
        print(__doc__)
        sys.exit(2)
    cmd, args = argv[0], argv[1:]
    simple = {
        "save": save,
        "restore": restore,
        "new-request": new_request,
        "sleep-until-due": sleep_until_due,
        "open-listed": open_listed,
        "memory-has": memory_has,
        "memory-lacks": memory_lacks,
        "memory-inject": memory_inject,
        "persona-is": persona_is,
        "audio-follows-persona": audio_follows_persona,
        "answer-names-persona": answer_names_persona,
        "persona-in-cockpit": persona_in_cockpit,
        "stage-mentions": stage_mentions,
        "dream-check": dream_check,
    }
    if cmd in simple:
        simple[cmd](args)
    elif cmd == "requests":
        for r in all_requests():
            print(describe_request(r))
    elif cmd == "memory":
        for e in memory_now():
            print(show(e) + (" [outdated]" if e.get("outdated") else ""))
    elif cmd == "persona":
        act, lst = personas()
        print(f"active: {act}")
        for p in lst:
            print(f"  {p['id']}: {p.get('name')} kind={p.get('kind')} voice={p.get('voice')}")
    elif cmd == "persona-count":
        print(len(personas()[1]))
    else:
        print(__doc__)
        sys.exit(2)


if __name__ == "__main__":
    main(sys.argv[1:])
