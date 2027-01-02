//! Freeze: plays a track from a render of its clips, instrument and inserts, so its plugins stop
//! using the processor. The fader, pan, mute and sends stay live. Changing anything that was
//! rendered unfreezes the track in the same undo step ([`settle`]).

use crate::cmd::{bad, tracks_required};
use crate::{Engine, Result};
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_mix::{
    FreezeError, FreezeRender, can_freeze, freeze_feeds, frozen_source, has_render, same_freeze, set_frozen_late, set_frozen_source,
};
use soundcraft_model::{FileFormat, Session, SourceId, Track, TrackId};
use std::collections::BTreeSet;
use std::sync::Arc;

const FREEZE: &str = "track.freeze";

/// A track's rendered audio, and how late the sound in it is ([`FreezeRender::late`]).
type Render = (TrackId, Vec<Vec<f32>>, Option<usize>);

/// What `track.freeze` renders, some blocks at a time, before anything is changed. The app renders
/// it behind a progress window and hands it over with [`Engine::offer_freeze`]; the command renders
/// it itself when it was given none.
pub struct FreezeJob {
    session: Arc<Session>,
    asked: Vec<TrackId>,
    todo: Vec<TrackId>,
    current: Option<FreezeRender>,
    done: Vec<Render>,
}

/// Every track a [`FreezeJob`] was asked for, rendered.
pub struct RenderedFreeze {
    session: Arc<Session>,
    asked: Vec<TrackId>,
    tracks: Vec<Render>,
}

impl RenderedFreeze {
    /// The tracks it was asked for, the empty ones too.
    pub fn asked(&self) -> &[TrackId] {
        &self.asked
    }
}

impl FreezeJob {
    /// The render `track.freeze` needs for `p`, or `None` when it needs none (it unfreezes, or
    /// every track is frozen already).
    pub fn new(e: &Engine, p: &Value) -> Result<Option<FreezeJob>> {
        let (tracks, freeze) = asked(e, p)?;
        if !freeze {
            return Ok(None);
        }
        let s = e.session();
        let mut todo = Vec::new();
        for t in tracks.iter().filter_map(|t| s.track(*t)).filter(|t| !has_render(s, t)) {
            if can_freeze(t) {
                check_audio(s, t.id)?;
                todo.push(t.id);
            } else if tracks.len() == 1 {
                return Err(bad(FREEZE, format!("`{}` has no sound of its own to freeze", t.name)));
            }
        }
        let asked = todo.clone();
        // The last one is taken first.
        todo.reverse();
        Ok((!todo.is_empty()).then(|| FreezeJob { session: e.session_arc(), asked, todo, current: None, done: Vec::new() }))
    }

    /// The name of the track being rendered.
    pub fn track_name(&self) -> &str {
        let id = self.current.as_ref().map(FreezeRender::track).or(self.todo.last().copied());
        id.and_then(|id| self.session.track(id)).map_or("", |t| t.name.as_str())
    }

    /// How far the whole job is, 0 to 1.
    pub fn progress(&self) -> f32 {
        let all = self.done.len() + self.todo.len() + usize::from(self.current.is_some());
        (self.done.len() as f32 + self.current.as_ref().map_or(0.0, FreezeRender::progress)) / all.max(1) as f32
    }

    /// Renders while `more` says so. What was rendered once all of it is.
    pub fn step(&mut self, mut more: impl FnMut() -> bool) -> Result<Option<RenderedFreeze>> {
        loop {
            let Some(render) = &mut self.current else {
                let Some(id) = self.todo.pop() else {
                    let tracks = std::mem::take(&mut self.done);
                    if tracks.is_empty() {
                        return Err(bad(FREEZE, "there is nothing on these tracks to freeze"));
                    }
                    return Ok(Some(RenderedFreeze { session: Arc::clone(&self.session), asked: self.asked.clone(), tracks }));
                };
                match FreezeRender::new(&self.session, id) {
                    Ok(render) => self.current = Some(render),
                    // An empty track among others is left as it is.
                    Err(FreezeError::Empty) if self.asked.len() > 1 => {}
                    Err(why) => return Err(self.refused(id, why)),
                }
                if !more() {
                    return Ok(None);
                }
                continue;
            };
            let id = render.track();
            let audio = match render.step(&mut more) {
                Ok(Some(audio)) => audio,
                Ok(None) => return Ok(None),
                Err(why) => return Err(self.refused(id, why)),
            };
            if render.read_failed() {
                return Err(bad(FREEZE, format!("an audio file `{}` plays could not be read", self.name(id))));
            }
            // Its sound would be missing from the render, and stay missing once the plugin works.
            if let Some((track, plugin)) = render.plugin_left_out().map(|(t, id)| (t, id.to_string())) {
                return Err(bad(FREEZE, format!("the plugin `{plugin}` on `{}` isn't working, so the freeze would leave it out", self.name(track))));
            }
            let late = render.late();
            self.current = None;
            self.done.push((id, audio, late));
        }
    }

    fn name(&self, id: TrackId) -> &str {
        self.session.track(id).map_or("", |t| t.name.as_str())
    }

    fn refused(&self, id: TrackId, why: FreezeError) -> crate::EngineError {
        let name = self.name(id);
        bad(
            FREEZE,
            match why {
                FreezeError::Empty => format!("there is nothing on `{name}` to freeze"),
                FreezeError::TooLong => format!("`{name}` is too long to freeze within the offline render limit"),
            },
        )
    }
}

/// `track.freeze` parameters with the `value` they stand for now: reading a plugin's state can
/// unfreeze a track, and a switch must not turn into its opposite by that.
pub fn with_value(e: &Engine, mut p: Value) -> Value {
    if let (Ok((_, freeze)), Some(o)) = (asked(e, &p), p.as_object_mut()) {
        o.insert("value".into(), json!(freeze));
    }
    p
}

/// The tracks whose plugins only the render `track.freeze` makes for `p` holds the sound of: those it
/// renders and what feeds them, but none another freeze plays. Empty when it unfreezes.
pub fn renders_anew(e: &Engine, p: &Value) -> Vec<TrackId> {
    let Ok((tracks, true)) = asked(e, p) else { return Vec::new() };
    let s = e.session();
    let held = held(s, |t| has_render(s, t));
    let todo = tracks.iter().filter_map(|t| s.track(*t)).filter(|t| can_freeze(t) && !has_render(s, t));
    todo.flat_map(|t| heard(s, t.id)).filter(|t| !held.contains(t)).collect()
}

/// The tracks whose plugins `track.freeze` plays to make its renders for `p`: those it renders and
/// what feeds them, but for the ones that play a render themselves. Empty when it unfreezes.
pub fn plays_plugins_of(e: &Engine, p: &Value) -> Vec<TrackId> {
    let Ok((tracks, true)) = asked(e, p) else { return Vec::new() };
    let s = e.session();
    let live = |t: &TrackId| s.track(*t).is_some_and(|t| !has_render(s, t));
    let todo = tracks.into_iter().filter(|t| s.track(*t).is_some_and(can_freeze)).filter(live);
    todo.flat_map(|t| heard(s, t)).filter(live).collect()
}

/// `track` and what feeds it.
fn heard(s: &Session, track: TrackId) -> impl Iterator<Item = TrackId> {
    std::iter::once(track).chain(freeze_feeds(s, track))
}

/// Whether what `track` plays has the very same audio in `a` and `b`. Undo gives a source's number
/// back, so other audio can have it by now.
fn same_audio(a: &Session, b: &Session, track: TrackId) -> bool {
    let played = heard(a, track).filter_map(|t| a.track(t)).flat_map(|t| {
        let clips = t.clips().iter().filter_map(|c| c.source());
        clips.chain(crate::plugin_sources(t)).chain(frozen_source(a, t))
    });
    played.into_iter().all(|id| match (a.pool.get(id), b.pool.get(id)) {
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        (x, y) => x.is_none() && y.is_none(),
    })
}

/// The tracks a freeze holds the sound of: the frozen ones and what feeds them.
pub(crate) fn held(s: &Session, is_frozen: impl Fn(&Track) -> bool) -> BTreeSet<TrackId> {
    s.tracks.iter().filter(|t| is_frozen(t)).flat_map(|t| heard(s, t.id)).collect()
}

/// The tracks `track.freeze` names, and whether it freezes or unfreezes them.
fn asked(e: &Engine, p: &Value) -> Result<(Vec<TrackId>, bool)> {
    let tracks = tracks_required(e, FREEZE, p)?;
    let s = e.session();
    let frozen = tracks.iter().filter_map(|t| s.track(*t)).filter(|t| can_freeze(t)).all(|t| has_render(s, t));
    let any = tracks.iter().filter_map(|t| s.track(*t)).any(|t| t.frozen);
    Ok((tracks, p.get("value").and_then(Value::as_bool).unwrap_or(!(frozen && any))))
}

/// A clip, a sampler or a reverb whose file is missing would be frozen as silence.
fn check_audio(s: &Session, track: TrackId) -> Result<()> {
    // (what feeds it and is frozen plays its render)
    let played = || heard(s, track).filter_map(|t| s.track(t)).filter(|t| t.id == track || !has_render(s, t));
    for c in played().flat_map(|t| t.clips()).filter(|c| !c.muted) {
        if c.source().is_some_and(|source| s.pool.get(source).is_none()) {
            return Err(bad(FREEZE, format!("audio unavailable for clip `{}`", c.name)));
        }
    }
    for t in played() {
        if crate::track_plugins(t).any(|i| i.active && !i.bypass && i.sample.is_some_and(|source| s.pool.get(source).is_none())) {
            return Err(bad(FREEZE, format!("audio unavailable for a plugin on `{}`", t.name)));
        }
    }
    Ok(())
}

pub(crate) fn command(e: &mut Engine, p: &Value) -> Result<Value> {
    let offered = e.frozen.take();
    let (tracks, freeze) = asked(e, p)?;
    if !freeze {
        let s = e.session_mut();
        for t in &tracks {
            if let Some(source) = set_frozen_source(s, *t, None) {
                drop_source(s, source);
            }
        }
        return Ok(json!({"value": false, "tracks": tracks}));
    }
    let Some(mut job) = FreezeJob::new(e, p)? else { return Ok(json!({"value": true, "tracks": []})) };
    let fits = |r: &RenderedFreeze| {
        r.asked == job.asked && job.asked.iter().all(|id| same_freeze(&r.session, e.session(), *id) && same_audio(&r.session, e.session(), *id))
    };
    let rendered = match offered {
        Some(r) if fits(&r) => r,
        // Rendering it all again here would hold up the window the render was made behind.
        Some(_) => return Err(bad(FREEZE, "something changed while it was rendering, so nothing was frozen: freeze it again")),
        None => loop {
            if let Some(r) = job.step(|| true)? {
                break r;
            }
        },
    };
    let mut frozen = Vec::new();
    let s = e.session_mut();
    for (id, channels, late) in rendered.tracks {
        let Some(name) = s.track(id).map(|t| format!("{}_frozen.wav", t.name)) else { continue };
        let source = crate::io::add_source(s, &name, AudioBuffer { sample_rate: s.sample_rate.hz(), channels }, None, FileFormat::Wav);
        // A render whose file was gone is replaced.
        if let Some(old) = set_frozen_source(s, id, Some(source)) {
            drop_source(s, old);
        }
        set_frozen_late(s, id, late);
        frozen.push(id);
    }
    Ok(json!({"value": true, "tracks": frozen}))
}

/// Takes the audio of a freeze out of the session, unless something else plays it too: a clip, a plugin,
/// or the room tone. (The clipboard keeps the audio of the clips copied to it itself.)
fn drop_source(s: &mut Session, source: SourceId) {
    let used = s.clips_using(source).next().is_some()
        || s.tracks.iter().any(|t| frozen_source(s, t) == Some(source) || crate::plugin_sources(t).any(|id| id == source))
        || s.room_tone.is_some_and(|r| r.source == source);
    if !used {
        s.sources.retain(|f| f.id != source);
        s.pool.remove(source);
        s.edit.selected_sources.retain(|f| *f != source);
    }
}

/// The plugin in `slot` of `track`.
pub(crate) fn plugin(s: &Session, track: TrackId, slot: usize) -> Option<&soundcraft_model::Insert> {
    let t = s.track(track)?;
    if slot == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() }
}

fn plugin_mut(s: &mut Session, track: TrackId, slot: usize) -> Option<&mut soundcraft_model::Insert> {
    let t = s.track_mut(track)?;
    if slot == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_mut() } else { t.mixer.inserts.get_mut(slot)?.as_mut() }
}

/// Makes the plugin in `slot` of `track` in `s` one that no other is the same as.
pub(crate) fn forget_plugin(s: &mut Session, track: TrackId, slot: usize) {
    if let Some(plugin) = plugin_mut(s, track, slot) {
        plugin.plugin.clear();
    }
}

/// Gives the plugin in `slot` of `track` in `s` what `from` stores for the same plugin there.
pub(crate) fn take_plugin(s: &mut Session, from: &Session, track: TrackId, slot: usize) {
    if let (Some(to), Some(from)) = (plugin_mut(s, track, slot), plugin(from, track, slot))
        && to.plugin == from.plugin
    {
        (to.state, to.own_params, to.params) = (from.state.clone(), from.own_params.clone(), from.params.clone());
    }
}

/// The tracks the session keeps a frozen source for, frozen or not.
fn kept(s: &Session) -> BTreeSet<TrackId> {
    let named = s.edit.values.range("freeze.".to_string()..).map(|(k, _)| k).take_while(|k| k.starts_with("freeze."));
    named.filter_map(|k| k.strip_prefix("freeze.")?.strip_suffix(".source")?.parse().ok().map(TrackId)).collect()
}

/// Unfreezes the tracks of `doc` whose render no longer is what they would play: something in it
/// changed since `before`, or it is gone (a copied track has none, and earlier versions only set
/// the mark). Returns the names of those that had one.
pub(crate) fn settle(before: Option<&Session>, doc: &mut Arc<Session>) -> Vec<String> {
    let kept = kept(doc);
    let mut names = Vec::new();
    let mut thaw = Vec::new();
    for t in doc.tracks.iter().filter(|t| t.frozen) {
        let source = frozen_source(doc, t).filter(|id| doc.source(*id).is_some());
        let was = before.filter(|b| b.track(t.id).is_some_and(|t| t.frozen));
        if source.is_none() || was.is_some_and(|b| !same_freeze(b, doc, t.id)) {
            thaw.push(t.id);
            if was.is_some() {
                names.push(t.name.clone());
            }
        }
    }
    let gone = kept.iter().filter(|id| doc.track(**id).is_none_or(|t| !t.frozen)).copied().collect::<Vec<_>>();
    if thaw.is_empty() && gone.is_empty() {
        return names;
    }
    let s = Arc::make_mut(doc);
    for id in thaw {
        if let Some(source) = set_frozen_source(s, id, None) {
            drop_source(s, source);
        }
    }
    for id in gone {
        let key = format!("freeze.{}.source", id.0);
        if let Some(source) = s.edit.values.remove(&key) {
            drop_source(s, SourceId(source as u64));
        }
        set_frozen_late(s, id, Some(0));
    }
    names
}
