# WattLite

How much power your Linux PC pulls from the wall, in watts, kWh and money.
Runs headless as a tiny service, with a terminal UI you can open any time.

![WattLite terminal UI](docs/screenshot.png)

The UI uses box-drawing and block characters. If your font lacks them, run
`wattlite --ascii` (or set `WATTLITE_ASCII=1`); it also switches to ASCII by itself
when the locale isn't UTF-8.

## How it measures

| Part | Source | Notes |
| --- | --- | --- |
| CPU | RAPL package energy counter (`/sys/class/powercap/intel-rapl:*`) | Cumulative, so it's exact at any sample rate. Works on AMD Zen and Intel. Root-only on current kernels, which is why the service runs as root. Falls back to `zenpower` or `amd_energy` if RAPL is missing. |
| GPU | `amdgpu` hwmon `power1_average` / `power1_input`, Intel discrete `energy1_input`, `nouveau` | Integrated GPUs are skipped (their power is already in the CPU package). The NVIDIA proprietary driver exposes no hwmon power, so NVIDIA cards aren't read. |
| Everything else | Estimate from your hardware | Board/chipset, RAM (by size), drives (NVMe/SSD/HDD counted from `/sys/block`), fans and USB. Override with `other_watts`. |
| PSU loss | 80 Plus efficiency curve | Uses your PSU's wattage and tier (`psu_watts`, `psu_tier`). Efficiency falls off at low load, which matters for an idle PC on a big supply. |
| Corsair digital PSUs | `corsairpsu` hwmon | If present, its DC reading replaces CPU + GPU + estimate. |

Wall power = (CPU + GPU + other) ÷ PSU efficiency, then corrected by calibration.

Uncalibrated, expect roughly ±15-25 %. **Calibrate once** and it's typically within a few
percent (the UI shows the fit error).

### Calibration

With a plug-in wall meter (Kill A Watt style), read it at idle and again while gaming,
holding the load steady for ~10 seconds each time:

```sh
sudo wattlite calibrate add 118     # what the wall meter reads now
sudo wattlite calibrate add 465     # under load
wattlite calibrate show
```

With a Home Assistant smart plug that measures power, add to `/etc/wattlite/wattlite.conf`:

```ini
ha_url = http://192.168.1.20:8123        # plain http on your LAN
ha_token = <long-lived access token>     # HA profile -> Security
ha_entity = sensor.pc_plug_power
plug_mode = calibrate                    # or: live (use the plug as the reading), off
plug_interval = 10
```

then `sudo systemctl reload wattlite`. In `calibrate` mode it compares 30-second windows
where both the plug and the sensors are steady, and keeps improving the fit by itself.
Once `wattlite calibrate show` looks good you can set `plug_mode = off` to drop the
network polling. `live` uses the plug's number directly (falls back to the model if
the plug stops answering).

## Electricity price

On its **first start** WattLite looks up your location from your public IP once
(ip-api.com, plain http, no key) and sets the price to your state's average
residential rate from the built-in table: **EIA Electric Power Monthly, Table 5.6.A,
September 2026** (preliminary). It saves the price and never looks it up again unless
you run:

```sh
sudo wattlite rate detect          # look it up again
sudo wattlite rate set 0.1380 $    # your own rate from your bill (best)
```

State averages can differ from your utility's actual rate, so your bill's per-kWh
total (energy + fuel + delivery, divided by kWh) is the most accurate number. Outside
the US there is no built-in table: set the rate yourself. To skip the lookup entirely,
put `rate_detect = off` in the config before first start. If the lookup fails it tries
again on the next start until a price is saved.

## Install

```sh
tar xf wattlite-0.1.1-linux-x86_64.tar.gz && cd wattlite-0.1.1
sudo ./install.sh          # binary to /usr/bin, starts wattlite.service
wattlite                   # open the UI (any user)
```

The installer asks how to set the electricity price: detect it once from your public
IP (US state average, see above), or type your own price per kWh and currency symbol
(no network lookup; it writes `rate_detect = off`). On a reinstall it also offers to
keep the current price. To skip the question:

```sh
sudo WATTLITE_PRICING=auto ./install.sh
sudo WATTLITE_PRICING=manual WATTLITE_RATE=0.138 WATTLITE_CURRENCY='$' ./install.sh
sudo WATTLITE_PRICING=keep ./install.sh
```

With no terminal and no `WATTLITE_PRICING`, it keeps an existing price or detects one.

Or `sudo apt install ./wattlite_0.1.1_amd64.deb` (no price question: it detects the price on
first start; set your own any time with `sudo wattlite rate set <price>`).

Without the service, `sudo wattlite` runs the UI on its own (root is needed for the CPU
counter) and keeps totals in the same place the service would.

## Commands

```
wattlite [--ascii]           terminal UI (attaches to the service if it runs)
wattlite daemon [--quiet]    headless: measure, keep daily/monthly totals, serve clients
wattlite status [--json]     one line, or JSON for waybar/polybar
wattlite sensors             what was found, what can't be read, current readings
wattlite history             daily totals (CSV)
wattlite rate | rate set <price> [symbol] | rate detect
wattlite calibrate add <watts> | show | reset
```

Waybar:

```json
"custom/wattlite": { "exec": "wattlite status --json", "return-type": "json", "interval": 5 }
```

## Resource use

The service sleeps in `poll()` between samples. Each sample is a few `pread()` calls on
already-open sysfs files and some arithmetic, with no allocation. Totals are written to
disk every 5 minutes, at midnight and on exit. Timer slack is set so the kernel can batch
its wakeups. It's a single ~700 KB static binary (musl) with one dependency (`libc`).

Measured in a sandbox against simulated sensors (see `bench.md`): the service uses about
0.003 % of one core and 0.7 MB of RAM; the UI about 0.025 % while open.

## Files

- `/etc/wattlite/wattlite.conf`: settings (commented template on first start)
- `/var/lib/wattlite/totals`: today and this month
- `/var/lib/wattlite/history.csv`: one line per finished day
- `/run/wattlite/wattlite.sock`: the UI and `status` read from here

## Limits

- Suspend: time asleep is counted at `sleep_watts` (default 3 W).
- Monitors, speakers and anything not plugged into the PC's PSU aren't counted (a
  smart plug in `live` mode counts whatever is on that plug).
- Home Assistant over `https` isn't supported (no TLS stack, to stay small): use the
  LAN `http://` address.
