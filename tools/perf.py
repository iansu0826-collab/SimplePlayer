"""比較播放器的 CPU / GPU 用量與啟動時間(可以一次給好幾個版本,輪流執行以抵銷電腦狀態的變化)。

  python tools/perf.py load|start --media <make_media.py 的輸出> 名稱=<exe> [名稱=<exe> …] [--reps N]

- load:播放 / 暫停 / 首頁閒置時,量測程式的 CPU 週期(含各執行緒)、GPU 使用率與每秒重繪次數。
- start:從建立程序到出現第一個影片畫面(中位數)。
量測時不要同時編譯或執行其他測試。視窗放在螢幕外,使用暫時的設定。
"""
import argparse, ctypes, json, os, re, shutil, statistics as st, subprocess, sys, tempfile, time
from ctypes import wintypes as wt

K = ctypes.WinDLL("kernel32")
K.OpenThread.restype = K.CreateToolhelp32Snapshot.restype = wt.HANDLE
K.LocalFree.argtypes = [wt.HLOCAL]


class THREADENTRY32(ctypes.Structure):
    _fields_ = [(n, wt.DWORD) for n in ("size", "usage", "tid", "pid", "pri", "delta", "flags")]


def cycles(pid):
    """每個執行緒用掉的 CPU 週期(比 GetProcessTimes 的 15.6 ms 精細):{(tid, 名稱): 週期};結束的執行緒不算"""
    out, snap, e = {}, wt.HANDLE(K.CreateToolhelp32Snapshot(4, 0)), THREADENTRY32()
    if not snap or snap.value == wt.HANDLE(-1).value:
        return out
    e.size = ctypes.sizeof(e)
    ok = K.Thread32First(snap, ctypes.byref(e))
    while ok:
        if e.pid == pid:
            h = wt.HANDLE(K.OpenThread(0x0840, False, e.tid))
            if h:
                n, name = ctypes.c_ulonglong(), ctypes.c_wchar_p()
                if K.QueryThreadCycleTime(h, ctypes.byref(n)):
                    label = "?"
                    if K.GetThreadDescription(h, ctypes.byref(name)) >= 0:
                        label = name.value or "?"
                        if name:
                            K.LocalFree(name)
                    out[(e.tid, label)] = n.value
                K.CloseHandle(h)
        ok = K.Thread32Next(snap, ctypes.byref(e))
    K.CloseHandle(snap)
    return out


def launch(exe, media, nav="", **cfg):
    tmp = tempfile.mkdtemp(prefix="sp-perf-")
    data = os.path.join(tmp, "roaming", "SimplePlayer")
    os.makedirs(data)
    s = {"default_prompt": "never", "lang": "zh", "win_w": 1280.0, "win_h": 800.0, "win_x": -8000.0, "win_y": 100.0, "mute": True,
         "ui_scale": 1.0, "ui_scale_auto": False, "media_controls": False, "taskbar_progress": False, "app_update_check": False, "end_action": "loop", **cfg}
    with open(os.path.join(data, "settings.json"), "w") as f:
        json.dump(s, f)
    env = {k: v for k, v in os.environ.items() if not k.startswith("SP_")}
    env.update(APPDATA=os.path.join(tmp, "roaming"), LOCALAPPDATA=os.path.join(tmp, "local"), SP_INDEPENDENT="1", SP_NO_FORWARD="1",
               SP_DEBUG_LOG="1", SP_DEBUG_OFFSCREEN="1")
    if nav:
        env["SP_DEBUG_NAV"] = nav
    log = open(os.path.join(tmp, "log"), "w+b")
    t0 = time.perf_counter()
    try:
        p = subprocess.Popen([exe] + ([media] if media else []), env=env, stdout=log, stderr=log, cwd=tmp)
    except BaseException:
        log.close()
        shutil.rmtree(tmp, ignore_errors=True)
        raise
    return p, log, tmp, t0


def stop(p, log, tmp):
    p.kill()
    p.wait()
    log.seek(0)
    text = log.read().decode("utf-8", "replace")
    log.close()
    shutil.rmtree(tmp, ignore_errors=True)
    return text


def gpu(pid, secs):
    """這個程式各 GPU 引擎的使用率總和(%)的平均"""
    ps = (f"$s=@();1..{secs}|%{{$c=Get-Counter '\\GPU Engine(pid_{pid}_*)\\Utilization Percentage' -EA SilentlyContinue;"
          "$s+=($c.CounterSamples|measure CookedValue -Sum).Sum};($s|measure -Average).Average")
    r = subprocess.run(["powershell.exe", "-NoProfile", "-Command", ps], capture_output=True, text=True)
    try:
        return float(r.stdout.strip().replace(",", "."))
    except ValueError:
        return float("nan")


def load(exes, media, reps, secs, only):
    cases = {"play": (media, ""), "pause": (media, "pause@2"), "home": (None, "")}
    cases = {k: v for k, v in cases.items() if not only or k in only.split(",")}
    res, threads = {}, {}
    for i in range(reps):
        for case, (m, nav) in cases.items():
            for name, exe in exes if i % 2 == 0 else exes[::-1]:
                p, log, tmp, _ = launch(exe, m, nav)
                try:
                    time.sleep(3.5)
                    c0, t0 = cycles(p.pid), time.perf_counter()
                    time.sleep(secs)
                    c1, dt = cycles(p.pid), time.perf_counter() - t0
                    g = gpu(p.pid, 1) if i == 0 else None
                finally:
                    text = stop(p, log, tmp)
                f = re.findall(r"ui\(\) frames=\d+ \(([\d.]+)/s\) avg=([\d.]+) ms", text)
                by = {}
                for k, v in c1.items():
                    by[k[1]] = by.get(k[1], 0) + (v - c0.get(k, 0)) / dt / 1e6
                res.setdefault((case, name), []).append((sum(by.values()), g, *(map(float, f[-1]) if f else (0.0, 0.0))))
                for k, v in by.items():
                    threads.setdefault(case, {}).setdefault(k, {}).setdefault(name, []).append(v)
    for (case, name), v in res.items():
        c = [x[0] for x in v]
        print(f"{case:6} {name:6} cpu {st.median(c):6.1f} Mcycles/s  gpu {v[0][1]:5.1f}%  ui {st.median(x[2] for x in v):5.1f}/s x {st.median(x[3] for x in v):.2f} ms   (runs: {', '.join(f'{x:.0f}' for x in c)})")
    for case, t in threads.items():
        rows = sorted(t.items(), key=lambda kv: -max(sum(x) / reps for x in kv[1].values()))[:9]
        print(f"threads, {case} (Mcycles/s):")
        for k, v in rows:
            print(f"  {k:28}" + "".join(f"  {n} {sum(v.get(n, [0])) / reps:7.1f}" for n, _ in exes))


def start(exes, media, reps):
    res = {n: [] for n, _ in exes}
    marks = {n: {} for n, _ in exes}
    for i in range(reps + 1):
        for name, exe in exes:
            p, log, tmp, t0 = launch(exe, media)
            path, done = os.path.join(tmp, "log"), None
            try:
                while time.perf_counter() - t0 < 15:
                    with open(path, "rb") as lf:
                        if b"first mpv video frame" in lf.read():
                            done = time.perf_counter() - t0
                            break
                    time.sleep(0.005)
            finally:
                text = stop(p, log, tmp)
            if i and done:  # 第一輪只用來暖機
                res[name].append(done * 1000)
                for ms, label in re.findall(r"\[\s*([\d.]+) ms\] (.+)", text):
                    marks[name].setdefault(re.sub(r"\d+x\d+|\(.*", "", label).strip()[:44], []).append(float(ms))
    for n, v in res.items():
        if not v:
            print(f"{n:6} no samples")
            continue
        print(f"{n:6} first frame median {st.median(v):.0f} ms  (min {min(v):.0f}, max {max(v):.0f}, n={len(v)})")
    n = exes[-1][0]
    print(f"timeline of {n}:")
    for label, v in sorted(marks[n].items(), key=lambda x: st.median(x[1])):
        if len(v) >= reps - 1:
            print(f"  {st.median(v[:reps]):7.0f} ms  {label}")


def main():
    a = argparse.ArgumentParser()
    a.add_argument("mode", choices=["load", "start"])
    a.add_argument("exe", nargs="+")
    a.add_argument("--media", required=True)
    a.add_argument("--case", default="", help="只量 play / pause / home")
    a.add_argument("--reps", type=int, default=0)
    a.add_argument("--secs", type=int, default=5)
    a = a.parse_args()
    exes = [(n, os.path.abspath(p)) for n, p in (e.split("=", 1) for e in a.exe)]
    media = os.path.abspath(os.path.join(a.media, "01 Test clip.mp4"))
    if a.mode == "load":
        load(exes, media, a.reps or 1, a.secs, a.case)
    else:
        start(exes, media, a.reps or 7)


if __name__ == "__main__":
    sys.exit(main())
