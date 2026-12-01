"""A tiny stand-in for the archentic core, to test thinker-claude on its own.

Listens on ws://127.0.0.1:<port>/events, answers `hello` with `welcome`, sends each question as
`think`, allows every `permission_request` (or denies those matching --deny), prints all events
with the time since `think`, and exits with a JSON summary per turn on stdout's last line.

    uv run python tests/fake_core.py --port 8899 "Wie spät ist es in New York?"
    ARCHENTIC_CORE_WS=ws://127.0.0.1:8899/events uv run thinker-claude   # in a second shell

With --spawn the thinker is started as a subprocess (and stopped at the end). With --mcp-port the
fake core also serves an MCP tool `now` at http://127.0.0.1:<mcp-port>/mcp (like the real core's),
and the spawned thinker is pointed at it.
"""
from __future__ import annotations

import argparse
import asyncio
import json
import os
import sys
import time
import uuid
from datetime import datetime
from pathlib import Path

import websockets

HERE = Path(__file__).resolve().parent.parent


def envelope(type_: str, **fields) -> str:
    return json.dumps({"v": 0, "ts_ms": int(time.time() * 1000), "type": type_, **fields}, ensure_ascii=False)


def local_context(source: str) -> dict:
    now = datetime.now().astimezone()
    tz = "Europe/Berlin"
    try:
        tz = Path("/etc/localtime").resolve().as_posix().split("zoneinfo/", 1)[1]
    except (IndexError, OSError):
        pass
    return {"now": now.isoformat(timespec="seconds"), "timezone": tz, "source": source}


async def serve_fake_mcp(port: int) -> None:
    """MCP server with one tool `now`, shaped like the real core's (streamable HTTP at /mcp)."""
    import uvicorn
    from mcp.server.mcpserver import MCPServer
    from zoneinfo import ZoneInfo

    server = MCPServer("archentic-fake")

    @server.tool()
    def now(timezone: str | None = None) -> str:
        """Current date, time, weekday and time zone of the machine; with `timezone` (IANA, e.g.
        America/New_York) the time there."""
        t = datetime.now(ZoneInfo(timezone)) if timezone else datetime.now().astimezone()
        print(f"\n[mcp] now(timezone={timezone!r})", flush=True)
        return f"{t.strftime('%A')}, {t.isoformat(timespec='seconds')} ({timezone or 'local'})"

    config = uvicorn.Config(server.streamable_http_app(), host="127.0.0.1", port=port, log_level="warning")
    await uvicorn.Server(config).serve()


async def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("questions", nargs="+")
    ap.add_argument("--port", type=int, default=8899)
    ap.add_argument("--deny", default=None, help="deny permission requests whose JSON contains this text")
    ap.add_argument("--interrupt-after", type=float, default=None, help="send interrupt N s after think")
    ap.add_argument("--spawn", action="store_true", help="start thinker-claude as a subprocess")
    ap.add_argument("--timeout", type=float, default=180)
    ap.add_argument("--source", default="text")
    ap.add_argument("--mcp-port", type=int, default=None, help="also serve a fake MCP tool `now`")
    args = ap.parse_args()

    connected: asyncio.Future = asyncio.get_running_loop().create_future()
    summaries: list[dict] = []

    async def handler(ws):
        msg = json.loads(await ws.recv())
        print(f"<- {msg['type']} {msg.get('role')} {msg.get('name')}", flush=True)
        await ws.send(envelope("welcome", core_version="fake", client_id=str(uuid.uuid4()),
                               conversation_id="fake-conversation"))
        if not connected.done():
            connected.set_result(ws)
        await ws.wait_closed()

    async def run_turn(ws, question: str) -> dict:
        turn_id = str(uuid.uuid4())
        t0 = time.monotonic()
        first_text = None
        text = ""
        tools, permissions = [], []
        await ws.send(envelope("think", turn_id=turn_id, text=question, context=local_context(args.source)))
        print(f"-> think {question!r}", flush=True)
        if args.interrupt_after is not None:
            async def later():
                await asyncio.sleep(args.interrupt_after)
                print(f"-> interrupt after {args.interrupt_after} s", flush=True)
                await ws.send(envelope("interrupt", turn_id=turn_id))
            asyncio.create_task(later())
        async for raw in ws:
            msg = json.loads(raw)
            dt = time.monotonic() - t0
            kind = msg["type"]
            if kind == "think_delta":
                if first_text is None:
                    first_text = dt
                    print(f"[{dt:6.2f}s] first text", flush=True)
                text += msg["text"]
                print(msg["text"], end="", flush=True)
                continue
            print(f"\n[{dt:6.2f}s] <- {kind} {json.dumps({k: v for k, v in msg.items() if k not in ('v', 'ts_ms', 'type')}, ensure_ascii=False)[:400]}", flush=True)
            if kind == "think_tool":
                tools.append(msg["tool"])
            elif kind == "permission_request":
                permissions.append(msg["tool"])
                deny = args.deny is not None and args.deny in json.dumps(msg["input"], ensure_ascii=False)
                await ws.send(envelope("permission_decision", request_id=msg["request_id"], allow=not deny,
                                       **({"message": "Fake core: abgelehnt."} if deny else {})))
                print(f"-> permission_decision allow={not deny}", flush=True)
            elif kind in ("think_done", "think_error") and msg["turn_id"] == turn_id:
                if kind == "think_error":
                    continue  # think_done may still follow
                return {
                    "question": question, "answer": text,
                    "first_text_ms": round(first_text * 1000) if first_text else None,
                    "total_ms": round(dt * 1000), "cost_usd": msg.get("cost_usd"), "usage": msg.get("usage"),
                    "session_id": msg.get("session_id"), "cancelled": msg.get("cancelled"),
                    "tools": tools, "permission_requests": permissions,
                }
        raise RuntimeError("thinker disconnected")

    proc = None
    mcp_task = None
    mcp_url = None
    if args.mcp_port:
        mcp_task = asyncio.create_task(serve_fake_mcp(args.mcp_port))
        mcp_url = f"http://127.0.0.1:{args.mcp_port}/mcp"
        await asyncio.sleep(0.5)
    async with websockets.serve(handler, "127.0.0.1", args.port):
        print(f"fake core on ws://127.0.0.1:{args.port}/events", flush=True)
        if args.spawn:
            env = dict(os.environ, ARCHENTIC_CORE_WS=f"ws://127.0.0.1:{args.port}/events")
            if mcp_url:
                env["ARCHENTIC_MCP_URL"] = mcp_url
            proc = await asyncio.create_subprocess_exec("uv", "run", "thinker-claude", cwd=HERE, env=env)
        try:
            ws = await asyncio.wait_for(connected, 60)
            for q in args.questions:
                summaries.append(await asyncio.wait_for(run_turn(ws, q), args.timeout))
        finally:
            if proc is not None:
                proc.terminate()
                await proc.wait()
            if mcp_task is not None:
                mcp_task.cancel()
    print("\nSUMMARY " + json.dumps(summaries, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
