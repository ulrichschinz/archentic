#!/usr/bin/env bash
# Remove the archentic installation of the current user.
#
#   scripts/uninstall.sh   stop and disable archentic.target, core and thinker; remove their units,
#                          the binaries in ~/.local/bin and the module manifests installed from the repo
#
# Kept on purpose:
#   - stt.service and tts.service (they existed before archentic and serve other clients too)
#   - settings in ~/.config/archentic/ (except the manifests from config/modules.d/)
#   - the person's data in ~/.local/share/archentic/ (requests, logs, conversation)
#   - the repo mirror home/.config/systemd/user/ (remove the files there by hand if the removal is
#     meant to stay, so the mirror matches ~ again)
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="$HOME/.local/bin"
UNIT_DIR="$HOME/.config/systemd/user"
MODULES_DIR="$HOME/.config/archentic/modules.d"

BINARIES=(archentic-core archyctl)
UNITS=(archentic.target archentic-core.service archentic-thinker-claude.service)

case "${1:-}" in
    "") ;;
    -h|--help) sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "uninstall.sh: unknown option: $1" >&2; exit 2 ;;
esac

log() { printf '==> %s\n' "$*"; }

log "stop and disable ${UNITS[*]}"
systemctl --user stop "${UNITS[@]}" 2>/dev/null || true
systemctl --user disable "${UNITS[@]}" 2>/dev/null || true

log "remove units from $UNIT_DIR"
for u in "${UNITS[@]}"; do
    command rm -f "$UNIT_DIR/$u"
done
systemctl --user daemon-reload
systemctl --user reset-failed "${UNITS[@]}" 2>/dev/null || true

log "remove binaries from $BIN_DIR"
for b in "${BINARIES[@]}"; do
    command rm -f "$BIN_DIR/$b"
done

log "remove manifests installed from config/modules.d/"
for m in "$REPO"/config/modules.d/*.toml; do
    [[ -e "$m" ]] || continue
    command rm -f "$MODULES_DIR/$(basename "$m")"
done

log "done; kept ~/.config/archentic/, ~/.local/share/archentic/, stt.service, tts.service"
