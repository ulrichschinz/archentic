#!/usr/bin/env bash
# Create the settings folder of the archentic TEST instance (Stufe 0) from the templates.
#
#   scripts/make-test-config.sh [DIR]          create what is missing (default DIR:
#                                              ~/.config/archentic-test); manifests are always
#                                              refreshed, like install.sh does for the real ones
#   scripts/make-test-config.sh --reset [DIR]  empty DIR first and create everything anew (the
#                                              clean state at the start of a check run)
#
# What goes in (docs/project/contracts/stufe0-contract.md, "Die Test-Instanz"):
#   core.toml, thinker-claude.toml, vision.toml, files.toml  from config/test/
#   modules.d/*.toml                                          from config/test/modules.d/
#   guardian.toml   a copy of the real ~/.config/archentic/guardian.toml (same secrets), else
#                   config/test/guardian.toml with @REPO@ = this checkout
#   audio.toml, shell.toml, lanes.toml                        from config/<name>.example.toml
#   personas/*.toml from config/personas/, persona.toml with active = "archy"
# The real settings folder ~/.config/archentic is never written; --reset refuses a DIR whose
# name does not contain "test".
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REAL_DIR="$HOME/.config/archentic"

reset=0
dir=""
for arg in "$@"; do
    case "$arg" in
        --reset) reset=1 ;;
        -h|--help) sed -n '2,19p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        -*) echo "make-test-config.sh: unknown option: $arg" >&2; exit 2 ;;
        *) [[ -z "$dir" ]] || { echo "make-test-config.sh: one DIR only" >&2; exit 2; }
           dir="$arg" ;;
    esac
done
dir="${dir:-$HOME/.config/archentic-test}"
dir="${dir%/}"

real="$(realpath -m "$REAL_DIR")"
if [[ "$(realpath -m "$dir")" == "$real" ]]; then
    echo "make-test-config.sh: $dir is the real settings folder, not touched" >&2
    exit 1
fi

log() { printf '==> %s\n' "$*"; }

if [[ $reset -eq 1 ]]; then
    case "$(basename "$dir")" in
        *test*) ;;
        *) echo "make-test-config.sh: --reset only for a folder named *test* ($dir)" >&2; exit 1 ;;
    esac
    log "reset $dir"
    command rm -rf -- "$dir"
fi
mkdir -p "$dir/modules.d" "$dir/personas"

# put <src> to <dst> unless <dst> exists
put() {
    local src="$1" dst="$2"
    [[ -e "$dst" ]] && return 0
    if [[ ! -f "$src" ]]; then
        echo "warning: $src missing, $(basename "$dst") not created" >&2
        return 0
    fi
    log "create $dst"
    command cp -f "$src" "$dst"
}

for f in core.toml thinker-claude.toml vision.toml files.toml; do
    put "$REPO/config/test/$f" "$dir/$f"
done
for f in audio shell lanes; do
    put "$REPO/config/$f.example.toml" "$dir/$f.toml"
done

if [[ ! -e "$dir/guardian.toml" ]]; then
    if [[ -f "$REAL_DIR/guardian.toml" ]]; then
        log "create $dir/guardian.toml (copy of the real one)"
        command cp -f "$REAL_DIR/guardian.toml" "$dir/guardian.toml"
    else
        log "create $dir/guardian.toml from config/test/guardian.toml"
        sed "s#@REPO@#$REPO#g" "$REPO/config/test/guardian.toml" > "$dir/guardian.toml"
    fi
fi

# manifests: always the ones of this checkout (the core picks up changes while it runs)
for m in "$REPO"/config/test/modules.d/*.toml; do
    [[ -e "$m" ]] || continue
    command cp -f "$m" "$dir/modules.d/$(basename "$m")"
done

for p in "$REPO"/config/personas/*.toml; do
    [[ -e "$p" ]] || continue
    put "$p" "$dir/personas/$(basename "$p")"
done
if [[ ! -e "$dir/persona.toml" ]]; then
    log "create $dir/persona.toml (active = \"archy\")"
    {
        echo "# The persona Agent Archy works as in the test instance (a file in personas/)."
        echo "active = \"archy\""
    } > "$dir/persona.toml"
fi
