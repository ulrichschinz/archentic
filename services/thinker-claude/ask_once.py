"""Send one question to Claude and print the answer as it streams in (step 1 trial).

One-shot, no core, no tools. Useful to check login and latency without the rest of archentic.

Usage:  uv run ask-once "Wie spät ist es in New York?"
        uv run python ask_once.py "Wie spät ist es in New York?"
"""
import asyncio
import sys
import time

from claude_agent_sdk import ClaudeAgentOptions, ClaudeSDKClient, ResultMessage
from claude_agent_sdk.types import StreamEvent

SYSTEM = (
    "Du bist Agent Archy, eine fremde Intelligenz, die für ihren Menschen dessen Rechner bedient. "
    "Antworte auf Deutsch, kurz und in gesprochener Sprache, ohne Aufzählungen oder Formatierung."
)


async def main(question: str) -> None:
    options = ClaudeAgentOptions(
        system_prompt=SYSTEM,
        model="claude-opus-5-5",
        tools=[],                       # no tools
        include_partial_messages=True,  # text arrives piece by piece
        setting_sources=[],             # do not load CLAUDE.md / settings from ~/.claude
    )
    start = time.monotonic()
    first = None
    async with ClaudeSDKClient(options=options) as client:
        await client.query(question)
        async for msg in client.receive_response():
            if isinstance(msg, StreamEvent):
                ev = msg.event
                if ev.get("type") == "content_block_delta" and ev["delta"].get("type") == "text_delta":
                    if first is None:
                        first = time.monotonic() - start
                    print(ev["delta"]["text"], end="", flush=True)
            elif isinstance(msg, ResultMessage):
                print()
                cost = f"{msg.total_cost_usd:.4f} $" if msg.total_cost_usd is not None else "?"
                print(f"\n[first text after {first or 0:.2f} s · total {time.monotonic() - start:.2f} s · {cost}]",
                      file=sys.stderr)


def cli() -> None:
    asyncio.run(main(" ".join(sys.argv[1:]) or "Wie spät ist es in New York?"))


if __name__ == "__main__":
    cli()
