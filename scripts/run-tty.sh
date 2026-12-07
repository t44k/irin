#!/bin/sh
# Try irin from a text console while another session keeps running:
#   Ctrl+Alt+F2, log in, run this script. Ctrl+Alt+F1 goes back, Mod+Shift+E quits.
# The log goes to ~/.local/state/irin/irin.log (the previous one to irin.log.1).
state="${XDG_STATE_HOME:-$HOME/.local/state}/irin"
mkdir -p "$state"
# The previous run's log stays, as irin.log.1.
[ -f "$state/irin.log" ] && mv -f "$state/irin.log" "$state/irin.log.1"
bin="$(dirname "$(readlink -f "$0")")/../target/release/irin"
[ -x "$bin" ] || bin=irin
IRIN_LOG="${IRIN_LOG:-info,irin=debug}" exec "$bin" --backend udev --no-export-env "$@" 2>"$state/irin.log"
