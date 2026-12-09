#!/bin/sh
# Try rini from a text console while another session keeps running:
#   Ctrl+Alt+F2, log in, run this script. Ctrl+Alt+F1 goes back, Mod+Shift+E quits.
# The log goes to ~/.local/state/rini/rini.log (the previous one to rini.log.1).
state="${XDG_STATE_HOME:-$HOME/.local/state}/rini"
mkdir -p "$state"
# The previous run's log stays, as rini.log.1.
[ -f "$state/rini.log" ] && mv -f "$state/rini.log" "$state/rini.log.1"
bin="$(dirname "$(readlink -f "$0")")/../target/release/rini"
[ -x "$bin" ] || bin=rini
RINI_LOG="${RINI_LOG:-info,rini=debug}" exec "$bin" --backend udev --no-export-env "$@" 2>"$state/rini.log"
