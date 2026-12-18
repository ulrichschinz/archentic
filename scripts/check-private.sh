#!/usr/bin/env bash
# Scan what is about to be committed for private strings, so nothing personal reaches the public
# repo. Meant as a git pre-commit hook:
#
#   ln -s ../../scripts/check-private.sh .git/hooks/pre-commit
#
# The strings themselves are private and live outside the repo, in a shell file with three
# variables (default ~/.config/archentic-dev/private-patterns.sh, or $ARCHENTIC_PRIVATE_PATTERNS):
#   TAILNET         the maintainer's tailnet name (use <tailnet> in the repo)
#   FORBIDDEN       extended regex, must not appear anywhere
#   CODE_FORBIDDEN  extended regex, must not appear in code: everything except the planning
#                   documents in docs/project/, LICENSE and the licence line of README.md
# Without that file only the built-in check for private keys runs.
#
#   scripts/check-private.sh            scan the index (staged files), as the hook does
#   scripts/check-private.sh --tree     scan all tracked files as they are in the working tree
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
PATTERNS="${ARCHENTIC_PRIVATE_PATTERNS:-$HOME/.config/archentic-dev/private-patterns.sh}"
TAILNET=""
FORBIDDEN='BEGIN [A-Z ]*PRIVATE KEY'
CODE_FORBIDDEN=""
# shellcheck source=/dev/null
[[ -f "$PATTERNS" ]] && source "$PATTERNS"

where=(--cached)
[[ "${1:-}" == "--tree" ]] && where=()

fail=0
scan() { # regex, label, [filter]
    local hits
    hits=$(git grep "${where[@]}" -nIE -e "$1" -- . ':!scripts/check-private.sh' || true)
    [[ -n "${3:-}" ]] && hits=$(grep -vE "$3" <<<"$hits" || true)
    if [[ -n "$hits" ]]; then
        echo "check-private: $2:" >&2
        echo "$hits" >&2
        fail=1
    fi
}

[[ -n "$TAILNET" ]] && scan "$TAILNET" "tailnet name found (write <tailnet>)"
scan "$FORBIDDEN" "private strings found"
[[ -n "$CODE_FORBIDDEN" ]] && scan "$CODE_FORBIDDEN" "personal strings found in the code" \
    '^(docs/project/|LICENSE:|README\.md:[0-9]+:.*\(LICENSE\) ©)'

if (( fail )); then
    echo "check-private: nothing committed. Fix the lines above, or commit with --no-verify if you are sure." >&2
    exit 1
fi
