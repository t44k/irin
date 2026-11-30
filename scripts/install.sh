#!/bin/sh
# Installs oppas for the current user, and prints the one root step for the login screen.
set -e
cd "$(dirname "$(readlink -f "$0")")/.."
cargo build --release
mkdir -p "$HOME/.local/bin" "$HOME/.config/xdg-desktop-portal" "$HOME/.local/share/icons/hicolor/512x512/apps"
install -m755 target/release/oppas "$HOME/.local/bin/oppas"
install -m644 resources/oppas-portals.conf "$HOME/.config/xdg-desktop-portal/oppas-portals.conf"
install -m644 resources/logo/oppas.png "$HOME/.local/share/icons/hicolor/512x512/apps/oppas.png"
echo "installed ~/.local/bin/oppas, the portal config and the icon"
echo
echo "To pick oppas in the greeter, install a session file (needs root):"
echo "  sudo install -m755 target/release/oppas /usr/local/bin/oppas"
echo "  sudo install -m644 resources/oppas.desktop /usr/share/wayland-sessions/oppas.desktop"
echo "  sudo install -Dm644 resources/logo/oppas.png /usr/share/icons/hicolor/512x512/apps/oppas.png"
echo "  # or, managed by uwsm:"
echo "  sudo install -m644 resources/oppas-uwsm.desktop /usr/share/wayland-sessions/oppas-uwsm.desktop"
echo
echo "With ananicy-cpp (CachyOS and others), a rule like its ones for niri and sway:"
echo "  sudo install -m644 resources/ananicy/oppas.rules /etc/ananicy.d/oppas.rules"
echo "  sudo systemctl restart ananicy-cpp"
echo "Optionally, to lift the priority limits (and get a high-priority GPU context on Intel xe):"
echo "  sudo setcap cap_sys_nice+ep /usr/local/bin/oppas"
