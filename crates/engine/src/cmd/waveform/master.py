"""Complementary bands with linked dynamics and stereo width."""
def process(x, rate, p):
    from scipy.ndimage import uniform_filter1d, maximum_filter1d
    bands = []
    rest = x.astype(float)
    for f in [180, min(3200, rate*.36)]:
        low = signal.sosfiltfilt(signal.butter(2, f, fs=rate, output="sos"),rest)
        bands.append(low)
        rest -= low
    bands.append(rest)
    rms = lambda y: float(np.sqrt(np.mean(y*y)+1e-14))
    profile = [20*math.log10(rms(b)/rms(x)) for b in bands]
    reference = p.get("profile", profile)
    strength = number(p, "strength", .5)
    y = np.zeros_like(rest)
    for i,band in enumerate(bands):
        delta = np.clip(reference[i]-profile[i], -5,5)
        env = np.sqrt(np.maximum(0,uniform_filter1d(np.mean(band**2,axis=0), int(rate*.05))))
        compression = np.minimum(1, (rms(band)*1.3/(env+1e-8))**(.55*strength))
        y += band*compression*10**(strength*delta/20)
    if len(x)==2:
        mid = y.mean(axis=0)
        y = mid+(y-mid)*number(p,"width",1,0,2)
    envelope = maximum_filter1d(abs(y).max(axis=0),int(rate*.04))
    y *= uniform_filter1d(np.minimum(1, rms(y)*4/(envelope+1e-8)),int(rate*.02))
    return y,dict(profile=profile, reference=reference, crest=20*math.log10(max(1,abs(y).max()/rms(y))))
