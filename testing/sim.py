# Fake sysfs for a 5900X + RX 9070 XT desktop: RAPL package counter and amdgpu power.
import os, sys, time, math
root = sys.argv[1]
def w(p, v):
    p = os.path.join(root, p); os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, 'w') as f: f.write(v)
w('class/powercap/intel-rapl:0/name', 'package-0\n')
w('class/powercap/intel-rapl:0/max_energy_range_uj', '65532610987\n')
w('class/powercap/intel-rapl:0:0/name', 'core\n')
w('class/powercap/intel-rapl:0:0/energy_uj', '0\n')
w('class/hwmon/hwmon3/name', 'amdgpu\n')
w('class/hwmon/hwmon1/name', 'k10temp\n')
w('block/nvme0n1/queue/rotational', '0\n')
w('block/sda/queue/rotational', '1\n')
energy = 65532610987 - 5_000_000  # start near the wrap point
t0 = time.time(); last = t0
while True:
    now = time.time(); dt = now - last; last = now
    t = now - t0
    # 0-20 s idle, 20-40 s gaming, then repeat
    gaming = (t % 120) > 60
    cpu = (95 if gaming else 38) + 5 * math.sin(t)
    gpu = (290 if gaming else 22) + 8 * math.sin(t * 1.7)
    energy = (energy + int(cpu * dt * 1e6)) % 65532610987
    w('class/powercap/intel-rapl:0/energy_uj', f'{energy}\n')
    w('class/hwmon/hwmon3/power1_average', f'{int(gpu*1e6)}\n')
    with open(os.path.join(root, 'truth'), 'w') as f: f.write(f'{cpu:.2f} {gpu:.2f}\n')
    time.sleep(0.1)
