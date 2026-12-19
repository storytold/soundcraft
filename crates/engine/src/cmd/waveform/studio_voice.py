"""Neural foreground isolation followed by adjustable speech restoration."""
def foreground(x, rate):
    if (x.shape[1] * 44100 + rate - 1) // rate > 8388608:
        raise ValueError("Select less audio for neural isolation")
    import torch
    from torchaudio.models import hdemucs_high
    torch.set_num_threads(min(4, os.cpu_count() or 1))
    path = ROOT / "hdemucs.pt"
    model = hdemucs_high(sources=["drums", "bass", "other", "vocals"])
    import io
    import hashlib as digest
    with path.open("rb") as source:
        weights = source.read(334697255 + 1)
    if len(weights) > 334697255 or digest.sha256(weights).hexdigest() != "a004b2790d73ffeaa535db458a1a79b539dfdbafbccc31f275d07e632ebd7816":
        raise ValueError("Check model checksum")
    model.load_state_dict(torch.load(io.BytesIO(weights), map_location="cpu", weights_only=True))
    del weights
    model.eval()
    a = torch.from_numpy(convert(x.copy(), rate, 44100))
    if len(a) == 1:
        a = a.expand(2, -1)
    scale = a.std(unbiased=False).clamp_min(1e-6)
    a = (a - a.mean()) / scale
    chunk, fade = 264600, 44100
    y = torch.zeros_like(a)
    ramp = torch.linspace(0, 1, fade)
    with torch.inference_mode():
        for start in range(0, a.shape[1], chunk-fade):
            frame = a[:, start:start+chunk]
            n = frame.shape[1]
            pred = model(torch.nn.functional.pad(frame, (0, chunk-n))[None])[0, 3, :, :n] * scale
            if start:
                pred[:, :fade] *= ramp
            if n == chunk and start+n < a.shape[1]:
                pred[:, -fade:] *= 1-ramp
            y[:, start:start+n] += pred
            if start+n >= a.shape[1]:
                break
    if len(x) == 1:
        y = y.mean(dim=0, keepdim=True)
    return convert(y.numpy(), 44100, rate)[:, :x.shape[1]]


def process(x, rate, p):
    from scipy.ndimage import maximum_filter1d, uniform_filter1d
    amount = number(p, "amount", .8)
    if not isinstance(p.get("ai",True),bool):
        raise ValueError("Expected boolean ai")
    if amount == 0:
        return x, {"ai":False,"highpass":0}
    clean = foreground(x, rate) if p.get("ai", True) else x
    cutoff = 60 + number(p, "wind", .5)*100
    y = signal.sosfilt(signal.butter(2, cutoff, "highpass", fs=rate, output="sos"), clean)
    size = min(1024, y.shape[1])
    f, _, z = signal.stft(y, rate, nperseg=size, noverlap=size*3//4)
    power = np.mean(abs(z)**2, axis=0)
    # Estimate late energy from past frames, leaving onsets untouched.
    delay = max(1, round(.045*rate/(size//4)))
    past = np.pad(power, ((0, 0), (delay, 0)))[:, :power.shape[1]]
    late = signal.lfilter([.06], [1., -.94], past, axis=-1)
    mask = power/(power+number(p, "room", .45)*late+1e-14)
    energy = power.sum(axis=0)
    hiss = power[f > 4500].sum(axis=0)/(energy+1e-12)
    weak = energy < np.max(energy)*.008
    z *= (.25+.75*np.sqrt(mask))*(1-number(p, "breaths", .6)*weak*np.minimum(hiss*4, 1))
    z[:, f > 4500] *= 1-.65*np.minimum(1, hiss*2)
    z[:, (f > 1800) & (f < 3900)] *= 1.16
    y = signal.istft(z, rate, nperseg=size, noverlap=size*3//4)[1][:, :x.shape[1]]
    peak = maximum_filter1d(abs(y).max(axis=0), int(rate*.04))
    gain = np.clip((.27/(peak+1e-6))**.45, .2, 2.)
    y = np.tanh(y*uniform_filter1d(gain, int(rate*.02)))
    return x*(1-amount)+amount*y, {"ai": bool(p.get("ai", True)), "highpass": cutoff}
