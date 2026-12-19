"""Private CPU worker. Only the parent supplies the little-endian planar PCM."""
import hashlib
import os
from pathlib import Path
import sys
import threading
import time

MODEL_SHA256 = "a004b2790d73ffeaa535db458a1a79b539dfdbafbccc31f275d07e632ebd7816"


def watch_parent():
    # The parent holds its pipe open until this process exits. On Windows the
    # virtual environment launcher can have a separate Python child.
    # A blocking read holds a Windows CRT lock that extension modules
    # need at load time. Use nonblocking pipe reads (Python 3.12+).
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


def main():
    channels, frames = map(int, sys.argv[1:])
    path = Path(sys.prefix) / "hdemucs.pt"
    raw = bytearray(sys.stdin.buffer.read(4 * frames * channels))
    if len(raw) != 4 * frames * channels:
        sys.exit(2)
    threading.Thread(target=watch_parent, daemon=True).start()

    import torch
    from torchaudio.models import hdemucs_high

    torch.set_num_threads(min(4, os.cpu_count() or 1))
    names = ["drums", "bass", "other", "vocals"]
    model = hdemucs_high(sources=names)
    import io
    import hashlib as digest
    with path.open("rb") as source:
        weights = source.read(334697255 + 1)
    if digest.sha256(weights).hexdigest() != MODEL_SHA256:
        raise ValueError("Check model checksum")
    model.load_state_dict(torch.load(io.BytesIO(weights), map_location="cpu", weights_only=True))
    del weights
    model.eval()
    audio = torch.frombuffer(raw, dtype=torch.float32).reshape(channels, frames)
    if channels == 1:
        audio = audio.expand(2, frames)
    mean = audio.mean()
    scale = audio.std(unbiased=False).clamp_min(1e-6)
    audio = (audio - mean) / scale
    size, overlap = 6 * 44100, 44100
    fade = torch.linspace(0, 1, overlap)
    output = torch.zeros(4, channels, frames)
    with torch.inference_mode():
        for start in range(0, frames, size - overlap):
            chunk = audio[:, start:start + size]
            n = chunk.shape[1]
            padded = torch.nn.functional.pad(chunk, (0, size - n))
            prediction = model(padded[None])[0, :, :, :n]
            if channels == 1:
                prediction = prediction.mean(dim=1, keepdim=True)
            prediction = prediction * scale + mean / 4
            if start:
                prediction[:, :, :overlap] *= fade
            if start + n < frames:
                prediction[:, :, -overlap:] *= 1 - fade
            output[:, :, start:start + n] += prediction
            if start + n >= frames:
                break
    for name in ("vocals", "drums", "bass", "other"):
        sys.stdout.buffer.write(output[names.index(name)].numpy().tobytes())
    sys.stdout.buffer.flush()


if __name__ == "__main__":
    main()
