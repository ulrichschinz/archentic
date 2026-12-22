#!/usr/bin/env bash
# Build the Arch package from the last commit of this checkout. Installs nothing.
#
#   packaging/arch/build.sh [folder]   build in <folder> (default ~/.cache/archentic-package)
#
# Uncommitted changes are not in it. Install: sudo pacman -U <folder>/archentic-*.pkg.tar.zst
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
out="${1:-$HOME/.cache/archentic-package}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
[[ -z "$(git -C "$repo" status --porcelain)" ]] || echo "note: uncommitted changes are not in the package" >&2
install -m644 "$here/PKGBUILD" "$here/archentic.install" "$out/"
commit="$(git -C "$repo" rev-parse HEAD)"
cd "$out"
# a fast compression: the Claude Code program alone is 290 MB
ARCHENTIC_SOURCE="git+file://$repo#commit=$commit" COMPRESSZST="${COMPRESSZST:-zstd -c -T0 -10 -}" \
    makepkg --force --cleanbuild
ls -1t "$out"/archentic-*.pkg.tar.zst | head -1
