#!/usr/bin/env bash
set -euo pipefail
umask 022
dir=$(mktemp -d)
arch=$(dpkg --print-architecture)
mkdir -p "$dir/DEBIAN" "$dir/usr/share/applications" "$dir/usr/share/icons/hicolor/scalable/apps"
install -Dm755 "$1" "$dir/usr/bin/patina"
install -m644 assets/mark.svg "$dir/usr/share/icons/hicolor/scalable/apps/patina.svg"
cat >"$dir/DEBIAN/control" <<CONTROL
Package: patina
Version: ${GITHUB_REF_NAME#v}
Architecture: $arch
Maintainer: Patina <136595227+madrazaldi@users.noreply.github.com>
Depends: mpv (>= 0.38), libfontconfig1, libwayland-client0, libxkbcommon-x11-0, libx11-xcb1, libvulkan1
Recommends: ffmpeg, libmpv2
Description: Native Plex client with mpv playback
CONTROL
cat >"$dir/usr/share/applications/patina.desktop" <<DESKTOP
[Desktop Entry]
Name=Patina
Exec=patina
Icon=patina
Type=Application
Categories=AudioVideo;Player;
DESKTOP
dpkg-deb --build --root-owner-group "$dir" "$2.deb"
