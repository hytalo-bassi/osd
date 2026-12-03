#!/bin/sh
# Show the current display brightness with osd.
#
# Install as ~/.local/bin/niri-brightness-osd and make it executable:
#   install -Dm755 examples/niri-brightness-osd.sh ~/.local/bin/niri-brightness-osd
#
# Reads the live backlight percentage from brightnessctl and passes a 0-100
# value to the OSD. Adjust the device argument if you have multiple backlights.

set -eu

percent=$(brightnessctl -m 2>/dev/null | cut -d, -f4 | tr -d '%')

[ -n "$percent" ] || exit 0

exec osd brightness "$percent"