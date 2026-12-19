#!/bin/sh
# Installs wattlite and starts the background service. Run: sudo ./install.sh
set -e
here=$(cd "$(dirname "$0")" && pwd)
[ "$(id -u)" = 0 ] || { echo "run with sudo"; exit 1; }
install -Dm755 "$here/wattlite" /usr/bin/wattlite
install -Dm644 "$here/wattlite.service" /etc/systemd/system/wattlite.service
systemctl daemon-reload
systemctl enable --now wattlite.service
echo "Installed. Open the meter with: wattlite"
echo "Service log: journalctl -u wattlite"
