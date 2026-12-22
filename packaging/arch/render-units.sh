#!/usr/bin/env bash
# Write the systemd user units of the package: the ones of the checkout with the package's paths.
#
#   packaging/arch/render-units.sh <target dir>
#
# The test instance (archentic-test*) stays with the checkout: it needs checks/ and its fixtures.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
out="${1:?usage: render-units.sh <target dir>}"
lib=/usr/lib/archentic
mkdir -p "$out"

for src in "$REPO"/systemd/* "$REPO/services/stt/stt.service"; do
    name="$(basename "$src")"
    [[ "$name" == archentic-test* ]] && continue
    sed -e "s#file://@REPO@/docs/#file:///usr/share/doc/archentic/#" \
        -e "s#@REPO@/services/#$lib/#g" \
        -e "s#%h/\.local/bin/\(archentic\|archyctl\)#/usr/bin/\1#g" \
        -e "s#^ExecStart=/usr/bin/uv run --frozen thinker-claude\$#ExecStart=$lib/thinker-claude/.venv/bin/python $lib/thinker-claude/thinker.py#" \
        "$src" > "$out/$name"
done

# the settings folder is there before the core reads it
sed -i "s#^ExecStart=/usr/bin/archentic-core\$#ExecStartPre=$lib/init-home\n&#" "$out/archentic-core.service"
# without the speech model there is nothing to serve (typing still works)
sed -i "s#^After=graphical-session-pre.target\$#&\nConditionPathExists=%h/.local/share/voxtype/models/ggml-large-v3-turbo.bin#" "$out/stt.service"

if grep -nE '@REPO@|/usr/bin/uv|%h/\.local/bin/(archentic|archyctl)' "$out"/*; then
    echo "render-units.sh: the lines above still point to a checkout" >&2
    exit 1
fi
