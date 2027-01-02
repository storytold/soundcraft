//! Commands that render a lot of audio, run on a worker thread. [`Engine::work`] takes what such a
//! command needs: the session as it is now, sharing all of its audio. [`Work::run`] runs the command
//! on that copy, off the UI thread, followed and cancelled through a [`Follow`]. The result is handed
//! back with [`Engine::offer_work`] before [`Engine::execute`] runs the command, which then only puts
//! the result in place: Undo, the journal, the CLI, MCP and the control channel see the same command.
//! Until that moment the session is untouched, so a cancel, an error or a crash leaves it as it was.

use crate::clip_effects::ClipEffects;
use crate::dirty::same_document;
use crate::hosted::{self, Ask, HostedRender};
use crate::{Clipboard, Engine, EngineError, Result, find_command, io, panic_message};
use serde_json::Value;
use soundcraft_dsp::follow::Follow;
use soundcraft_model::{AutoParam, AutomationLane, Clip, ClipId, Session, Track, TrackId};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::Sender;

/// The commands that can run this way. They only change the document and the
/// clipboard.
const COMMANDS: [&str; 9] = [
    "audiosuite.process",
    "clip.effects_render",
    "clip.gain_render",
    "edit.consolidate",
    "edit.copy_audio_as_midi",
    "edit.separate_at_transients",
    "edit.strip_silence",
    "track.commit",
    "track.split_into_mono",
];

/// Whether command `id` can run as [`Work`].
pub fn runs_apart(id: &str) -> bool {
    COMMANDS.contains(&id)
}

/// A command to run away from the engine it is for.
#[derive(Debug)]
pub struct Work {
    call: Call,
    /// The file the session is saved as.
    path: Option<String>,
    /// The versions of the session Undo, Redo and the saved file hold: a new file must not take the
    /// name of one they use.
    kept: Vec<Arc<Session>>,
    follow: Arc<Follow>,
    /// Whether it plays a track or a clip through a hosted plugin, and who renders that.
    hosted: bool,
    asks: Option<Sender<Ask>>,
}

/// Which command ran, and on what.
#[derive(Debug)]
struct Call {
    id: String,
    params: Value,
    start: Arc<Session>,
    /// See [`Engine::session_serial`].
    serial: u64,
    copied: Copied,
}

/// The tracks whose fader, pan, sends and automation a command gives to the tracks it makes.
#[derive(Debug, Default)]
struct Copied {
    tracks: Vec<TrackId>,
    /// Their plugins are heard in the new tracks' audio (Commit), not left behind (Split into Mono).
    with_plugins: bool,
}

/// What a [`Work`] made. The files it wrote are removed when it is dropped without being used.
#[derive(Debug)]
pub struct Done {
    call: Call,
    value: Value,
    messages: Vec<String>,
    undo_name: Option<&'static str>,
    /// What the command copied.
    clipboard: Option<Clipboard>,
    // (declared before the files: it holds them open)
    doc: Arc<Session>,
    files: io::RenderedFiles,
}

/// A [`Done`] fitted to the document `base`, waiting for its command.
#[derive(Debug)]
pub(crate) struct Offered {
    base: Arc<Session>,
    done: Done,
}

impl Work {
    /// To see how far it is, and to cancel it.
    pub fn follow(&self) -> Arc<Follow> {
        Arc::clone(&self.follow)
    }

    /// What renders its hosted plugins, for this thread to [step](HostedRender::step) while the command
    /// runs on another. Dropping it stops the command. `None` when it has no such plugins.
    pub fn hosted(&mut self) -> Option<HostedRender> {
        self.hosted.then(|| {
            let (asks, render) = hosted::pair();
            self.asks = Some(asks);
            render
        })
    }

    /// Runs the command. Slow: call it off the UI thread, with the automation roots of whoever
    /// asked for it in force.
    pub fn run(self) -> Result<Done> {
        let Work { call, path, kept, follow, hosted, asks } = self;
        if hosted && asks.is_none() {
            return Err(EngineError::Unsupported("hosted plugins run only on the thread that made them".into()));
        }
        let spec = find_command(&call.id).ok_or_else(|| EngineError::UnknownCommand(call.id.clone()))?;
        let crate::cmd::CommandRun::Immediate(run) = spec.run else {
            return Err(EngineError::Unsupported(format!("`{}` can't run in the background", call.id)));
        };
        let mut e = Engine { path, kept_elsewhere: kept, ..Engine::default() };
        e.doc = Arc::clone(&call.start);
        e.saved = Arc::clone(&call.start);
        let mark = io::begin_rendered();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| follow.watch(|| hosted::asking(asks, || run(&mut e, &call.params)))));
        let files = io::take_rendered(mark);
        let value = match result {
            Ok(Ok(value)) if !follow.is_cancelled() => value,
            other => {
                // Its audio holds the files open: let go of it before they are removed.
                drop(e);
                drop(files);
                return Err(match other {
                    Ok(Ok(_)) => EngineError::Io("cancelled".into()),
                    // (from the thread that renders its hosted plugins)
                    Ok(Err(EngineError::Internal(_, why))) => EngineError::Internal(call.id, why),
                    Ok(Err(err)) => err,
                    Err(p) => EngineError::Internal(call.id, panic_message(&*p)),
                });
            }
        };
        let (messages, undo_name) = (std::mem::take(&mut e.messages), e.undo_name);
        // (the worker's own clipboard was empty before)
        let clipboard = Some(std::mem::take(&mut e.clipboard)).filter(|c| *c != Clipboard::default());
        Ok(Done { call, value, messages, undo_name, clipboard, doc: Arc::clone(&e.doc), files })
    }
}

impl Offered {
    fn is_for(&self, id: &str, params: &Value, doc: &Arc<Session>) -> bool {
        self.done.call.id == id && self.done.call.params == *params && Arc::ptr_eq(&self.base, doc)
    }

    /// Puts the result in `e`, whose document is the one it was fitted to.
    pub(crate) fn place(self, e: &mut Engine) -> Value {
        let Done { value, messages, undo_name, clipboard, doc, files, .. } = self.done;
        if !Arc::ptr_eq(&e.doc, &doc) {
            e.doc = doc;
            e.revision = e.revision.wrapping_add(1);
            e.dirty = true;
        }
        e.undo_name = undo_name;
        if let Some(clipboard) = clipboard {
            e.clipboard = clipboard;
        }
        messages.into_iter().for_each(|m| e.message(m));
        files.keep();
        value
    }
}

impl Engine {
    /// Command `id` as work for another thread. An error is the one [`Engine::execute`] gives when the
    /// command isn't available, or says that it can't run this way.
    pub fn work(&self, id: &str, params: &Value) -> Result<Work> {
        // (as [`Engine::execute`] reads them, so the result is found by the same call)
        let params = &*crate::cmd::without_null_targets(params);
        let spec = find_command(id).ok_or_else(|| EngineError::UnknownCommand(id.to_string()))?;
        if !runs_apart(id) {
            return Err(EngineError::Unsupported(format!("`{id}` can't run in the background")));
        }
        self.check_available(spec, params)?;
        let hosted = match id {
            "track.commit" => crate::cmd::track::commit_runs_hosted_plugins(self, params),
            "audiosuite.process" => crate::cmd::audiosuite::runs_hosted_plugin(params),
            _ => false,
        };
        let copied = match id {
            "track.commit" | "track.split_into_mono" => {
                Copied { tracks: crate::cmd::tracks_required(self, id, params)?, with_plugins: id == "track.commit" }
            }
            _ => Copied::default(),
        };
        Ok(Work {
            call: Call { id: id.to_string(), params: params.clone(), start: self.session_arc(), serial: self.serial, copied },
            path: self.path.clone(),
            kept: self.kept_doc_arcs().map(Arc::clone).collect(),
            follow: Arc::default(),
            hosted,
            asks: None,
        })
    }

    /// Hands over what a [`Work`] made: the next [`Engine::execute`] of the same command puts it in
    /// place instead of running it again. False, dropping it, when the session changed since in a way
    /// it doesn't fit. What the mixer, the automation and the view became meanwhile is kept.
    pub fn offer_work(&mut self, mut done: Done) -> bool {
        self.offered = None;
        if done.call.serial != self.serial {
            return false;
        }
        if Arc::ptr_eq(&done.call.start, &done.doc) {
            // It only read the session.
            done.doc = Arc::clone(&self.doc);
        } else if !Arc::ptr_eq(&done.call.start, &self.doc) {
            match carry_over(&done.call.start, &self.doc, &done.doc, &done.call.copied) {
                Some(doc) => done.doc = Arc::new(doc),
                None => return false,
            }
        }
        self.offered = Some(Offered { base: Arc::clone(&self.doc), done });
        true
    }

    /// Whether a result waits for command `id`, which then only puts it in place. The session must not change before.
    pub fn has_offer(&self, id: &str) -> bool {
        self.offered.as_ref().is_some_and(|o| o.done.call.id == id)
    }

    /// The result offered for this call, if there is one. One for another call or another document is
    /// dropped.
    pub(crate) fn take_offered(&mut self, id: &str, params: &Value) -> Option<Offered> {
        self.offered.take().filter(|o| o.is_for(id, params, &self.doc))
    }
}

/// Moves what `rest` changed in the view and edit settings into `made`, and out of `rest`. The values kept by name are
/// told apart: a render takes away lengths its clip no longer has (one conformed to tempo), and a scroll meanwhile must
/// not cost it for that. `None` when both changed the same thing.
fn carry_edit(start: &soundcraft_model::EditState, rest: &mut soundcraft_model::EditState, made: &mut soundcraft_model::EditState) -> Option<()> {
    let mut values = std::mem::replace(&mut made.values, start.values.clone());
    let now = std::mem::replace(&mut rest.values, start.values.clone());
    for name in start.values.keys().chain(now.keys()) {
        let (was, is) = (start.values.get(name), now.get(name));
        if was == is || values.get(name) == is {
            continue;
        }
        if values.get(name) != was {
            return None;
        }
        match is {
            Some(value) => values.insert(name.clone(), *value),
            None => values.remove(name),
        };
    }
    if start != rest {
        if made != start {
            return None;
        }
        *made = std::mem::replace(rest, start.clone());
    }
    made.values = values;
    Some(())
}

/// `made` with what changed from `start` to `now` in each track's mixer, instrument, automation and comments and
/// in the view and edit settings. `None` when anything else changed, or `made` changed the same thing.
/// A plugin's own window and a separate Mix window stay usable while a command renders, and playback goes on: none of
/// it must cost the render. Only for a track in `copied` what the new tracks took over from it must be as it was: they
/// play in its place, without the change.
fn carry_over(start: &Session, now: &Session, made: &Session, copied: &Copied) -> Option<Session> {
    /// Moves a change of `now` into `made`, and out of `rest`, which then holds what is left.
    fn carry<T: Clone + PartialEq>(start: &T, rest: &mut T, made: Option<&mut T>) -> Option<()> {
        if start != rest {
            let made = made.filter(|made| *made == start)?;
            *made = std::mem::replace(rest, start.clone());
        }
        Some(())
    }
    let (mut rest, mut made) = (now.clone(), made.clone());
    if start.edit != now.edit && !same_clip_effects(start, now, &made, copied) {
        return None;
    }
    carry_edit(&start.edit, &mut rest.edit, &mut made.edit)?;
    for t in &mut rest.tracks {
        let was = start.track(t.id)?;
        if copied.tracks.contains(&t.id) && !same_strip(was, t, copied.with_plugins) {
            return None;
        }
        carry(&was.mixer, &mut t.mixer, made.track_mut(t.id).map(|m| &mut m.mixer))?;
        carry(&was.instrument, &mut t.instrument, made.track_mut(t.id).map(|m| &mut m.instrument))?;
        carry(&was.automation, &mut t.automation, made.track_mut(t.id).map(|m| &mut m.automation))?;
        carry(&was.comments, &mut t.comments, made.track_mut(t.id).map(|m| &mut m.comments))?;
    }
    same_document(start, &rest).then_some(made)
}

/// Whether the clips that `made` changed or took away, and those it rendered into the tracks that take over from the
/// `copied` ones, kept their Clip Effects and the bypass of their gain: the new audio has them as they were in `start`.
fn same_clip_effects(start: &Session, now: &Session, made: &Session, copied: &Copied) -> bool {
    let after: HashMap<ClipId, &Clip> = made.tracks.iter().flat_map(|t| &t.playlists).flat_map(|pl| &pl.clips).map(|c| (c.id, c)).collect();
    start.tracks.iter().all(|t| {
        let of_copied = copied.tracks.contains(&t.id);
        let mut rendered = t.playlists.iter().flat_map(|pl| &pl.clips).filter(|c| of_copied || after.get(&c.id) != Some(c));
        rendered.all(|c| ClipEffects::of(start, c.id) == ClipEffects::of(now, c.id))
    })
}

/// Whether two states of a track have the same mixer and automation. Its plugins count only `with_plugins`: otherwise
/// they stay behind when another track takes the strip over.
fn same_strip(a: &Track, b: &Track, with_plugins: bool) -> bool {
    if with_plugins {
        return a.mixer == b.mixer && a.instrument == b.instrument && a.automation == b.automation;
    }
    let strip = |t: &Track| {
        let mut mixer = t.mixer.clone();
        mixer.inserts.iter_mut().for_each(|i| *i = None);
        mixer
    };
    // (the trim lane has a slot of its own and belongs to the fader)
    let own = |l: &&AutomationLane| !matches!(l.param, AutoParam::Plugin { slot, .. } if slot != u8::MAX);
    strip(a) == strip(b) && a.automation.iter().filter(own).eq(b.automation.iter().filter(own))
}
