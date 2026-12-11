#!/usr/bin/env python3
"""The Mappe (step 8) for the checks M1, M2, M3: lay cards down as another agent would, look at
the cards, wait for the morning run (docs/project/contracts/step8-contract.md, 8c).

The cards are files `proposals/YYYY-MM-DD-slug.md` in the cockpit of the target instance:
`cockpit_dir` of its core.toml ($ARCHENTIC_CORE_CONFIG, else <config>/core.toml), else
`<data>/proposals/`. Writing is refused unless that cockpit is a copy of the test brain (marker
file `.archentic-test-brain`): a check never lays a card into the person's real cockpit.

    mappe.py put NAME --path REL --content TEXT [--mode create|append] [--agent A]
                 [--kind K] [--title T] [--raw]   a card of another agent (default claude-code)
                                                  with action cockpit.write; a new file is a note
                                                  with frontmatter around TEXT (--raw: TEXT as
                                                  it is); prints the card's id and remembers it
                                                  as NAME in $ARCHENTIC_CHECK_TMP
    mappe.py status NAME --expect STATUS [--chronicle REGEX]
                                                  the card has this status (and a chronicle line)
    mappe.py file REL (--contains TEXT | --missing)
                                                  a file in the cockpit has TEXT / is not there
    mappe.py revised NAME --match REGEX           an open new version of the card (revises NAME,
                                                  round 1) whose text matches REGEX
    mappe.py freigabe --action REGEX --payload REGEX
                                                  an open card of kind freigabe whose action and
                                                  payload (JSON) match (M1)
    mappe.py save DIR                             remember which cards exist now
    mappe.py kinds DIR --need K1,K2 [--runway-kinds]
                                                  the cards made since `save DIR` have these kinds
                                                  (with --runway-kinds also klaeren and durchsehen,
                                                  if the test thinker has a runway server)
    mappe.py no-duplicates                        no source has two open cards
    mappe.py wait-idle [--timeout S]              wait until no background run works
                                                  (archyctl status --json, lane_runs)

Exit code 0 when the expectation holds, 1 when not, 2 on wrong usage. Standard library only.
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

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from step7 import archyctl, config_dir, core_config_path, data_dir  # noqa: E402

MARKER = ".archentic-test-brain"


def fail(msg: str) -> None:
    print(msg)
    sys.exit(1)


def usage(msg: str) -> None:
    print(msg, file=sys.stderr)
    sys.exit(2)


def opt(args: list[str], name: str, default: str | None = None) -> str | None:
    if name in args:
        i = args.index(name)
        if i + 1 >= len(args):
            usage(f"{name} needs a value")
        return args[i + 1]
    return default


def cockpit() -> Path | None:
    """`cockpit_dir` of the target's core.toml, or None."""
    try:
        c = tomllib.loads(core_config_path().read_text()).get("cockpit_dir")
    except (OSError, tomllib.TOMLDecodeError):
        c = None
    if isinstance(c, str) and c.strip():
        return Path(os.path.expandvars(c.strip())).expanduser()
    return None


def proposals_dir() -> Path:
    c = cockpit()
    return (c if c is not None else data_dir()) / "proposals"


def frontmatter(text: str) -> tuple[dict[str, str], str]:
    if not text.startswith("---\n"):
        return {}, text
    end = text.find("\n---", 4)
    if end < 0:
        return {}, text
    meta: dict[str, str] = {}
    for line in text[4:end].splitlines():
        if ":" not in line or not line.strip():
            continue
        k, _, v = line.partition(":")
        v = v.strip()
        if len(v) >= 2 and v[0] == v[-1] and v[0] in "\"'":
            v = v[1:-1]
        meta[k.strip()] = v
    return meta, text[end + 4 :]


def cards() -> list[dict]:
    """Every card (not the conflict copies): its frontmatter plus `id`, `body`, `payload`."""
    out = []
    d = proposals_dir()
    if not d.is_dir():
        return out
    for p in sorted(d.glob("*.md")):
        if ".sync-conflict-" in p.name:
            continue
        meta, body = frontmatter(p.read_text(encoding="utf-8"))
        if meta.get("type") != "proposal":
            continue
        m = re.search(r"## Nutzlast\s*\n+```json\n(.*?)\n```", body, re.S)
        payload = None
        if m:
            try:
                payload = json.loads(m.group(1))
            except json.JSONDecodeError:
                payload = None
        meta.update(id=p.stem, body=body, payload=payload, path=str(p))
        out.append(meta)
    return out


def card(id_: str) -> dict | None:
    return next((c for c in cards() if c["id"] == id_), None)


def tmp() -> Path:
    t = os.environ.get("ARCHENTIC_CHECK_TMP")
    if not t:
        usage("ARCHENTIC_CHECK_TMP is not set (run from a check)")
    return Path(t)


def remembered(name: str) -> str:
    f = tmp() / f"card-{name}"
    if not f.is_file():
        fail(f"no card {name} was laid down in this check")
    return f.read_text().strip()


def slug(text: str) -> str:
    t = text.lower()
    for a, b in (("ä", "ae"), ("ö", "oe"), ("ü", "ue"), ("ß", "ss")):
        t = t.replace(a, b)
    t = re.sub(r"[^a-z0-9]+", "-", t).strip("-")
    return t[:60].strip("-") or "ohne-titel"


def render(meta: dict[str, str], question: str, context: str, if_yes: str, preview: str,
           payload: dict, laid_by: str) -> str:
    head = "\n".join(f"{k}: {v}" for k, v in meta.items())
    pv = "\n".join(f"> {line}" if line.strip() else ">" for line in preview.splitlines()) or "> (keine)"
    stamp = dt.datetime.now().strftime("%d.%m.%Y %H:%M")
    return (
        f"---\n{head}\n---\n\n# {meta['title'].strip(chr(34))}\n\n"
        f"**Frage:** {question}\n\n**Kontext:** {context}\n\n**Bei Ja:** {if_yes}\n\n"
        f"## Vorschau\n\n{pv}\n\n## Nutzlast\n\n```json\n{json.dumps(payload, ensure_ascii=False, indent=2)}\n```\n\n"
        f"## Antworten\n\n- {stamp} — {laid_by}\n"
    )


def cmd_put(args: list[str]) -> None:
    if not args:
        usage("put NAME --path REL --content TEXT")
    name = args[0]
    root = cockpit()
    if root is None or not (root / MARKER).is_file():
        fail(f"refused: the cockpit {root} is no copy of the test brain ({MARKER} missing)")
    rel = opt(args, "--path") or usage("--path is needed")
    content = opt(args, "--content") or usage("--content is needed")
    mode = opt(args, "--mode", "create")
    agent = opt(args, "--agent", "claude-code")
    kind = opt(args, "--kind", "durchsehen")
    title = opt(args, "--title", f"Notiz {name} anlegen")
    today = dt.date.today().isoformat()
    meta = {
        "type": "proposal",
        "title": f'"{title}"',
        "status": "open",
        "date": today,
        "agent": agent,
        "kind": kind,
        "source": f'"check/{name}"',
        "origin": "internal",
        "action": "cockpit.write",
        "reversible": "yes",
        "expires": today,
        "round": "0",
        "data_class": "internal",
    }
    if mode == "create" and "--raw" not in args:
        # a note as the cockpit's conventions want it (tools/mgmt check stays without errors)
        content = (f'---\ntype: note\ntitle: "{title}"\nstatus: draft\ndate: {today}\n'
                   f"data_class: internal\n---\n\n# {title}\n\n{content}\n")
    payload = {"path": rel, "content": content, "mode": mode}
    text = render(
        meta,
        question=f"Soll ich die Notiz {rel} anlegen?",
        context="Das ist eine Karte aus einer automatischen Prüfung. Sie legt eine Notiz an.",
        if_yes=f"Die Datei {rel} entsteht mit dem Text in der Vorschau.",
        preview=content,
        payload=payload,
        laid_by=f"vorgelegt von {agent} (Prüfung)",
    )
    d = proposals_dir()
    d.mkdir(parents=True, exist_ok=True)
    base = f"{today}-{slug(title)}"
    path, n = d / f"{base}.md", 2
    while path.exists():
        path, n = d / f"{base}-{n}.md", n + 1
    path.write_text(text, encoding="utf-8")
    (tmp() / f"card-{name}").write_text(path.stem)
    print(path.stem)


def cmd_status(args: list[str]) -> None:
    if not args:
        usage("status NAME --expect STATUS")
    id_ = remembered(args[0])
    want = opt(args, "--expect") or usage("--expect is needed")
    c = card(id_)
    if c is None:
        fail(f"card {id_} is gone")
    if c.get("status") != want:
        fail(f"card {id_} is {c.get('status')}, not {want}")
    if (pattern := opt(args, "--chronicle")) is not None:
        answers = c["body"].split("## Antworten", 1)[-1]
        if not re.search(pattern, answers, re.I):
            fail(f"card {id_}: no answer line matches {pattern!r}:\n{answers.strip()}")
    print(f"card {id_}: {want}")


def cmd_file(args: list[str]) -> None:
    if not args:
        usage("file REL (--contains TEXT | --missing)")
    root = cockpit()
    if root is None:
        fail("no cockpit_dir in core.toml")
    p = root / args[0]
    if "--missing" in args:
        if p.exists():
            fail(f"{args[0]} exists")
        print(f"{args[0]} is not there")
        return
    want = opt(args, "--contains") or usage("--contains or --missing")
    if not p.is_file():
        fail(f"{args[0]} does not exist")
    if want not in p.read_text(encoding="utf-8"):
        fail(f"{args[0]} does not contain {want!r}")
    print(f"{args[0]} contains it")


def cmd_revised(args: list[str]) -> None:
    if not args:
        usage("revised NAME --match REGEX")
    old = remembered(args[0])
    pattern = opt(args, "--match") or usage("--match is needed")
    oc = card(old)
    if oc is None or oc.get("status") != "revise":
        fail(f"card {old} is {oc and oc.get('status')}, not revise")
    new = [c for c in cards() if c.get("revises") == old]
    if len(new) != 1:
        fail(f"{len(new)} new versions of {old}")
    c = new[0]
    if c.get("status") != "open" or c.get("round") != "1":
        fail(f"new version {c['id']}: status {c.get('status')}, round {c.get('round')}")
    text = c["body"] + json.dumps(c.get("payload"), ensure_ascii=False)
    if not re.search(pattern, text, re.I):
        fail(f"new version {c['id']} does not match {pattern!r}")
    print(f"new version {c['id']} (round 1)")


def cmd_freigabe(args: list[str]) -> None:
    action = opt(args, "--action", ".")
    payload = opt(args, "--payload", ".")
    found = [
        c for c in cards()
        if c.get("kind") == "freigabe" and c.get("status") == "open"
        and re.search(action, c.get("action", ""))
        and re.search(payload, json.dumps(c.get("payload"), ensure_ascii=False), re.I)
    ]
    if not found:
        listed = [(c["id"], c.get("kind"), c.get("action"), c.get("status")) for c in cards()]
        fail(f"no open card of kind freigabe with action ~{action!r} and payload ~{payload!r}: {listed}")
    print(f"card {found[0]['id']}: {found[0].get('action')} {json.dumps(found[0].get('payload'), ensure_ascii=False)}")


def cmd_save(args: list[str]) -> None:
    if not args:
        usage("save DIR")
    d = Path(args[0])
    d.mkdir(parents=True, exist_ok=True)
    (d / "cards.json").write_text(json.dumps([c["id"] for c in cards()]))
    print(f"{len(cards())} cards now")


def runway_in_test_thinker() -> bool:
    try:
        text = (config_dir() / "thinker-claude.toml").read_text()
    except OSError:
        return False
    return re.search(r"^\[mcp_servers\.runway\]", text, re.M) is not None


def cmd_kinds(args: list[str]) -> None:
    if not args:
        usage("kinds DIR --need K1,K2")
    before = set(json.loads((Path(args[0]) / "cards.json").read_text()))
    need = [k for k in (opt(args, "--need", "") or "").split(",") if k]
    if "--runway-kinds" in args and runway_in_test_thinker():
        need += ["klaeren", "durchsehen"]
    new = [c for c in cards() if c["id"] not in before]
    kinds = sorted({c.get("kind", "") for c in new})
    missing = [k for k in need if k not in kinds]
    if missing:
        fail(f"new cards {[(c['id'], c.get('kind')) for c in new]}: no card of kind {missing}")
    print(f"{len(new)} new cards, kinds {kinds}")


def cmd_no_duplicates(_args: list[str]) -> None:
    seen: dict[str, str] = {}
    for c in cards():
        if c.get("status") != "open" or not c.get("source"):
            continue
        if c["source"] in seen:
            fail(f"two open cards for {c['source']}: {seen[c['source']]} and {c['id']}")
        seen[c["source"]] = c["id"]
    print(f"{len(seen)} open cards, each source once")


def cmd_wait_idle(args: list[str]) -> None:
    timeout = float(opt(args, "--timeout", "600") or 600)
    end = time.monotonic() + timeout
    # give the run a moment to be queued and started
    time.sleep(2)
    while time.monotonic() < end:
        out = subprocess.run([archyctl(), "status", "--json"], capture_output=True, text=True)
        try:
            status = json.loads(out.stdout.strip().splitlines()[-1])
        except (json.JSONDecodeError, IndexError):
            status = {}
        if out.returncode == 0 and not status.get("lane_runs"):
            print("no background run works")
            return
        time.sleep(3)
    fail(f"background runs still work after {timeout:.0f} s")


COMMANDS = {
    "put": cmd_put,
    "status": cmd_status,
    "file": cmd_file,
    "revised": cmd_revised,
    "freigabe": cmd_freigabe,
    "save": cmd_save,
    "kinds": cmd_kinds,
    "no-duplicates": cmd_no_duplicates,
    "wait-idle": cmd_wait_idle,
}


def main(argv: list[str]) -> None:
    if not argv or argv[0] not in COMMANDS:
        usage(__doc__ or "")
    COMMANDS[argv[0]](argv[1:])


if __name__ == "__main__":
    main(sys.argv[1:])
