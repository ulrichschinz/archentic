#!/usr/bin/env bash
# Remove the archentic installation of the current user.
#
#   scripts/uninstall.sh   stop and disable archentic.target, core, thinker, audio, the capability
#                          modules (desktop, vision, files, documents), shell and the nightly
#                          dream (archentic-dream.timer and .service), the morning run of the
#                          Mappe (archentic-morning.timer and .service) and the test instance
#                          (archentic-test.target, archentic-test-*.service); remove their units,
#                          the binaries in ~/.local/bin and the module manifests installed from the
#                          repo
#
# Kept on purpose:
#   - stt.service and tts.service (they existed before archentic and serve other clients too)
#   - settings in ~/.config/archentic/ (except the manifests from config/modules.d/), audio.toml,
#     shell.toml, lanes.toml, persona.toml and the personas in personas/ too
#   - the person's data in ~/.local/share/archentic/ (requests, memory, lessons, dreams, notices,
#     logs, conversation)
#   - the test instance's folders ~/.config/archentic-test/, ~/.local/share/archentic-test/ and
#     ~/.cache/archentic-test/ (remove them by hand; nothing in them belongs to the person)
#   - the repo mirror home/.config/systemd/user/ (remove the files there by hand if the removal is
#     meant to stay, so the mirror matches ~ again)
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="$HOME/.local/bin"
UNIT_DIR="$HOME/.config/systemd/user"
MODULES_DIR="$HOME/.config/archentic/modules.d"

CAPABILITIES=(desktop vision files documents)
BINARIES=(archentic-core archyctl archentic-audio archentic-shell)
UNITS=(archentic.target archentic-core.service archentic-thinker-claude.service archentic-audio.service
       archentic-shell.service archentic-dream.timer archentic-dream.service
       archentic-morning.timer archentic-morning.service)
for cap in "${CAPABILITIES[@]}"; do
    BINARIES+=("archentic-$cap")
    UNITS+=("archentic-$cap.service")
done
# The test instance (Stufe 0): the target first, so stopping it stops its services too.
UNITS+=(archentic-test.target archentic-test-runway.service archentic-test-core.service
        archentic-test-thinker-claude.service archentic-test-audio.service)
for cap in "${CAPABILITIES[@]}"; do
    UNITS+=("archentic-test-$cap.service")
done

case "${1:-}" in
    "") ;;
    -h|--help) sed -n '2,21p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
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
# the capability manifests too, also when this checkout has no such module
shopt -s nullglob
manifests=("$REPO"/config/modules.d/*.toml)
shopt -u nullglob
for cap in "${CAPABILITIES[@]}"; do manifests+=("$REPO/config/modules.d/$cap.toml"); done
for m in "${manifests[@]}"; do
    command rm -f "$MODULES_DIR/$(basename "$m")"
done

log "done; kept ~/.config/archentic/, ~/.local/share/archentic/, stt.service, tts.service"
