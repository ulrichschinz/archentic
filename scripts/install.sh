#!/usr/bin/env bash
# Install archentic for the current user (idempotent, safe to run again after every change).
#
#   scripts/install.sh            build, install binaries, units and manifests, enable archentic.target
#   scripts/install.sh --start    the same, then (re)start archentic.target
#   scripts/install.sh --no-build skip cargo and uv (only units and manifests)
#
# What it does:
#   1. cargo build --release for the binaries archentic-core, archyctl, archentic-audio, archentic-shell
#      and the capability modules archentic-desktop, archentic-vision, archentic-files and
#      archentic-documents (each only if its crate crates/capability-<name> exists)
#   2. install them to ~/.local/bin
#   3. uv sync in services/thinker-claude
#   4. render units from systemd/ and services/stt/ (@REPO@ = this checkout) into
#      ~/.config/systemd/user/, and into the repo mirror home/.config/systemd/user/ if it exists
#   4b. create ~/.config/archentic/guardian.toml if missing (secrets directory of this checkout)
#   4c. create ~/.config/archentic/audio.toml and shell.toml if missing (from the repo mirror if
#       there is one, else from config/<name>.example.toml); the mirrors
#       home/.config/archentic/{audio,shell}.toml follow the live files
#   5. copy module manifests from config/modules.d/ to ~/.config/archentic/modules.d/ (desktop.toml,
#      vision.toml, files.toml, documents.toml come with their modules; the core picks up new
#      manifests while it runs)
#   5b. offer the desktop theme archy to the `theme` tool if it is not there (never switched on)
#   6. systemctl --user daemon-reload, enable archentic.target (pulls in core, thinker, audio),
#      the capability units archentic-{desktop,vision,files,documents}.service (part of
#      archentic.target, those that are installed) and archentic-shell.service (wanted by
#      graphical-session.target, not part of archentic.target)
#   7. with --start: restart archentic.target (restarts core, thinker, audio and the modules,
#      starts stt/tts if needed) and, inside a graphical session, archentic-shell.service
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="$HOME/.local/bin"
UNIT_DIR="$HOME/.config/systemd/user"
MIRROR_UNIT_DIR="$REPO/home/.config/systemd/user"
MODULES_DIR="$HOME/.config/archentic/modules.d"
THINKER_DIR="$REPO/services/thinker-claude"

BINARIES=(archentic-core archyctl archentic-audio archentic-shell)
UNITS=(archentic.target archentic-core.service archentic-thinker-claude.service archentic-audio.service)
# Capability modules: skipped (with a note) when their crate or unit is not in this checkout.
# Their units are part of archentic.target but enabled one by one (not with Also=).
# Ports: desktop 8892, vision 8893, files 8894, documents 8895 (docs/MODULES.md).
CAPABILITIES=(desktop vision files documents)
MODULE_UNITS=()
for cap in "${CAPABILITIES[@]}"; do
    if [[ -f "$REPO/crates/capability-$cap/Cargo.toml" ]]; then
        BINARIES+=("archentic-$cap")
    else
        echo "note: crates/capability-$cap missing, archentic-$cap not built" >&2
    fi
    if [[ -f "$REPO/systemd/archentic-$cap.service" ]]; then
        MODULE_UNITS+=("archentic-$cap.service")
    else
        echo "note: systemd/archentic-$cap.service missing, its unit not installed" >&2
    fi
done
UNITS+=("${MODULE_UNITS[@]}")
# Units outside archentic.target (graphical session).
SESSION_UNITS=(archentic-shell.service)
GUARDIAN_TOML="$HOME/.config/archentic/guardian.toml"
AUDIO_TOML="$HOME/.config/archentic/audio.toml"
SHELL_TOML="$HOME/.config/archentic/shell.toml"

start=0
build=1
for arg in "$@"; do
    case "$arg" in
        --start) start=1 ;;
        --no-build) build=0 ;;
        -h|--help) sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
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
for src in "${UNITS[@]/#/$REPO/systemd/}" "${SESSION_UNITS[@]/#/$REPO/systemd/}" "$REPO/services/stt/stt.service"; do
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

# Settings file of a surface: create it if missing, then let the repo mirror follow it.
#   settings_file <live file> <example in config/> <service name for the warning>
settings_file() {
    local live="$1" example="$2" service="$3"
    local mirror_file
    mirror_file="$REPO/home/.config/archentic/$(basename "$live")"
    if [[ ! -e "$live" ]]; then
        if [[ $mirror -eq 1 && -f "$mirror_file" ]]; then
            # a reinstall keeps the person's tuning (voice, thresholds, text size) from the mirror
            log "create $live from the repo mirror"
            mkdir -p "$(dirname "$live")"
            command cp -f "$mirror_file" "$live"
        elif [[ -f "$REPO/config/$example" ]]; then
            log "create $live from config/$example"
            mkdir -p "$(dirname "$live")"
            command cp -f "$REPO/config/$example" "$live"
        else
            echo "warning: config/$example missing, $service runs with its defaults" >&2
        fi
    fi
    # the live file is the one the person (or Agent Archy) tunes; the mirror follows it
    # (CLAUDE.md rule 2)
    if [[ $mirror -eq 1 && -f "$live" ]]; then
        mkdir -p "$(dirname "$mirror_file")"
        command cp -f "$live" "$mirror_file"
    fi
}
settings_file "$AUDIO_TOML" audio.example.toml archentic-audio
settings_file "$SHELL_TOML" shell.example.toml archentic-shell

log "install module manifests to $MODULES_DIR"
mkdir -p "$MODULES_DIR"
for m in "$REPO"/config/modules.d/*.toml; do
    [[ -e "$m" ]] || continue
    command cp -f "$m" "$MODULES_DIR/$(basename "$m")"
done

# The desktop theme `archy` (step 6): offered to the `theme` tool, never switched on here. Only
# where the tool, install/themes.tsv and the picture exist (the author's machine).
THEMES_TSV="$REPO/install/themes.tsv"
if command -v theme >/dev/null 2>&1 && [[ -f "$THEMES_TSV" ]] && [[ ! -f "$HOME/.config/themes/archy/theme.conf" ]]; then
    while IFS=$'\t' read -r name title file accent accent2 bg; do
        [[ "$name" == archy ]] || continue
        img="$REPO/wallpapers/original/$file"
        if [[ -f "$img" ]]; then
            log "offer the desktop theme archy (theme new, not set)"
            theme new "$img" archy --title "$title" --accent "$accent" --accent2 "$accent2" --bg "$bg"
        else
            echo "warning: $img missing, theme archy not offered" >&2
        fi
    done < "$THEMES_TSV"
fi

log "systemctl --user daemon-reload, enable archentic.target ${MODULE_UNITS[*]} and ${SESSION_UNITS[*]}"
systemctl --user daemon-reload
# Also= in archentic.target enables core, thinker and audio as well.
systemctl --user enable archentic.target
# Capability modules (WantedBy=archentic.target); not in Also=, so a checkout without them works.
if [[ ${#MODULE_UNITS[@]} -gt 0 ]]; then
    systemctl --user enable "${MODULE_UNITS[@]}"
fi
# The shell starts with the graphical session (Hyprland provides graphical-session.target).
systemctl --user enable "${SESSION_UNITS[@]}"

if [[ $start -eq 1 ]]; then
    log "restart archentic.target"
    # PartOf= propagates the restart to core, thinker, audio and the capability modules; stt and
    # tts are only started if stopped.
    systemctl --user restart archentic.target
    if systemctl --user -q is-active graphical-session.target; then
        log "restart ${SESSION_UNITS[*]}"
        systemctl --user restart "${SESSION_UNITS[@]}"
    else
        log "no graphical session: ${SESSION_UNITS[*]} starts with the next one"
    fi
    systemctl --user --no-pager --lines=0 status "${UNITS[@]}" "${SESSION_UNITS[@]}" stt.service tts.service || true
else
    log "done; start with: systemctl --user start archentic.target (or install.sh --start)"
fi
