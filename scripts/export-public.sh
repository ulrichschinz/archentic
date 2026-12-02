#!/usr/bin/env bash
# Export the product part of this private repo into the working copy of the public repo
# (github.com/ulrichschinz/archentic, AGPL-3.0-or-later).
#
#   scripts/export-public.sh [TARGET]      default TARGET: ~/projects/archentic-public
#
# Copies only the paths in INCLUDE, replaces tailnet names with placeholders, adds the files that
# exist only in the public repo (public/: README, LICENSE, assets), then scans the result for
# private strings and fails if one is found. It never commits or pushes; that is done by hand
# after looking at `git -C TARGET status`.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${1:-$HOME/projects/archentic-public}"

INCLUDE=(
    Cargo.toml Cargo.lock
    crates
    services/thinker-claude services/stt services/tts
    web checks config systemd
    scripts/install.sh scripts/uninstall.sh scripts/export-public.sh
    docs/VISION.md docs/PLAN.md docs/PLAN.en.md docs/EMMA-TEST.md docs/MODULES.md
    docs/plans/step3-contract.md docs/plans/step4-contract.md docs/plans/step5-contract.md
    docs/plans/step6-contract.md docs/plans/step7-contract.md
)

# Private names and the strings that must never appear in the public repo come from a file that
# is not exported itself: TAILNET (replaced by <tailnet>) and FORBIDDEN (extended regex).
PRIVATE="$REPO/scripts/export-public.private"
TAILNET=""
FORBIDDEN='BEGIN [A-Z ]*PRIVATE KEY'
# shellcheck source=/dev/null
[[ -f "$PRIVATE" ]] && source "$PRIVATE"

mkdir -p "$TARGET"
cd "$REPO"

# Only files tracked by git: no build output, no .venv, no secrets/.
mapfile -t files < <(git ls-files -- "${INCLUDE[@]}")
echo "==> ${#files[@]} tracked files from the private repo"

# Start from a clean tree but keep the public repo's .git.
find "$TARGET" -mindepth 1 -maxdepth 1 ! -name .git -exec rm -rf {} +

for f in "${files[@]}"; do
    mkdir -p "$TARGET/$(dirname "$f")"
    command cp -f "$f" "$TARGET/$f"
done

# Files that exist only in the public repo (keeps the AGENTS.md symlink).
command cp -a "$REPO/public/." "$TARGET/"

# Placeholders for the author's tailnet.
if [[ -n "$TAILNET" ]]; then
    grep -rlI --exclude-dir=.git -e "$TAILNET" "$TARGET" | while read -r f; do
        sed -i -E -e "s/machine(-1)?\.$TAILNET\.ts\.net/<machine>.<tailnet>.ts.net/g" \
                  -e "s/$TAILNET/<tailnet>/g" "$f"
    done
fi

if hits=$(grep -rnIE --exclude-dir=.git -e "$FORBIDDEN" "$TARGET"); then
    echo "export-public.sh: private strings found, do not publish:" >&2
    echo "$hits" >&2
    exit 1
fi

echo "==> exported to $TARGET"
if [[ -d "$TARGET/.git" ]]; then
    git -C "$TARGET" status --short | head -40
fi
