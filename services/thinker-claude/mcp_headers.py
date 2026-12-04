"""Header helper for other MCP servers (Claude Code's `headersHelper`).

Claude Code runs this command when it connects to a server from `[mcp_servers.<name>]` and sends
the JSON object it prints as HTTP headers:

    python -I mcp_headers.py --file ~/.config/archentic/secrets.env X-Api-Key=RUNWAY_API_KEY

The values come from the secrets file (one `VAR=value` per line, chmod 600), never from the
environment: so the key is not in the environment of the CLI and thus not in that of the commands
Agent Archy runs (`env`, `printenv`). Only the standard library, so `-I` start is quick.

On a problem it prints a message to stderr that names variables, never values, and exits 1.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ENV_NAME = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
# An HTTP header name (RFC 9110 token characters).
HEADER_NAME = re.compile(r"^[A-Za-z0-9!#$%&'*+.^_`|~-]+$")


def read_secrets(path: Path) -> dict[str, str]:
    """`VAR=value` lines of a secrets file (EnvironmentFile syntax, simple subset): comments and
    blank lines are skipped, `export ` in front is allowed, one pair of matching quotes around the
    value is removed. A missing or unreadable file gives nothing."""
    try:
        text = path.read_text()
    except OSError:
        return {}
    out: dict[str, str] = {}
    for line in text.splitlines():
        line = line.strip()
        if not line or line.startswith(("#", ";")):
            continue
        if line.startswith("export "):
            line = line[len("export "):].lstrip()
        name, sep, value = line.partition("=")
        name = name.strip()
        if not sep or not ENV_NAME.match(name):
            continue
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
            value = value[1:-1]
        out[name] = value
    return out


def main(argv: list[str]) -> int:
    if len(argv) < 2 or argv[0] != "--file":
        print("usage: mcp_headers.py --file SECRETS_FILE HEADER=VARIABLE ...", file=sys.stderr)
        return 1
    secrets = read_secrets(Path(argv[1]).expanduser())
    headers: dict[str, str] = {}
    for pair in argv[2:]:
        header, sep, var = pair.partition("=")
        if not sep or not HEADER_NAME.match(header) or not ENV_NAME.match(var):
            print("mcp_headers: an argument is not HEADER=VARIABLE", file=sys.stderr)
            return 1
        value = secrets.get(var, "")
        if not value:
            print(f"mcp_headers: variable {var} (header {header}) is not set in the secrets file",
                  file=sys.stderr)
            return 1
        headers[header] = value
    print(json.dumps(headers))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
