# Test helpers (sandbox)

- `sim.py ROOT`: fake sysfs with a RAPL package counter and amdgpu power (idle/gaming every 60 s).
- `fakeha.py ROOT PORT`: fake Home Assistant plug and ip-api location endpoint.
- `screen.py COLS ROWS SECS CMD...`: run the UI in a pty and print the screen (needs `pyte`).
- `shot.py COLS ROWS SECS OUT.png CMD...`: same, saved as a PNG (needs `pyte`, Pillow).
- `tuimeasure.py SECS CMD...`, `cpu.sh PID SECS`: CPU and memory measurements.

Point wattlite at the fake tree with `WATTLITE_SYSFS=ROOT WATTLITE_CONFIG=/tmp/x/wattlite.conf`
and `WATTLITE_GEO_URL=http://127.0.0.1:PORT/json/`.
