"""Install the optional local model packs only on explicit request."""
import hashlib
from pathlib import Path
import subprocess
import sys
import urllib.request
import venv

import os
import shutil
import tempfile
import uuid
import re

base = Path(sys.argv[1])
pack = sys.argv[2]
base.mkdir(parents=True, exist_ok=True)
marker = base / "active-pack"
previous = marker.read_text("ascii") if marker.exists() else ""
if previous and not re.fullmatch("pack-[0-9a-f]{32}",previous):
    raise ValueError("Invalid active environment")
source = base / previous
# Never let pip change the working installation. Keep old versions available
# for running processors, and publish by replacing one small pointer file.
root = base / ("pack-" + uuid.uuid4().hex)
py = root / "Scripts/python.exe"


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


def prepare():
    if pack=="base":
        model("hdemucs.pt","https://download.pytorch.org/torchaudio/models/hdemucs_high_trained.pt","a004b2790d73ffeaa535db458a1a79b539dfdbafbccc31f275d07e632ebd7816")
    elif pack=="six":
        model("six.th","https://dl.fbaipublicfiles.com/demucs/hybrid_transformer/5c90dfd2-34c22ccb.th","34c22ccb381c6f9fdbf324f04e1e2fe21aaaf293f5ded163a162697ff9a02ddd")
    elif pack=="speech":
        model("tiny.pt","https://openaipublic.azureedge.net/main/whisper/models/65147644a518d12f04e32d6f3b26facc3f8dd46e5390956a9424a650c0ce22b9/tiny.pt","65147644a518d12f04e32d6f3b26facc3f8dd46e5390956a9424a650c0ce22b9")
    else:
        raise ValueError("Unknown pack")
    venv.create(root, with_pip=True)
    lib = Path("Lib/site-packages")
    if (source / lib).is_dir():
        def reject_links(folder,names):
            for name in names:
                item = Path(folder) / name
                if item.is_symlink() or item.is_junction():
                    raise ValueError("Cannot safely copy linked packages")
            return []
        shutil.copytree(source / lib,root / lib,dirs_exist_ok=True,ignore=reject_links)
    if pack=="base":
        pip("--index-url","https://download.pytorch.org/whl/cpu","torch==2.8.0+cpu","torchaudio==2.8.0+cpu","numpy==2.2.6")
        pip("scipy==1.15.3","pyworld==0.3.5")
    elif pack=="six":
        pip("demucs==4.0.1")
    else:
        pip("openai-whisper==20250625")
    subprocess.run([py,"-I","-m","pip","check"],check=True)
    imports = {"base":"torch,torchaudio,numpy,scipy,pyworld","six":"demucs","speech":"whisper"}
    subprocess.run([py,"-I","-c","import " + imports[pack]],check=True)

created = False
try:
    root.mkdir()
    created = True
    for name in ("hdemucs.pt", "tiny.pt", "six.th"):
        if (source / name).is_file():
            shutil.copyfile(source / name, root / name)
    prepare()
    with tempfile.NamedTemporaryFile(dir=base,delete=False) as pointer:
        pointer.write(root.name.encode("ascii"))
        pointer.flush()
        os.fsync(pointer.fileno())
    os.replace(pointer.name,marker)
except Exception:
    # A failed mkdir may indicate an existing pack. Only remove our own.
    if created:
        shutil.rmtree(root, ignore_errors=True)
    raise
