"""畫面回歸測試:自動截取各主題、縮放比例與主要視窗,和基準比對。

  python tools/ui_shots.py --exe <SimplePlayer.exe> --media <make_media.py 的輸出> [--update] [--only 名稱,...]

- exe 旁邊要有 libmpv-2.dll(ANGLE 的 libEGL.dll / libGLESv2.dll 沒有時會改用 OpenGL)。
- 使用暫時的 APPDATA,不碰使用者的設定;視窗放在螢幕外,不會打擾使用中的桌面。
- 基準和顯示卡、字型有關,所以留在本機(預設 target/ui-shots/baseline),不進版本庫。
- 每個案例是一個獨立的播放器,同時執行 --jobs 個。回傳 0 = 全部一致。
"""
import argparse, concurrent.futures as cf, hashlib, json, os, shutil, struct, subprocess, sys, tempfile, time, zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def ap(**kw):
    return {"appearance": kw}


# 名稱: (設定, 要開的檔案, [(動作, 截圖名稱)…])。截圖時影片一律暫停在固定位置,畫面才會一樣。
CASES = {
    "home": ({}, None, [("", "home"), ("theme:light", "home-light"), ("resize:640x480", "home-small")]),
    "library": ({}, None, [("", "library"), ("theme:light", "library-light"), ("resize:640x480", "library-small"), ("open:history", "library-history")]),
    "themes": ({}, "01 Test clip.mp4", [("", "dark"), ("theme:light", "light"), ("theme:oled", "oled"), ("theme:hc", "hc")]),
    "scales": ({}, "01 Test clip.mp4", [("scale:0.75", "scale-75"), ("scale:1.5", "scale-150"), ("scale:2.0", "scale-200")]),
    "overlay": (ap(window_bar="overlay", autohide_secs=0.0), "03 White.mp4", [("", "overlay-gradient"), ("resize:600x400", "overlay-narrow")]),
    "overlay-float": (ap(window_bar="overlay", autohide_secs=0.0, overlay_style="float"), "03 White.mp4", [("", "overlay-float")]),
    "playlist": ({}, "01 Test clip.mp4", [("open:playlist", "playlist"), ("theme:light", "playlist-light")]),
    "playlist-thumbs": ({"pl_view": "thumbs"}, "01 Test clip.mp4", [("open:playlist", "playlist-thumbs")]),
    "settings": ({}, "01 Test clip.mp4", [("open:settings", "set-play"), ("open:appearance", "set-appearance"), ("open:network", "set-network"), ("resize:560x480", "set-narrow")]),
    "windows": ({}, "01 Test clip.mp4", [("open:history", "history"), ("open:closeall", "closed"), ("open:help", "help")]),
    "menus": ({}, "01 Test clip.mp4", [("open:more", "menu-more"), ("open:context", "menu-context")]),
    "music": ({"mbg_effect": "off"}, "music.m4a", [("", "music")]),
}
# 先放入播放記錄與縮圖的案例
SEEDED = {"library"}
STEP, FIRST = 1.0, 3.5
LEVEL = 8


def merge(a, b):
    for k, v in b.items():
        if isinstance(v, dict) and isinstance(a.get(k), dict):
            merge(a[k], v)
        else:
            a[k] = v
    return a


def seed_library(tmp, media):
    """寫入播放記錄與縮圖(格式見 src/thumbstore.rs)。時間取「1 分鐘前」與 10 天以上,分組與文字才不會因日期而變。"""
    now, day = int(time.time()), 86400
    items = [
        (os.path.join(media, "01 Test clip.mp4"), "01 Test clip.mp4", 60, 21, 60, (320, 180)),
        (os.path.join(media, "02 Short clip.mp4"), "很長的標題:第 05 話「兩行放不下的時候要用刪節號結尾」[1080p][繁體內嵌][特別版].mkv", 10 * day, 1210, 1440, (320, 180)),
        ("https://www.youtube.com/watch?v=abcdefghijk", "Online video", 11 * day, 5390, 5400, (320, 134)),
        ("https://example.com/portrait.mp4", "Portrait clip", 12 * day, 5, 30, (136, 240)),
        (os.path.join(media, "music.m4a"), "Music without a picture", 13 * day, 60, 300, None),
        (r"C:\sp-missing\gone.mp4", "Missing file.mp4", 14 * day, 100, 600, (320, 180)),
    ]
    with open(os.path.join(tmp, "roaming", "SimplePlayer", "history.json"), "w", encoding="utf-8") as f:
        json.dump([{"path": p, "title": t, "at": now - ago, "pos": float(pos), "dur": float(dur)} for p, t, ago, pos, dur, _ in items], f)
    thumbs = os.path.join(tmp, "local", "SimplePlayer", "thumbs")
    os.makedirs(thumbs)
    for i, (p, *_, size) in enumerate(items):
        if size:
            w, h = size
            luma = bytes(60 + (x * 90 // w + y * 80 // h) for y in range(h) for x in range(w))
            chroma = bytes([90 + i * 17]) * (w * h // 4) + bytes([190 - i * 19]) * (w * h // 4)
            with open(os.path.join(thumbs, hashlib.sha256(p.encode()).hexdigest()[:32] + ".spt"), "wb") as f:
                f.write(b"SPT1" + struct.pack("<HH", w, h) + luma + chroma)


def run_case(name, args, out):
    cfg, media, steps = CASES[name]
    tmp = tempfile.mkdtemp(prefix="sp-ui-")
    try:
        data = os.path.join(tmp, "roaming", "SimplePlayer")
        os.makedirs(data)
        settings = merge({
            "default_prompt": "never", "lang": "zh", "win_w": 1100.0, "win_h": 680.0, "win_x": -8000.0, "win_y": 200.0,
            "ui_scale": 1.0, "ui_scale_auto": False, "media_controls": False, "taskbar_progress": False, "mute": True,
            "app_update_check": False, "render_backend": "opengl", "hwdec": "no", "history_enabled": False,
        }, json.loads(json.dumps(cfg)))
        with open(os.path.join(data, "settings.json"), "w", encoding="utf-8") as f:
            json.dump(settings, f)
        if name in SEEDED:
            seed_library(tmp, args.media)
        # 播到畫面出現後暫停並跳到固定位置
        nav, t = ([f"pause@{FIRST - 1.7}", f"seek:2@{FIRST - 1.4}"] if media else []), FIRST
        for act, shot in steps:
            if act:
                nav.append(f"{act}@{t:.2f}")
            t += STEP
            nav.append(f"shot:{shot}@{t:.2f}")
            t += 0.35
        env = {k: v for k, v in os.environ.items() if not k.startswith("SP_")}
        env.update(APPDATA=os.path.join(tmp, "roaming"), LOCALAPPDATA=os.path.join(tmp, "local"), SP_INDEPENDENT="1", SP_NO_FORWARD="1",
                   SP_DEBUG_NAV=",".join(nav), SP_SHOT_DIR=out, SP_DEBUG_OFFSCREEN="1", SP_DEBUG_NO_MOTION="1", SP_DEBUG_LOG="1")
        cmd = [args.exe] + ([os.path.join(args.media, media)] if media else [])
        want = [os.path.join(out, s + ".png") for _, s in steps]
        log = os.path.join(out, f"{name}.log")
        with open(log, "wb") as lf:
            p = subprocess.Popen(cmd, env=env, stdout=lf, stderr=lf, cwd=tmp)
            end = time.time() + t + 20
            try:
                while time.time() < end and p.poll() is None and not all(map(os.path.exists, want)):
                    time.sleep(0.2)
                time.sleep(0.3)
            finally:
                p.kill()
                p.wait()
        return [os.path.basename(w) for w in want if not os.path.exists(w)]
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def pixels(path):
    """讀取 src/png.rs 寫出的 PNG(RGBA、每列濾波類型 0)。"""
    with open(path, "rb") as f:
        d = f.read()
    w, h = struct.unpack(">II", d[16:24])
    i, z = 8, b""
    while i < len(d):
        n, kind = struct.unpack(">I4s", d[i:i + 8])
        if kind == b"IDAT":
            z += d[i + 8:i + 8 + n]
        i += 12 + n
    raw, row = zlib.decompress(z), w * 4 + 1
    return w, h, b"".join(raw[y * row + 1:(y + 1) * row] for y in range(h))


def compare(a, b, tol):
    (w, h, x), (w2, h2, y) = pixels(a), pixels(b)
    if (w, h) != (w2, h2):
        return f"size {w}x{h} -> {w2}x{h2}"
    if x == y:
        return None
    # 影片抖色會讓顏色差 1~2 階:每個色頻差距在 LEVEL 以內視為相同
    n = 0
    for p, q in zip(memoryview(x).cast("I"), memoryview(y).cast("I")):
        if p != q and any(abs((p >> s & 255) - (q >> s & 255)) > LEVEL for s in (0, 8, 16)):
            n += 1
    diff = n / (w * h)
    return f"{diff:.2%} of pixels differ" if diff > tol else None


def main():
    ap_ = argparse.ArgumentParser()
    ap_.add_argument("--exe", required=True)
    ap_.add_argument("--media", required=True)
    ap_.add_argument("--base", default=os.path.join(ROOT, "target", "ui-shots", "baseline"))
    ap_.add_argument("--out", default=os.path.join(ROOT, "target", "ui-shots", "current"))
    ap_.add_argument("--update", action="store_true", help="把這次的畫面存成基準")
    ap_.add_argument("--only", default="")
    ap_.add_argument("--tol", type=float, default=0.001, help="容許不同的像素比例")
    ap_.add_argument("--jobs", type=int, default=3)
    args = ap_.parse_args()
    args.exe, args.media = os.path.abspath(args.exe), os.path.abspath(args.media)
    names = [n for n in CASES if not args.only or n in args.only.split(",")]
    out = os.path.abspath(args.base if args.update else args.out)
    os.makedirs(out, exist_ok=True)
    for n in names:
        for _, s in CASES[n][2]:
            if os.path.exists(os.path.join(out, s + ".png")):
                os.remove(os.path.join(out, s + ".png"))
    t0, bad = time.time(), 0
    with cf.ThreadPoolExecutor(args.jobs) as ex:
        for n, missing in zip(names, ex.map(lambda n: run_case(n, args, out), names)):
            for m in missing:
                bad += 1
                print(f"MISSING {m} (see {n}.log)")
    for n in names if not args.update else []:
        for _, s in CASES[n][2]:
            a, b = os.path.join(args.base, s + ".png"), os.path.join(out, s + ".png")
            if not os.path.exists(b):
                continue
            r = "no baseline" if not os.path.exists(a) else compare(a, b, args.tol)
            bad += r is not None
            print(f"{'DIFF' if r else 'ok  '} {s}{': ' + r if r else ''}")
    print(f"{len(names)} cases, {bad} problems, {time.time() - t0:.0f}s -> {out}")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
