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
# outside the home folder: some paths of the build end up in the programs
build="${BUILDDIR:-/var/tmp/archentic-build-$UID}"
mkdir -p "$out" "$build"
out="$(cd "$out" && pwd)"
[[ -z "$(git -C "$repo" status --porcelain)" ]] || echo "note: uncommitted changes are not in the package" >&2
install -m644 "$here/PKGBUILD" "$here/archentic.install" "$out/"
commit="$(git -C "$repo" rev-parse HEAD)"
cd "$out"
# a fast compression: the Claude Code program alone is 290 MB
ARCHENTIC_SOURCE="git+file://$repo#commit=$commit" COMPRESSZST="${COMPRESSZST:-zstd -c -T0 -10 -}" \
    BUILDDIR="$build" PKGDEST="$out" makepkg --force --cleanbuild
package="$(ls -1t "$out"/archentic-*.pkg.tar.zst | head -1)"
# the package may be passed on: the home folder of who built it must not be in it
if grep -rlF --exclude-dir=.git -- "$HOME/" "$build"/archentic/pkg/archentic/usr; then
    echo "build.sh: the files above contain $HOME" >&2
    exit 1
fi
echo "$package"
