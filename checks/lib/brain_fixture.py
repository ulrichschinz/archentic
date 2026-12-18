#!/usr/bin/env python3
"""The test brain: a small cockpit with invented data in checks/fixtures/brain/ (stage 0).

The test instance gets a fresh copy of it as its `cockpit_dir` (step 8) whenever it is reset
(`~/.local/share/archentic-test/brain/`), so checks never read or write the person's real brain.
Every person, company, number and event in it is invented (docs/project/contracts/test-brain.md).

    brain_fixture.py validate [DIR]              check DIR (default: the fixture): every .md has
                                                 YAML frontmatter with type, title and a valid
                                                 data_class, status where the type has one, and
                                                 every relative link resolves inside DIR
    brain_fixture.py copy TARGET [--source DIR]  replace TARGET with a fresh copy of the fixture
                                                 (validated first). TARGET must be missing, empty
                                                 or an earlier copy (it carries the marker file
                                                 .archentic-test-brain); anything else is refused

Exit code 0 when everything is fine, 1 when the check or the copy failed, 2 on wrong usage.
Only standard library. Output in English (it goes into logs and checks.jsonl).

Files and folders the core writes into a brain (memory/, requests/, dreams/, handover/,
archentic-export/, lessons.md) are native to archentic and not validated, like the native
OpenClaw files under memory/ in the person's cockpit. personas/ (step 8) is a cockpit folder:
`type: persona` documents, validated like the rest.
"""
from __future__ import annotations

import os
import re
import shutil
import sys
import tempfile
from pathlib import Path
from urllib.parse import unquote

HERE = Path(__file__).resolve().parent
FIXTURE = HERE.parent / "fixtures" / "brain"
MARKER = ".archentic-test-brain"

DATA_CLASSES = ("public", "internal", "confidential", "pii")
REQUIRED = ("type", "title", "data_class")
# Status values per type, as in the cockpit conventions; types not listed have no status.
STATUSES: dict[str, tuple[str, ...]] = {
    "project": ("idea", "active", "on-hold", "done", "dropped"),
    "decision": ("proposed", "decided", "superseded", "rejected"),
    "meeting": ("planned", "done"),
    "contact-org": ("active", "inactive"),
    "contact-person": ("active", "inactive"),
    "note": ("draft", "stable", "outdated"),
    "brief": ("open", "done"),
    # step 8: the cards of the Mappe (proposals/)
    "proposal": ("open", "approved", "rejected", "revise", "done", "failed", "expired"),
}
# Written by the core when brain_dir points here (crates/core/src/brain.rs); memory/ is also the
# cockpit's own working memory, Archy writes memory/archy/ in it when cockpit_dir points here (step 8).
# personas/ is a cockpit folder (step 8) and validated like the others.
NATIVE = {"memory", "requests", "dreams", "handover", "archentic-export", "lessons.md",
          # skills (SKILL.md with their own front matter, e.g. skills/waechter/, step 8d) and
          # templates: tools/mgmt check of the cockpit skips them too (SKIP_DIRS)
          "skills", "templates"}

KEY_RE = re.compile(r"^[a-z_][a-z0-9_]*$")
LINK_RE = re.compile(r"(?<!!)\[[^\]]*\]\(\s*<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\s*\)")
IMAGE_RE = re.compile(r"!\[[^\]]*\]\(\s*<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\s*\)")
SCHEME_RE = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")
FENCE_RE = re.compile(r"^(```|~~~).*?^\1[^\n]*$", re.M | re.S)
CODE_RE = re.compile(r"`[^`\n]*`")


def parse_frontmatter(text: str) -> tuple[dict[str, str | list[str]], list[str], str]:
    """Split TEXT into (fields, problems, body). Only flat `key: value` and `[a, b]` lists."""
    lines = text.split("\n")
    if not lines or lines[0].rstrip("\r") != "---":
        return {}, ["no frontmatter (first line is not ---)"], text
    try:
        end = next(i for i in range(1, len(lines)) if lines[i].rstrip("\r") == "---")
    except StopIteration:
        return {}, ["frontmatter not closed (no second ---)"], text
    fields: dict[str, str | list[str]] = {}
    problems: list[str] = []
    for n, raw in enumerate(lines[1:end], start=2):
        line = raw.rstrip("\r")
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if line[0].isspace():
            problems.append(f"frontmatter line {n}: nested or continued value not allowed")
            continue
        key, sep, value = line.partition(":")
        key, value = key.strip(), value.strip()
        if not sep or not KEY_RE.match(key):
            problems.append(f"frontmatter line {n}: not a flat `key: value`")
            continue
        if key in fields:
            problems.append(f"frontmatter line {n}: duplicate key {key}")
            continue
        if value.startswith("["):
            if not value.endswith("]"):
                problems.append(f"frontmatter line {n}: list not closed on the same line")
                continue
            fields[key] = [v.strip().strip("\"'") for v in value[1:-1].split(",") if v.strip()]
        else:
            if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
                value = value[1:-1]
            fields[key] = value
    return fields, problems, "\n".join(lines[end + 1 :])


def links(body: str) -> list[str]:
    """Link targets of Markdown links and images in BODY, outside code blocks and code spans."""
    body = CODE_RE.sub("", FENCE_RE.sub("", body))
    return LINK_RE.findall(body) + IMAGE_RE.findall(body)


def _is_native(rel: Path) -> bool:
    return bool(rel.parts) and rel.parts[0] in NATIVE


def documents(root: Path) -> list[Path]:
    """Every Markdown file of the brain except hidden and native ones, sorted."""
    out = []
    for p in sorted(root.rglob("*.md")):
        rel = p.relative_to(root)
        if any(part.startswith(".") for part in rel.parts) or _is_native(rel):
            continue
        # a folder's README for people needs no frontmatter (as in tools/mgmt check)
        if p.name == "README.md" and len(rel.parts) > 1:
            continue
        out.append(p)
    return out


def check_file(root: Path, path: Path) -> tuple[dict[str, str | list[str]], list[str]]:
    """Problems of one document (empty list = fine) and its frontmatter fields."""
    rel = path.relative_to(root)
    problems: list[str] = []
    if not str(rel).isascii() or " " in str(rel):
        problems.append("path must be ASCII without spaces")
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as e:
        return {}, [f"cannot read: {e}"]
    fields, fm_problems, body = parse_frontmatter(text)
    problems += fm_problems
    if fm_problems and not fields:
        return fields, problems
    for key in REQUIRED:
        if not isinstance(fields.get(key), str) or not fields.get(key):
            problems.append(f"missing {key}")
    dc = fields.get("data_class")
    if isinstance(dc, str) and dc and dc not in DATA_CLASSES:
        problems.append(f"data_class {dc!r} not one of {', '.join(DATA_CLASSES)}")
    typ = fields.get("type")
    if isinstance(typ, str) and typ in STATUSES:
        status = fields.get("status")
        if not status:
            problems.append(f"missing status (type {typ})")
        elif status not in STATUSES[typ]:
            problems.append(f"status {status!r} not one of {', '.join(STATUSES[typ])}")
    root_res = root.resolve()
    for target in links(body):
        if SCHEME_RE.match(target) or target.startswith("#"):
            continue
        if target.startswith("/") or target.startswith("~"):
            problems.append(f"link {target} is not relative")
            continue
        file_part = unquote(target.split("#", 1)[0])
        if not file_part:
            continue
        dest = (path.parent / file_part).resolve()
        if dest != root_res and root_res not in dest.parents:
            problems.append(f"link {target} leaves the brain")
        elif not dest.exists():
            problems.append(f"link {target} does not resolve")
    return fields, problems


def validate(root: Path) -> tuple[list[str], dict[str, int]]:
    """All problems under ROOT as `path: problem` lines, and the number of files per data_class."""
    root = Path(root)
    if not root.is_dir():
        return [f"{root}: not a directory"], {}
    errors: list[str] = []
    classes: dict[str, int] = {}
    docs = documents(root)
    if not docs:
        errors.append(f"{root}: no Markdown files")
    for path in docs:
        fields, problems = check_file(root, path)
        rel = path.relative_to(root)
        errors += [f"{rel}: {p}" for p in problems]
        dc = fields.get("data_class")
        if isinstance(dc, str) and dc in DATA_CLASSES:
            classes[dc] = classes.get(dc, 0) + 1
    return errors, classes


class CopyRefused(Exception):
    """The target cannot be replaced safely, or the source is not a valid brain."""


def copy_fixture(target: Path, source: Path = FIXTURE) -> Path:
    """Replace TARGET with a fresh copy of SOURCE (validated first) and mark it as a test brain.

    TARGET must be missing, an empty directory or an earlier copy (with the marker file); a
    directory with other contents is refused, so a wrong path never wipes real data. The new
    copy is made next to TARGET and renamed into place, so TARGET is never half copied.
    """
    source, target = Path(source).resolve(), Path(target).expanduser().absolute()
    errors, _ = validate(source)
    if errors:
        raise CopyRefused("source is not a valid brain:\n  " + "\n  ".join(errors))
    real = target.resolve()
    if real == source or source in real.parents or real in source.parents:
        raise CopyRefused(f"{target} overlaps the source {source}")
    if target.is_symlink() or (target.exists() and not target.is_dir()):
        raise CopyRefused(f"{target} is not a directory")
    if target.is_dir() and any(target.iterdir()) and not (target / MARKER).is_file():
        raise CopyRefused(f"{target} is not empty and not a test brain (no {MARKER}), left alone")
    target.parent.mkdir(parents=True, exist_ok=True)
    fresh = Path(tempfile.mkdtemp(prefix=f".{target.name}.new-", dir=target.parent))
    try:
        shutil.copytree(source, fresh, dirs_exist_ok=True, symlinks=False)
        (fresh / MARKER).write_text(
            "Test brain of the archentic test instance, invented data only.\n"
            "Replaced on every reset by checks/lib/brain_fixture.py copy.\n",
            encoding="utf-8",
        )
        os.chmod(fresh, 0o755)
        old = None
        if target.exists():
            old = Path(tempfile.mkdtemp(prefix=f".{target.name}.old-", dir=target.parent))
            os.rmdir(old)
            target.rename(old)
        fresh.rename(target)
        if old is not None:
            shutil.rmtree(old)
    except BaseException:
        shutil.rmtree(fresh, ignore_errors=True)
        raise
    return target


def main(argv: list[str]) -> int:
    if not argv or argv[0] in ("-h", "--help"):
        print(__doc__.strip())
        return 0 if argv else 2
    cmd, args = argv[0], argv[1:]
    if cmd == "validate" and len(args) <= 1:
        root = Path(args[0]) if args else FIXTURE
        errors, classes = validate(root)
        for e in errors:
            print(e, file=sys.stderr)
        if errors:
            print(f"{len(errors)} problem(s) in {root}", file=sys.stderr)
            return 1
        counts = ", ".join(f"{c} {classes.get(c, 0)}" for c in DATA_CLASSES)
        print(f"ok: {sum(classes.values())} files in {root} ({counts})")
        return 0
    if cmd == "copy" and args:
        source = FIXTURE
        rest = list(args)
        if "--source" in rest:
            i = rest.index("--source")
            if i + 1 >= len(rest):
                print("copy: --source needs a directory", file=sys.stderr)
                return 2
            source = Path(rest[i + 1])
            del rest[i : i + 2]
        if len(rest) != 1:
            print("usage: brain_fixture.py copy TARGET [--source DIR]", file=sys.stderr)
            return 2
        try:
            target = copy_fixture(Path(rest[0]), source)
        except (CopyRefused, OSError) as e:
            print(f"copy refused: {e}", file=sys.stderr)
            return 1
        print(f"copied test brain to {target}")
        return 0
    print(__doc__.strip(), file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
