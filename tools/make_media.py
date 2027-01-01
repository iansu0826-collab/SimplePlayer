"""產生測試用的影片 / 音樂(用 libmpv 內建的編碼功能,不需要 ffmpeg)。

用法: python tools/make_media.py <libmpv-2.dll> <輸出資料夾>
"""
import ctypes, os, sys, time


class Event(ctypes.Structure):
    _fields_ = [("id", ctypes.c_int), ("err", ctypes.c_int), ("u", ctypes.c_ulonglong), ("d", ctypes.c_void_p)]


def encode(lib, src, out, **opts):
    if os.path.exists(out) and os.path.getsize(out) > 0:
        return
    lib.mpv_create.restype = ctypes.c_void_p
    h = ctypes.c_void_p(lib.mpv_create())
    if not h.value:
        sys.exit("mpv_create failed")
    for k, v in {"o": out, "config": "no", **opts}.items():
        r = lib.mpv_set_option_string(h, k.replace("_", "-").encode(), v.encode())
        if r < 0:
            sys.exit(f"option {k}={v} failed ({r})")
    if lib.mpv_initialize(h) < 0:
        sys.exit("mpv_initialize failed")
    lib.mpv_wait_event.restype = ctypes.POINTER(Event)
    lib.mpv_wait_event.argtypes = [ctypes.c_void_p, ctypes.c_double]
    r = lib.mpv_command(h, (ctypes.c_char_p * 3)(b"loadfile", src.encode(), None))
    if r < 0:
        lib.mpv_terminate_destroy(h)
        sys.exit(f"mpv_command failed ({r})")
    end = time.time() + 50
    while time.time() < end and lib.mpv_wait_event(h, 1.0).contents.id not in (1, 7):  # 1 = SHUTDOWN, 7 = END_FILE
        pass
    lib.mpv_terminate_destroy(h)
    if not os.path.exists(out) or os.path.getsize(out) == 0:
        sys.exit(f"{out} was not written")
    print("wrote", out, os.path.getsize(out))


def main():
    dll, out = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    os.makedirs(out, exist_ok=True)
    lib = ctypes.CDLL(dll)
    v = {"ovc": "libx264", "oac": "aac", "ovcopts": "preset=ultrafast"}
    graph = "av://lavfi:testsrc2=size={s}:rate=30:duration={d}[out0];sine=frequency=440:duration={d}[out1]"
    encode(lib, graph.format(s="1280x720", d=60), os.path.join(out, "01 Test clip.mp4"), **v)
    encode(lib, graph.format(s="640x360", d=4), os.path.join(out, "02 Short clip.mp4"), **v)
    encode(lib, "av://lavfi:color=white:size=1280x720:rate=30:duration=20", os.path.join(out, "03 White.mp4"), **v)
    encode(lib, "av://lavfi:sine=frequency=440:duration=20", os.path.join(out, "music.m4a"), oac="aac")


if __name__ == "__main__":
    main()
