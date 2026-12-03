#!/bin/sh
# Show the current default sink volume with osd.
#
# Install as ~/.local/bin/niri-volume-osd and make it executable:
#   install -Dm755 examples/niri-volume-osd.sh ~/.local/bin/niri-volume-osd
#
# Reads the live volume from WirePlumber via wpctl and passes a 0-100
# percentage to the OSD. `osd volume` clamps values above 100 (over-volume).

set -eu

volume=$(wpctl get-volume @DEFAULT_AUDIO_SINK@ 2>/dev/null \
    | awk '{ printf "%d", $2 * 100 }')

[ -n "$volume" ] || exit 0

exec osd volume "$volume"