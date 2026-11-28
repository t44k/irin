#!/bin/sh
# Installs lebedia for the current user, and prints the one root step for the login screen.
set -e
cd "$(dirname "$(readlink -f "$0")")/.."
cargo build --release
mkdir -p "$HOME/.local/bin" "$HOME/.config/xdg-desktop-portal"
install -m755 target/release/lebedia "$HOME/.local/bin/lebedia"
install -m644 resources/lebedia-portals.conf "$HOME/.config/xdg-desktop-portal/lebedia-portals.conf"
echo "installed ~/.local/bin/lebedia and the portal config"
echo
echo "To pick lebedia in the greeter, install a session file (needs root):"
echo "  sudo install -m755 target/release/lebedia /usr/local/bin/lebedia"
echo "  sudo install -m644 resources/lebedia.desktop /usr/share/wayland-sessions/lebedia.desktop"
echo "  # or, managed by uwsm:"
echo "  sudo install -m644 resources/lebedia-uwsm.desktop /usr/share/wayland-sessions/lebedia-uwsm.desktop"
