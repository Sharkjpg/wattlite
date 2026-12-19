# Resource use (sandbox, simulated sensors)

Measured 2026-12-19 on a 4-core cloud VM with a fake sysfs (RAPL counter + amdgpu
power file updated 10x/s by a script). CPU time is exact on-CPU time from
`/proc/<pid>/schedstat`, RSS from `/proc/<pid>/status`.

| Mode | Build | Window | CPU (% of one core) | Per sample | RSS |
| --- | --- | --- | --- | --- | --- |
| Service, 2 s interval | static (musl) | 240 s | 0.0026 % | 52 µs | 0.66 MB |
| Service, 2 s interval | glibc | 300 s | 0.0025 % | 47 µs | 2.4 MB |
| Service + Home Assistant plug every 5 s (calibrating) | glibc | 300 s | 0.0074 % | 65 µs | 2.4 MB |
| UI attached to the service, 1 s refresh | glibc | 60 s | 0.025 % | 250 µs/s | 2.5 MB |
| UI on its own (no service), 1 s samples | glibc | 60 s | 0.022 % | | 2.6 MB |

Notes
- On real hardware each amdgpu power read asks the GPU's firmware for the value,
  which takes longer than reading a plain file, so expect the per-sample time to be
  somewhat higher. It still runs only once every 2 s.
- The UI only redraws rows that changed (about 1.5 KB/s to the terminal).
- Totals are written every 5 minutes, at midnight and on exit (one small file).
