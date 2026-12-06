#!/bin/sh
# Install Formant from the release archive. Run it from the unpacked folder.
#
#   ./install.sh                 install for this user, in ~/.local
#   sudo PREFIX=/usr/local ./install.sh    install for all users
#
# Config and presets are in ~/.config/formant. This script does not touch them.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
prefix=${PREFIX:-$HOME/.local}

install -Dm755 "$here/formant" "$prefix/bin/formant"
install -Dm644 "$here/formant.png" "$prefix/share/icons/hicolor/256x256/apps/formant.png"

# The menu entry starts Formant by its full path, so it works when
# $prefix/bin is not on the PATH of the desktop session.
desktop="$prefix/share/applications/formant.desktop"
mkdir -p "$prefix/share/applications"
sed "s|^Exec=formant\$|Exec=$prefix/bin/formant|" "$here/formant.desktop" > "$desktop"
chmod 644 "$desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$prefix/share/applications" >/dev/null 2>&1 || true
fi

echo "Installed Formant in $prefix"
case ":$PATH:" in
    *":$prefix/bin:"*) ;;
    *) echo "Note: $prefix/bin is not on your PATH. Start Formant from the application menu, or run $prefix/bin/formant" ;;
esac
