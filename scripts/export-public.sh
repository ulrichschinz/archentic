#!/usr/bin/env bash
# Export the product part of this private repo into the working copy of the public repo
# (github.com/ulrichschinz/archentic, AGPL-3.0-or-later).
#
#   scripts/export-public.sh [TARGET]      default TARGET: ~/projects/archentic-public
#
# Copies only the paths in INCLUDE, puts the planning documents (PLANNING, CONTRACTS) into
# docs/project/ and rewrites paths to them, replaces tailnet names with placeholders, adds the files that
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
    scripts/install.sh scripts/uninstall.sh scripts/export-public.sh scripts/make-test-config.sh
    docs/MODULES.md
)

# Planning documents: exported, but into docs/project/ (contracts into docs/project/contracts/).
# Only these; the other files under docs/ and docs/plans/ are private notes and stay here.
PLANNING=(docs/VISION.md docs/PLAN.md docs/PLAN.en.md docs/EMMA-TEST.md)
CONTRACTS=(step3 step4 step5 step6 step7 step7b step8 stufe0 tempo)

# Private names and the strings that must never appear in the public repo come from a file that
# is not exported itself: TAILNET (replaced by <tailnet>), FORBIDDEN (extended regex, checked
# against everything) and CODE_FORBIDDEN (extended regex, checked against the code: everything
# except the planning documents in docs/project/, LICENSE and the licence line of README.md;
# empty = no second scan).
PRIVATE="$REPO/scripts/export-public.private"
TAILNET=""
FORBIDDEN='BEGIN [A-Z ]*PRIVATE KEY'
CODE_FORBIDDEN=""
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

mkdir -p "$TARGET/docs/project/contracts"
for f in "${PLANNING[@]}"; do
    command cp -f "$f" "$TARGET/docs/project/$(basename "$f")"
done
for c in "${CONTRACTS[@]}"; do
    command cp -f "docs/plans/$c-contract.md" "$TARGET/docs/project/contracts/$c-contract.md"
done
# The moved files sit one folder deeper: relative paths to the repo's top folders get one more ../
# (docs/project/ -> ../../, docs/project/contracts/ -> ../../../).
sed -i -E 's#(^|[^./])\.\./(crates|services|web|checks|config|systemd|scripts|assets)/#\1../../\2/#g' \
    "$TARGET"/docs/project/*.md
sed -i -E 's#(^|[^./])\.\./\.\./(crates|services|web|checks|config|systemd|scripts|assets)/#\1../../../\2/#g' \
    "$TARGET"/docs/project/contracts/*.md
# Paths to the planning documents anywhere in the exported tree (code comments, checks, units,
# READMEs) point to their new place.
{ grep -rlIE --exclude-dir=.git --exclude=export-public.sh \
    -e 'docs/(VISION|PLAN|PLAN\.en|EMMA-TEST)\.md|docs/plans/[a-z0-9]+-contract\.md' "$TARGET" || true; } \
    | while read -r f; do
        sed -i -E -e 's#docs/(VISION|PLAN|PLAN\.en|EMMA-TEST)\.md#docs/project/\1.md#g' \
                  -e 's#docs/plans/([a-z0-9]+-contract\.md)#docs/project/contracts/\1#g' "$f"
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

# Second scan: the code names no person. The planning documents may (docs/project/), so may the
# licence (LICENSE, the licence line of README.md).
if [[ -n "$CODE_FORBIDDEN" ]]; then
    if hits=$(cd "$TARGET" && grep -rnIE --exclude-dir=.git -e "$CODE_FORBIDDEN" . \
        | grep -vE '^(\./)?(docs/project/|LICENSE:|README\.md:[0-9]+:.*\(LICENSE\) ©)'); then
        echo "export-public.sh: personal strings found in the code, do not publish:" >&2
        echo "$hits" >&2
        exit 1
    fi
fi

echo "==> exported to $TARGET"
if [[ -d "$TARGET/.git" ]]; then
    git -C "$TARGET" status --short | head -40
fi
