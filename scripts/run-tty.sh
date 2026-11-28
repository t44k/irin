#!/bin/sh
# Try lebedia from a text console while another session keeps running:
#   Ctrl+Alt+F2, log in, run this script. Ctrl+Alt+F1 goes back, Mod+Shift+E quits.
# The log goes to ~/.local/state/lebedia/lebedia.log.
state="${XDG_STATE_HOME:-$HOME/.local/state}/lebedia"
mkdir -p "$state"
bin="$(dirname "$(readlink -f "$0")")/../target/release/lebedia"
[ -x "$bin" ] || bin=lebedia
LEBEDIA_LOG="${LEBEDIA_LOG:-info,lebedia=debug}" exec "$bin" --backend udev --no-export-env "$@" 2>"$state/lebedia.log"
