#!/bin/sh
# Installs oppas for the current user, and prints the one root step for the login screen.
set -e
cd "$(dirname "$(readlink -f "$0")")/.."
cargo build --release
mkdir -p "$HOME/.local/bin" "$HOME/.config/xdg-desktop-portal" "$HOME/.local/share/icons/hicolor/512x512/apps"
install -m755 target/release/oppas "$HOME/.local/bin/oppas"
install -m644 resources/oppas-portals.conf "$HOME/.config/xdg-desktop-portal/oppas-portals.conf"
install -m644 resources/logo/oppas.png "$HOME/.local/share/icons/hicolor/512x512/apps/oppas.png"
# Screen sharing: xdg-desktop-portal-wlr asks oppas's share picker what to share.
mkdir -p "$HOME/.config/xdg-desktop-portal-wlr"
sed "s|@OPPAS@|$HOME/.local/bin/oppas|" resources/xdpw-oppas.ini > "$HOME/.config/xdg-desktop-portal-wlr/oppas"
echo "installed ~/.local/bin/oppas, the portal configs and the icon"
if ! command -v /usr/lib/xdg-desktop-portal-wlr >/dev/null 2>&1; then
    echo
    echo "For screen and window sharing, install xdg-desktop-portal-wlr:"
    echo "  sudo pacman -S xdg-desktop-portal-wlr"
fi
echo "(after changing portals: systemctl --user restart xdg-desktop-portal xdg-desktop-portal-wlr)"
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
