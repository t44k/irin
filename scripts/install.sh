#!/bin/sh
# Installs rini for the current user, and prints the one root step for the login screen.
set -e
cd "$(dirname "$(readlink -f "$0")")/.."
cargo build --release
mkdir -p "$HOME/.local/bin" "$HOME/.config/xdg-desktop-portal" "$HOME/.local/share/icons/hicolor/512x512/apps"
install -m755 target/release/rini "$HOME/.local/bin/rini"
install -m644 resources/rini-portals.conf "$HOME/.config/xdg-desktop-portal/rini-portals.conf"
install -m644 resources/logo/rini.png "$HOME/.local/share/icons/hicolor/512x512/apps/rini.png"
# Screen sharing: xdg-desktop-portal-wlr asks rini's share picker what to share.
mkdir -p "$HOME/.config/xdg-desktop-portal-wlr"
sed "s|@RINI@|$HOME/.local/bin/rini|" resources/xdpw-rini.ini > "$HOME/.config/xdg-desktop-portal-wlr/rini"
echo "installed ~/.local/bin/rini, the portal configs and the icon"
if ! command -v /usr/lib/xdg-desktop-portal-wlr >/dev/null 2>&1; then
    echo
    echo "For screen and window sharing, install xdg-desktop-portal-wlr:"
    echo "  sudo pacman -S xdg-desktop-portal-wlr"
fi
# The optional programs (README, Requirements): which parts stay off without them.
missing=""
for need in "wpctl:volume, microphone and audio devices (wireplumber)" \
    "pw-dump:staying awake for media and calls (pipewire)" \
    "brightnessctl:screen brightness (brightnessctl)" \
    "grim:screenshots (grim)" \
    "slurp:region screenshots (slurp)" \
    "xwayland-satellite:X11 apps (xwayland-satellite)" \
    "curl:the weather and album covers (curl)" \
    "notify-send:the notification after a screenshot (libnotify)"; do
    if ! command -v "${need%%:*}" >/dev/null 2>&1; then
        missing="$missing\n  ${need%%:*}: ${need#*:}"
    fi
done
if [ -n "$missing" ]; then
    echo
    printf "Not found (each turns off a part of rini; the package is in brackets):%b\n" "$missing"
fi
echo "(after changing portals: systemctl --user restart xdg-desktop-portal xdg-desktop-portal-wlr)"
echo
echo "To pick rini in the greeter, install a session file (needs root):"
echo "  sudo install -m755 target/release/rini /usr/local/bin/rini"
echo "  sudo install -m644 resources/rini.desktop /usr/share/wayland-sessions/rini.desktop"
echo "  sudo install -Dm644 resources/logo/rini.png /usr/share/icons/hicolor/512x512/apps/rini.png"
echo "  # or, managed by uwsm:"
echo "  sudo install -m644 resources/rini-uwsm.desktop /usr/share/wayland-sessions/rini-uwsm.desktop"
echo
echo "With ananicy-cpp (CachyOS and others), a rule like its ones for niri and sway:"
echo "  sudo install -m644 resources/ananicy/rini.rules /etc/ananicy.d/rini.rules"
echo "  sudo systemctl restart ananicy-cpp"
echo "Optionally, to lift the priority limits (and get a high-priority GPU context on Intel xe):"
echo "  sudo setcap cap_sys_nice+ep /usr/local/bin/rini"
