#!/bin/sh
# Show the current Niri keyboard layout with osd.
#
# Install as ~/.local/bin/niri-layout-osd (or adjust the path in your Niri
# keybind) and make it executable:
#   install -Dm755 examples/niri-layout-osd.sh ~/.local/bin/niri-layout-osd
#
# Niri does not expose a synchronous "layout changed" callback to keybinds,
# so this one-shot helper queries the layout after the switch action.

set -eu

line=$(niri msg keyboard-layouts 2>/dev/null \
    | sed -n 's/^\*[[:space:]]*[0-9][0-9]*[[:space:]]*//p' \
    | head -n 1)

[ -n "$line" ] || exit 0

case "$line" in
    *Portuguese*|*Português*) acronym=BR ;;
    *English*|*Inglês*)       acronym=US ;;
    *German*|*Deutsch*)       acronym=DE ;;
    *French*|*Français*)      acronym=FR ;;
    *Spanish*|*Español*)      acronym=ES ;;
    *)                        acronym=KB ;;
esac

exec osd keyboard-layout "$acronym" "$line"
