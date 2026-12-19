"""Six-source HTDemucs or four-source HDemucs, using local verified weights."""
def process(x, rate, p):
    import io
    import torch
    torch.set_num_threads(min(4, os.cpu_count() or 1))
    device = "cuda" if p.get("gpu") and torch.cuda.is_available() else "cpu"
    names = ["vocals", "drums", "bass", "other"]
    if p.get("six"):
        from demucs.states import load_model
        blob = (ROOT / "six.th").read_bytes()
        # The fixed upstream checkpoint includes serialized architecture data.
        # Authenticate the exact bytes before deserializing that legacy format.
        if hashlib.sha256(blob).hexdigest() != "34c22ccb381c6f9fdbf324f04e1e2fe21aaaf293f5ded163a162697ff9a02ddd":
            raise ValueError("Invalid six-source weights")
        model = load_model(torch.load(io.BytesIO(blob), map_location="cpu", weights_only=False))
        order = list(model.sources)
        names.extend(["guitar","piano"])
    else:
        from torchaudio.models import hdemucs_high
        path = checked("hdemucs.pt","a004b2790d73ffeaa535db458a1a79b539dfdbafbccc31f275d07e632ebd7816")
        order = ["drums","bass","other","vocals"]
        model = hdemucs_high(sources=order)
        model.load_state_dict(torch.load(path, map_location="cpu", weights_only=True))
    model.to(device).eval()
    a = torch.from_numpy(convert(x.copy(), rate, 44100))
    if len(a)==1:
        a = a.expand(2,-1)
    scale = a.std(unbiased=False).clamp_min(1e-6)
    mean = a.mean()
    a = (a-mean)/scale
    size, overlap = 6*44100,44100
    y = torch.zeros(len(order), len(x), a.shape[1])
    ramp = torch.linspace(0,1,overlap)
    with torch.inference_mode():
        for i in range(0,a.shape[1],size-overlap):
            chunk = a[:,i:i+size]
            n = chunk.shape[1]
            pred = model(torch.nn.functional.pad(chunk,(0,size-n))[None].to(device))[0,:,:,:n].cpu()
            if len(x)==1:
                pred = pred.mean(dim=1,keepdim=True)
            pred = pred*scale+mean/len(order)
            if i:
                pred[:,:,:overlap] *= ramp
            if i+n<a.shape[1]:
                pred[:,:,-overlap:] *= 1-ramp
            y[:,:,i:i+n] += pred
            if i+n>=a.shape[1]:
                break
    parts = convert(y.numpy(),44100,rate)[:,:,:x.shape[1]]
    parts[order.index("other")] += x-parts.sum(axis=0)
    return np.concatenate([parts[order.index(k)] for k in names],axis=1),dict(device=device)
