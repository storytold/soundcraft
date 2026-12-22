"""Word timecodes are relative to the selected audio, in seconds."""
def transcribe(x, rate, p):
    import torch
    import whisper
    torch.set_num_threads(min(4, os.cpu_count() or 1))
    model = whisper.load_model(str(checked("tiny.pt", "65147644a518d12f04e32d6f3b26facc3f8dd46e5390956a9424a650c0ce22b9")), device="cpu")
    mix = x.mean(axis=0)
    # Only replace an effectively silent downmix. Quiet speech can
    # survive stereo cancellation even when the louder channel lacks it.
    if np.max(np.abs(mix - mix.mean(dtype=np.float64))) <= np.finfo(np.float32).eps:
        mix = x[np.argmax(np.var(x,axis=1,dtype=np.float64))]
    mono = convert(mix, rate, 16000)
    result = model.transcribe(mono, fp16=False, word_timestamps=True, temperature=0,
                              condition_on_previous_text=False, language=p.get("language") or None, verbose=None)
    words = []
    for seg in result["segments"]:
        for item in seg.get("words", []):
            duration = x.shape[1]/rate
            words.append(dict(text=item["word"].strip(), start=min(item["start"],duration), end=min(item["end"],duration)))
    if not words:
        raise ValueError("No speech detected")
    # Optional two-cluster voice estimates. Group neighbours into utterances first.
    boundaries = [0] + [i for i in range(1,len(words)) if words[i]["start"]-words[i-1]["end"] > .35] + [len(words)]
    if p.get("speakers") and len(boundaries) >= 3:
        features = []
        for a,b in zip(boundaries,boundaries[1:]):
            frame = mono[int(words[a]["start"]*16000):int(words[b-1]["end"]*16000)]
            spec = abs(np.fft.rfft(np.pad(frame, (0, 512-len(frame)%512)).reshape(-1,512))).mean(axis=0)
            feat = np.log(1e-6+spec[2:130].reshape(16,8).mean(axis=1))
            features.append(feat-feat.mean())
        from scipy.cluster.vq import kmeans2
        _, labels = kmeans2(np.stack(features), 2, minit="++", seed=1)
        for a,b,label in zip(boundaries,boundaries[1:],labels):
            for w in words[a:b]:
                w["speaker"] = int(label)+1
    return words


def process(x, rate, p):
    words = p.get("words")
    if words is None:
        words = transcribe(x, rate, p)
    elif not isinstance(words,list) or not words:
        raise ValueError("Supply a nonempty timed word list")
    duration = x.shape[1] / rate
    for w in words:
        if not 0 <= w["start"] <= w["end"] <= duration:
            raise ValueError("Invalid word timing")
    retained = []
    protected = []
    skip = []
    previous = ""
    last = prior_start = 0
    limit = number(p, "pause", .45, .05, 5.)
    for w in words:
        a, b = round(w["start"]*rate), round(w["end"]*rate)
        if not 0 <= a <= b <= x.shape[1] or a < prior_start:
            raise ValueError("Invalid word timing")
        token = w["text"].lower().strip(".,!?- ")
        filler = token in ("\u00e4h","\u00e4hm","\u00f6hm","uh","um","erm","hm")
        w["suggest"] = filler or bool(token and token == previous)
        if w.get("cut") or (p.get("fillers") and filler) or (p.get("repeats") and token and previous == token):
            skip.append((a,b))
        else:
            retained.append(w)
            protected.append((a,b))
        if last and p.get("pauses") and a-last > rate*limit:
            keep = int(rate*limit/2)
            skip.append((last+keep,a-keep))
        previous, last, prior_start = token, max(last, b), a
    keep = np.ones(x.shape[1],dtype=bool)
    merged = []
    for a,b in sorted(skip):
        if merged and a <= merged[-1][1]:
            merged[-1] = (merged[-1][0],max(merged[-1][1],b))
        else:
            merged.append((a,b))
    for a,b in merged:
        keep[a:b] = False
    for a,b in protected:
        keep[a:b] = True
    if not any(b > a for a,b in protected):
        raise ValueError("Keep at least one word")
    y = x[:,keep].copy()
    cuts = np.flatnonzero(np.diff(np.flatnonzero(keep))>1)+1
    # Limit each side to unprotected samples in its own retained run.
    mask = np.zeros(len(keep),dtype=bool)
    for a,b in protected:
        mask[a:b] = True
    mask = mask[keep]
    for i,at in enumerate(cuts):
        left = (cuts[i-1]+at+1)//2 if i else 0
        right = (cuts[i+1]+at)//2 if i+1<len(cuts) else len(mask)
        lo,hi = max(left,at-rate//250),min(right,at+rate//250)
        before = np.flatnonzero(mask[lo:at])
        after = np.flatnonzero(mask[at:hi])
        if len(before):
            lo += before[-1]+1
        if len(after):
            hi = at+after[0]
        # Bring both sides to a common boundary value. Use padding
        # first. At abutting words treat only a sub-millisecond seam.
        if lo == hi:
            width = max(1,rate//2000)
            lo,hi = max(left,at-width),min(right,at+width)
        if lo == at:
            seam = y[:,at-1:at].copy()
        elif hi == at:
            seam = y[:,at:at+1].copy()
        else:
            seam = .5*y[:,at-1:at]+.5*y[:,at:at+1]
        if lo < at:
            w = np.linspace(1,0,at-lo)[::-1]
            y[:,lo:at] = y[:,lo:at]*(1-w)+seam*w
        if at < hi:
            w = np.linspace(1,0,hi-at)
            y[:,at:hi] = y[:,at:hi]*(1-w)+seam*w
    clock = np.concatenate(([0], np.cumsum(keep)))
    edited = []
    for w in retained:
        a,b = [clock[min(round(w[k]*rate),len(keep))]/rate for k in ("start","end")]
        if b>a:
            edited.append(dict(w,start=float(a),end=float(b)))
    return y, {"source_words": words, "words": edited, "removed": int((~keep).sum())}
