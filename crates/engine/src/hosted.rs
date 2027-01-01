//! Hosted plugins in a command that runs on a worker thread ([`crate::work`]). Such a plugin is made,
//! run and dropped on one thread, the one that has its windows, so the worker doesn't render through
//! it: it asks, and the thread that started the work renders a slice at a time in between its frames
//! ([`HostedRender::step`]) and hands over the audio. The worker does the rest, such as writing the file.

use crate::{EngineError, Result, io::RenderOut, panic_message};
use soundcraft_mix::PreFaderRender;
use soundcraft_model::{Session, TrackId};
use soundcraft_time::{Range, Samples};
use std::cell::RefCell;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TryRecvError, TrySendError, channel, sync_channel};

/// How many blocks may wait for the worker: a slow disk holds the render up instead of filling the memory.
const WAITING: usize = 64;

/// One track to render through its inserts.
pub(crate) struct Ask {
    session: Session,
    track: TrackId,
    range: Range,
    least: Samples,
    to: SyncSender<Part>,
}

/// What is known of a render once all of it is out: see the [`PreFaderRender`] methods of these names.
#[derive(Default)]
pub(crate) struct Played {
    pub failed: Vec<(TrackId, usize)>,
    pub missing: Vec<(TrackId, usize)>,
    pub over_limit: Vec<(TrackId, usize)>,
    pub late: Vec<(Samples, Samples)>,
    pub rung_out: bool,
}

impl Played {
    fn of(render: PreFaderRender) -> Self {
        Played {
            failed: render.failed_plugins(),
            missing: render.missing_plugins(),
            over_limit: render.over_limit(),
            rung_out: render.rung_out(),
            late: render.into_late(),
        }
    }
}

/// What the worker gets. Nothing after the last of its parts but a closed channel means that the
/// render was given up.
enum Part {
    Audio(Vec<Vec<f32>>),
    Done(Played),
    Panicked(String),
}

/// The half that renders. It can't be sent to another thread, and drops its plugins with it.
pub struct HostedRender {
    asks: Receiver<Ask>,
    running: Option<Running>,
    here: PhantomData<*const ()>,
}

struct Running {
    /// None when it couldn't be made.
    render: Option<PreFaderRender>,
    to: SyncSender<Part>,
    /// Rendered, with no room for it yet.
    held: Option<Part>,
}

/// The two halves: the first is for [`asking`].
pub(crate) fn pair() -> (Sender<Ask>, HostedRender) {
    let (tx, asks) = channel();
    (tx, HostedRender { asks, running: None, here: PhantomData })
}

impl HostedRender {
    /// Renders what the worker asked for, block after block while `go_on` says so. False when there is
    /// nothing to render now.
    pub fn step(&mut self, mut go_on: impl FnMut() -> bool) -> bool {
        loop {
            if self.running.is_none() {
                match self.asks.try_recv() {
                    Ok(ask) => self.running = Some(Running::new(ask)),
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => return false,
                }
            }
            match self.running.as_mut().map(Running::next) {
                Some(Next::More) => {}
                Some(Next::Full) => return true,
                Some(Next::Over) | None => self.running = None,
            }
            if !go_on() {
                return true;
            }
        }
    }
}

enum Next {
    More,
    /// The worker has to catch up first.
    Full,
    Over,
}

impl Running {
    fn new(Ask { session, track, range, least, to }: Ask) -> Self {
        match catch_unwind(AssertUnwindSafe(|| PreFaderRender::new(&session, track, range, least))) {
            Ok(render) => Running { render: Some(render), to, held: None },
            Err(p) => Running { render: None, to, held: Some(Part::Panicked(panic_message(&*p))) },
        }
    }

    fn next(&mut self) -> Next {
        let part = self.held.take().unwrap_or_else(|| self.block());
        let last = !matches!(part, Part::Audio(_));
        match self.to.try_send(part) {
            Ok(()) if !last => Next::More,
            Err(TrySendError::Full(part)) => {
                self.held = Some(part);
                Next::Full
            }
            // Handed over whole, or nobody wants it any more.
            Ok(()) | Err(TrySendError::Disconnected(_)) => Next::Over,
        }
    }

    fn block(&mut self) -> Part {
        let render = &mut self.render;
        let block = catch_unwind(AssertUnwindSafe(|| {
            if let Some((block, n)) = render.as_mut().and_then(PreFaderRender::next_block) {
                return Part::Audio(block.iter().map(|c| c.get(..n).unwrap_or(c).to_vec()).collect());
            }
            Part::Done(render.take().map(Played::of).unwrap_or_default())
        }));
        match block {
            Ok(part) => part,
            Err(p) => Part::Panicked(panic_message(&*p)),
        }
    }
}

thread_local! {
    /// Set on a worker whose command may meet hosted plugins.
    static ASKS: RefCell<Option<Sender<Ask>>> = const { RefCell::new(None) };
}

/// Runs `work` with its hosted plugins rendered by the other half.
pub(crate) fn asking<T>(asks: Option<Sender<Ask>>, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<Sender<Ask>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ASKS.set(self.0.take());
        }
    }
    let _restore = Restore(ASKS.replace(asks));
    work()
}

/// Hands `track` over `range`, through its inserts, to `out` a block at a time: rendered here, or by the
/// other half when there is one. It ends after `least` samples, or later, with the track's tail
/// ([`soundcraft_mix::render_track_pre_fader`]). Says how its plugins fared.
pub(crate) fn render_pre_fader(s: &Session, track: TrackId, range: Range, least: Samples, out: &mut RenderOut) -> Result<Played> {
    let asks = ASKS.with_borrow(Clone::clone).filter(|_| s.track(track).is_some_and(crate::cmd::track::has_hosted_plugins));
    let Some(asks) = asks else {
        let mut render = PreFaderRender::new(s, track, range, least);
        while let Some((block, n)) = render.next_block() {
            out(block, n)?;
        }
        return Ok(Played::of(render));
    };
    let stopped = || EngineError::Io("cancelled".into());
    let (to, parts) = sync_channel(WAITING);
    asks.send(Ask { session: s.clone(), track, range, least, to }).map_err(|_| stopped())?;
    loop {
        match parts.recv().map_err(|_| stopped())? {
            Part::Audio(block) => out(&block, block.first().map_or(0, Vec::len))?,
            Part::Done(played) => return Ok(played),
            Part::Panicked(why) => return Err(EngineError::Internal(String::new(), why)),
        }
    }
}
