#!/bin/sh
# Installs iCreate for the current user. With sudo, or with PREFIX set, for everyone.
#   ./install.sh              install or update
#   ./install.sh --uninstall  remove it again, but keep artwork and brushes
set -eu
here=$(cd "$(dirname "$0")" && pwd)
if [ -z "${PREFIX:-}" ]; then
    if [ "$(id -u)" = 0 ]; then PREFIX=/usr/local; else PREFIX="$HOME/.local"; fi
fi

refresh() {
    update-desktop-database "$PREFIX/share/applications" 2>/dev/null || true
    update-mime-database "$PREFIX/share/mime" 2>/dev/null || true
    gtk-update-icon-cache -q -t "$PREFIX/share/icons/hicolor" 2>/dev/null || true
}

case "${1:-}" in
--uninstall)
    (cd "$here/usr" && find . -type f) | while read -r file; do rm -f "$PREFIX/$file"; done
    rmdir "$PREFIX/share/doc/icreate/font-licenses" "$PREFIX/share/doc/icreate" 2>/dev/null || true
    refresh
    echo "iCreate was removed. Artwork and brushes are still in ${XDG_DATA_HOME:-$HOME/.local/share}/I-CREATE."
    exit ;;
"") ;;
*)
    echo "usage: $0 [--uninstall]" >&2
    exit 2 ;;
esac

mkdir -p "$PREFIX"
(cd "$here/usr" && find . -type f) | while read -r file; do
    mode=644
    [ "$file" = ./bin/icreate ] && mode=755
    install -D -m "$mode" "$here/usr/$file" "$PREFIX/$file"
done
# Desktops do not always look for programs in the folder of the user.
sed -i "s|^Exec=icreate|Exec=\"$PREFIX/bin/icreate\"|" "$PREFIX/share/applications/icreate.desktop"
refresh
echo "iCreate is installed. Start it from the menu, or with $PREFIX/bin/icreate."
missing=$(ldd "$PREFIX/bin/icreate" 2>/dev/null | awk '/not found/ { print $1 }')
[ -z "$missing" ] || echo "These libraries are missing: $missing" >&2
