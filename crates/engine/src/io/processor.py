"""Shared binary transport for embedded local processors."""
import hashlib
import json
import math
import os
from pathlib import Path
import struct
import sys
import threading
import time

ROOT = Path(sys.prefix)


def watch():
    os.set_blocking(0, False)
    while True:
        try:
            if not os.read(0, 1):
                os._exit(2)
        except BlockingIOError:
            pass
        except BrokenPipeError:
            os._exit(2)
        time.sleep(0.25)


def checked(name, digest):
    path = ROOT / name
    with path.open("rb") as f:
        if hashlib.file_digest(f, "sha256").hexdigest() != digest:
            raise ValueError("Check model checksum for " + name)
    return path


def number(p, key, default, low=0., high=1.):
    v = float(p.get(key, default))
    if not low <= v <= high:
        raise ValueError("Invalid " + key)
    return v


def convert(x, rate, target):
    if rate == target:
        return x
    g = math.gcd(rate, target)
    return signal.resample_poly(x, target // g, rate // g, axis=-1)


def reply(meta, audio=None):
    raw = json.dumps(meta, allow_nan=False, ensure_ascii=False).encode("utf-8")
    out = sys.stdout.buffer
    out.write(struct.pack("<II", len(raw), 0 if audio is None else audio.shape[1]))
    out.write(raw)
    if audio is not None:
        out.write(audio.astype("<f4").tobytes())
    out.flush()


def run():
    global np, signal
    try:
        c, n, rate = map(int, sys.argv[1:])
        stream = sys.stdin.buffer
        length, = struct.unpack("<I", stream.read(4))
        p = json.loads(stream.read(length))
        raw = stream.read(c*n*4)
        threading.Thread(target=watch, daemon=True).start()
        import numpy as np
        from scipy import signal
        x = np.frombuffer(raw, "<f4").reshape(c, n)
        y, meta = process(x, rate, p)
        if y.ndim != 2 or y.shape[0] != c or not np.isfinite(y).all():
            raise ValueError("Invalid output")
        reply(meta, y)
    except Exception as exc:
        reply({"error": str(exc)[:400]})
