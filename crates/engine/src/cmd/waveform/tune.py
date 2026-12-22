"""Monophonic pitch editing using WORLD analysis and synthesis."""
def process(x, rate, p):
    import pyworld as pw
    from scipy.ndimage import median_filter
    if not 16000 <= rate <= 96000 or not .1 <= x.shape[1]/rate <= 45:
        raise ValueError("Select 0.1 to 45 seconds of solo voice at 16 to 96 kHz")
    mono = x[np.argmax(np.mean(x.astype(float)**2,axis=1))].astype(float)
    f0,t = pw.dio(mono, rate, f0_floor=70., f0_ceil=1100.)
    f0 = pw.stonemask(mono, f0, t, rate)
    midi = 69+12*np.log2(np.maximum(1,f0)/440)
    quant = median_filter(np.where(f0>0,np.rint(midi),-1),size=9)
    edges = np.r_[0,np.flatnonzero(np.diff(quant))+1,len(t)]
    notes = [(a,b,float(np.median(midi[a:b][f0[a:b]>0]))) for a,b in zip(edges,edges[1:])
             if b-a>=8 and quant[a]>=0 and (f0[a:b]>0).any()]
    if not notes:
        raise ValueError("No sustained pitch detected")
    major = [0,2,4,5,7,9,11]
    minor = [0,2,3,5,7,8,10]
    scales = [major,minor]
    hist = np.bincount(quant[quant>=0].astype(int)%12,minlength=12)
    chosen = number(p,"key",-1,-1,11)
    scale = p.get("scale","auto")
    modes = {"major":[0],"minor":[1]}.get(scale,range(2))
    roots = range(12) if chosen<0 else [int(chosen)]
    def best_key(keys, modes):
        return max(((i,m) for i in keys for m in modes),
                   key=lambda z: sum(hist[(z[0]+k)%12] for k in scales[z[1]])+.15*hist[z[0]])
    estimated_root, estimated_mode = best_key(range(12), range(2))
    root, mode = best_key(roots, modes)
    key = number(p,"key",root,-1,11)
    if int(key) != key:
        raise ValueError("Expected integer pitch class")
    key = int(key)
    if key<0:
        key=root
    scale = p.get("scale","auto")
    degrees = {"major":major,"minor":minor,"auto":scales[mode],"chromatic":range(12)}[scale]
    allowed = [i for i in range(20,115) if (i-key)%12 in degrees]
    target = f0.copy()
    report = []
    wet = number(p,"correction",.75)
    for i,(a,b,base) in enumerate(notes):
        nearest = min(allowed,key=lambda k:abs(k-base))
        delta = wet*(nearest-base)+number(p.get("offsets") or {},str(i),0.,-12,12)
        value = base+delta+(midi[a:b]-base)*number(p,"vibrato",1.,0.,2.)
        target[a:b] = np.where(f0[a:b]>0, 440*2**((value-69)/12),0)
        report.append([float(t[a]),min(float(b*.005),x.shape[1]/rate),base,float(wet*(nearest-base))])
    meta = dict(notes=report,key=["C","C#","D","D#","E","F","F#","G","G#","A","A#","B"][estimated_root]+[" major"," minor"][estimated_mode])
    if p.get("inspect"):
        return x,meta
    formant = 2**(number(p,"formant",0.,-5.,5.)/12)
    out = []
    for ch in x:
        a = ch.astype(float)
        spectrum = pw.cheaptrick(a,f0,t,rate)
        noise = pw.d4c(a,f0,t,rate)
        if formant!=1:
            bins = np.arange(spectrum.shape[1])
            spectrum = np.stack([np.interp(bins/formant,bins,row) for row in spectrum])
        out.append(pw.synthesize(target,spectrum,noise,rate)[:len(a)])
    y = np.stack(out)
    blend = number(p,"mix",1.)
    return (1-blend)*x+blend*y,meta
