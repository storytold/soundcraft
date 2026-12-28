//! The words of recordings, written down by `soundcraft-transcribe` (which the app runs off the UI thread). They belong to the
//! sound file, not to a clip: every clip that plays the same part shows them, wherever it is cut, moved or copied to.

use super::{CommandSpec, bad};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{Clip, ClipContent, ClipId, Session, SourceId};
use soundcraft_time::{Range, Samples};
use std::fmt::Write as _;

/// Words of the file `source`, from `start` to `end` in its samples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaidInFile {
    pub source: SourceId,
    pub start: Samples,
    pub end: Samples,
    pub text: String,
}

/// The longest phrase kept.
const MOST_CHARS: usize = 600;

fn prefix(source: SourceId) -> String {
    format!("transcript.{}.", source.0)
}

/// Kept with the session's other texts, in time order.
fn entry(p: &SaidInFile) -> String {
    format!("{}{:013}.{:013}={}", prefix(p.source), p.start.max(0), p.end.max(0), p.text)
}

fn clean(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line.chars().take(MOST_CHARS).collect()
}

/// Everything written down of `source`, in time order.
pub fn of_source(s: &Session, source: SourceId) -> impl Iterator<Item = SaidInFile> + '_ {
    let prefix = prefix(source);
    s.edit.flags.range(prefix.clone()..).map_while(move |f| {
        let rest = f.strip_prefix(&prefix)?;
        let (times, text) = rest.split_once('=')?;
        let (start, end) = times.split_once('.')?;
        Some(SaidInFile { source, start: start.parse().ok()?, end: end.parse().ok()?, text: text.to_owned() })
    })
}

/// The source of an audio clip, and how its samples lie on the timeline.
struct Along {
    source: SourceId,
    offset: Samples,
    start: Samples,
    stretch: f64,
}

impl Along {
    fn of(clip: &Clip) -> Option<Self> {
        let ClipContent::Audio { source, offset } = &clip.content else { return None };
        let stretch = if clip.stretch > 0.0 { clip.stretch } else { 1.0 };
        Some(Self { source: *source, offset: *offset, start: clip.start, stretch })
    }

    fn to_timeline(&self, at: Samples) -> Samples {
        self.start + ((at - self.offset) as f64 * self.stretch).round() as Samples
    }

    fn to_source(&self, at: Samples) -> Samples {
        self.offset + ((at - self.start) as f64 / self.stretch).round() as Samples
    }
}

/// What `clip` says and when on the timeline, within the clip.
pub fn of_clip(s: &Session, clip: &Clip) -> Vec<(Range, SaidInFile)> {
    let Some(along) = Along::of(clip) else { return Vec::new() };
    of_source(s, along.source)
        .filter_map(|p| {
            let (a, b) = (along.to_timeline(p.start).max(clip.start), along.to_timeline(p.end).min(clip.end()));
            // A phrase cut to a sliver isn't heard.
            let whole = ((p.end - p.start) as f64 * along.stretch).max(1.0);
            ((b - a) as f64 >= whole * 0.25).then(|| (Range::new(a, b), p))
        })
        .collect()
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "clip.transcript_place",
            "Transcribe Clip",
            [],
            None,
            "{clip, phrases: [{start, end, text}]} — keeps the words of a clip, in seconds from its start, in place of those it had there, and shows the Transcription Lane",
            always,
            place
        ),
        cmd!(
            "clip.transcript_edit",
            "Edit Transcription",
            [],
            None,
            "{source, start, text} — corrects the phrase that begins at the sample `start` of `source`; an empty text removes it",
            always,
            edit
        ),
        cmd!(
            query "clip.transcript",
            "Transcription",
            [],
            None,
            "{clips?: [ids]} — the words of the clips (default: the selected ones, or all) in timeline order, as {phrases: [{clip, source, source_start, start, end, text}]}",
            always,
            |e, p| {
                let phrases: Vec<Value> = chosen(e, p).iter().map(|(clip, at, said)| {
                    json!({"clip": clip, "source": said.source, "source_start": said.start, "start": at.start, "end": at.end, "text": said.text})
                }).collect();
                Ok(json!({"phrases": phrases}))
            }
        ),
        cmd!(noundo
            "file.export_transcript",
            "Export Transcription",
            [],
            None,
            "{path, clips?: [ids]} — writes the words of the clips (default: the selected ones, or all): .srt subtitles, .lrc lyrics, or plain text",
            always,
            export
        ),
    ]
}

fn always(_: &Engine) -> std::result::Result<(), String> {
    Ok(())
}

fn place(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "clip.transcript_place";
    let id = p.get("clip").and_then(Value::as_u64).map(ClipId).ok_or_else(|| bad(ID, "`clip` required"))?;
    let rate = e.session().sample_rate.as_f64();
    let clip = e.session().find_clip(id).map(|(_, c)| c.clone()).ok_or_else(|| bad(ID, "that clip is gone"))?;
    let along = Along::of(&clip).ok_or_else(|| bad(ID, "select an audio clip"))?;
    let phrases = p.get("phrases").and_then(Value::as_array).ok_or_else(|| bad(ID, "`phrases` must be a list"))?;
    let seconds = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite() && *x >= 0.0);
    let said: Vec<SaidInFile> = phrases
        .iter()
        .filter_map(|v| {
            let at = |s: f64| along.to_source((clip.start.max(0) + (s * rate).round() as Samples).min(clip.end()));
            let (start, end) = (at(seconds(v, "start")?), at(seconds(v, "end")?));
            let text = clean(v.get("text").and_then(Value::as_str)?);
            (end > start && !text.is_empty()).then_some(SaidInFile { source: along.source, start, end, text })
        })
        .collect();
    let heard = Range::new(along.to_source(clip.start.max(0)), along.to_source(clip.end()));
    let s = e.session_mut();
    let old: Vec<String> = of_source(s, along.source).filter(|p| p.start < heard.end && p.end > heard.start).map(|p| entry(&p)).collect();
    old.iter().for_each(|k| {
        s.edit.flags.remove(k);
    });
    s.edit.flags.extend(said.iter().map(entry));
    s.edit.set_flag("view.track_transcription_lane", true);
    Ok(json!({"phrases": said.len(), "replaced": old.len()}))
}

fn edit(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "clip.transcript_edit";
    let source = p.get("source").and_then(Value::as_u64).map(SourceId).ok_or_else(|| bad(ID, "`source` required"))?;
    let start = p.get("start").and_then(Value::as_i64).ok_or_else(|| bad(ID, "`start` required"))?;
    let text = clean(p.get("text").and_then(Value::as_str).ok_or_else(|| bad(ID, "`text` required"))?);
    let old = of_source(e.session(), source).find(|p| p.start == start).ok_or_else(|| bad(ID, "no phrase begins there"))?;
    let s = e.session_mut();
    s.edit.flags.remove(&entry(&old));
    if !text.is_empty() {
        s.edit.flags.insert(entry(&SaidInFile { text: text.clone(), ..old }));
    }
    Ok(json!({"text": text}))
}

/// The phrases of the clips `p` names, else of the selected ones, else of all, in timeline order.
fn chosen(e: &Engine, p: &Value) -> Vec<(ClipId, Range, SaidInFile)> {
    let s = e.session();
    let asked = super::clip_ids_param(e, p);
    let all = || s.tracks.iter().flat_map(|t| t.clips()).filter(|c| asked.is_empty() || asked.contains(&c.id));
    let mut out: Vec<_> = all().flat_map(|c| of_clip(s, c).into_iter().map(|(at, said)| (c.id, at, said))).collect();
    out.sort_by_key(|(_, at, _)| at.start);
    out
}

/// `h:mm:ss` and thousandths of `seconds`, as subtitles have it.
fn srt_time(seconds: f64) -> String {
    let ms = (seconds * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

fn lrc_time(seconds: f64) -> String {
    let cs = (seconds * 100.0).round() as u64;
    format!("[{:02}:{:02}.{:02}]", cs / 6000, cs / 100 % 60, cs % 100)
}

fn export(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "file.export_transcript";
    let path = p.get("path").and_then(Value::as_str).ok_or_else(|| bad(ID, "`path` required"))?;
    let said = chosen(e, p);
    if said.is_empty() {
        return Err(bad(ID, "nothing was transcribed there"));
    }
    let rate = e.session().sample_rate;
    let kind = std::path::Path::new(path).extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut out = String::new();
    for (i, (_, at, p)) in said.iter().enumerate() {
        let (a, b) = (rate.seconds(at.start), rate.seconds(at.end));
        let _ = match kind.as_str() {
            "srt" => writeln!(out, "{}\n{} --> {}\n{}\n", i + 1, srt_time(a), srt_time(b), p.text),
            "lrc" => writeln!(out, "{}{}", lrc_time(a), p.text),
            _ => writeln!(out, "{}", p.text),
        };
    }
    crate::io::write_file_replacing(path, out.as_bytes())?;
    Ok(json!({"path": path, "phrases": said.len()}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use craft_audio::AudioBuffer;
    use soundcraft_model::{ChannelFormat, TrackKind};

    fn session() -> (Engine, ClipId) {
        let mut e = Engine::default();
        let s = e.session_mut();
        let rate = s.sample_rate.hz();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
        let buf = AudioBuffer { sample_rate: rate, channels: vec![vec![0.1; rate as usize * 20]] };
        let source = crate::io::add_source(s, "vox.wav", buf, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        let hz = i64::from(rate);
        crate::edit::place_clip(s, t, Clip::audio(id, "Vox", source, hz, hz * 4, hz * 10));
        (e, id)
    }

    fn texts(e: &Engine) -> Vec<(f64, f64, String)> {
        let r = e.session().sample_rate;
        chosen(e, &json!({})).into_iter().map(|(_, at, p)| (r.seconds(at.start), r.seconds(at.end), p.text)).collect()
    }

    #[test]
    fn the_words_follow_the_sound_and_not_the_clip() {
        let (mut e, clip) = session();
        let said = json!([{"start": 1.0, "end": 2.0, "text": " Il pleut\nsur = la ville "}, {"start": 6.0, "end": 8.0, "text": "encore"}]);
        e.execute("clip.transcript_place", &json!({"clip": clip.0, "phrases": said})).unwrap();
        let rain = "Il pleut sur = la ville".to_owned();
        assert_eq!(texts(&e), [(5.0, 6.0, rain.clone()), (10.0, 12.0, "encore".into())]);
        assert!(e.session().edit.flag("view.track_transcription_lane"));
        // Moved, then stretched, then trimmed.
        let hz = i64::from(e.session().sample_rate.hz());
        let c = e.session_mut().find_clip_mut(clip).unwrap();
        c.start = 0;
        c.stretch = 2.0;
        c.length = hz * 13;
        assert_eq!(texts(&e), [(2.0, 4.0, rain), (12.0, 13.0, "encore".into())]);
        // Again: what was there is replaced, in one step to undo.
        e.execute("clip.transcript_place", &json!({"clip": clip.0, "phrases": [{"start": 2.0, "end": 3.0, "text": "new"}]})).unwrap();
        assert_eq!(texts(&e).len(), 1);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(texts(&e).len(), 2);
    }

    #[test]
    fn a_phrase_is_corrected_and_written_to_a_file() {
        let (mut e, clip) = session();
        e.execute("clip.transcript_place", &json!({"clip": clip.0, "phrases": [{"start": 1.0, "end": 2.5, "text": "il plu"}]})).unwrap();
        let said = e.execute("clip.transcript", &json!({})).unwrap()["phrases"][0].clone();
        let fix = |text: &str| json!({"source": said["source"], "start": said["source_start"], "text": text});
        e.execute("clip.transcript_edit", &fix("Il pleut")).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut written = |name: &str| {
            let path = dir.path().join(name);
            e.execute("file.export_transcript", &json!({"path": path})).unwrap();
            std::fs::read_to_string(path).unwrap()
        };
        assert_eq!(written("a.srt"), "1\n00:00:05,000 --> 00:00:06,500\nIl pleut\n\n");
        assert_eq!(written("a.lrc"), "[00:05.00]Il pleut\n");
        assert_eq!(written("a.txt"), "Il pleut\n");
        e.execute("clip.transcript_edit", &fix("  ")).unwrap();
        assert!(texts(&e).is_empty());
        assert!(e.execute("file.export_transcript", &json!({"path": "x.txt"})).is_err());
    }
}
