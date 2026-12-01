#!/usr/bin/env bash
# Install archentic for the current user (idempotent, safe to run again after every change).
#
#   scripts/install.sh            build, install binaries, units and manifests, enable archentic.target
#   scripts/install.sh --start    the same, then (re)start archentic.target
#   scripts/install.sh --no-build skip cargo and uv (only units and manifests)
#
# What it does:
#   1. cargo build --release for the binaries archentic-core and archyctl
#   2. install them to ~/.local/bin
#   3. uv sync in services/thinker-claude
#   4. render units from systemd/ and services/stt/ (@REPO@ = this checkout) into
#      ~/.config/systemd/user/, and into the repo mirror home/.config/systemd/user/ if it exists
#   4b. create ~/.config/archentic/guardian.toml if missing (secrets directory of this checkout)
#   5. copy module manifests from config/modules.d/ to ~/.config/archentic/modules.d/
#   6. systemctl --user daemon-reload, enable archentic.target (pulls in core and thinker)
#   7. with --start: restart archentic.target (restarts core and thinker, starts stt/tts if needed)
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="$HOME/.local/bin"
UNIT_DIR="$HOME/.config/systemd/user"
MIRROR_UNIT_DIR="$REPO/home/.config/systemd/user"
MODULES_DIR="$HOME/.config/archentic/modules.d"
THINKER_DIR="$REPO/services/thinker-claude"

BINARIES=(archentic-core archyctl)
UNITS=(archentic.target archentic-core.service archentic-thinker-claude.service)
GUARDIAN_TOML="$HOME/.config/archentic/guardian.toml"

start=0
build=1
for arg in "$@"; do
    case "$arg" in
        --start) start=1 ;;
        --no-build) build=0 ;;
        -h|--help) sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "install.sh: unknown option: $arg" >&2; exit 2 ;;
    esac
done

log() { printf '==> %s\n' "$*"; }

# rustup puts cargo into ~/.cargo/bin, which may be missing from a non-login PATH.
export PATH="$HOME/.cargo/bin:$BIN_DIR:$PATH"

if [[ $build -eq 1 ]]; then
    log "cargo build --release (${BINARIES[*]})"
    bin_args=()
    for b in "${BINARIES[@]}"; do bin_args+=(--bin "$b"); done
    cargo build --release --manifest-path "$REPO/Cargo.toml" "${bin_args[@]}"

    log "install binaries to $BIN_DIR"
    mkdir -p "$BIN_DIR"
    for b in "${BINARIES[@]}"; do
        # install(1) replaces the file instead of writing into it, so a running binary is fine.
        install -m755 "$REPO/target/release/$b" "$BIN_DIR/$b"
    done

    if [[ -f "$THINKER_DIR/pyproject.toml" ]]; then
        log "uv sync in services/thinker-claude"
        (cd "$THINKER_DIR" && uv sync)
    else
        echo "warning: $THINKER_DIR/pyproject.toml missing, thinker-claude not prepared" >&2
    fi
fi

log "install units to $UNIT_DIR"
mkdir -p "$UNIT_DIR"
# The repo mirror of ~ exists only in the author's private checkout.
mirror=0
[[ -d "$REPO/home/.config" ]] && mirror=1 && mkdir -p "$MIRROR_UNIT_DIR"
render() { sed "s#@REPO@#$REPO#g" "$1"; }
for src in "${UNITS[@]/#/$REPO/systemd/}" "$REPO/services/stt/stt.service"; do
    u="$(basename "$src")"
    render "$src" > "$UNIT_DIR/$u"
    [[ $mirror -eq 1 ]] && command cp -f "$UNIT_DIR/$u" "$MIRROR_UNIT_DIR/$u"
done

if [[ ! -e "$GUARDIAN_TOML" ]]; then
    log "create $GUARDIAN_TOML"
    mkdir -p "$(dirname "$GUARDIAN_TOML")"
    {
        echo "# archentic guardian: directories Agent Archy must never touch (see docs/MODULES.md)."
        echo "# ~ and \$HOME are expanded. The core reads this file at every decision."
        if [[ -d "$REPO/secrets" ]]; then
            echo "secret_dirs = [\"$REPO/secrets\"]"
        else
            echo "secret_dirs = []"
        fi
    } > "$GUARDIAN_TOML"
fi

log "install module manifests to $MODULES_DIR"
mkdir -p "$MODULES_DIR"
for m in "$REPO"/config/modules.d/*.toml; do
    [[ -e "$m" ]] || continue
    command cp -f "$m" "$MODULES_DIR/$(basename "$m")"
done

log "systemctl --user daemon-reload, enable archentic.target"
systemctl --user daemon-reload
# Also= in archentic.target enables core and thinker as well.
systemctl --user enable archentic.target

if [[ $start -eq 1 ]]; then
    log "restart archentic.target"
    # PartOf= propagates the restart to core and thinker; stt and tts are only started if stopped.
    systemctl --user restart archentic.target
    systemctl --user --no-pager --lines=0 status "${UNITS[@]}" stt.service tts.service || true
else
    log "done; start with: systemctl --user start archentic.target (or install.sh --start)"
fi
