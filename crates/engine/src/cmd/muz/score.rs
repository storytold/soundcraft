//! SoundCraft's score-authoring profile of the .muz language. Semantics reference:
//! apage43/muz, docs/language.md (units, patterns, songs); no external runtime or host I/O.
#[cfg(test)]
mod behavior;
mod parse;
mod time;
use std::rc::Rc;
use time::Rat;

const MAX_NOTES: usize = 16_384;
const MAX_WORK: usize = 262_144;
const MAX_TRACKS: usize = 64;
type Res<T> = Result<T, String>;

#[derive(Debug)]
pub(super) struct Score {
    pub tracks: Vec<Voice>,
    pub tempo: Option<f64>,
    pub meter: Option<(u8, u8)>,
}
#[derive(Debug)]
pub(super) struct Voice {
    pub name: String,
    pub preset: String,
    pub notes: Vec<Event>,
    pub span: i64,
}
#[derive(Debug)]
pub(super) struct Event {
    pub tick: i64,
    pub duration: i64,
    pub pitch: u8,
    pub velocity: u8,
}
#[derive(Clone)]
struct Tone {
    at: Rat,
    len: Rat,
    pitch: u8,
    velocity: f64,
}
#[derive(Default, Clone)]
struct Pattern {
    notes: Vec<Tone>,
    span: Rat,
}
impl Default for Rat {
    fn default() -> Self {
        Self::ZERO
    }
}
#[derive(Clone)]
enum Val {
    Bool(bool),
    Num(Rat, bool), // true = score beats, false = scalar
    Str(Rc<str>),
    Pat(Rc<Pattern>),
    List(Rc<[Val]>),
    Record(Rc<[(String, Val)]>),
    Synth(Rc<str>),
    Track(Rc<str>, Rc<Pattern>, Rc<str>),
    Song(Rc<[(String, Val)]>),
}
impl Val {
    fn num(&self) -> Res<Rat> {
        if let Self::Num(x, false) = self { Ok(*x) } else { Err("expected a scalar".into()) }
    }
    fn beats(&self) -> Res<Rat> {
        if let Self::Num(x, _) = self { Ok(*x) } else { Err("expected a beat duration".into()) }
    }
    fn text(&self) -> Res<&str> {
        if let Self::Str(s) = self { Ok(s) } else { Err("expected a quoted string".into()) }
    }
    fn list(&self) -> Res<&[Val]> {
        if let Self::List(v) = self { Ok(v) } else { Err("expected an array".into()) }
    }
    fn pat(&self) -> Res<&Pattern> {
        if let Self::Pat(v) = self { Ok(v) } else { Err("expected a note pattern".into()) }
    }
}
fn arity(args: &[Val], n: usize, name: &str) -> Res<()> {
    if args.len() == n { Ok(()) } else { Err(format!("{name} expects {n} argument(s)")) }
}
fn pitch(name: &str) -> Res<u8> {
    let mut bytes = name.bytes();
    let base = match bytes.next().map(|c| c.to_ascii_uppercase()) {
        Some(b'C') => 0,
        Some(b'D') => 2,
        Some(b'E') => 4,
        Some(b'F') => 5,
        Some(b'G') => 7,
        Some(b'A') => 9,
        Some(b'B') => 11,
        _ => return Err(format!("invalid pitch: {name}")),
    };
    let suffix = &name[1..];
    let rest = suffix.trim_start_matches(['#', 'b']);
    let octave = rest.parse::<i16>().map_err(|_| format!("missing or invalid octave: {name}"))?;
    let accidental = match &suffix[..suffix.len() - rest.len()] {
        "" => 0,
        "#" => 1,
        "##" => 2,
        "b" => -1,
        "bb" => -2,
        _ => return Err(format!("invalid accidental: {name}")),
    };
    midi((i32::from(octave) + 1) * 12 + base + accidental)
}
fn midi(p: i32) -> Res<u8> {
    u8::try_from(p).ok().filter(|v| *v < 128).ok_or_else(|| "pitch outside MIDI 0–127".into())
}
fn positive(n: Rat) -> Res<Rat> {
    if Rat::ZERO.lt(n) { Ok(n) } else { Err("expected a positive duration".into()) }
}
fn duration(s: &str) -> Res<Rat> {
    let v = s.trim_end_matches('.');
    let base = match v {
        "w" => Rat::int(4),
        "h" => Rat::int(2),
        "q" => Rat::ONE,
        "e" => Rat::new(1, 2)?,
        "s" => Rat::new(1, 4)?,
        "t" => Rat::new(1, 8)?,
        n => Rat::parse(n)?,
    };
    let dots = s.len() - v.len();
    if dots > 4 {
        return Err("at most four duration dots".into());
    }
    positive(base.mul(Rat::new((2i128 << dots) - 1, 1i128 << dots)?)?)
}
fn phrase(mut text: &str, budget: &mut Budget) -> Res<Pattern> {
    // Reused strings of whitespace or bar separators still take time to scan.
    budget.spend(text.len().div_ceil(64))?;
    let mut pat = Pattern::default();
    loop {
        text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '|');
        if text.is_empty() {
            break;
        }
        budget.spend(1)?;
        let pitches;
        if let Some(rest) = text.strip_prefix('[') {
            let (chord, end) = rest.split_once(']').ok_or("unclosed phrase chord")?;
            pitches = chord
                .split_whitespace()
                .map(|name| {
                    budget.spend(1)?;
                    pitch(name)
                })
                .collect::<Res<Vec<_>>>()?;
            if pitches.is_empty() {
                return Err("empty chord".into());
            }
            text = end;
        } else {
            let end = text.find(|c: char| c.is_whitespace() || matches!(c, ':' | '|')).unwrap_or(text.len());
            let item = &text[..end];
            pitches = if item == "r" { vec![] } else { vec![pitch(item)?] };
            text = &text[end..];
        }
        let len = if let Some(after) = text.strip_prefix(':') {
            let end = after.find(|c: char| c.is_whitespace() || c == '|').unwrap_or(after.len());
            let v = duration(&after[..end])?;
            text = &after[end..];
            v
        } else {
            Rat::ONE
        };
        if pat.notes.len() + pitches.len() > MAX_NOTES {
            return Err("too many notes in phrase".into());
        }
        for p in pitches {
            pat.notes.push(Tone { at: pat.span, len, pitch: p, velocity: 0.72 });
        }
        pat.span = pat.span.add(len)?;
    }
    Ok(pat)
}
struct Budget(usize);
impl Budget {
    fn spend(&mut self, n: usize) -> Res<()> {
        self.0 = self.0.checked_sub(n.max(1)).ok_or("score expansion budget exceeded")?;
        Ok(())
    }
    fn combine(&mut self, out: &mut Pattern, p: &Pattern, at: Rat) -> Res<()> {
        if out.notes.len() + p.notes.len() > MAX_NOTES {
            return Err("too many expanded notes".into());
        }
        self.spend(p.notes.len())?;
        for n in &p.notes {
            out.notes.push(Tone { at: n.at.add(at)?, ..n.clone() });
        }
        let end = at.add(p.span)?;
        if out.span.lt(end) {
            out.span = end;
        }
        Ok(())
    }
    fn call(&mut self, name: &str, args: &[Val]) -> Res<Val> {
        let val = match (name, args) {
            ("phrase", [s]) => phrase(s.text()?, self)?,
            ("rest", [time]) => {
                let span = time.beats()?;
                span.ticks()?;
                Pattern { span, notes: vec![] }
            }
            ("note", [p, len]) => {
                let len = positive(len.beats()?)?;
                let pitch = match p {
                    Val::Str(s) => pitch(s)?,
                    v => midi(i32::try_from(v.num()?.as_int()?).map_err(|_| "invalid pitch")?)?,
                };
                Pattern { span: len, notes: vec![Tone { at: Rat::ZERO, len, pitch, velocity: 0.72 }] }
            }
            ("seq" | "stack", [v]) => {
                let mut out = Pattern::default();
                for item in v.list()? {
                    let at = if name == "seq" { out.span } else { Rat::ZERO };
                    self.combine(&mut out, item.pat()?, at)?;
                }
                out
            }
            ("synth", [s]) => {
                let preset = s.text()?;
                if preset.trim().is_empty() || preset.len() > 128 {
                    return Err("synth name must be 1–128 bytes".into());
                }
                return Ok(Val::Synth(preset.into()));
            }
            ("track", [s, Val::Pat(p), Val::Synth(preset)]) => {
                let name = s.text()?;
                if name.trim().is_empty() || name.len() > 128 {
                    return Err("track name must be 1–128 bytes".into());
                }
                return Ok(Val::Track(name.into(), p.clone(), preset.clone()));
            }
            ("song", [Val::Record(fields)]) => return Ok(Val::Song(fields.clone())),
            _ => return Err(format!("unsupported function or arguments: {name}")),
        };
        self.spend(val.notes.len())?;
        Ok(Val::Pat(Rc::new(val)))
    }
    fn method(&mut self, v: &Val, name: &str, args: &[Val]) -> Res<Val> {
        arity(
            args,
            match name {
                "slice" => 2,
                "reverse" => 0,
                _ => 1,
            },
            name,
        )?;
        let p = v.pat()?;
        if name == "repeat" {
            let n = args[0].num()?.as_int()?;
            if !(0..=1024).contains(&n) {
                return Err("repeat count outside 0–1024".into());
            }
            let mut out = Pattern::default();
            for _ in 0..n {
                let at = out.span;
                self.combine(&mut out, p, at)?;
            }
            return Ok(Val::Pat(Rc::new(out)));
        }
        if name == "fit" {
            let target = args[0].beats()?;
            target.ticks()?;
            let mut out = Pattern { notes: vec![], span: target };
            if p.notes.is_empty() || target == Rat::ZERO {
                return Ok(Val::Pat(Rc::new(out)));
            }
            positive(p.span)?;
            let mut offset = Rat::ZERO;
            while offset.lt(target) {
                self.spend(p.notes.len())?;
                for n in &p.notes {
                    let at = offset.add(n.at)?;
                    if at.lt(target) {
                        if out.notes.len() >= MAX_NOTES {
                            return Err("too many notes in fitted pattern".into());
                        }
                        let remain = target.sub(at)?;
                        out.notes.push(Tone { at, len: if remain.lt(n.len) { remain } else { n.len }, ..n.clone() });
                    }
                }
                offset = offset.add(p.span)?;
            }
            return Ok(Val::Pat(Rc::new(out)));
        }
        self.spend(p.notes.len())?;
        let mut out = p.clone();
        match name {
            "transpose" => {
                let delta = i32::try_from(args[0].num()?.as_int()?).map_err(|_| "invalid transposition")?;
                for n in &mut out.notes {
                    n.pitch = midi(delta.checked_add(i32::from(n.pitch)).ok_or("pitch overflow")?)?;
                }
            }
            "velocity" => {
                let velocity = args[0].num()?.value();
                if !(0.0..=1.0).contains(&velocity) {
                    return Err("velocity outside 0–1".into());
                }
                for n in &mut out.notes {
                    n.velocity = velocity;
                }
            }
            "gain" => {
                let k = args[0].num()?.value();
                if k < 0.0 {
                    return Err("negative gain".into());
                }
                for n in &mut out.notes {
                    n.velocity = (n.velocity * k).min(1.0);
                }
            }
            "slice" => {
                let (lo, hi) = (args[0].beats()?, args[1].beats()?);
                lo.ticks()?;
                hi.ticks()?;
                if hi.lt(lo) {
                    return Err("inverted slice".into());
                }
                let mut notes = vec![];
                for n in out.notes {
                    let end = n.at.add(n.len)?;
                    if n.at.lt(hi) && lo.lt(end) {
                        let start = if n.at.lt(lo) { lo } else { n.at };
                        let stop = if hi.lt(end) { hi } else { end };
                        if start.lt(stop) {
                            notes.push(Tone { at: start.sub(lo)?, len: stop.sub(start)?, ..n });
                        }
                    }
                }
                out.notes = notes;
                out.span = hi.sub(lo)?;
            }
            "at" => {
                let at = args[0].beats()?;
                at.ticks()?;
                for n in &mut out.notes {
                    n.at = n.at.add(at)?;
                }
                out.span = out.span.add(at)?;
            }
            "stretch" => {
                let k = positive(args[0].num()?)?;
                for n in &mut out.notes {
                    n.at = n.at.mul(k)?;
                    n.len = n.len.mul(k)?;
                }
                out.span = out.span.mul(k)?;
            }
            "reverse" => {
                for n in &mut out.notes {
                    n.at = out.span.sub(n.at.add(n.len)?)?;
                }
            }
            _ => return Err(format!("unsupported pattern method: {name}")),
        }
        Ok(Val::Pat(Rc::new(out)))
    }
}

pub(super) fn compile(source: &str) -> Res<Score> {
    let mut budget = Budget(MAX_WORK);
    let result = parse::program(source, &mut budget)?;
    let mut score = Score { tracks: vec![], tempo: None, meter: None };
    let fields = match result {
        Val::Song(f) => f,
        _ => return Err("finish the score with song({tracks: [...]})".into()),
    };
    for (key, value) in fields.iter() {
        match key.as_str() {
            "title" => {
                value.text()?;
            }
            "tail" => {
                let tail = value.num()?;
                if tail.lt(Rat::ZERO) {
                    return Err("negative audio tail".into());
                }
            } // Audio tails don't extend MIDI regions.
            "tempo" => {
                let x = value.num()?.value();
                if !(5.0..=1000.0).contains(&x) {
                    return Err("tempo outside 5–1000 BPM".into());
                }
                score.tempo = Some(x);
            }
            "meter" => {
                let [n, d] = value.list()? else { return Err("meter needs [numerator, denominator]".into()) };
                let (n, d) = (n.num()?.as_int()?, d.num()?.as_int()?);
                if !(1..=64).contains(&n) || ![1, 2, 4, 8, 16, 32, 64].contains(&d) {
                    return Err("unsupported meter".into());
                }
                score.meter = Some((n as u8, d as u8));
            }
            "tracks" => {
                let tracks = value.list()?;
                if !(1..=MAX_TRACKS).contains(&tracks.len()) {
                    return Err("expected 1–64 tracks".into());
                }
                let mut total = 0;
                for t in tracks {
                    let Val::Track(name, p, preset) = t else { return Err("expected track(name, pattern, synth(preset))".into()) };
                    total += p.notes.len();
                    if total > MAX_NOTES {
                        return Err("score exceeds 16384 notes".into());
                    }
                    let span = p.span.ticks()?;
                    if span == 0 {
                        return Err(format!("track {name} has no duration"));
                    }
                    if score.tracks.iter().any(|v| v.name == name.as_ref()) {
                        return Err(format!("duplicate track: {name}"));
                    }
                    let mut notes = Vec::with_capacity(p.notes.len());
                    for n in &p.notes {
                        let tick = n.at.ticks()?;
                        let duration = n.at.add(n.len)?.ticks()? - tick;
                        if duration <= 0 {
                            return Err("note shorter than MIDI tick resolution".into());
                        }
                        notes.push(Event { tick, duration, pitch: n.pitch, velocity: (n.velocity * 127.).round().clamp(1., 127.) as u8 });
                    }
                    notes.sort_by_key(|n| (n.tick, n.pitch));
                    score.tracks.push(Voice { name: name.to_string(), preset: preset.to_string(), span, notes });
                }
            }
            _ => return Err(format!("unsupported song field: {key}")),
        }
    }
    if score.tracks.is_empty() {
        return Err("song requires tracks".into());
    }
    Ok(score)
}
