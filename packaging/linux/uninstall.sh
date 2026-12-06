#!/bin/sh
# Remove what install.sh installed. Use the same PREFIX as for the install.
#
#   ./uninstall.sh            remove Formant from ~/.local
#   ./uninstall.sh --purge    also delete config, presets and the log
set -eu

prefix=${PREFIX:-$HOME/.local}

rm -f "$prefix/bin/formant"
rm -f "$prefix/share/applications/formant.desktop"
rm -f "$prefix/share/icons/hicolor/256x256/apps/formant.png"
# The entry that "Start at login" makes.
rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/formant.desktop"

if [ "${1:-}" = "--purge" ]; then
    rm -rf "${XDG_CONFIG_HOME:-$HOME/.config}/formant"
    echo "Removed Formant from $prefix, with its config and presets"
else
    echo "Removed Formant from $prefix. Config and presets are still in ${XDG_CONFIG_HOME:-$HOME/.config}/formant"
fi
