"""Writes tests/python_health.json: inputs and the answers of the original Python health.py, which the Rust port must match.

    python tools/make_fixtures.py <folder of the Python RamCapper>
"""
import itertools
import json
import os
import sys
import tempfile

sys.path.insert(0, os.path.abspath(sys.argv[1]))
import health as h  # noqa: E402

cases = []


def add(fn, data, out):
    cases.append({"fn": fn, "input": data, "output": out})


def run(fn, d):
    add(fn, d, getattr(h, fn)(d))


AMD, INTEL = "AuthenticAMD", "GenuineIntel"
NAMES = ["AMD Ryzen 7 4800H with Radeon Graphics", "AMD Ryzen 5 PRO 5650U", "AMD Ryzen 5 5625U", "AMD Ryzen 5 2500U", "AMD Ryzen 7 6800H",
         "AMD Ryzen 7 7735HS", "AMD Ryzen 5 7520U", "AMD Ryzen 7 7840HS", "AMD Ryzen 9 7945HX", "AMD Ryzen 9 9955HX3D", "AMD Ryzen AI 9 HX 370",
         "AMD Ryzen 7 250 w/ Radeon", "AMD Ryzen 7 2700X", "AMD Ryzen 7 1800X", "AMD Ryzen 5 3600", "AMD Ryzen 7 5800X", "AMD Ryzen 5 5600X",
         "AMD Ryzen 7 5700G", "AMD Ryzen 5 4600G", "AMD Ryzen 7 7800X3D", "AMD Ryzen 9 7950X", "AMD Ryzen 7 8700G", "AMD Ryzen 7 9800X3D",
         "AMD Ryzen Threadripper 2990WX", "AMD Ryzen Threadripper PRO 3970X", "AMD Athlon 3000G", "Something unknown"]
for n in NAMES:
    add("cpu_limits", {"name": n, "vendor": AMD, "tjmax": None}, h.cpu_limits(n, AMD))
for n, t in [("12th Gen Intel(R) Core(TM) i7-12700H", None), ("Intel(R) Core(TM) i9-14900K", 100), ("Intel(R) Atom(TM) CPU", 90),
             ("Intel(R) Core(TM) i5-8250U", 100), ("13th Gen Intel(R) Core(TM) i7-13700KF", None)]:
    add("cpu_limits", {"name": n, "vendor": INTEL, "tjmax": t}, h.cpu_limits(n, INTEL, t))

disk = {"number": 0, "name": "Disk X", "bus": "SATA", "size": 500107862016, "volumes": [], "nvme": None, "predict_fail": False, "events": 0,
        "smart": None, "temp": None}
nv = {"critical": 0, "temp": 40, "spare": 100, "spare_threshold": 10, "used": 17, "hours": 8083, "unsafe": 12, "media_errors": 0}
smart = {5: (100, 100, 0), 9: (90, 90, 1234), 194: (30, 50, 30), 197: (100, 100, 0), 198: (100, 100, 0)}
disks = [disk, dict(disk, predict_fail=None), dict(disk, predict_fail=True), dict(disk, smart=smart), dict(disk, smart={5: (100, 100, 3)}),
         dict(disk, smart={197: (100, 100, 1)}), dict(disk, smart={198: (1, 1, 4)}), dict(disk, smart={194: (1, 1, 200)}), dict(disk, smart={190: (1, 1, 66)}),
         dict(disk, smart={194: (1, 1, (9 << 32) | 57)}), dict(disk, smart={5: (1, 1, (1 << 33) | 2)}), dict(disk, events=4),
         dict(disk, volumes=[{"letter": "C:", "free": 5 * h.GB, "total": 100 * h.GB}, {"letter": "D:", "free": 80 * h.GB, "total": 90 * h.GB}]),
         dict(disk, volumes=[{"letter": "E:", "free": 0, "total": 0}]), dict(disk, size=0, bus=""), dict(disk, bus="USB", predict_fail=None)]
for change in [{}, {"critical": 4}, {"temp": 65}, {"temp": 70}, {"temp": 81}, {"spare": 5}, {"used": 80}, {"used": 101}, {"media_errors": 7}, {"used": 0}]:
    disks.append(dict(disk, bus="NVMe", nvme=dict(nv, **change)))
for d in disks:
    out = h.judge_disk(d)
    add("judge_disk", d, out)

cpu = {"name": "AMD Ryzen 7 4800H", "cores": 8, "threads": 16, "usage": 5.0, "perf": 110.0, "temp": None}
for temp, usage, low, model in itertools.product([None, 50.0, 70.0, 74.5, 75.0, 75.5, 84.0, 95.0, 96.0, 103.0], [5.0, 95.0], [None, 66.0, 78.0],
                                                 [("AMD Ryzen 7 4800H", AMD), ("AMD Ryzen 9 7950X", AMD)]):
    run("judge_cpu", dict(cpu, temp=temp, usage=usage, temp_low=low if temp is not None else None, limits=h.cpu_limits(*model)))
run("judge_cpu", dict(cpu, usage=None, perf=None, name=""))
run("judge_cpu", dict(cpu, whea_warnings=2))
run("judge_cpu", dict(cpu, whea_errors=1, whea_warnings=2, temp=50.0))
test = {"seconds": 300.0, "reason": "finished", "errors": 0, "avg_perf": 110.0, "min_perf": 100.0, "max_temp": None}
for change in [{}, {"avg_perf": 80.0}, {"avg_perf": 60.0}, {"avg_perf": 60.0, "max_temp": 92.0}, {"errors": 3}, {"seconds": 20.0, "reason": "stopped"},
               {"max_temp": 96.0}, {"max_temp": 103.0, "reason": "temperature"}, {"avg_perf": None, "min_perf": None}]:
    run("judge_cpu", dict(cpu, test=dict(test, **change), limits=h.cpu_limits("AMD Ryzen 7 4800H", AMD)))
    run("judge_cpu", dict(cpu, temp=60.0, test=dict(test, **change)))

gpu = {"luid": "0x00000000_0x0000D1BB", "name": "Card", "vram": 4 * h.GB, "temp": 40.0, "driver_resets": 0, "nv": None}
reading = {"temp": 43.0, "power": 12.4, "clock": 1350.0, "clock_max": 2100.0, "flags": 0}
gtest = {"seconds": 300.0, "reason": "finished", "errors": 0, "lost": 0, "throttled": False, "max_temp": 60.0}
for d in [gpu, dict(gpu, temp=85.0), dict(gpu, temp=91.0), dict(gpu, temp=None), dict(gpu, temp=None, nv=reading), dict(gpu, driver_resets=2),
          dict(gpu, nv=dict(reading, flags=0x40)), dict(gpu, nv=dict(reading, power=None, clock=None)), dict(gpu, vram=0),
          dict(gpu, test=dict(gtest)), dict(gpu, test=dict(gtest, errors=2)), dict(gpu, test=dict(gtest, lost=1)),
          dict(gpu, test=dict(gtest, throttled=True, max_temp=84.0)), dict(gpu, test=dict(gtest, max_temp=93.0, reason="temperature")),
          dict(gpu, test={"elsewhere": "Other card"}), dict(gpu, temp=None, test=dict(gtest, seconds=30.0))]:
    run("judge_gpu", d)

for d in [{"full": 45000, "design": 50000}, {"full": 36000, "design": 50000, "percent": 100, "plugged": True, "cycles": 411},
          {"full": 20000, "design": 50000, "plugged": False, "percent": 15}, {"full": 0, "design": 0}, {"full": 51000, "design": 50000, "cycles": None}, {}]:
    run("judge_battery", d)
for d in [{"count": 2, "last": "2026-11-09"}, {"count": "1000+", "last": "2026-11-09"}]:
    run("judge_gone", d)

for raw, name in [(400 << 21, ""), ((792 << 21) | 0x80000, ""), (560 << 21, "AMD Ryzen 7 2700X Eight-Core"), (600 << 21, "AMD Ryzen 7 1700X"),
                  (700 << 21, "AMD Ryzen Threadripper 1950X")]:
    add("decode_tctl", {"raw": raw, "name": name}, h.decode_tctl(raw, name))
for target, package, core in [(100 << 16, 30 << 16, 0), (105 << 16, 0, 0x80000000 | (25 << 16)), (0, 0, 25 << 16), (0, 0, 0), (200 << 16, 1 << 16, 0),
                              (90 << 16, 0x88000000, 0)]:
    add("decode_intel", {"target": target, "package": package, "core": core}, list(h.decode_intel(target, package, core)))

page = bytearray(512)
page[1:3] = (313).to_bytes(2, "little")
page[3], page[4], page[5] = 100, 10, 3
page[128:130] = (8083).to_bytes(2, "little")
for b in [bytes(page), bytes(512), b"\xff" * 512, b"", bytes(page[:100])]:
    add("decode_nvme", {"bytes": list(b)}, h.decode_nvme(b))

table = bytes(2) + bytes([5, 0, 0, 100, 100, 3, 0, 0, 0, 0, 0, 0]) + bytes([194, 0, 0, 27, 50, 27, 0, 0, 0, 9, 0, 0])
for b in [table + bytes(512 - len(table)), bytes(512), table[:20]]:
    add("parse_smart", {"bytes": list(b)}, h.parse_smart(b))

xml = ("<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><EventID>51</EventID><Level>3</Level>"
       "<TimeCreated SystemTime='2026-11-09T20:58:14.1Z'/></System><EventData><Data>\\Device\\Harddisk2\\DR3</Data><Data>x &amp; y</Data></EventData></Event>")
for x in [xml * 2, "", xml.replace("<Level>3</Level>", "")]:
    add("parse_events", {"xml": x}, h.parse_events(x))

report = ("<?xml version=\"1.0\" encoding=\"utf-8\"?><BatteryReport xmlns='http://schemas.microsoft.com/battery/2012'><Batteries>"
          "<Battery><DesignCapacity>45000</DesignCapacity><FullChargeCapacity>36040</FullChargeCapacity><CycleCount>411</CycleCount></Battery>"
          "<Battery><DesignCapacity>10000</DesignCapacity><FullChargeCapacity></FullChargeCapacity><CycleCount>0</CycleCount></Battery>"
          "</Batteries></BatteryReport>")
path = os.path.join(tempfile.gettempdir(), "rc-fixture-battery.xml")
with open(path, "w", encoding="utf-8") as f:
    f.write(report)
add("parse_battery_report", {"xml": report}, h.parse_battery_report(path))
os.remove(path)

out = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "tests", "python_health.json")
os.makedirs(os.path.dirname(out), exist_ok=True)
with open(out, "w", encoding="utf-8", newline="\n") as f:
    f.write("[\n" + ",\n".join(json.dumps(c, separators=(",", ":"), ensure_ascii=False) for c in cases) + "\n]\n")
print(len(cases), "cases ->", out)
