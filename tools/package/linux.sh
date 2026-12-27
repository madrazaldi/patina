#!/usr/bin/env bash
# tools/package/linux.sh <patina binary> <version> <out dir> — a .deb and an .rpm of the desktop app.
# Needs dpkg-deb and, for the .rpm, rpmbuild. No signing: distributions verify packages by checksum
# (SHA256SUMS in the release) unless they come from a repository.
set -euo pipefail
binary=$(realpath "$1") version=${2#v} out=$(mkdir -p "$3" && realpath "$3")
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT

tree=$work/tree
install -Dm755 "$binary" "$tree/usr/bin/patina"
install -Dm644 "$root/assets/icon.svg" "$tree/usr/share/icons/hicolor/scalable/apps/patina.svg"
install -Dm644 "$root/tools/package/patina.desktop" "$tree/usr/share/applications/patina.desktop"
install -Dm644 "$root/LICENSE-MIT" "$tree/usr/share/doc/patina/LICENSE-MIT"
install -Dm644 "$root/LICENSE-APACHE" "$tree/usr/share/doc/patina/LICENSE-APACHE"

# A pre-release sorts before its release: 0.4.0~rc.1.
pkg_version=${version/-/\~}
case $(uname -m) in
  x86_64) deb_arch=amd64 ;;
  aarch64) deb_arch=arm64 ;;
  *) echo "unsupported architecture" >&2; exit 1 ;;
esac

deb=$work/deb
mkdir "$deb" && cp -r "$tree/." "$deb/" && mkdir "$deb/DEBIAN"
cat > "$deb/DEBIAN/control" <<CONTROL
Package: patina
Version: $pkg_version
Architecture: $deb_arch
Maintainer: Patina contributors <noreply@users.noreply.github.com>
Section: video
Priority: optional
Installed-Size: $(du -sk "$tree" | cut -f1)
Depends: libc6, libfontconfig1, libxkbcommon-x11-0, libx11-xcb1, libvulkan1
Recommends: mpv (>= 0.38), libmpv2, gnome-keyring | kwalletmanager
Homepage: https://github.com/madrazaldi/patina
Description: Plex client that plays everything in mpv
 Browse, play and download from your Plex servers, with your own mpv configuration.
CONTROL
dpkg-deb --root-owner-group --build "$deb" "$out/patina_${version}_$deb_arch.deb" >/dev/null

if command -v rpmbuild >/dev/null; then
  cat > "$work/patina.spec" <<SPEC
Name: patina
Version: $pkg_version
Release: 1
Summary: Plex client that plays everything in mpv
License: MIT OR Apache-2.0
URL: https://github.com/madrazaldi/patina
Requires: fontconfig, libxkbcommon-x11, vulkan-loader
Recommends: mpv >= 0.38, mpv-libs
%description
Browse, play and download from your Plex servers, with your own mpv configuration.
%install
cp -r $tree/. %{buildroot}/
%files
/usr/bin/patina
/usr/share/applications/patina.desktop
/usr/share/icons/hicolor/scalable/apps/patina.svg
%doc /usr/share/doc/patina
SPEC
  rpmbuild --quiet --define "_topdir $work/rpm" --define "_build_id_links none" --define "debug_package %{nil}" -bb "$work/patina.spec"
  cp "$work"/rpm/RPMS/*/patina-*.rpm "$out/patina-$version-$(uname -m).rpm"
else
  echo "rpmbuild is missing: no .rpm" >&2
fi
ls -l "$out"
