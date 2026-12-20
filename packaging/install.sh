#!/bin/sh
# Installs wattlite and starts the background service. Run: sudo ./install.sh
#
# Asks how to set the electricity price:
#   1) look it up once from your public IP (US state average, ip-api.com)
#   2) enter your own price per kWh (no network lookup)
#
# Non-interactive use (no terminal, or to skip the question):
#   sudo WATTLITE_PRICING=auto ./install.sh
#   sudo WATTLITE_PRICING=manual WATTLITE_RATE=0.138 WATTLITE_CURRENCY='$' ./install.sh
#   sudo WATTLITE_PRICING=keep ./install.sh       # reinstall, leave the price alone
set -e
here=$(cd "$(dirname "$0")" && pwd)
[ "$(id -u)" = 0 ] || { echo "run with sudo"; exit 1; }

conf_dir=/etc/wattlite
conf=$conf_dir/wattlite.conf

# Where to read answers from: the terminal if there is one.
tty_in=""
if [ -t 0 ]; then
    tty_in=/dev/stdin
elif [ -r /dev/tty ] && (: < /dev/tty) 2>/dev/null; then
    tty_in=/dev/tty
fi

ask() { # ask "prompt" -> answer in $REPLY
    printf '%s' "$1"
    IFS= read -r REPLY < "$tty_in" || REPLY=""
}

valid_rate() { # positive decimal like 0.138, .15 or 1
    printf '%s' "$1" | grep -Eq '^([0-9]+(\.[0-9]*)?|\.[0-9]+)$' || return 1
    awk -v r="$1" 'BEGIN { exit !(r > 0) }'
}

current_rate=""
current_cur=""
if [ -f "$conf" ]; then
    current_rate=$(sed -n 's/^[[:space:]]*rate[[:space:]]*=[[:space:]]*\([^[:space:]#]*\).*/\1/p' "$conf" | tail -n1)
    current_cur=$(sed -n 's/^[[:space:]]*currency[[:space:]]*=[[:space:]]*\([^[:space:]#]*\).*/\1/p' "$conf" | tail -n1)
fi

pricing=${WATTLITE_PRICING:-}
rate=${WATTLITE_RATE:-}
currency=${WATTLITE_CURRENCY:-}

if [ -z "$pricing" ]; then
    if [ -z "$tty_in" ]; then
        # No terminal to ask on: keep an existing price, otherwise look it up.
        if [ -n "$current_rate" ]; then pricing=keep; else pricing=auto; fi
        echo "No terminal: electricity price = $pricing (set WATTLITE_PRICING to choose)."
    else
        echo
        echo "WattLite needs your electricity price per kWh to show costs."
        echo "  1) Detect it from my public IP address (US state average, one lookup via ip-api.com)"
        echo "  2) Enter my price manually (most accurate: use your bill, no network lookup)"
        default=1
        if [ -n "$current_rate" ]; then
            echo "  3) Keep the current price (${current_cur}${current_rate}/kWh)"
            default=3
        fi
        while :; do
            ask "Choose [$default]: "
            case "${REPLY:-$default}" in
                1) pricing=auto; break ;;
                2) pricing=manual; break ;;
                3) if [ -n "$current_rate" ]; then pricing=keep; break; fi ;;
            esac
            echo "Please enter 1, 2${current_rate:+ or 3}."
        done
    fi
fi

case "$pricing" in
    auto|keep) ;;
    manual)
        if [ -z "$rate" ]; then
            [ -n "$tty_in" ] || { echo "WATTLITE_PRICING=manual needs WATTLITE_RATE (e.g. 0.138)"; exit 1; }
            while :; do
                ask "Price per kWh (e.g. 0.138 for 13.8 cents): "
                rate=$(printf '%s' "$REPLY" | tr -d ' $')
                if ! valid_rate "$rate"; then
                    echo "Enter a number greater than 0, like 0.138."
                    continue
                fi
                if awk -v r="$rate" 'BEGIN { exit !(r >= 2) }'; then
                    cents=$(awk -v r="$rate" 'BEGIN { printf "%.4f", r / 100 }')
                    ask "$rate per kWh is unusually high. Did you mean $rate cents ($cents)? [y/N]: "
                    case "$REPLY" in
                        y|Y|yes|Yes|YES) rate=$cents ;;
                    esac
                fi
                break
            done
        fi
        valid_rate "$rate" || { echo "invalid price: $rate"; exit 1; }
        if [ -z "$currency" ] && [ -n "$tty_in" ]; then
            ask "Currency symbol [\$]: "
            currency=$(printf '%s' "$REPLY" | tr -d ' ')
        fi
        currency=${currency:-\$}
        ;;
    *) echo "WATTLITE_PRICING must be auto, manual or keep (got: $pricing)"; exit 1 ;;
esac

install -Dm755 "$here/wattlite" /usr/bin/wattlite
install -Dm644 "$here/wattlite.service" /etc/systemd/system/wattlite.service

# Manual price on a fresh install: write the config before the first start so the
# service never does the IP lookup. (Same template the service writes itself.)
seeded=0
if [ "$pricing" = manual ] && [ ! -f "$conf" ]; then
    install -d -m755 "$conf_dir"
    (
    umask 077
    cat > "$conf" <<EOF
# WattLite config. Edit by hand or with \`wattlite rate ...\` / \`wattlite calibrate ...\`.
#
# Electricity price per kWh. Set automatically from your IP location on first start
# (US states only, EIA average residential price). \`wattlite rate detect\` re-runs it.
# rate = 0.1474
# currency = \$
#
# Sample interval in seconds for the daemon (energy counters make this cheap and exact
# for the CPU; the GPU reading is integrated between samples).
# interval = 2
#
# Power drawn by parts with no sensor (board, RAM, drives, fans, USB). Empty = auto estimate.
# other_watts =
#
# PSU used for the efficiency curve: rated watts and 80 Plus tier
# (none, white, bronze, silver, gold, platinum, titanium).
# psu_watts = 1000
# psu_tier = gold
#
# Optional Home Assistant power plug for calibration or as the live source.
# ha_url = http://192.168.1.20:8123
# ha_token = <long-lived access token>
# ha_entity = sensor.pc_plug_power
# plug_mode = calibrate   # off | calibrate | live
# plug_interval = 10
rate = $rate
currency = $currency
rate_detect = off
EOF
    )
    seeded=1
fi

systemctl daemon-reload
systemctl enable wattlite.service
systemctl restart wattlite.service   # restart so a reinstall runs the new binary

# Existing config: change the price through the running service.
if [ "$seeded" = 0 ] && [ -f "$conf" ] && [ "$pricing" != keep ]; then
    i=0
    while [ ! -S /run/wattlite/wattlite.sock ] && [ $i -lt 20 ]; do sleep 0.25; i=$((i + 1)); done
    if [ "$pricing" = manual ]; then
        /usr/bin/wattlite rate set "$rate" "$currency" || echo "Couldn't set the price; run: sudo wattlite rate set $rate $currency"
    else
        /usr/bin/wattlite rate detect || echo "Couldn't look up the price; run: sudo wattlite rate detect"
    fi
fi

echo "Installed. Open the meter with: wattlite"
echo "Electricity price: wattlite rate   (change: sudo wattlite rate set <price> [symbol])"
echo "Service log: journalctl -u wattlite"
