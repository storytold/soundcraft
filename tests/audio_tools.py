"""Run with the optional audio-tools environment, from the repository root."""
import threading
import json
from pathlib import Path
import struct
import subprocess
import sys
import unittest

import numpy as np

ROOT = Path("crates/engine/src")
SR = 48000


def render(tool, x, **settings):
    code = (ROOT / "io/processor.py").read_text() + "\n" + (ROOT / f"cmd/waveform/{tool}.py").read_text()
    p = subprocess.Popen([sys.executable, "-I", "-B", "-c", code + "\nrun()", *map(str, x.shape), str(SR)],
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    # The worker treats EOF on stdin as cancellation, so keep the pipe open through reply.
    deadline = threading.Timer(45, p.kill)
    deadline.start()
    try:
        config = json.dumps(settings).encode()
        p.stdin.write(struct.pack("<I", len(config)) + config + x.astype("<f4").tobytes())
        p.stdin.flush()
        length, frames = struct.unpack("<II", p.stdout.read(8))
        meta = json.loads(p.stdout.read(length))
        if "error" in meta:
            raise ValueError(meta["error"])
        y = np.frombuffer(p.stdout.read(), "<f4").reshape(len(x), frames)
        assert np.isfinite(y).all() and p.wait(timeout=45) == 0
        return y, meta
    finally:
        deadline.cancel()
        deadline.join()
        if p.poll() is None:
            p.kill()
        p.wait()
        p.stdin.close()
        p.stdout.close()


class AudioTests(unittest.TestCase):
    def test_dry_voice_skips_isolation(self):
        x = np.linspace(-.75, .75, 512, dtype=np.float32).reshape(2, -1)
        y, report = render("studio_voice", x, ai=True, amount=0)
        np.testing.assert_array_equal(y, x)
        self.assertFalse(report["ai"])

    def test_voice(self):
        t = np.arange(SR)/SR
        x = np.array([.3*np.sin(2*np.pi*32*t) + .1*np.sin(2*np.pi*320*t)])
        y, _ = render("studio_voice", x, ai=False, amount=1)
        assert y.shape == x.shape
        spec = abs(np.fft.rfft(y[0]))
        assert spec[32] < spec[320]
        y, m = render("studio_voice", x, ai=True)
        assert y.shape == x.shape and m["ai"] and not np.allclose(x, y)


if __name__ == "__main__":
    unittest.main()
