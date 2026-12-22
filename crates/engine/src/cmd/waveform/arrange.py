"""Plan a path through complete bars. Preserve pick-up and tail."""
def profile(x, rate):
    window = min(4096, x.shape[1])
    f, channels = signal.welch(x, rate, nperseg=window, axis=-1)
    spec = channels.mean(axis=0)
    ok = (f > 70) & (f < 4500)
    notes = np.rint(12*np.log2(f[ok]/440)).astype(int)%12
    chroma = np.bincount(notes, np.sqrt(spec[ok]), minlength=12)
    return chroma/(np.linalg.norm(chroma)+1e-10)


def plan(cost, count, variant):
    n = len(cost)
    # First and last bars are fixed. Vary seam preference with a repeatable seed.
    noise = np.random.default_rng(variant).uniform(0, .35 if variant else 0, cost.shape)
    weight = cost+noise
    weight[np.arange(n-1),np.arange(1,n)] = 0
    weight[:, 0] = 1e6
    weight[-1, :] = 1e6
    scores = np.full(n, np.inf)
    scores[0] = 0.
    back = []
    for _ in range(count-1):
        choices = scores[:, None]+weight
        back.append(choices.argmin(axis=0))
        scores = choices.min(axis=0)
    path = [n-1]
    for prev in reversed(back):
        path.append(int(prev[path[-1]]))
    return path[::-1]


def process(x, rate, p):
    b = np.array(p["bars"], dtype=int)
    n = len(b)-1
    if not 3 <= n <= 512 or b[0]<0 or b[-1]>x.shape[1] or np.min(np.diff(b)) < rate//4:
        raise ValueError("Select at least three complete bars")
    target = number(p, "seconds", 10., .25, 3600.)
    manual = p.get("order","").strip()
    outside = x.shape[1]-b[-1]+b[0]
    inside = target*rate-outside
    lengths = np.diff(b)
    if manual:
        entries = manual.split()
        if not 2 <= len(entries) <= 512:
            raise ValueError("Invalid bar numbers")
        order = [int(i)-1 for i in entries]
        if min(order)<0 or max(order)>=n:
            raise ValueError("Invalid bar numbers")
        minimum = outside + lengths[order].sum()
    else:
        # Even the two-bar automatic route keeps the first and last bars.
        minimum = outside + lengths[0] + lengths[-1]
    if minimum*x.shape[0]>16777216 or target*rate/minimum<=.72:
        raise ValueError("Adjust bar order or duration to limit stretching")
    count = round(inside/np.mean(np.diff(b)))
    count=max(2,min(count,512))
    if target*rate*x.shape[0]>16777216:
        raise ValueError("Choose a target within the page with room for two bars and the tail")
    bars = [x[:,a:z] for a,z in zip(b,b[1:])]
    features = np.stack([profile(v,rate) for v in bars])
    power = np.array([np.sqrt(np.mean(v**2)) for v in bars])
    power /= max(power.max(), 1e-8)
    similarity = features@features.T
    repeated = (similarity>.92).sum(axis=1)>1
    roles = ["Chorus" if r and e>=np.median(power) else "Verse" for r,e in zip(repeated,power)]
    roles[0], roles[-1] = "Intro", "Outro"
    cost = 1.2-similarity+abs(power[:,None]-power[None,:])
    cost += abs(np.log(np.diff(b)[:,None]/np.diff(b)[None,:]))
    if not manual and p.get("protect"):
        voice = foreground(x,rate)
        width = rate//8
        activity = np.array([np.mean(abs(voice[:,max(0,i-width):i+width])) for i in b])
        cost += 2*(activity[1:,None]+activity[None,:-1])/(activity.max()+1e-8)
    if not manual:
        order = plan(cost,count,int(number(p,"variant",0,0,9)))
    length = sum(len(bars[i][0]) for i in order)+x.shape[1]-b[-1]+b[0]
    if not manual and (length*x.shape[0]>16777216 or not .72<target*rate/length<1.38):
        # Try nearby counts, then estimate from the observed route, not the global mean.
        estimate=round(count*inside/max(1,length-x.shape[1]+b[-1]-b[0]))
        for candidate in dict.fromkeys(k+d for d in (0,-1,1,-2,2,-3,3) for k in (estimate,count)):
            if candidate==count or not 2<=candidate<=512:
                continue
            order=plan(cost,candidate,int(number(p,"variant",0,0,9)))
            length=sum(len(bars[j][0]) for j in order)+x.shape[1]-b[-1]+b[0]
            if length*x.shape[0]<=16777216 and .72<target*rate/length<1.38:
                break
    if length*x.shape[0]>16777216 or not .72<target*rate/length<1.38:
        raise ValueError("Adjust bar order or duration to limit stretching")
    parts = [x[:,:b[0]]]
    for k,i in enumerate(order):
        a = bars[i]
        previous = order[k-1] if k else -1
        end = b[previous+1]
        if end and i != previous+1:
            a = a.copy()
            fade = min(rate//50,len(a[0]))
            ramp = np.linspace(0,1,fade)
            # Blend into the outgoing bar's natural continuation where possible.
            if end+fade<=x.shape[1]:
                a[:,:fade] = x[:,end:end+fade]*(1-ramp)+a[:,:fade]*ramp
            else:
                a[:,:fade] = x[:,end-1:end]*(1-ramp)+a[:,:fade]*ramp
        if k == len(order)-1 and i != n-1 and b[-1] < x.shape[1]:
            # Reach the tail through its natural lead-in, changing only
            # the end of the last selected bar.
            a = a.copy()
            fade = min(rate//50,len(a[0]))
            ramp = np.linspace(0,1,fade)
            a[:,-fade:] = a[:,-fade:]*(1-ramp)+x[:,b[-1]-fade:b[-1]]*ramp
        parts.append(a)
    parts.append(x[:,b[-1]:])
    return np.concatenate(parts,axis=1),dict(order=" ".join(str(i+1) for i in order),roles=roles,target=round(target*rate))
