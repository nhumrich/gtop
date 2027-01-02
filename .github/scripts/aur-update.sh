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

if ! grep -q '^[^#]*otop-record\.service' PKGBUILD; then
  after=$(awk '
    /^package\(\)/ { inside = 1 }
    inside && /^}/ { exit }
    inside && !binary && /^[[:space:]]*install .*\/usr\/bin\/otop"?[[:space:]]*$/ { binary = NR }
    inside && !folder && /^[[:space:]]*cd / { folder = NR }
    END { print binary ? binary : folder }
  ' PKGBUILD)
  [[ $after ]] || { echo "PKGBUILD has no place in package() for otop-record.service" >&2; exit 1; }
  sed -i "${after}a\\  install -Dm644 otop-record.service \"\$pkgdir/usr/lib/systemd/user/otop-record.service\"" PKGBUILD
fi

makepkg --printsrcinfo > .SRCINFO
makepkg --force --cleanbuild
test "$(pkg/otop-bin/usr/bin/otop --version)" = "otop $version"
test -f pkg/otop-bin/usr/lib/systemd/user/otop-record.service || { echo "the package has no otop-record.service" >&2; exit 1; }

git add PKGBUILD .SRCINFO
if git diff --cached --quiet; then
  echo "The AUR already has $version"
else
  git commit -m "Update to $version"
fi
