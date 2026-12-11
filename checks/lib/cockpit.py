#!/usr/bin/env python3
"""Look at the person's cockpit from a check (step 8, C1 and C2; docs/project/contracts/step8-contract.md).

Runs in checks/ like lib/step7.py, whose paths it uses: the cockpit is `cockpit_dir` of the
target instance's core.toml ($ARCHENTIC_CORE_CONFIG, else <config>/core.toml). Against the test
instance that is its copy of the test brain (checks/fixtures/brain, made-up data). Checks that
write must never touch the person's real cockpit, so they start with `require-test-brain`.

    cockpit.py require-test-brain      fail unless cockpit_dir is set and is a copy of the test
                                       brain (marker file .archentic-test-brain)
    cockpit.py memory-file RE          a topic file in <cockpit>/memory/archy/ has valid front
                                       matter (type note, status draft|stable|outdated, title,
                                       data_class) and an active entry matching RE
    cockpit.py journal-entry DIR --match RE
                                       since `step7.py save DIR handover` Archy appended a
                                       journal entry `## HH:MM — … (Archy)` matching RE, with
                                       the line `- **Lagebild:** aktualisiert | geprüft,
                                       unverändert`
    cockpit.py lint [DIR]              the cockpit (default: cockpit_dir) by the conventions
                                       that `tools/mgmt check` of the person's cockpit checks:
                                       the map of folders in AGENTS.md (<!-- dirs:start -->)
                                       against the real top folders, front matter, data classes,
                                       status values and links of every document
                                       (lib/brain_fixture.py), every journal section's heading
                                       and Lagebild line, and no Syncthing conflict copies

Exit code 0 when fine, 1 when not, 2 on wrong usage. Output in English.
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import brain_fixture as bf  # noqa: E402
import step7  # noqa: E402
from step7 import fail, opt, rx  # noqa: E402

# the rules of the person's cockpit (tools/mgmt check): every journal section from these days on
KOPF_RE = re.compile(r"^\d{1,2}:\d{2}\s+[—–-]\s+\S.*\(\S.*\)\s*$")
LAGEBILD_RE = re.compile(r"\*\*Lagebild:\*\*\s*(aktualisiert|geprüft, unverändert)")
ARCHY_RE = re.compile(r"^## \d{1,2}:\d{2} [—–-] .+\((Agent )?Archy\)\s*$")
NOTE_STATUSES = ("draft", "stable", "outdated")
CONFLICT = ".sync-conflict-"


def cockpit() -> Path:
    c = step7.cockpit_dir()
    if c is None:
        fail("core.toml of the target instance sets no cockpit_dir")
        raise SystemExit(1)
    return c


def require_test_brain(_args: list[str]) -> None:
    c = cockpit()
    if not (c / bf.MARKER).is_file():
        fail(f"{c} is not a copy of the test brain (no {bf.MARKER}): this check writes into the "
             "cockpit and runs only against the test instance")
    print(f"cockpit {c} is the test brain")


def memory_file(args: list[str]) -> None:
    if not args:
        fail("usage: cockpit.py memory-file RE")
    pat = rx(args[0])
    d = step7.memory_dir()
    found = []
    for f in sorted(d.glob("*.md")) if d.is_dir() else []:
        text = f.read_text(encoding="utf-8")
        fields, problems, _ = bf.parse_frontmatter(text)
        entries = [e for e in step7.parse_memory_text(f.stem, text) if not e.get("outdated")]
        if not any(pat.search(e["fact"]) for e in entries):
            continue
        if problems or not fields:
            fail(f"{f}: front matter not valid: {problems or 'missing'}")
        if fields.get("type") != "note" or fields.get("status") not in NOTE_STATUSES:
            fail(f"{f}: type must be note and status one of {NOTE_STATUSES}: {fields}")
        if not fields.get("title") or fields.get("data_class") not in bf.DATA_CLASSES:
            fail(f"{f}: title and a valid data_class are required: {fields}")
        found.append(f"{f.name} (data_class {fields.get('data_class')})")
    if not found:
        fail(f"no memory entry in {d} matches {pat.pattern!r}")
    print("found in " + ", ".join(found))


def journal_entry(args: list[str]) -> None:
    pos = [a for i, a in enumerate(args) if not a.startswith("--") and (i == 0 or args[i - 1] != "--match")]
    if not pos:
        fail("usage: cockpit.py journal-entry DIR --match RE")
    pat = rx(opt(args, "--match") or ".")
    d = cockpit() / "journal"
    before = step7.saved_snapshot(Path(pos[0]), d) or {}
    entries = new_entries(before, d)
    if not entries:
        fail(f"no new journal entry of Archy in {d}")
    for f, text in entries:
        if pat.search(text):
            if not LAGEBILD_RE.search(text):
                fail(f"the entry in {f} has no Lagebild line: {text[:300]!r}")
            print(f"journal entry in {f}: {text.splitlines()[0]}")
            return
    fail(f"no new entry of Archy matches {pat.pattern!r}: {[t[:120] for _, t in entries]}")


def new_entries(before: dict[str, str], d: Path) -> list[tuple[Path, str]]:
    """The sections Archy appended to the journal since `before`, oldest first."""
    out: list[tuple[Path, str]] = []
    for f in sorted(d.rglob("*.md")) if d.is_dir() else []:
        old = before.get(str(f.relative_to(d)), "")
        now = f.read_text(encoding="utf-8")
        if now == old:
            continue
        added = now[len(old):] if now.startswith(old) else now
        for s in re.split(r"(?m)^(?=## )", added):
            first = s.splitlines()[0] if s.strip() else ""
            if ARCHY_RE.match(first):
                out.append((f, s.rstrip()))
    return out


def lint_dir(root: Path) -> list[str]:
    """Problems of a cockpit by the rules `tools/mgmt check` checks (made-up data only)."""
    errors: list[str] = []
    agents = (root / "AGENTS.md").read_text(encoding="utf-8") if (root / "AGENTS.md").is_file() else ""
    m = re.search(r"<!-- dirs:start -->(.*?)<!-- dirs:end -->", agents, re.S)
    if not m:
        errors.append("AGENTS.md: block <!-- dirs:start --> … <!-- dirs:end --> missing")
    else:
        documented = set(re.findall(r"^([a-z][\w-]*)/", m.group(1), re.M))
        actual = {p.name for p in root.iterdir() if p.is_dir() and not p.name.startswith(".")}
        errors += [f"AGENTS.md: folder {d}/ exists but is not on the map" for d in sorted(actual - documented)]
        errors += [f"AGENTS.md: the map names {d}/ but it does not exist" for d in sorted(documented - actual)]
    errors += bf.validate(root)[0]
    for f in sorted((root / "journal").rglob("*.md")) if (root / "journal").is_dir() else []:
        _, _, body = bf.parse_frontmatter(f.read_text(encoding="utf-8"))
        for sec in re.split(r"(?m)^(?=## )", body):
            if not sec.startswith("## "):
                continue
            head = sec.splitlines()[0][3:].strip()
            rel = f.relative_to(root)
            if not KOPF_RE.match(head):
                errors.append(f"{rel} „{head}“: heading must be „## HH:MM — Thema (Agent)“")
            if not LAGEBILD_RE.search(sec):
                errors.append(f"{rel} „{head}“: line „**Lagebild:** aktualisiert | geprüft, unverändert“ missing")
    for p in root.rglob("*"):
        if CONFLICT in p.name:
            errors.append(f"{p.relative_to(root)}: Syncthing conflict copy")
    return errors


def lint(args: list[str]) -> None:
    root = Path(args[0]) if args else cockpit()
    errors = lint_dir(root)
    for e in errors:
        print(e)
    if errors:
        fail(f"{len(errors)} problem(s) in {root}")
    print(f"ok: {root} follows the cockpit's conventions")


COMMANDS = {
    "require-test-brain": require_test_brain,
    "memory-file": memory_file,
    "journal-entry": journal_entry,
    "lint": lint,
}


def main(argv: list[str]) -> None:
    if not argv or argv[0] not in COMMANDS:
        print(__doc__.strip())
        sys.exit(0 if argv and argv[0] in ("-h", "--help") else 2)
    COMMANDS[argv[0]](argv[1:])


if __name__ == "__main__":
    main(sys.argv[1:])
