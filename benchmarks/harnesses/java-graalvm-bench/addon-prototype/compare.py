"""Times jni, static and addon-image in turn and compares the add-on with static.

Usage: compare.py BUILD_DIR [ROUNDS]. Rounds slowed by other programs are dropped.
"""
import pathlib
import statistics
import subprocess
import sys

build = pathlib.Path(sys.argv[1]).resolve()
rounds = int(sys.argv[2]) if len(sys.argv) > 2 else 6
suffix = ".exe" if sys.platform == "win32" else ""
names = ["jni", "static", "addon-image"]


def run(name, scenario=""):
    text = subprocess.run([build / (name + suffix), "run", scenario], capture_output=True, text=True, check=True).stdout
    return {l.split(",")[1]: float(l.split(",")[2]) for l in text.splitlines() if l.startswith("RESULT,")}


passes = []
probe = run("jni", "primitive/noop")["primitive/noop"]
for index in range(rounds):
    worst, results = probe, {}
    for name in names[index % 3:] + names[:index % 3]:
        results[name] = run(name)
        probe = run("jni", "primitive/noop")["primitive/noop"]
        worst = max(worst, probe)
    passes.append((worst, results))
best = min(worst for worst, _ in passes)
kept = [results for worst, results in passes if worst <= 1.15 * best]
print(f"kept {len(kept)} of {rounds} rounds")
ratios, over_jni = [], 0
for scenario in kept[0]["jni"]:
    jni, static, addon = ([p[name][scenario] for p in kept] for name in names)
    middle = [statistics.median(v) for v in (jni, static, addon)]
    over_jni += max(addon) < min(jni)
    apart = min(addon) > max(static) or max(addon) < min(static)
    ratios.append((middle[2] / middle[1], scenario, middle, apart))
print(f"add-on / static, median over {len(ratios)} scenarios: {statistics.median(r[0] for r in ratios):.3f}")
print(f"add-on clearly faster than jni in {over_jni}")
print("scenario                        jni     static     add-on  add-on/static  ranges apart")
for ratio, scenario, (j, s, a), apart in sorted(ratios, reverse=True):
    print(f"{scenario:<28}{j:>8.1f} {s:>10.1f} {a:>10.1f} {ratio:>10.2f}  {'yes' if apart else ''}")
