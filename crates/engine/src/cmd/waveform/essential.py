"""Role suggestions combine optional neural foreground estimates and signal features."""
def process(x, rate, p):
    sample = x[:, :min(x.shape[1], rate*12)]
    rms = lambda y: float(np.sqrt(np.mean(y*y)+1e-14))
    loud = rms(sample)
    if loud < 1e-6 and (p.get("role","Auto")=="Auto" or rms(x)<1e-6):
        raise ValueError("Select audible material")
    block = min(sample.shape[1], int(.05*rate))
    levels = np.sqrt((sample[:, :sample.shape[1]//block*block].reshape(len(sample),-1,block)**2).mean(axis=(0,2)))
    gaps = float(np.mean(levels<loud*.12))
    crest = float(abs(sample).max()/loud)
    role = p.get("role","Auto")
    if role=="Auto":
        speech = rms(foreground(sample,rate))/loud
        if speech>.46:
            role = "Podcast" if gaps>.33 else "Dialogue" if gaps>.11 else "Vocals"
        elif crest>8 or gaps>.5:
            role = "Effects"
        elif levels.std()<loud*.22:
            role = "Ambience"
        else:
            role = "Music"
    goals = {"Dialogue":(-18,90,.9),"Podcast":(-16,85,1.),"Music":(-18,32,1.1),
             "Effects":(-19,45,1.15),"Ambience":(-28,50,1.35),"Vocals":(-19,75,1.)}
    target,cut,width = goals[role]
    y = signal.sosfilt(signal.butter(2,cut,"highpass",fs=rate,output="sos"),x)
    if role in ("Dialogue","Podcast","Vocals"):
        y += .22*signal.sosfilt(signal.butter(2,[1500,min(3800,rate*.44)],"bandpass",fs=rate,output="sos"),y)
        if role=="Podcast":
            y *= np.clip(abs(y)/.008,.45,1)
    if len(x)==2:
        mid = y.mean(axis=0)
        y = mid+(y-mid)*width
    gain = min(5.,10**(target/20)/rms(y))
    y = np.tanh(gain*y)
    amount = number(p,"amount",.8)
    return amount*y+(1-amount)*x,dict(role=role,gaps=gaps,crest=crest)
