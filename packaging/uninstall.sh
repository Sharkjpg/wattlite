#!/bin/sh
# Removes wattlite. Keeps /etc/wattlite and /var/lib/wattlite unless you pass --purge.
set -e
[ "$(id -u)" = 0 ] || { echo "run with sudo"; exit 1; }
systemctl disable --now wattlite.service 2>/dev/null || true
rm -f /etc/systemd/system/wattlite.service /usr/bin/wattlite
systemctl daemon-reload
[ "$1" = "--purge" ] && rm -rf /etc/wattlite /var/lib/wattlite
echo "Removed."
