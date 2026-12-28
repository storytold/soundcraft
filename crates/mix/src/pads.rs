//! What the pads of a Daft Mug hold: the session's sources they play, and their names and colours.
//!
//! An [`Insert`] names one source at most ([`Insert::sample`]), so the pads are kept in its
//! [`Insert::state`], as text: a line that says what it is, then one for each pad that holds
//! something. The sources can be read without allocating, which the audio thread does.

use crate::midi::PoolSample;
use crate::strip::Strip;
use soundcraft_dsp::SampleSource;
use soundcraft_dsp::plugins::daft_mug::{INFO, PADS};
use soundcraft_model::{Insert, Session, SourceAudio, SourceId, TrackId};
use std::sync::Arc;

const HEAD: &str = "daft_mug 1";
const FIELDS: usize = 9;

/// The colours the pads have of their own, from the logo: cyan, blue, violet, magenta, pink.
const COLOURS: [u32; PADS] = [
    0x22e4f4, 0x18c4ff, 0x2f9bff, 0x4d6bff, 0x7a5cff, 0xa24dff, 0xc040ff, 0xe030f0, 0xff3fc8, 0xff4da6, 0xff6f9a, 0x36d6c3, 0x59e08a, 0x3ec1ff,
    0x9a6bff, 0xd84dff,
];

/// One pad.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pad {
    /// What it plays.
    pub source: Option<SourceId>,
    /// The sample as it was loaded, when what plays is that at another tempo.
    pub original: Option<SourceId>,
    /// The impulse response of its own reverb.
    pub response: Option<SourceId>,
    pub name: String,
    /// The name was given by hand: another sample keeps it.
    pub renamed: bool,
    /// Its colour, as `0xRRGGBB`, when it is not the pad's own.
    pub colour: Option<u32>,
    /// The sample's own tempo, 0 when it is not known.
    pub bpm: f64,
    /// The tempo it plays at, 0 for its own.
    pub target_bpm: f64,
}

/// The 16 pads of one instrument.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pads(pub [Pad; PADS]);

/// Whether an insert is a Daft Mug.
pub fn has_pads(ins: &Insert) -> bool {
    ins.plugin == INFO.id
}

fn lines(ins: &Insert) -> impl Iterator<Item = (usize, std::str::Split<'_, char>)> {
    let text = ins.state.as_deref().filter(|_| has_pads(ins)).and_then(|t| t.strip_prefix(HEAD)).unwrap_or_default();
    text.lines().filter_map(|l| {
        let mut fields = l.split('\t');
        let pad = fields.next()?.parse::<usize>().ok().filter(|p| *p < PADS)?;
        Some((pad, fields))
    })
}

fn source(field: Option<&str>) -> Option<SourceId> {
    field?.parse().ok().map(SourceId)
}

/// Every source the pads use: what they play, the samples behind another tempo, and the impulse
/// responses. A source two pads use comes twice.
pub fn pad_sources(ins: &Insert) -> impl Iterator<Item = SourceId> + '_ {
    lines(ins).flat_map(|(_, fields)| fields.take(3).filter_map(|f| source(Some(f))))
}

/// Gives every source of the pads the id `other` has for it. Without one the pad goes without it.
pub fn remap_pads(ins: &mut Insert, mut other: impl FnMut(SourceId) -> Option<SourceId>) {
    if pad_sources(ins).next().is_none() {
        return;
    }
    let mut pads = Pads::read(ins);
    for p in &mut pads.0 {
        for s in [&mut p.source, &mut p.original, &mut p.response] {
            *s = s.and_then(&mut other);
        }
        if p.source.is_none() {
            p.source = p.original;
        }
        if p.original.is_none() || p.original == p.source {
            p.original = None;
            p.target_bpm = 0.0;
        }
    }
    pads.write(ins);
}

/// A name as one line of the text can hold it.
fn one_line(name: &str) -> String {
    name.chars().map(|c| if c.is_control() { ' ' } else { c }).take(120).collect::<String>().trim().to_string()
}

impl Pads {
    pub fn read(ins: &Insert) -> Self {
        let mut out = Self::default();
        for (pad, mut fields) in lines(ins) {
            let Some(p) = out.0.get_mut(pad) else { continue };
            p.source = source(fields.next());
            p.original = source(fields.next());
            p.response = source(fields.next());
            p.renamed = fields.next() == Some("1");
            p.colour = fields.next().and_then(|c| u32::from_str_radix(c, 16).ok()).map(|c| c & 0xff_ffff);
            let tempo = |f: Option<&str>| f.and_then(|t| t.parse::<f64>().ok()).filter(|t| (0.0..=400.0).contains(t)).unwrap_or(0.0);
            p.bpm = tempo(fields.next());
            p.target_bpm = tempo(fields.next());
            p.name = fields.next().map(one_line).unwrap_or_default();
        }
        out
    }

    pub fn write(&self, ins: &mut Insert) {
        let id = |s: Option<SourceId>| s.map_or_else(|| "-".to_string(), |s| s.0.to_string());
        let mut text = String::from(HEAD);
        for (i, p) in self.0.iter().enumerate().filter(|(_, p)| **p != Pad::default()) {
            let colour = p.colour.map_or_else(|| "-".to_string(), |c| format!("{c:06x}"));
            let line: [String; FIELDS] = [
                i.to_string(),
                id(p.source),
                id(p.original),
                id(p.response),
                u8::from(p.renamed).to_string(),
                colour,
                p.bpm.to_string(),
                p.target_bpm.to_string(),
                one_line(&p.name),
            ];
            text.push('\n');
            text.push_str(&line.join("\t"));
        }
        ins.state = (text != HEAD).then_some(text);
    }

    pub fn get(&self, pad: usize) -> Option<&Pad> {
        self.0.get(pad)
    }

    /// A pad's colour, as `0xRRGGBB`.
    pub fn colour(&self, pad: usize) -> u32 {
        self.0.get(pad).and_then(|p| p.colour).or_else(|| COLOURS.get(pad).copied()).unwrap_or(0x22e4f4)
    }
}

/// The audio a strip's pads were given: what each plays, and its reverb's response.
pub(crate) type Held = [[Option<Arc<SourceAudio>>; 2]; PADS];

/// Hands a strip's Daft Mug the audio of its pads that changed. Missing media plays nothing.
pub(crate) fn sync_pads(strip: &mut Strip, want: Option<&Insert>, s: &Session, track: TrackId) {
    let Some(want) = want.filter(|i| has_pads(i)) else {
        if strip.pads.iter().flatten().any(Option::is_some) {
            strip.pads = Held::default();
        }
        return;
    };
    let Some(inst) = strip.instrument.as_mut() else { return };
    inst.plugin.set_track(track.0);
    let mut now: [[Option<SourceId>; 2]; PADS] = Default::default();
    for (pad, mut fields) in lines(want) {
        if let Some(n) = now.get_mut(pad) {
            let plays = source(fields.next());
            *n = [plays, source(fields.nth(1))];
        }
    }
    for (pad, (held, now)) in strip.pads.iter_mut().zip(now).enumerate() {
        for (k, (held, now)) in held.iter_mut().zip(now).enumerate() {
            let audio = now.and_then(|id| s.pool.get(id));
            let same = match (held.as_ref(), audio) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            if same {
                continue;
            }
            let shared = audio.map(|a| Arc::new(PoolSample(Arc::clone(a))) as Arc<dyn SampleSource>);
            let _ = if k == 0 { inst.plugin.set_pad(pad, shared) } else { inst.plugin.set_pad_response(pad, shared) };
            *held = audio.cloned();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pads_come_back_as_they_were_written() {
        let mut ins = Insert::new(INFO.id);
        assert_eq!(Pads::read(&ins), Pads::default());
        let mut pads = Pads::default();
        pads.0[0] = Pad { source: Some(SourceId(7)), name: "Kick\theavy\n".into(), renamed: true, ..Pad::default() };
        pads.0[15] = Pad {
            source: Some(SourceId(9)),
            original: Some(SourceId(8)),
            response: Some(SourceId(12)),
            colour: Some(0x00_12ab),
            bpm: 122.5,
            target_bpm: 128.0,
            ..Pad::default()
        };
        pads.write(&mut ins);
        pads.0[0].name = "Kick heavy".into();
        assert_eq!(Pads::read(&ins), pads);
        assert_eq!(pad_sources(&ins).map(|s| s.0).collect::<Vec<_>>(), [7, 9, 8, 12]);
        assert_eq!((pads.colour(0), pads.colour(15)), (0x22e4f4, 0x12ab));

        // Another session: 7 is 70, the stretched copy did not come along, nor the response.
        remap_pads(&mut ins, |s| (s.0 < 9).then_some(SourceId(s.0 * 10)));
        let there = Pads::read(&ins);
        assert_eq!((there.0[0].source, there.0[15].source), (Some(SourceId(70)), Some(SourceId(80))));
        assert_eq!((there.0[15].original, there.0[15].response, there.0[15].target_bpm), (None, None, 0.0));

        Pads::default().write(&mut ins);
        assert_eq!(ins.state, None);
        // Another plugin's state is not ours to read, and neither is nonsense.
        let mut other = Insert::new("sampler");
        other.state = Some("daft_mug 1\n0\t7".into());
        assert_eq!(pad_sources(&other).count(), 0);
        ins.state = Some("daft_mug 1\n99\t1\nx\n3\t-\t4\n".into());
        assert_eq!(pad_sources(&ins).map(|s| s.0).collect::<Vec<_>>(), [4]);
    }
}
