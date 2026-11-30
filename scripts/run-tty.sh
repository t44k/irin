#!/bin/sh
# Try oppas from a text console while another session keeps running:
#   Ctrl+Alt+F2, log in, run this script. Ctrl+Alt+F1 goes back, Mod+Shift+E quits.
# The log goes to ~/.local/state/oppas/oppas.log (the previous one to oppas.log.1).
state="${XDG_STATE_HOME:-$HOME/.local/state}/oppas"
mkdir -p "$state"
# The previous run's log stays, as oppas.log.1.
[ -f "$state/oppas.log" ] && mv -f "$state/oppas.log" "$state/oppas.log.1"
bin="$(dirname "$(readlink -f "$0")")/../target/release/oppas"
[ -x "$bin" ] || bin=oppas
OPPAS_LOG="${OPPAS_LOG:-info,oppas=debug}" exec "$bin" --backend udev --no-export-env "$@" 2>"$state/oppas.log"
