#!/usr/bin/env python3
"""A fake runway (the person's GTD server on Taskwarrior) for checks and tests (step 8).

The real runway is never written by checks or builders (docs/project/contracts/step8-contract.md, 8b). This
fake speaks the same protocol (MCP over streamable HTTP, plain JSON answers) with tool names in
the style of the real server: generated from an HTTP API, the method at the end
(`summary_gtd_summary_get`, `inbox_gtd_inbox_get`, `next_actions_gtd_next_get`,
`tickler_gtd_tickler_get`, `create_task_gtd_tasks_post`, …). The read tools the real server is
known to have are named exactly like there; the write tools are modelled on them (the real
names are resolved by the core at run time, see crates/core/src/runway.rs).

A task is shaped like a Taskwarrior export: `uuid`, `description`, `status` (pending, completed,
deleted), `project`, `tags`, `due`, `scheduled`, `wait`, `entry`, `modified`, `end`,
`annotations` ([{entry, description}]); times as ISO 8601 in UTC (`2026-12-05T14:00:00Z`).

The state is a JSON file, read again for every request (so a reset of the test instance, which
empties its data folder, also empties the fake): `{"tasks": [...], "calls": [...]}`; `calls`
records every writing call (tool, arguments, time) for the checks. A missing file starts from the
seed (`--seed`, default checks/fixtures/runway.json): invented tasks of the test brain's person,
with due dates relative to today (`"due": "today 17:00"`, `"tomorrow 09:00"`, `"-1d 12:00"`).

    fake_runway.py serve [--port 8996] [--host 127.0.0.1] [--state FILE] [--seed FILE]
                         [--api-key KEY]       serve until killed; with --api-key every request
                                               needs the header X-Api-Key: KEY
    fake_runway.py tasks [--state FILE] [--all] [--json]
                                               print the tasks (pending only without --all)
    fake_runway.py expect-task [--state FILE] --match REGEX [--status pending|completed|deleted]
                         [--due-in SECONDS --tolerance SECONDS] [--tag TAG] [--no-tag TAG]
                         [--since ISO]         exit 0 if a task matches (description, case
                                               ignored); --since: entered at or after that time
    fake_runway.py expect-no-writes [--state FILE] [--since ISO]
    fake_runway.py reset [--state FILE]        remove the state file (the seed comes back)

`--state` defaults to `$ARCHENTIC_DATA_DIR/fake-runway.json` (the test instance's data folder),
else ./fake-runway.json. Only the standard library; output in English (it goes into logs).
"""
from __future__ import annotations

import datetime as dt
import json
import os
import re
import sys
import threading
import uuid as uuidlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
DEFAULT_SEED = HERE.parent / "fixtures" / "runway.json"
PROTOCOL_VERSION = "2025-06-18"
LOCK = threading.Lock()

# ---- time --------------------------------------------------------------------------------------


def now_utc() -> dt.datetime:
    return dt.datetime.now(dt.timezone.utc).replace(microsecond=0)


def iso(t: dt.datetime) -> str:
    return t.astimezone(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


REL_RE = re.compile(r"^(today|tomorrow|yesterday|[+-]?\d+d)(?:\s+(\d{1,2}):(\d{2}))?$")


def parse_time(value: Any, today: dt.date | None = None) -> str | None:
    """A time from a tool argument or the seed as ISO UTC: ISO 8601 (with offset, or local time
    without), Taskwarrior's `20261205T140000Z`, a date `2026-12-05` (end of that day, local), or
    relative (`today 17:00`, `tomorrow`, `-1d 12:00`). Empty → None. Raises ValueError."""
    if value is None:
        return None
    s = str(value).strip()
    if not s:
        return None
    m = REL_RE.match(s)
    if m:
        base = today or dt.date.today()
        word = m.group(1)
        days = {"today": 0, "tomorrow": 1, "yesterday": -1}.get(word)
        if days is None:
            days = int(word.rstrip("d"))
        day = base + dt.timedelta(days=days)
        hour, minute = (int(m.group(2)), int(m.group(3))) if m.group(2) else (23, 59)
        local = dt.datetime(day.year, day.month, day.day, hour, minute).astimezone()
        return iso(local)
    if re.match(r"^\d{8}T\d{6}Z$", s):
        return iso(dt.datetime.strptime(s, "%Y%m%dT%H%M%SZ").replace(tzinfo=dt.timezone.utc))
    if re.match(r"^\d{4}-\d{2}-\d{2}$", s):
        d = dt.date.fromisoformat(s)
        return iso(dt.datetime(d.year, d.month, d.day, 23, 59).astimezone())
    t = dt.datetime.fromisoformat(s.replace("Z", "+00:00"))
    if t.tzinfo is None:
        t = t.astimezone()
    return iso(t)


def to_dt(s: str | None) -> dt.datetime | None:
    if not s:
        return None
    return dt.datetime.fromisoformat(s.replace("Z", "+00:00"))


# ---- state -------------------------------------------------------------------------------------


def default_state_path() -> Path:
    d = os.environ.get("ARCHENTIC_DATA_DIR")
    return Path(d) / "fake-runway.json" if d else Path("fake-runway.json")


def seed_state(seed: Path | None) -> dict[str, Any]:
    tasks: list[dict[str, Any]] = []
    if seed and seed.is_file():
        data = json.loads(seed.read_text())
        entry = iso(now_utc() - dt.timedelta(days=1))
        for i, t in enumerate(data.get("tasks", []), 1):
            task = {
                "uuid": t.get("uuid") or str(uuidlib.uuid4()),
                "description": t["description"],
                "status": t.get("status", "pending"),
                "project": t.get("project") or "",
                "tags": list(t.get("tags", [])),
                "entry": parse_time(t.get("entry")) or entry,
                "modified": entry,
                "annotations": [{"entry": entry, "description": a} for a in t.get("annotations", [])],
            }
            for key in ("due", "scheduled", "wait"):
                if t.get(key):
                    task[key] = parse_time(t[key])
            tasks.append(task)
    return {"tasks": tasks, "calls": []}


def load(path: Path, seed: Path | None) -> dict[str, Any]:
    try:
        state = json.loads(path.read_text())
    except FileNotFoundError:
        state = seed_state(seed)
        save(path, state)
    state.setdefault("tasks", [])
    state.setdefault("calls", [])
    return state


def save(path: Path, state: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(json.dumps(state, ensure_ascii=False, indent=1) + "\n")
    os.replace(tmp, path)


# ---- the tools ---------------------------------------------------------------------------------


def schema(props: dict[str, Any], required: list[str] | None = None) -> dict[str, Any]:
    out: dict[str, Any] = {"type": "object", "properties": props}
    if required:
        out["required"] = required
    return out


STR = {"type": "string"}
TAGS = {"type": "array", "items": {"type": "string"}}
TASK_FIELDS = {
    "description": {**STR, "description": "What to do, verb first."},
    "project": {**STR, "description": "Project name exactly as listed; empty: none."},
    "tags": {**TAGS, "description": "Tags (next, waiting, someday, @context …)."},
    "due": {**STR, "description": "Due date, ISO 8601."},
    "scheduled": {**STR, "description": "Scheduled date, ISO 8601."},
    "wait": {**STR, "description": "Hidden until this date, ISO 8601."},
}

TOOLS: list[dict[str, Any]] = [
    {"name": "summary_gtd_summary_get", "description": "Counts: inbox, next, waiting, overdue, due today.",
     "inputSchema": schema({})},
    {"name": "inbox_gtd_inbox_get", "description": "Inbox: pending tasks without project and tags.",
     "inputSchema": schema({})},
    {"name": "next_actions_gtd_next_get", "description": "Next actions (tag next), by urgency.",
     "inputSchema": schema({"context": {**STR, "description": "Only this context, e.g. @home."}})},
    {"name": "waiting_gtd_waiting_get", "description": "Waiting for (tag waiting).", "inputSchema": schema({})},
    {"name": "due_gtd_due_get", "description": "Due today or overdue.", "inputSchema": schema({})},
    {"name": "tickler_gtd_tickler_get", "description": "Tasks hidden until a wait date.",
     "inputSchema": schema({})},
    {"name": "list_tasks_gtd_tasks_get", "description": "Tasks filtered by status, project, tag.",
     "inputSchema": schema({"status": {**STR, "description": "pending (default), completed, deleted, all"},
                            "project": STR, "tag": STR})},
    {"name": "get_task_gtd_tasks__uuid__get", "description": "One task by uuid.",
     "inputSchema": schema({"uuid": STR}, ["uuid"])},
    {"name": "create_task_gtd_tasks_post", "description": "Create a task.",
     "inputSchema": schema({**TASK_FIELDS, "annotation": {**STR, "description": "First annotation."}},
                           ["description"])},
    {"name": "modify_task_gtd_tasks__uuid__patch", "description": "Change fields of a task.",
     "inputSchema": schema({"uuid": STR, **TASK_FIELDS,
                            "add_tags": {**TAGS, "description": "Tags to add."},
                            "remove_tags": {**TAGS, "description": "Tags to remove."}}, ["uuid"])},
    {"name": "annotate_task_gtd_tasks__uuid__annotate_post", "description": "Add an annotation.",
     "inputSchema": schema({"uuid": STR, "text": STR}, ["uuid", "text"])},
    {"name": "complete_task_gtd_tasks__uuid__done_post", "description": "Mark a task done.",
     "inputSchema": schema({"uuid": STR}, ["uuid"])},
    {"name": "delete_task_gtd_tasks__uuid__delete", "description": "Delete a task.",
     "inputSchema": schema({"uuid": STR}, ["uuid"])},
]
WRITE_TOOLS = {"create_task_gtd_tasks_post", "modify_task_gtd_tasks__uuid__patch",
               "annotate_task_gtd_tasks__uuid__annotate_post", "complete_task_gtd_tasks__uuid__done_post",
               "delete_task_gtd_tasks__uuid__delete"}


class ToolError(Exception):
    pass


def pending(state: dict[str, Any]) -> list[dict[str, Any]]:
    return [t for t in state["tasks"] if t.get("status") == "pending"]


def visible(t: dict[str, Any], now: dt.datetime) -> bool:
    w = to_dt(t.get("wait"))
    return w is None or w <= now


def by_urgency(tasks: list[dict[str, Any]]) -> list[dict[str, Any]]:
    far = "9999"
    return sorted(tasks, key=lambda t: (t.get("due") or far, t.get("entry") or ""))


def find(state: dict[str, Any], uid: Any) -> dict[str, Any]:
    uid = str(uid or "").strip()
    for t in state["tasks"]:
        if t["uuid"] == uid:
            return t
    raise ToolError(f"no task with uuid {uid!r}")


def set_fields(task: dict[str, Any], args: dict[str, Any]) -> None:
    if "description" in args and args["description"] is not None:
        d = str(args["description"]).strip()
        if not d:
            raise ToolError("description must not be empty")
        task["description"] = d
    if "project" in args and args["project"] is not None:
        task["project"] = str(args["project"]).strip()
    if "tags" in args and args["tags"] is not None:
        if not isinstance(args["tags"], list):
            raise ToolError("tags must be a list")
        task["tags"] = [str(x) for x in args["tags"]]
    for key in ("due", "scheduled", "wait"):
        if key in args and args[key] is not None:
            try:
                v = parse_time(args[key])
            except ValueError as e:
                raise ToolError(f"{key}: not a time ({e})") from None
            if v is None:
                task.pop(key, None)
            else:
                task[key] = v


def call_tool(state: dict[str, Any], name: str, args: dict[str, Any]) -> Any:
    now = now_utc()
    if name == "summary_gtd_summary_get":
        p = [t for t in pending(state) if visible(t, now)]
        end = dt.datetime.combine(dt.date.today(), dt.time(23, 59, 59)).astimezone()
        return {
            "inbox": sum(1 for t in p if not t.get("project") and not t.get("tags")),
            "next": sum(1 for t in p if "next" in t.get("tags", [])),
            "waiting": sum(1 for t in p if "waiting" in t.get("tags", [])),
            "overdue": sum(1 for t in p if (d := to_dt(t.get("due"))) and d < now),
            "due_today": sum(1 for t in p if (d := to_dt(t.get("due"))) and now <= d <= end),
        }
    if name == "inbox_gtd_inbox_get":
        return by_urgency([t for t in pending(state) if visible(t, now)
                           and not t.get("project") and not t.get("tags")])
    if name == "next_actions_gtd_next_get":
        ctx = str(args.get("context") or "").strip()
        return by_urgency([t for t in pending(state) if visible(t, now) and "next" in t.get("tags", [])
                           and (not ctx or ctx in t.get("tags", []))])
    if name == "waiting_gtd_waiting_get":
        return by_urgency([t for t in pending(state) if "waiting" in t.get("tags", [])])
    if name == "due_gtd_due_get":
        end = dt.datetime.combine(dt.date.today(), dt.time(23, 59, 59)).astimezone()
        return by_urgency([t for t in pending(state) if (d := to_dt(t.get("due"))) and d <= end])
    if name == "tickler_gtd_tickler_get":
        return by_urgency([t for t in pending(state) if not visible(t, now)])
    if name == "list_tasks_gtd_tasks_get":
        status = str(args.get("status") or "pending")
        out = [t for t in state["tasks"] if status == "all" or t.get("status") == status]
        if args.get("project"):
            out = [t for t in out if t.get("project") == args["project"]]
        if args.get("tag"):
            out = [t for t in out if args["tag"] in t.get("tags", [])]
        return by_urgency(out)
    if name == "get_task_gtd_tasks__uuid__get":
        return find(state, args.get("uuid"))
    if name == "create_task_gtd_tasks_post":
        task: dict[str, Any] = {"uuid": str(uuidlib.uuid4()), "description": "", "status": "pending",
                                "project": "", "tags": [], "entry": iso(now), "modified": iso(now),
                                "annotations": []}
        if not str(args.get("description") or "").strip():
            raise ToolError("description is required")
        set_fields(task, args)
        if str(args.get("annotation") or "").strip():
            task["annotations"].append({"entry": iso(now), "description": str(args["annotation"]).strip()})
        state["tasks"].append(task)
        return task
    if name == "modify_task_gtd_tasks__uuid__patch":
        task = find(state, args.get("uuid"))
        set_fields(task, args)
        tags = [x for x in task.get("tags", []) if x not in (args.get("remove_tags") or [])]
        for x in args.get("add_tags") or []:
            if x not in tags:
                tags.append(str(x))
        task["tags"] = tags
        task["modified"] = iso(now)
        return task
    if name == "annotate_task_gtd_tasks__uuid__annotate_post":
        task = find(state, args.get("uuid"))
        text = str(args.get("text") or "").strip()
        if not text:
            raise ToolError("text is required")
        task["annotations"].append({"entry": iso(now), "description": text})
        task["modified"] = iso(now)
        return task
    if name == "complete_task_gtd_tasks__uuid__done_post":
        task = find(state, args.get("uuid"))
        task["status"] = "completed"
        task["end"] = task["modified"] = iso(now)
        return task
    if name == "delete_task_gtd_tasks__uuid__delete":
        task = find(state, args.get("uuid"))
        task["status"] = "deleted"
        task["end"] = task["modified"] = iso(now)
        return {"deleted": task["uuid"]}
    raise ToolError(f"unknown tool {name!r}")


def handle_rpc(msg: dict[str, Any], state_path: Path, seed: Path | None) -> dict[str, Any] | None:
    """One JSON-RPC message → the answer (None for notifications)."""
    method = msg.get("method")
    mid = msg.get("id")
    if mid is None:
        return None
    if method == "initialize":
        result: Any = {
            "protocolVersion": (msg.get("params") or {}).get("protocolVersion") or PROTOCOL_VERSION,
            "capabilities": {"tools": {"listChanged": False}},
            "serverInfo": {"name": "fake-runway", "version": "0.1.0"},
            "instructions": "Fake runway for archentic checks (invented data).",
        }
    elif method == "ping":
        result = {}
    elif method == "tools/list":
        result = {"tools": TOOLS}
    elif method == "tools/call":
        params = msg.get("params") or {}
        name = str(params.get("name") or "")
        args = params.get("arguments") or {}
        with LOCK:
            state = load(state_path, seed)
            try:
                value = call_tool(state, name, args if isinstance(args, dict) else {})
                is_error = False
            except ToolError as e:
                value, is_error = {"detail": str(e)}, True
            if name in WRITE_TOOLS:
                state["calls"].append({"tool": name, "arguments": args, "at": iso(now_utc()),
                                       "error": is_error})
                save(state_path, state)
        result = {"content": [{"type": "text", "text": json.dumps(value, ensure_ascii=False)}],
                  "isError": is_error}
    else:
        return {"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": f"unknown method {method}"}}
    return {"jsonrpc": "2.0", "id": mid, "result": result}


class Handler(BaseHTTPRequestHandler):
    state_path: Path = Path("fake-runway.json")
    seed: Path | None = None
    api_key: str | None = None
    quiet = False
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt: str, *args: Any) -> None:  # one line per request, never headers
        if not self.quiet:
            sys.stderr.write("fake_runway: " + (fmt % args) + "\n")

    def _send(self, code: int, body: bytes = b"", ctype: str = "application/json",
              extra: dict[str, str] | None = None) -> None:
        self.send_response(code)
        if body:
            self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        if body:
            self.wfile.write(body)

    def _authorized(self) -> bool:
        if self.api_key is None:
            return True
        if self.headers.get("X-Api-Key") == self.api_key:
            return True
        self._send(401, json.dumps({"detail": "missing or wrong X-Api-Key"}).encode())
        return False

    def do_GET(self) -> None:  # no server-sent event stream
        if self._authorized():
            self._send(405, json.dumps({"detail": "no SSE stream"}).encode())

    def do_DELETE(self) -> None:  # end of a session
        if self._authorized():
            self._send(200)

    def do_POST(self) -> None:
        if not self._authorized():
            return
        length = int(self.headers.get("Content-Length") or 0)
        try:
            msg = json.loads(self.rfile.read(length) or b"null")
        except json.JSONDecodeError:
            self._send(400, json.dumps({"jsonrpc": "2.0", "id": None,
                                        "error": {"code": -32700, "message": "parse error"}}).encode())
            return
        session = self.headers.get("Mcp-Session-Id") or uuidlib.uuid4().hex
        extra = {"Mcp-Session-Id": session}
        if isinstance(msg, list):
            answers = [a for a in (handle_rpc(m, self.state_path, self.seed) for m in msg) if a]
            if not answers:
                self._send(202, extra=extra)
            else:
                self._send(200, json.dumps(answers).encode(), extra=extra)
            return
        answer = handle_rpc(msg if isinstance(msg, dict) else {}, self.state_path, self.seed)
        if answer is None:
            self._send(202, extra=extra)
        else:
            self._send(200, json.dumps(answer, ensure_ascii=False).encode(), extra=extra)


def make_server(host: str, port: int, state_path: Path, seed: Path | None,
                api_key: str | None = None, quiet: bool = False) -> ThreadingHTTPServer:
    handler = type("BoundHandler", (Handler,), {"state_path": state_path, "seed": seed,
                                                "api_key": api_key, "quiet": quiet})
    server = ThreadingHTTPServer((host, port), handler)
    server.daemon_threads = True
    return server


# ---- command line ------------------------------------------------------------------------------


def opt(args: list[str], name: str, default: str | None = None) -> str | None:
    if name in args:
        i = args.index(name)
        if i + 1 < len(args):
            return args[i + 1]
        fail(f"{name} needs a value")
    return default


def fail(msg: str) -> None:
    print(f"FAIL: {msg}")
    sys.exit(1)


def state_arg(args: list[str]) -> Path:
    s = opt(args, "--state")
    return Path(s).expanduser() if s else default_state_path()


def describe(t: dict[str, Any]) -> str:
    parts = [f"{t['uuid'][:8]} [{t.get('status')}] {t.get('description')}"]
    if t.get("project"):
        parts.append(f"project {t['project']}")
    if t.get("tags"):
        parts.append("+" + " +".join(t["tags"]))
    if t.get("due"):
        parts.append(f"due {t['due']}")
    if t.get("annotations"):
        parts.append(f"{len(t['annotations'])} annotations")
    return " · ".join(parts)


def cmd_tasks(args: list[str]) -> None:
    state = load(state_arg(args), Path(opt(args, "--seed", str(DEFAULT_SEED)) or ""))
    tasks = state["tasks"] if "--all" in args else pending(state)
    if "--json" in args:
        print(json.dumps(tasks, ensure_ascii=False, indent=1))
        return
    for t in tasks:
        print(describe(t))
    print(f"{len(tasks)} tasks")


def cmd_expect_task(args: list[str]) -> None:
    pattern = opt(args, "--match")
    if not pattern:
        fail("--match REGEX is required")
    state = load(state_arg(args), Path(opt(args, "--seed", str(DEFAULT_SEED)) or ""))
    rx = re.compile(pattern or "", re.I)
    status = opt(args, "--status")
    tag, no_tag = opt(args, "--tag"), opt(args, "--no-tag")
    since = opt(args, "--since")
    since_t = to_dt(parse_time(since)) if since else None
    due_in = opt(args, "--due-in")
    tol = float(opt(args, "--tolerance", "30") or 30)
    base = since_t or now_utc()
    found = []
    for t in state["tasks"]:
        if not rx.search(t.get("description", "")):
            continue
        if since_t and (to_dt(t.get("entry")) or base) < since_t - dt.timedelta(seconds=1):
            continue
        found.append(t)
    if not found:
        fail(f"no task matches {pattern!r}: " + "; ".join(describe(t) for t in state["tasks"][-5:]))
    problems = []
    for t in found:
        why = []
        if status and t.get("status") != status:
            why.append(f"status {t.get('status')}, expected {status}")
        if tag and tag not in t.get("tags", []):
            why.append(f"no tag {tag}")
        if no_tag and no_tag in t.get("tags", []):
            why.append(f"has tag {no_tag}")
        if due_in is not None:
            due = to_dt(t.get("due"))
            if due is None:
                why.append("no due date")
            else:
                delta = (due - base).total_seconds()
                if abs(delta - float(due_in)) > tol:
                    why.append(f"due {t['due']} is {delta:.0f} s after the start, expected {due_in}±{tol:.0f}")
        if not why:
            print(f"task found: {describe(t)}")
            return
        problems.append(f"{describe(t)}: {', '.join(why)}")
    fail("; ".join(problems))


def cmd_expect_no_writes(args: list[str]) -> None:
    state = load(state_arg(args), None)
    since = opt(args, "--since")
    since_t = to_dt(parse_time(since)) if since else None
    calls = [c for c in state["calls"] if not since_t or (to_dt(c.get("at")) or since_t) >= since_t]
    if calls:
        fail(f"{len(calls)} writing calls: " + ", ".join(c["tool"] for c in calls[-5:]))
    print("no writing calls")


def main(argv: list[str]) -> int:
    if not argv or argv[0] in ("-h", "--help"):
        print(__doc__)
        return 0 if argv else 2
    cmd, args = argv[0], argv[1:]
    if cmd == "serve":
        port = int(opt(args, "--port", "8996") or 8996)
        host = opt(args, "--host", "127.0.0.1") or "127.0.0.1"
        seed_s = opt(args, "--seed", str(DEFAULT_SEED))
        server = make_server(host, port, state_arg(args), Path(seed_s) if seed_s else None,
                             opt(args, "--api-key"))
        print(f"fake runway on http://{host}:{server.server_address[1]}/mcp, state {state_arg(args)}",
              flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass
        return 0
    if cmd == "tasks":
        cmd_tasks(args)
    elif cmd == "expect-task":
        cmd_expect_task(args)
    elif cmd == "expect-no-writes":
        cmd_expect_no_writes(args)
    elif cmd == "reset":
        p = state_arg(args)
        p.unlink(missing_ok=True)
        print(f"removed {p}")
    else:
        print(f"unknown command {cmd!r}\n{__doc__}")
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
