"""Install the optional local model packs only on explicit request."""
import hashlib
from pathlib import Path
import subprocess
import sys
import urllib.request
import venv

root = Path(sys.argv[1])
pack = sys.argv[2]
py = root / ("Scripts/python.exe" if sys.platform=="win32" else "bin/python")
if not py.exists():
    venv.create(root, with_pip=True)


def pip(*args):
    subprocess.run([py, "-I", "-m", "pip", "install", "--disable-pip-version-check", *args],
                   stdout=subprocess.DEVNULL, check=True)


def model(name, url, sha):
    dest = root / name
    if dest.exists():
        with dest.open("rb") as f:
            if hashlib.file_digest(f,"sha256").hexdigest()!=sha:
                raise ValueError("Existing weight checksum mismatch")
        return
    tmp = dest.with_suffix(".download")
    with urllib.request.urlopen(url, timeout=90) as response, tmp.open("wb") as file:
        while chunk := response.read(1024*1024):
            file.write(chunk)
    with tmp.open("rb") as f:
        if hashlib.file_digest(f,"sha256").hexdigest()!=sha:
            raise ValueError("Download checksum mismatch")
    tmp.rename(dest)


if pack=="base":
    pip("--index-url","https://download.pytorch.org/whl/cpu","torch==2.8.0+cpu","torchaudio==2.8.0+cpu","numpy==2.2.6")
    pip("scipy==1.15.3","pyworld==0.3.5")
    model("hdemucs.pt","https://download.pytorch.org/torchaudio/models/hdemucs_high_trained.pt","a004b2790d73ffeaa535db458a1a79b539dfdbafbccc31f275d07e632ebd7816")
elif pack=="six":
    pip("demucs==4.0.1")
    model("six.th","https://dl.fbaipublicfiles.com/demucs/hybrid_transformer/5c90dfd2-34c22ccb.th","34c22ccb381c6f9fdbf324f04e1e2fe21aaaf293f5ded163a162697ff9a02ddd")
elif pack=="speech":
    pip("openai-whisper==20250625")
    model("tiny.pt","https://openaipublic.azureedge.net/main/whisper/models/65147644a518d12f04e32d6f3b26facc3f8dd46e5390956a9424a650c0ce22b9/tiny.pt","65147644a518d12f04e32d6f3b26facc3f8dd46e5390956a9424a650c0ce22b9")
