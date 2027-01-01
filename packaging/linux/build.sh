#!/bin/bash
# Builds the Linux packages into target/dist: a .deb, and a .tar.gz for everything else.
# Needs Rust, a C++ compiler, and dpkg-deb. The result runs on systems with the same glibc as
# this one or a newer one, so build on an old system. nasm makes saving videos faster.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
cd "$root"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
target=${CARGO_TARGET_DIR:-$root/target}
dist=${DIST:-$root/target/dist}
name=iCreate-$version-linux-x64
cargo build --release --locked -p platform-desktop

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
umask 022
usr=$work/$name/usr
install -D -s -m 755 "$target/release/icreate" "$usr/bin/icreate"
put() { install -D -m 644 "$1" "$usr/share/$2"; }
put "$here/icreate.desktop" applications/icreate.desktop
put "$here/icreate-mime.xml" mime/packages/icreate.xml
put packaging/icon.png icons/hicolor/256x256/apps/icreate.png
put packaging/icon.svg icons/hicolor/scalable/apps/icreate.svg
put README.md doc/icreate/README.md
put "$here/openh264-license.txt" doc/icreate/openh264-license.txt
for license in crates/text-engine/fonts/*-OFL.txt; do
    put "$license" "doc/icreate/font-licenses/$(basename "$license")"
done

mkdir -p "$dist"
install -m 755 "$here/install.sh" "$work/$name/install.sh"
tar -C "$work" --owner=0 --group=0 -czf "$dist/$name.tar.gz" "$name"

deb=$work/deb
mkdir -p "$deb/DEBIAN"
cp -r "$work/$name/usr" "$deb/usr"
glibc=$(objdump -T "$usr/bin/icreate" | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
cat > "$deb/DEBIAN/control" <<END
Package: icreate
Version: $version
Architecture: amd64
Maintainer: Corelocked <115864258+Corelocked@users.noreply.github.com>
Section: graphics
Priority: optional
Installed-Size: $(du -sk "$deb/usr" | cut -f1)
Homepage: https://github.com/Corelocked/I-CREATE
Depends: libc6 (>= ${glibc#GLIBC_}), libgcc-s1, libstdc++6, libvulkan1, libwayland-client0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0
Recommends: mesa-vulkan-drivers | nvidia-driver, xdg-desktop-portal | zenity
Description: digital painting app
 Draw with a mouse, touch, or a pen, and organize artwork in a local gallery.
 Has layers, masks, custom brushes, timelapse videos, and reads and writes
 layered Photoshop files.
END
dpkg-deb --root-owner-group --build "$deb" "$dist/$name.deb" > /dev/null
ls -l "$dist/$name.deb" "$dist/$name.tar.gz"
