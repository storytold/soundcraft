//! Speech to text (gaps G-18): transcribe clips with craft-asr's local recognisers, and list,
//! download and remove the speech models they run on.
//!
//! Recognition runs on this machine; the audio never leaves it. A model is downloaded only by
//! `transcript.download_model`, which hosts run after showing the size, source and licence that
//! `transcript.models` reports: running the command is the consent. Without the `whisper` feature
//! the commands still list the catalogue and say that this build cannot transcribe.
//!
//! This first step returns the words; it does not store them in the session yet.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use craft_asr::transcribe::{self as asr, Options, Transcriber, models};
use serde_json::{Value, json};
use soundcraft_model::{ClipContent, ClipId, TrackId};

use super::{CommandSpec, always, bad, clip_ids_param, str_param};
use crate::{Engine, Result, cmd};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            query "transcript.models",
            "Speech Models",
            [],
            None,
            "{} — the speech models this build knows, each with id, name, multilingual, description, size (bytes), license, license_url, author, source and installed (null when its files are outside the folders an agent may read; `reason` says so); `default` is the one used when none is named, `dir` the folder they are kept in, and `transcribe` and `download` say whether this build can run and fetch them",
            always,
            list_models
        ),
        cmd!(
            noundo "transcript.download_model",
            "Download Speech Model",
            [],
            None,
            "{model?: 'whisper-base'} — downloads the model into the speech-model folder, checking each file's size and SHA-256; show its size, source and licence (transcript.models) before running this",
            always,
            download_model
        ),
        cmd!(
            noundo "transcript.remove_model",
            "Remove Speech Model",
            [],
            None,
            "{model?: 'whisper-base'} — deletes a downloaded model's files (only the catalogue's own files, and what a download that was cut off left of them)",
            always,
            remove_model
        ),
        cmd!(
            query "transcript.clips",
            "Transcribe Clips",
            [],
            None,
            "{clips?: [ids], clip?: id, model?: 'whisper-base', language?: 'en'} (default: the selected clips) — the words spoken in each audio clip as heard (gain and fades applied), with start and end in session samples; changes nothing",
            always,
            transcribe_clips
        ),
    ]
}

/// The speech-model folder: the engine's [`Engine::speech_models`], set by the app from its
/// settings folder.
fn models_dir(e: &Engine, cmd: &str) -> Result<PathBuf> {
    e.speech_models.clone().ok_or_else(|| bad(cmd, "no folder for speech models (the app has no settings folder)"))
}

/// May the catalogue files of `m` in `dir` be read? Each file is checked, not only the folder, so a
/// link inside it cannot lead outside the automation read roots.
fn check_model_read(dir: &Path, m: &models::ModelInfo) -> std::result::Result<(), String> {
    let folder = models::model_dir(dir, m);
    m.files.iter().try_for_each(|f| crate::file_access::check_read(folder.join(f.name)))
}

/// The file craft-asr keeps locked in a model's folder for as long as a download runs there.
const DOWNLOAD_LOCK: &str = ".craft-asr-install.lock";

/// Is `name` one of the temporary files craft-asr downloads `m` through: `.<file>.<process>.<n>.part`
/// for a model file, `.manifest.json.<process>.<n>.tmp` for the record of where they came from? It
/// removes them itself unless the app is closed or killed meanwhile.
fn is_leftover(m: &models::ModelInfo, name: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let temporary = |base: &str, suffix: &str| {
        name.strip_prefix('.')
            .and_then(|n| n.strip_prefix(base))
            .and_then(|n| n.strip_prefix('.'))
            .and_then(|n| n.strip_suffix(suffix))
            .and_then(|n| n.split_once('.'))
            .is_some_and(|(process, n)| number(process) && number(n))
    };
    m.files.iter().any(|f| temporary(f.name, ".part")) || temporary("manifest.json", ".tmp")
}

/// Delete what downloads of `m` that were cut off left in `dir`, unless one is running there now.
/// Returns the bytes freed.
fn clear_leftovers(dir: &Path, m: &models::ModelInfo) -> Result<u64> {
    crate::io::remove_leftovers(&models::model_dir(dir, m), DOWNLOAD_LOCK, |name| is_leftover(m, name))
}

fn model_param(cmd: &str, p: &Value) -> Result<&'static models::ModelInfo> {
    let id = str_param(p, "model").unwrap_or(models::DEFAULT_MODEL);
    models::find(id).ok_or_else(|| bad(cmd, format!("unknown speech model `{id}` (transcript.models lists them)")))
}

fn list_models(e: &mut Engine, _: &Value) -> Result<Value> {
    Ok(model_list(e.speech_models.clone()))
}

/// What `transcript.models` reports for the speech-model folder `dir`. Whether a model is installed
/// is found by reading and hashing its files, which takes a while for models of hundreds of MB, so
/// the app calls this on a thread of its own rather than through the command.
pub fn model_list(dir: Option<PathBuf>) -> Value {
    let list: Vec<Value> = models::catalogue()
        .iter()
        .map(|m| {
            // outside the read roots nothing was looked at: say that, not that the model is missing
            let refused = dir.as_deref().and_then(|d| check_model_read(d, m).err());
            let installed = refused.is_none().then(|| dir.as_deref().is_some_and(|d| models::installed(d, m)));
            json!({
                "id": m.id,
                "name": m.name,
                "multilingual": m.multilingual,
                "description": m.description,
                "size": m.size(),
                "license": m.license,
                "license_url": m.license_url,
                "author": m.author,
                "source": m.source,
                "installed": installed,
                "reason": refused,
            })
        })
        .collect();
    json!({
        "models": list,
        "default": models::DEFAULT_MODEL,
        "transcribe": asr::available(),
        "download": cfg!(feature = "speech-download"),
        "dir": dir.map(|d| d.to_string_lossy().into_owned()),
    })
}

fn download_model(e: &mut Engine, p: &Value) -> Result<Value> {
    download_job(e, p)?.run()
}

/// A model download checked on the caller's thread and run on any thread (the app runs it on its
/// own, so the window keeps drawing): what `transcript.download_model` does.
pub struct DownloadJob {
    dir: PathBuf,
    model: &'static models::ModelInfo,
    /// Thousandths of the model's bytes present and verified.
    done: AtomicU32,
}

/// The download `transcript.download_model` runs for `p`, after the automation-root checks.
pub fn download_job(e: &Engine, p: &Value) -> Result<DownloadJob> {
    let cmd = "transcript.download_model";
    let m = model_param(cmd, p)?;
    let dir = models_dir(e, cmd)?;
    // the download reads and writes there itself, so the automation roots are checked first
    crate::file_access::check_write(models::model_dir(&dir, m)).map_err(|err| bad(cmd, err))?;
    check_model_read(&dir, m).map_err(|err| bad(cmd, err))?;
    Ok(DownloadJob { dir, model: m, done: AtomicU32::new(0) })
}

impl DownloadJob {
    /// The model's name, such as "Whisper Base".
    pub fn name(&self) -> &'static str {
        self.model.name
    }

    /// How much of the model is present and verified, 0 to 1.
    pub fn progress(&self) -> f32 {
        self.done.load(Ordering::Relaxed) as f32 / 1000.0
    }

    /// Fetch the files that are missing. `size` is the model's size on disk, not what this call
    /// transferred: files already there and verified are kept, not fetched again.
    pub fn run(&self) -> Result<Value> {
        let (cmd, m) = ("transcript.download_model", self.model);
        // every file may be there without the record of where they came from, which an interrupted
        // download does not leave: a build that can download then runs the download again, which
        // verifies the files without fetching them and writes the record
        let recorded = !cfg!(feature = "speech-download") || crate::io::file_found(models::model_dir(&self.dir, m).join("manifest.json"));
        if !recorded || !models::installed(&self.dir, m) {
            clear_leftovers(&self.dir, m).map_err(|err| bad(cmd, err.to_string()))?;
            fetch(&self.dir, m, &mut |done, total| {
                let part = (done.min(total) * 1000).checked_div(total).unwrap_or(0) as u32;
                self.done.store(part, Ordering::Relaxed);
            })
            .map_err(|err| bad(cmd, format!("{}: {err}", m.name)))?;
        }
        // removed or changed by another program meanwhile: not a success
        if !models::installed(&self.dir, m) {
            return Err(bad(cmd, format!("{}: its files were removed or changed during the download; download it again", m.name)));
        }
        self.done.store(1000, Ordering::Relaxed);
        Ok(json!({"model": m.id, "installed": true, "size": m.size()}))
    }
}

/// Download the missing files of `m` into `dir`, reporting bytes present and verified.
#[cfg(feature = "speech-download")]
fn fetch(dir: &Path, m: &models::ModelInfo, progress: &mut dyn FnMut(u64, u64)) -> std::result::Result<(), String> {
    let manifest = m.manifest();
    let mut consent = craft_asr::Consent::new();
    // running the command is the consent: the host showed the size, source and licence first
    consent.accept(&manifest).map_err(|err| err.to_string())?;
    craft_asr::download_with(&consent, &manifest, &models::model_dir(dir, m), &craft_asr::HttpTransport::new(), progress)
        .map_err(|err| err.to_string())
}

#[cfg(not(feature = "speech-download"))]
fn fetch(_: &Path, _: &models::ModelInfo, _: &mut dyn FnMut(u64, u64)) -> std::result::Result<(), String> {
    Err("model downloads are not available in this build (built without the `speech-download` feature)".into())
}

fn remove_model(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "transcript.remove_model";
    let m = model_param(cmd, p)?;
    let models_dir = models_dir(e, cmd)?;
    let dir = models::model_dir(&models_dir, m);
    let left = clear_leftovers(&models_dir, m).map_err(|err| bad(cmd, err.to_string()))?;
    // only the catalogue's files and the download's provenance sidecar: nothing else in the folder
    let names: Vec<&str> = m.files.iter().map(|f| f.name).chain(["manifest.json"]).collect();
    let freed = crate::io::remove_named_files(&dir, &names).map_err(|err| bad(cmd, err.to_string()))?;
    Ok(json!({"model": m.id, "freed": freed + left}))
}

/// The recogniser a transcription uses: the engine's own [`Engine::transcriber`] when one is set
/// (tests and agents that bring their own transcript), otherwise a downloaded model, checked and
/// loaded when the job runs.
enum Recogniser {
    Ready(Arc<dyn Transcriber>),
    Load(PathBuf, &'static models::ModelInfo),
}

fn recogniser(e: &Engine, cmd: &str, p: &Value) -> Result<Recogniser> {
    if let Some(t) = &e.transcriber {
        return Ok(Recogniser::Ready(Arc::clone(t)));
    }
    let m = model_param(cmd, p)?;
    let dir = models_dir(e, cmd)?;
    check_model_read(&dir, m).map_err(|err| bad(cmd, err))?;
    if !asr::available() {
        return Err(bad(cmd, "this build cannot transcribe (built without the `whisper` feature)"));
    }
    // whether the model is all there is found by hashing its files: the job does that when it runs
    Ok(Recogniser::Load(dir, m))
}

/// One clip a transcription hears, checked but not rendered yet.
struct Planned {
    id: ClipId,
    track: TrackId,
    /// Where the clip sits on the timeline.
    range: soundcraft_time::Range,
    name: String,
}

/// A transcription checked on the caller's thread and run on any thread, so the app can keep
/// drawing and stop it: what `transcript.clips` does. The run renders each clip as heard from a
/// copy of the session taken when the job was made, so nothing heavy happens on the caller's
/// thread and later edits do not change what is heard.
pub struct TranscribeJob {
    recogniser: Recogniser,
    opts: Options,
    rate: u32,
    session: soundcraft_model::Session,
    clips: Vec<Planned>,
    stop: AtomicBool,
    /// Thousandths of the clips' length heard so far.
    done: AtomicU32,
    /// False while the recogniser hears a clip.
    preparing: AtomicBool,
}

/// The transcription `transcript.clips` runs for `p`: the clips checked (audio, not too long to
/// hear or render) and the recogniser chosen. Rendering waits for [`TranscribeJob::run`].
pub fn transcribe_job(e: &Engine, p: &Value) -> Result<TranscribeJob> {
    let cmd = "transcript.clips";
    let ids: Vec<ClipId> = clip_ids_param(e, p);
    if ids.is_empty() {
        return Err(bad(cmd, "no clips: pass `clips`, or select audio clips"));
    }
    let recogniser = recogniser(e, cmd, p)?;
    let opts = Options { language: str_param(p, "language").map(str::to_string), ..Options::default() };
    let s = e.session();
    let rate = s.sample_rate.hz();
    let mut clips = Vec::new();
    for id in ids {
        let Some((track, clip)) = s.find_clip(id) else {
            return Err(bad(cmd, format!("no clip {}", id.0)));
        };
        if !matches!(clip.content, ClipContent::Audio { .. }) {
            return Err(bad(cmd, format!("clip {} has no audio", id.0)));
        }
        // the recogniser takes at most `MAX_SAMPLES` (an hour) and the resampler drops the rest
        // without a word: refuse a longer clip rather than return part of it as the whole
        let range = clip.range();
        let seconds = (range.end - range.start) as f64 / f64::from(rate);
        if seconds > craft_asr::audio::MAX_SAMPLES as f64 / f64::from(asr::SAMPLE_RATE) {
            return Err(bad(cmd, format!("clip {} ({}) is {:.0} minutes long; transcription takes up to 60", id.0, clip.name, seconds / 60.0)));
        }
        // nor a clip longer than one offline render holds, which would come back cut short too
        let channels = s.track(track).map_or(1, |t| t.channels());
        crate::io::refuse_longer(s, cmd, &clip.name, "transcribe", range.end - range.start, crate::io::render_limit(channels))?;
        clips.push(Planned { id, track, range, name: clip.name.clone() });
    }
    // the audio is shared, not copied: this copies the session's lists, not its sound
    let session = s.clone();
    Ok(TranscribeJob {
        recogniser,
        opts,
        rate,
        session,
        clips,
        stop: AtomicBool::new(false),
        done: AtomicU32::new(0),
        preparing: AtomicBool::new(true),
    })
}

impl TranscribeJob {
    /// How many clips it transcribes.
    pub fn clip_count(&self) -> usize {
        self.clips.len()
    }

    /// How much of the clips has been heard, 0 to 1.
    pub fn progress(&self) -> f32 {
        self.done.load(Ordering::Relaxed) as f32 / 1000.0
    }

    /// True while the job checks and loads the model or renders the next clip: [`Self::progress`]
    /// counts what was heard, so it stands still until the recogniser starts on the clip.
    pub fn preparing(&self) -> bool {
        self.preparing.load(Ordering::Relaxed)
    }

    /// Ask a running job to stop; it returns an error saying so.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn stopped(&self) -> Result<()> {
        if self.stop.load(Ordering::Relaxed) { Err(bad("transcript.clips", "stopped")) } else { Ok(()) }
    }

    /// One clip as heard on its track (gain, envelope, fades and clip effects applied), mono at
    /// the recogniser's rate.
    fn prepare(&self, c: &Planned) -> Result<Vec<f32>> {
        // only this clip: one overlapping it on the track (clip-group import allows that) would be
        // mixed in and its words given to this clip
        let mut alone = self.session.clone();
        if let Some(pl) = alone.track_mut(c.track).and_then(|t| t.playlist_mut()) {
            pl.clips.retain(|x| x.id == c.id);
        }
        let audio = crate::io::render_track_checked(&alone, c.track, c.range, &c.name, soundcraft_mix::render_clips)?;
        self.stopped()?;
        let mono = asr::downmix(&audio);
        drop(audio);
        Ok(craft_asr::audio::resample_linear(&mono, self.rate, asr::SAMPLE_RATE))
    }

    /// Hear every clip: the words of each, start and end in session samples. Checks the model's
    /// files, renders each clip and listens to it, stopping between steps when asked.
    pub fn run(&self) -> Result<Value> {
        let cmd = "transcript.clips";
        let t = match &self.recogniser {
            Recogniser::Ready(t) => Arc::clone(t),
            Recogniser::Load(dir, m) => {
                if !models::installed(dir, m) {
                    return Err(bad(cmd, format!("{} is not downloaded yet (transcript.download_model)", m.name)));
                }
                self.stopped()?;
                asr::load(dir, m.id).map_err(|err| bad(cmd, err.to_string()))?
            }
        };
        let total = self.clips.iter().map(|c| (c.range.end - c.range.start).max(1) as f64).sum::<f64>().max(1.0);
        let mut before = 0.0f64;
        let mut out = Vec::new();
        for c in &self.clips {
            self.stopped()?;
            let len = (c.range.end - c.range.start).max(1) as f64;
            self.preparing.store(true, Ordering::Relaxed);
            let speech = self.prepare(c)?;
            self.preparing.store(false, Ordering::Relaxed);
            let mut heard = |part: f32, _: &str| {
                let at = (before + f64::from(part.clamp(0.0, 1.0)) * len) / total;
                self.done.store((at * 1000.0) as u32, Ordering::Relaxed);
                !self.stop.load(Ordering::Relaxed)
            };
            let words = t.transcribe(&speech, &self.opts, &mut heard).map_err(|err| match err {
                asr::SpeechError::Cancelled => bad(cmd, "stopped"),
                err => bad(cmd, format!("clip {}: {err}", c.id.0)),
            })?;
            before += len;
            let at = |tick: craft_time::Tick| c.range.start + ticks_to_samples(tick, self.rate);
            let list: Vec<Value> = words
                .words
                .iter()
                .map(|w| json!({"text": w.text, "start": at(w.start), "end": at(w.end), "confidence": w.confidence, "speaker": w.speaker}))
                .collect();
            out.push(json!({"clip": c.id.0, "track": c.track.0, "language": words.language, "speakers": words.speakers.len(), "words": list}));
        }
        self.done.store(1000, Ordering::Relaxed);
        Ok(json!({"model": t.id(), "clips": out}))
    }
}

fn transcribe_clips(e: &mut Engine, p: &Value) -> Result<Value> {
    transcribe_job(e, p)?.run()
}

/// Media time in ticks as samples at `rate`, rounded to the nearest sample.
fn ticks_to_samples(t: craft_time::Tick, rate: u32) -> i64 {
    let per_second = craft_time::TICKS_PER_SECOND as i128;
    ((t.0 as i128 * rate as i128 + per_second / 2) / per_second) as i64
}

#[cfg(test)]
mod tests;
