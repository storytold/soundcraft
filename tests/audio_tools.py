"""Run with the optional audio-tools environment, from the repository root."""
import threading
import json
from pathlib import Path
import struct
import runpy
import shutil
import tempfile
import subprocess
import sys
import unittest
from unittest import mock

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


class PackSetupTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.active = self.base / ("pack-" + "a" * 32)
        self.active.mkdir()
        self.marker = self.base / "active-pack"
        self.marker.write_bytes(self.active.name.encode("ascii"))
        (self.active / "hdemucs.pt").write_bytes(b"first model")
        (self.active / "tiny.pt").write_bytes(b"second model")

    def install(self):
        script = ROOT / "cmd/waveform/install_pack.py"
        with mock.patch.object(sys, "argv", [str(script), str(self.base), "base"]), \
                mock.patch("urllib.request.urlopen", side_effect=AssertionError("Unexpected download")):
            runpy.run_path(str(script))

    def test_partial_weight_copy_is_removed_without_changing_active_pack(self):
        copy = shutil.copyfile

        def fail_second(src, dst):
            if src.name == "tiny.pt":
                self.assertEqual((dst.parent / "hdemucs.pt").read_bytes(), b"first model")
                dst.write_bytes(b"partial")
                raise OSError("disk full")
            return copy(src, dst)

        with mock.patch("shutil.copyfile", side_effect=fail_second), self.assertRaisesRegex(OSError, "disk full"):
            self.install()
        self.assertEqual(set(self.base.iterdir()), {self.active, self.marker})
        self.assertEqual(self.marker.read_bytes(), self.active.name.encode("ascii"))
        self.assertEqual((self.active / "hdemucs.pt").read_bytes(), b"first model")
        self.assertEqual((self.active / "tiny.pt").read_bytes(), b"second model")

    def test_candidate_creation_cannot_remove_an_existing_pack(self):
        with mock.patch("uuid.uuid4") as generate, self.assertRaises(FileExistsError):
            generate.return_value.hex = "a" * 32
            self.install()
        self.assertEqual((self.active / "hdemucs.pt").read_bytes(), b"first model")
        self.assertEqual(self.marker.read_bytes(), self.active.name.encode("ascii"))


class AudioTests(unittest.TestCase):
    def test_zero_mix_never_calls_foreground(self):
        helpers = runpy.run_path(str(ROOT / "io/processor.py"))
        voice = runpy.run_path(str(ROOT / "cmd/waveform/studio_voice.py"), init_globals=helpers)
        process = voice["process"]
        isolation = mock.Mock(side_effect=AssertionError("Zero mix must skip inference"))
        with mock.patch.dict(process.__globals__, foreground=isolation):
            process(np.zeros((2, 256), dtype=np.float32), SR, {"ai": True, "amount": 0})
        isolation.assert_not_called()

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


    def test_word_cuts_preserve_overlap_but_remove_the_cut_label(self):
        x = np.full((2,SR), .5)
        x[:,3*SR//4:] = -.5
        words = [dict(text="keep",start=0.,end=.5), dict(text="um",start=.25,end=.75),
                 dict(text="next",start=.75,end=1.)]
        y, m = render("word_cuts",x,words=words,fillers=True)
        self.assertEqual(y.shape,(2,3*SR//4))
        self.assertEqual([w["text"] for w in m["words"]],["keep","next"])
        self.assertEqual(len(m["source_words"]),3)
        self.assertTrue(np.allclose(y[:,SR//2-1],y[:,SR//2]))

    def test_words(self):
        x = np.ones((2, SR*2))
        words = [dict(text=t, start=a, end=b) for t,a,b in
                 [("Hi",0,.3),("um",.3,.5),("hi",1.5,1.8)]]
        y, m = render("word_cuts", x, words=words, fillers=True, pauses=True, pause=.2)
        assert y.shape == (2, SR) and len(m["words"]) == 2
        assert abs(m["words"][1]["start"]-.5)<1e-6


    def test_manual_bars_rejoin_the_original_pickup_and_tail(self):
        x = np.full((2,SR*6),.5)
        x[:,2*SR:4*SR] = -.5
        y, m = render("arrange",x,bars=[i*SR for i in range(1,6)],seconds=4,order="2 3",protect=True)
        self.assertEqual(m["order"],"2 3")
        self.assertTrue(np.allclose(y[:,:SR],x[:,:SR]))
        self.assertTrue(np.allclose(y[:,3*SR:],x[:,5*SR:]))
        self.assertTrue(np.allclose(y[:,SR],y[:,SR-1]))
        self.assertTrue(np.allclose(y[:,3*SR-1],y[:,3*SR]))

    def test_arrange(self):
        x = np.sin(np.arange(SR*8)*440*2*np.pi/SR)[None]
        for target in [4,12]:
            y, m = render("arrange", x, bars=list(range(0,SR*8+1,SR*2)), seconds=target)
            assert y.shape[1]==SR*target
            assert m["order"].startswith("1 ") and m["order"].endswith(" 4")


    def test_pitch(self):
        x = np.sin(np.arange(SR)*2*np.pi*220/SR)[None]*.3
        y,m = render("tune", x, offsets={"0": 12}, correction=0)
        assert len(m["notes"]) and x.shape == y.shape
        assert abs(np.argmax(abs(np.fft.rfft(y[0])))-440)<4


    def test_roles(self):
        x = np.random.default_rng(7).normal(size=(2,SR))*.15
        a, _ = render("essential", x, role="Ambience", amount=1.)
        b, _ = render("essential", x, role="Dialogue", amount=1.)
        assert np.std(a)<np.std(b) and a.shape==x.shape


    def test_master(self):
        x = np.random.default_rng(42).normal(size=(2,SR))*.15
        y,m = render("master", x, width=0, profile=[-3,-8,-14])
        assert np.allclose(y[0],y[1]) and len(m["profile"])==3


    def test_six(self):
        x = np.sin(np.arange(SR)*2*np.pi*90/SR)[None]*.2
        y,m = render("stems_plus", x, six=True)
        parts = y.reshape(6,1,SR)
        assert np.allclose(parts.sum(axis=0),x,atol=1e-6)
        assert np.std(parts[2]) > np.std(parts[0])


class ConcurrentSetupTests(unittest.TestCase):
    def test_only_one_installer_can_copy_a_pack_and_termination_releases_the_lock(self):
        # Stop at the first weight copy. Never create an environment or download anything.
        worker = """
import runpy
import sys
from unittest import mock
script, base, pack, mode = sys.argv[1:]
sys.argv = [script, base, pack]
def copy(*args):
    print("copying", flush=True)
    if mode == "wait":
        sys.stdin.readline()
    raise SystemExit(42)
with mock.patch("shutil.copyfile", side_effect=copy), mock.patch("urllib.request.urlopen", side_effect=AssertionError):
    runpy.run_path(script)
"""
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            (base / "hdemucs.pt").write_bytes(b"existing model")
            command = [sys.executable, "-I", "-B", "-c", worker, str(ROOT / "cmd/waveform/install_pack.py"), directory]
            with subprocess.Popen([*command, "six", "wait"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as first:
                try:
                    self.assertEqual(first.stdout.readline().strip(), "copying")
                    second = subprocess.run([*command, "speech", "try"], capture_output=True, timeout=30)
                    self.assertEqual(second.returncode, 75, second.stderr)
                    self.assertEqual(second.stdout, b"")
                finally:
                    first.kill()
            retry = subprocess.run([*command, "speech", "try"], capture_output=True, timeout=30)
            self.assertEqual(retry.returncode, 42, retry.stderr)
            self.assertEqual(retry.stdout.strip(), b"copying")
            self.assertFalse((base / "active-pack").exists())


if __name__ == "__main__":
    unittest.main()
