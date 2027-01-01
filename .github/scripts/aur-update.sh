#!/usr/bin/env bash
# Sets a new version in an otop-bin AUR checkout, builds it, and commits.
# Usage: aur-update.sh <version> <folder with the .sha256 files> <AUR checkout>
set -euo pipefail

version=$1
dist=$(realpath "$2")
cd "$3"

sum() {
  local value
  value=$(cut -d' ' -f1 "$dist/otop-v$version-$1-unknown-linux-musl.tar.gz.sha256")
  [[ $value =~ ^[0-9a-f]{64}$ ]] || { echo "bad checksum for $1" >&2; exit 1; }
  echo "$value"
}
x86_64=$(sum x86_64)
aarch64=$(sum aarch64)

sed -i \
  -e "s/^pkgver=.*/pkgver=$version/" \
  -e "s/^pkgrel=.*/pkgrel=1/" \
  -e "s/^sha256sums_x86_64=.*/sha256sums_x86_64=('$x86_64')/" \
  -e "s/^sha256sums_aarch64=.*/sha256sums_aarch64=('$aarch64')/" \
  PKGBUILD
# sed does not fail when a line is missing, and a stale checksum would break the install.
for line in "pkgver=$version" "pkgrel=1" "sha256sums_x86_64=('$x86_64')" "sha256sums_aarch64=('$aarch64')"; do
  grep -qxF "$line" PKGBUILD || { echo "PKGBUILD has no line: $line" >&2; exit 1; }
done

makepkg --printsrcinfo > .SRCINFO
makepkg --force --cleanbuild
test "$(pkg/otop-bin/usr/bin/otop --version)" = "otop $version"

git add PKGBUILD .SRCINFO
if git diff --cached --quiet; then
  echo "The AUR already has $version"
else
  git commit -m "Update to $version"
fi
