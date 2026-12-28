//! Video track: the movie pool (opened from `Session::videos` paths, decoded off the UI thread)
//! and thumbnails drawn along video clips in the Edit window.
//!
//! Decoding runs on one background thread on native targets: a playhead frame request replaces the
//! previous one of its own read scope (latest wins; another scope's request stays queued),
//! thumbnails queue behind it. On the web there are no
//! threads, so the same worker runs inline on the UI thread with a per-frame budget.

use crate::SoundApp;
use crate::edit_window::{sample_at, x_of};
use crate::theme::regular;
use egui::{Color32, Painter, Rect, pos2};
use soundcraft_model::{Clip, ClipContent, Session, SourceId};
use soundcraft_time::Samples;
use soundcraft_video::{Frame, Movie, MovieInfo};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Weak};

/// `edit.flags` key set while the Video track is offline (Options › Video Track Online).
pub const OFFLINE_FLAG: &str = "video.offline";
/// Most thumbnail slots kept, of all read scopes together; beyond that the ready and failed ones are dropped and read
/// again on demand.
const MAX_THUMBS: usize = 600;
/// Most read scopes that keep a queued playhead frame job, a frame request memo and a presented
/// playhead picture at once.
const MAX_FRAME_SCOPES: usize = 8;
/// Seconds before a movie that couldn't be opened is tried again, while it is asked for: its drive
/// can have come back.
const REOPEN_SECS: f64 = 2.0;

/// Identity of a movie: session source id plus a hash of its path (ids repeat across sessions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MovieKey(pub SourceId, pub u64);

impl MovieKey {
    pub fn new(id: SourceId, path: &str) -> MovieKey {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut h);
        MovieKey(id, h.finish())
    }
}

/// A thumbnail request key: movie, time (ms) and pixel height.
type ThumbKey = (MovieKey, i64, u32);

#[derive(Clone, Debug)]
struct ReadScope(Option<Arc<soundcraft_engine::file_access::AutomationRoots>>);

impl PartialEq for ReadScope {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            (None, None) => true,
            _ => false,
        }
    }
}

impl Eq for ReadScope {}

impl Hash for ReadScope {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match &self.0 {
            Some(roots) => {
                1u8.hash(state);
                Arc::as_ptr(roots).hash(state);
            }
            None => 0u8.hash(state),
        }
    }
}

fn read_scope(roots: Option<&Arc<soundcraft_engine::file_access::AutomationRoots>>) -> ReadScope {
    ReadScope(roots.cloned())
}

enum Job {
    Frame {
        key: MovieKey,
        path: String,
        secs: f64,
        /// Read the file again when this scope's last open of it failed.
        reopen: bool,
        roots: Option<Arc<soundcraft_engine::file_access::AutomationRoots>>,
    },
    Thumb {
        key: MovieKey,
        path: String,
        secs: f64,
        h: u32,
        tk: ThumbKey,
        request_id: u64,
        /// As for `Frame`.
        reopen: bool,
        roots: Option<Arc<soundcraft_engine::file_access::AutomationRoots>>,
    },
}

impl Job {
    fn roots(&self) -> Option<&Arc<soundcraft_engine::file_access::AutomationRoots>> {
        match self {
            Job::Frame { roots, .. } | Job::Thumb { roots, .. } => roots.as_ref(),
        }
    }

    fn movie(&self) -> MovieKey {
        match self {
            Job::Frame { key, .. } | Job::Thumb { key, .. } => *key,
        }
    }

    fn reopen(&self) -> bool {
        match self {
            Job::Frame { reopen, .. } | Job::Thumb { reopen, .. } => *reopen,
        }
    }

    fn set_reopen(&mut self, on: bool) {
        match self {
            Job::Frame { reopen, .. } | Job::Thumb { reopen, .. } => *reopen = on,
        }
    }

    fn path(&self) -> &str {
        match self {
            Job::Frame { path, .. } | Job::Thumb { path, .. } => path,
        }
    }

    fn scope(&self) -> ReadScope {
        read_scope(self.roots())
    }

    fn access_denial(&self, scope: ReadScope, error: String) -> AccessDenial {
        match self {
            Job::Frame { key, .. } => AccessDenial::Frame { key: *key, scope, error },
            Job::Thumb { tk, request_id, .. } => AccessDenial::Thumb { key: *tk, request_id: *request_id, scope, error },
        }
    }
}

/// Queue a playhead frame job: it replaces the queued job of its own read scope only, so a request
/// under another scope (even one that will be refused) never displaces it. A retry of the open of
/// the same movie that the replaced job carried passes on to its replacement: the retry was
/// counted when it was asked for, so it must not be lost.
fn submit_frame(frames: &mut VecDeque<Job>, mut job: Job) {
    let scope = job.scope();
    if frames.iter().any(|queued| queued.scope() == scope && queued.reopen() && queued.movie() == job.movie()) {
        job.set_reopen(true);
    }
    frames.retain(|queued| queued.scope() != scope);
    frames.push_back(job);
    while frames.len() > MAX_FRAME_SCOPES {
        frames.pop_front();
    }
}

/// A retry of an open that `job` asks for takes over from a retry of the same movie and read scope
/// that still waits in the `queued` jobs of the other queue, which then run as they are: the first
/// of the two to run would otherwise fail, and the second open the file again at once, less than
/// `REOPEN_SECS` after it.
fn supersede_retries<'a>(queued: impl IntoIterator<Item = &'a mut Job>, job: &Job) {
    if !job.reopen() {
        return;
    }
    let (movie, scope) = (job.movie(), job.scope());
    for waiting in queued {
        if waiting.reopen() && waiting.movie() == movie && waiting.scope() == scope {
            waiting.set_reopen(false);
        }
    }
}

/// Queue a thumbnail job. A retry of an open replaces a retry of the same movie and read scope
/// that still waits: the worker would otherwise open a file that failed twice in a row, less than
/// `REOPEN_SECS` apart.
fn submit_thumb(thumbs: &mut VecDeque<Job>, job: Job) {
    if job.reopen() {
        let (movie, scope) = (job.movie(), job.scope());
        thumbs.retain(|queued| !(queued.reopen() && queued.movie() == movie && queued.scope() == scope));
    }
    thumbs.push_back(job);
    // Stale requests (scrolled away) are dropped; their slots are freed so they can be asked again.
    while thumbs.len() > 96 {
        thumbs.pop_front();
    }
}

enum PlayheadFrame {
    Picture(Arc<Frame>),
    LeadingGap,
}

enum Done {
    Info(MovieKey, ReadScope, Result<MovieInfo, String>),
    Frame(MovieKey, f64, ReadScope, Result<PlayheadFrame, String>),
    Thumb(ThumbKey, ReadScope, u64, Result<Arc<Frame>, String>),
    AccessDenied(AccessDenial),
}

enum AccessDenial {
    Frame { key: MovieKey, scope: ReadScope, error: String },
    Thumb { key: ThumbKey, request_id: u64, scope: ReadScope, error: String },
}

/// Owns the open movies; runs jobs (on the worker thread, or inline on wasm).
#[derive(Default)]
struct Worker {
    /// Each read scope opens a movie for itself.
    movies: HashMap<(MovieKey, ReadScope), Result<Movie, String>>,
}

impl Worker {
    fn open(&mut self, key: MovieKey, path: &str, scope: &ReadScope, out: &mut Vec<Done>) -> Option<&mut Movie> {
        let cached = (key, scope.clone());
        if !self.movies.contains_key(&cached) {
            let m = open_movie(path);
            out.push(Done::Info(key, scope.clone(), m.as_ref().map(|m| m.info().clone()).map_err(Clone::clone)));
            // Keep a handful of movies open.
            if self.movies.len() >= 8 {
                self.movies.clear();
            }
            self.movies.insert(cached.clone(), m);
        }
        self.movies.get_mut(&cached).and_then(|movie| movie.as_mut().ok())
    }

    fn run(&mut self, job: Job) -> Vec<Done> {
        let roots = job.roots().cloned();
        let scope = read_scope(roots.as_ref());
        soundcraft_engine::file_access::confine(roots.as_ref(), || {
            if let Err(error) = soundcraft_engine::file_access::check_read(job.path()) {
                return vec![Done::AccessDenied(job.access_denial(scope, error))];
            }
            // A failed open is kept, so that the jobs already waiting don't each read the file again.
            if job.reopen() {
                self.movies.retain(|(key, opened_by), movie| movie.is_ok() || *key != job.movie() || *opened_by != scope);
            }
            self.run_confined(job, scope)
        })
    }

    fn run_confined(&mut self, job: Job, scope: ReadScope) -> Vec<Done> {
        let mut out = Vec::new();
        match job {
            Job::Frame { key, path, secs, .. } => {
                let r = match self.open(key, &path, &scope, &mut out) {
                    Some(m) if m.info().in_leading_gap(secs) => Ok(PlayheadFrame::LeadingGap),
                    Some(m) => m.frame_at(secs).map(PlayheadFrame::Picture).map_err(|e| e.to_string()),
                    None => Err("movie offline".to_string()),
                };
                out.push(Done::Frame(key, secs, scope, r));
            }
            Job::Thumb { key, path, secs, h, tk, request_id, .. } => {
                let r = match self.open(key, &path, &scope, &mut out) {
                    Some(m) => m.thumbnail_at(secs, h).map_err(|e| e.to_string()),
                    None => Err("movie offline".to_string()),
                };
                out.push(Done::Thumb(tk, scope, request_id, r));
            }
        }
        out
    }
}

fn open_movie(path: &str) -> Result<Movie, String> {
    // The last check before the file system: the path came from a session file, so the read
    // roots apply, and only a regular file is opened (a pipe would hold the video worker
    // forever).
    soundcraft_engine::file_access::check_read(path)?;
    if !std::fs::metadata(path).map_err(|e| format!("{path}: {e}"))?.is_file() {
        return Err(format!("{path}: not a regular file"));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let f = std::fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
        Movie::open_source(Arc::new(f)).map_err(|e| e.to_string())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        Movie::open(bytes).map_err(|e| e.to_string())
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod backend {
    use super::{Done, Job, Worker};
    use std::collections::VecDeque;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Condvar, Mutex};

    #[derive(Default)]
    struct Queue {
        /// At most one queued frame job per read scope, oldest first.
        frames: VecDeque<Job>,
        thumbs: VecDeque<Job>,
        running_thumb: Option<(super::ThumbKey, u64)>,
        quit: bool,
    }

    impl Queue {
        fn live_thumbs(&self) -> Vec<(super::ThumbKey, u64)> {
            let mut live: Vec<_> =
                self.thumbs.iter().filter_map(|j| if let Job::Thumb { tk, request_id, .. } = j { Some((*tk, *request_id)) } else { None }).collect();
            live.extend(self.running_thumb);
            live
        }
    }

    /// The decoding thread and its job queue.
    pub struct Backend {
        shared: Arc<(Mutex<Queue>, Condvar)>,
        rx: Receiver<Done>,
    }

    impl Backend {
        pub fn new(ctx: egui::Context) -> Option<Backend> {
            let shared = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
            let (tx, rx) = channel();
            let s2 = Arc::clone(&shared);
            std::thread::Builder::new().name("video-decode".into()).spawn(move || run(&s2, &tx, &ctx)).ok()?;
            Some(Backend { shared, rx })
        }

        pub fn submit(&mut self, job: Job) {
            let (lock, cv) = &*self.shared;
            if let Ok(mut q) = lock.lock() {
                match job {
                    Job::Frame { .. } => {
                        super::supersede_retries(q.thumbs.iter_mut(), &job);
                        super::submit_frame(&mut q.frames, job);
                    }
                    Job::Thumb { .. } => {
                        super::supersede_retries(q.frames.iter_mut(), &job);
                        super::submit_thumb(&mut q.thumbs, job);
                    }
                }
                cv.notify_one();
            }
        }

        /// Finished jobs.
        pub fn poll(&mut self) -> Vec<Done> {
            self.rx.try_iter().collect()
        }

        /// Thumbnail requests queued or actively running. Other pending slots were dropped.
        pub fn queued_thumbs(&self) -> Vec<(super::ThumbKey, u64)> {
            let (lock, _) = &*self.shared;
            lock.lock().map(|q| q.live_thumbs()).unwrap_or_default()
        }
    }

    impl Drop for Backend {
        fn drop(&mut self) {
            let (lock, cv) = &*self.shared;
            if let Ok(mut q) = lock.lock() {
                q.quit = true;
            }
            cv.notify_all();
        }
    }

    fn run(shared: &(Mutex<Queue>, Condvar), tx: &Sender<Done>, ctx: &egui::Context) {
        let mut worker = Worker::default();
        loop {
            let job = {
                let (lock, cv) = shared;
                let Ok(mut q) = lock.lock() else { return };
                while q.frames.is_empty() && q.thumbs.is_empty() && !q.quit {
                    q = match cv.wait(q) {
                        Ok(q) => q,
                        Err(_) => return,
                    };
                }
                if q.quit {
                    return;
                }
                let job = match q.frames.pop_front() {
                    Some(j) => j,
                    None => match q.thumbs.pop_back() {
                        // Newest first: what is on screen now.
                        Some(j) => j,
                        None => continue,
                    },
                };
                if let Job::Thumb { tk, request_id, .. } = &job {
                    q.running_thumb = Some((*tk, *request_id));
                }
                job
            };
            let running_thumb = if let Job::Thumb { tk, request_id, .. } = &job { Some((*tk, *request_id)) } else { None };
            // A decoder bug must not take the app down: contain it to this job.
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker.run(job)));
            let mut receiver_closed = false;
            match done {
                Ok(done) => {
                    for d in done {
                        if tx.send(d).is_err() {
                            receiver_closed = true;
                            break;
                        }
                    }
                }
                Err(_) => worker = Worker::default(),
            }
            if let Some(running_thumb) = running_thumb
                && let Ok(mut q) = shared.0.lock()
                && q.running_thumb == Some(running_thumb)
            {
                q.running_thumb = None;
            }
            if receiver_closed {
                return;
            }
            ctx.request_repaint();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{Job, Queue};
        use std::collections::{HashSet, VecDeque};

        #[test]
        fn live_thumb_snapshot_keeps_running_and_queued_but_expires_dropped() {
            let running = ((super::super::MovieKey::new(super::super::SourceId(2), "running.mp4"), 100, 16), 41);
            let queued = ((super::super::MovieKey::new(super::super::SourceId(3), "queued.mp4"), 200, 16), 42);
            let dropped = ((super::super::MovieKey::new(super::super::SourceId(4), "dropped.mp4"), 300, 16), 43);
            let queue = Queue {
                frames: VecDeque::new(),
                thumbs: VecDeque::from([Job::Thumb {
                    key: queued.0.0,
                    path: "queued.mp4".into(),
                    secs: 0.0,
                    h: queued.0.2,
                    tk: queued.0,
                    request_id: queued.1,
                    reopen: false,
                    roots: None,
                }]),
                running_thumb: Some(running),
                quit: false,
            };
            let live: HashSet<_> = queue.live_thumbs().into_iter().collect();

            assert!(!super::super::pending_thumb_expired(running.0, running.1, 0.0, 3.0, &live));
            assert!(!super::super::pending_thumb_expired(queued.0, queued.1, 0.0, 3.0, &live));
            assert!(super::super::pending_thumb_expired(dropped.0, dropped.1, 0.0, 3.0, &live));
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod backend {
    use super::{Done, Job, Worker};
    use std::collections::VecDeque;

    /// Inline decoding with a per-frame budget (no threads on the web).
    pub struct Backend {
        worker: Worker,
        /// At most one queued frame job per read scope, oldest first.
        frames: VecDeque<Job>,
        thumbs: VecDeque<Job>,
        ctx: egui::Context,
    }

    impl Backend {
        pub fn new(ctx: egui::Context) -> Option<Backend> {
            Some(Backend { worker: Worker::default(), frames: VecDeque::new(), thumbs: VecDeque::new(), ctx })
        }
        pub fn submit(&mut self, job: Job) {
            match job {
                Job::Frame { .. } => {
                    super::supersede_retries(self.thumbs.iter_mut(), &job);
                    super::submit_frame(&mut self.frames, job);
                }
                Job::Thumb { .. } => {
                    super::supersede_retries(self.frames.iter_mut(), &job);
                    super::submit_thumb(&mut self.thumbs, job);
                }
            }
        }
        /// Run at most one frame and two thumbnails per UI frame.
        pub fn poll(&mut self) -> Vec<Done> {
            let mut out = Vec::new();
            if let Some(j) = self.frames.pop_front() {
                out.extend(self.worker.run(j));
            }
            for _ in 0..2 {
                let Some(j) = self.thumbs.pop_back() else { break };
                out.extend(self.worker.run(j));
            }
            if !self.thumbs.is_empty() {
                self.ctx.request_repaint();
            }
            out
        }
        pub fn queued_thumbs(&self) -> Vec<(super::ThumbKey, u64)> {
            self.thumbs.iter().filter_map(|j| if let Job::Thumb { tk, request_id, .. } = j { Some((*tk, *request_id)) } else { None }).collect()
        }
    }
}

/// Where a thumbnail stands for one read scope.
enum ThumbSlot {
    Pending { since: f64, request_id: u64 },
    Ready(egui::TextureHandle),
    Failed,
}

enum ThumbAdmission {
    Ready(egui::TextureHandle),
    Denied,
    Pending,
    Failed,
    Submit(u64),
}

/// The playhead picture a read scope decoded; it is kept under that scope's key in
/// `VideoPool::current`, and only that scope may retrieve the texture.
struct PresentedFrame {
    movie: MovieKey,
    /// Identity of the uploaded frame without keeping its decoded pixels alive.
    frame: Weak<Frame>,
    texture: egui::TextureHandle,
}

struct FrameRequest {
    movie: MovieKey,
    bucket: i64,
    secs: f64,
    in_leading_gap: Option<bool>,
    /// The movie was opened since, so the request is asked for again, though it still identifies
    /// what the completions that arrive are for.
    outdated: bool,
}

/// The UI's movie cache: decoded pictures as textures (never serialised; rebuilt from paths).
#[derive(Default)]
pub struct VideoPool {
    backend: Option<backend::Backend>,
    backend_failed: bool,
    /// What each read scope's own open of a movie gave: a scope that has the movie open keeps its
    /// status when another scope fails to open the same file.
    infos: HashMap<(MovieKey, ReadScope), Result<MovieInfo, String>>,
    /// Each read scope has its own, so what one asks for or gets leaves the others' alone.
    thumbs: HashMap<(ThumbKey, ReadScope), ThumbSlot>,
    thumb_denials: HashSet<(ThumbKey, ReadScope)>,
    /// Presented playhead picture of each read scope (at most `MAX_FRAME_SCOPES`).
    current: HashMap<ReadScope, PresentedFrame>,
    /// Why each read scope's last playhead picture failed (at most `MAX_FRAME_SCOPES`).
    frame_errors: HashMap<ReadScope, (MovieKey, String)>,
    /// When each open that failed was last tried.
    failed_opens: HashMap<(MovieKey, ReadScope), f64>,
    /// Last frame request of each read scope (to avoid re-sending identical requests; at most
    /// `MAX_FRAME_SCOPES`).
    last_req: HashMap<ReadScope, FrameRequest>,
    /// Current-scope authorization denial, separate from persistent decode/open failures.
    /// Bounded request-scoped errors, separate from persistent movie metadata.
    access_denials: HashMap<(MovieKey, ReadScope), String>,
    next_thumb_request_id: u64,
    /// Successful playhead frame completions since start (diagnostics).
    pub frames_shown: u64,
}

impl VideoPool {
    fn backend(&mut self, ctx: &egui::Context) -> Option<&mut backend::Backend> {
        if self.backend.is_none() && !self.backend_failed {
            self.backend = backend::Backend::new(ctx.clone());
            self.backend_failed = self.backend.is_none();
        }
        self.backend.as_mut()
    }

    /// Collect finished work (call once per frame before drawing).
    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(b) = self.backend.as_mut() else { return };
        let now = ctx.input(|i| i.time);
        // Snapshot before draining completions so work finishing between these reads stays live.
        let queued = thumb_cleanup_due(&self.thumbs, now).then(|| b.queued_thumbs().into_iter().collect());
        let done = b.poll();
        for d in done {
            match d {
                Done::Info(k, scope, info) => self.complete_open(k, scope, info, now),
                Done::Frame(k, secs, scope, r) => self.complete_requested_frame(ctx, k, &scope, secs, r),
                Done::Thumb(tk, scope, request_id, result) => self.complete_thumb(ctx, tk, &scope, request_id, result),
                Done::AccessDenied(denial) => self.record_access_denial(denial),
            }
        }
        // Pending slots whose jobs were dropped from both the queue and active worker may be
        // asked for again after a short grace period.
        if let Some(queued) = queued {
            self.thumbs.retain(|(k, _), slot| {
                !matches!(slot, ThumbSlot::Pending { since, request_id } if pending_thumb_expired(*k, *request_id, *since, now, &queued))
            });
        }
    }

    fn complete_open(&mut self, movie: MovieKey, scope: ReadScope, info: Result<MovieInfo, String>, now: f64) {
        let opened = (movie, scope);
        if info.is_err() {
            self.failed_opens.insert(opened.clone(), now);
        } else if self.failed_opens.remove(&opened).is_some() {
            // What failed while the movie couldn't be opened is asked for again.
            let scope = &opened.1;
            self.thumbs.retain(|(thumb, of), slot| !matches!(slot, ThumbSlot::Failed) || thumb.0 != movie || of != scope);
            if let Some(request) = self.last_req.get_mut(scope).filter(|request| request.movie == movie) {
                request.outdated = true;
            }
            self.clear_frame_error(movie, scope);
        }
        self.infos.insert(opened, info);
    }

    /// Whether to try again to open a movie that failed for `scope`, which counts as the try.
    fn reopen_due(&mut self, key: MovieKey, scope: &ReadScope, now: f64) -> bool {
        self.failed_opens.get_mut(&(key, scope.clone())).is_some_and(|tried| {
            let due = now - *tried >= REOPEN_SECS;
            if due {
                *tried = now;
            }
            due
        })
    }

    fn clear_frame_error(&mut self, movie: MovieKey, scope: &ReadScope) {
        if self.frame_errors.get(scope).is_some_and(|(key, _)| *key == movie) {
            self.frame_errors.remove(scope);
        }
    }

    fn complete_requested_frame(
        &mut self,
        ctx: &egui::Context,
        movie: MovieKey,
        scope: &ReadScope,
        secs: f64,
        result: Result<PlayheadFrame, String>,
    ) {
        let current_in_gap = self.last_req.get(scope).is_some_and(|request| {
            request.movie == movie && request.in_leading_gap.or_else(|| self.leading_gap(movie, scope, request.secs)) == Some(true)
        });
        match result {
            Ok(PlayheadFrame::LeadingGap) => {
                // Blank completions are interchangeable within the same movie's leading gap.
                let Some(request) = self.last_req.get_mut(scope).filter(|request| request.movie == movie && (request.secs == secs || current_in_gap))
                else {
                    return;
                };
                // The first request can precede receipt of the movie metadata.
                request.in_leading_gap = Some(true);
                // The worker read the movie under this scope, so a refusal recorded for it is stale.
                self.clear_access_denial(movie, scope);
                if self.current.get(scope).is_some_and(|frame| frame.movie == movie) {
                    self.current.remove(scope);
                }
                self.clear_frame_error(movie, scope);
            }
            // Playback can advance while a decode is running. Continue displaying those frames
            // during playback, but discard an earlier completion while the playhead is in a gap.
            _ if current_in_gap && self.last_req.get(scope).is_some_and(|request| request.secs != secs) => {}
            Ok(PlayheadFrame::Picture(frame)) => self.complete_frame(ctx, movie, scope, Ok(frame)),
            Err(error) => self.complete_frame(ctx, movie, scope, Err(error)),
        }
    }

    fn complete_frame(&mut self, ctx: &egui::Context, movie: MovieKey, scope: &ReadScope, result: Result<Arc<Frame>, String>) {
        self.clear_access_denial(movie, scope);
        let frame = match result {
            Ok(frame) => frame,
            Err(error) => {
                if !self.frame_errors.contains_key(scope)
                    && self.frame_errors.len() >= MAX_FRAME_SCOPES
                    && let Some(evicted) = self.frame_errors.keys().next().cloned()
                {
                    self.frame_errors.remove(&evicted);
                    // As for a picture: its next request must try again.
                    self.last_req.remove(&evicted);
                }
                self.frame_errors.insert(scope.clone(), (movie, error));
                return;
            }
        };
        self.frame_errors.remove(scope);
        self.frames_shown += 1;

        // Each read scope keeps its own presented picture (and texture), so a decode under
        // another scope never replaces it, and pixels already recorded in paint commands under
        // one ID are never rewritten for another authority.
        if let Some(current) = self.current.get_mut(scope) {
            if current.movie != movie || !std::ptr::eq(current.frame.as_ptr(), Arc::as_ptr(&frame)) {
                current.texture.set(color_image(&frame), egui::TextureOptions::LINEAR);
                current.movie = movie;
                current.frame = Arc::downgrade(&frame);
            }
            return;
        }
        if self.current.len() >= MAX_FRAME_SCOPES
            && let Some(evicted) = self.current.keys().next().cloned()
        {
            self.current.remove(&evicted);
            // Its next request must decode again instead of being taken as already presented.
            self.last_req.remove(&evicted);
        }
        self.current.insert(
            scope.clone(),
            PresentedFrame {
                movie,
                frame: Arc::downgrade(&frame),
                texture: ctx.load_texture("video-frame", color_image(&frame), egui::TextureOptions::LINEAR),
            },
        );
    }

    fn complete_thumb(&mut self, ctx: &egui::Context, key: ThumbKey, scope: &ReadScope, request_id: u64, result: Result<Arc<Frame>, String>) {
        let thumb = (key, scope.clone());
        if !self.awaits_thumb(&thumb, request_id) {
            return;
        }
        self.thumb_denials.remove(&thumb);
        let slot = match result {
            Ok(frame) => ThumbSlot::Ready(ctx.load_texture(format!("video-thumb-{key:?}"), color_image(&frame), egui::TextureOptions::LINEAR)),
            Err(_) => ThumbSlot::Failed,
        };
        self.thumbs.insert(thumb, slot);
        self.clear_access_denial(key.0, scope);
    }

    /// Whether `request_id` is the request that the scope's thumbnail waits for.
    fn awaits_thumb(&self, thumb: &(ThumbKey, ReadScope), request_id: u64) -> bool {
        matches!(self.thumbs.get(thumb), Some(ThumbSlot::Pending { request_id: pending, .. }) if *pending == request_id)
    }

    /// The movie as the current read scope opened it.
    pub fn info(&self, key: MovieKey) -> Option<&Result<MovieInfo, String>> {
        let scope = read_scope(soundcraft_engine::file_access::current().as_ref());
        self.info_for(key, &scope)
    }

    fn info_for(&self, key: MovieKey, scope: &ReadScope) -> Option<&Result<MovieInfo, String>> {
        self.infos.get(&(key, scope.clone()))
    }

    fn leading_gap(&self, key: MovieKey, scope: &ReadScope, secs: f64) -> Option<bool> {
        // A failed open has a known outcome. An opening movie still has an unknown frame boundary.
        self.info_for(key, scope).map(|info| info.as_ref().is_ok_and(|info| info.in_leading_gap(secs)))
    }

    /// Ask for the picture at `secs` of the movie (the Video window).
    pub fn request_frame(&mut self, ctx: &egui::Context, key: MovieKey, path: &str, secs: f64, fps: f64) {
        let bucket = (secs * fps.max(1.0) * 4.0).floor() as i64;
        let roots = soundcraft_engine::file_access::current();
        let scope = read_scope(roots.as_ref());
        let in_leading_gap = self.leading_gap(key, &scope, secs);
        let request = FrameRequest { movie: key, bucket, secs, in_leading_gap, outdated: false };
        let reopen = self.reopen_due(key, &scope, ctx.input(|i| i.time));
        if !reopen && self.frame_request_is_cached(&scope, &request) {
            return;
        }
        self.remember_frame_request(scope, request);
        let path = path.to_string();
        if let Some(b) = self.backend(ctx) {
            b.submit(Job::Frame { key, path, secs, reopen, roots });
        }
    }

    /// The current playhead picture for `key`, if one has been decoded.
    pub fn current(&self, key: MovieKey) -> Option<&egui::TextureHandle> {
        let scope = read_scope(soundcraft_engine::file_access::current().as_ref());
        self.current.get(&scope).filter(|c| c.movie == key).map(|c| &c.texture)
    }

    /// Tells the picture [`Self::current`] gives from the ones before it.
    pub(crate) fn shown(&self, key: MovieKey) -> Option<usize> {
        let scope = read_scope(soundcraft_engine::file_access::current().as_ref());
        self.current.get(&scope).filter(|c| c.movie == key).map(|c| c.frame.as_ptr() as usize)
    }

    pub fn current_error(&self, key: MovieKey) -> Option<&str> {
        let scope = read_scope(soundcraft_engine::file_access::current().as_ref());
        self.access_denial_error_for(key, &scope).or_else(|| self.frame_errors.get(&scope).filter(|c| c.0 == key).map(|c| c.1.as_str()))
    }

    fn access_denial_error(&self, key: MovieKey) -> Option<&str> {
        let scope = read_scope(soundcraft_engine::file_access::current().as_ref());
        self.access_denial_error_for(key, &scope)
    }

    fn access_denial_error_for(&self, key: MovieKey, scope: &ReadScope) -> Option<&str> {
        self.access_denials.get(&(key, scope.clone())).map(String::as_str)
    }

    fn status_error(&self, key: MovieKey) -> Option<&str> {
        self.info(key).and_then(|info| info.as_ref().err().map(String::as_str)).or_else(|| self.access_denial_error(key))
    }

    fn record_access_denial(&mut self, denial: AccessDenial) {
        match denial {
            AccessDenial::Frame { key, scope, error } => {
                // A refusal in the scope that presented this picture withdraws it, so the window
                // shows the refusal instead of a picture that is no longer authorized.
                if self.current.get(&scope).is_some_and(|current| current.movie == key) {
                    self.current.remove(&scope);
                }
                self.store_access_denial(key, scope, error);
            }
            AccessDenial::Thumb { key, request_id, scope, error } => {
                let thumb = (key, scope);
                if !self.awaits_thumb(&thumb, request_id) {
                    return;
                }
                self.store_access_denial(key.0, thumb.1.clone(), error);
                self.thumbs.remove(&thumb);
                if !self.thumb_denials.contains(&thumb)
                    && self.thumb_denials.len() >= MAX_THUMBS
                    && let Some(evicted) = self.thumb_denials.iter().next().cloned()
                {
                    self.thumb_denials.remove(&evicted);
                }
                self.thumb_denials.insert(thumb);
            }
        }
    }

    fn store_access_denial(&mut self, key: MovieKey, scope: ReadScope, error: String) {
        let entry = (key, scope);
        if let Some(previous) = self.access_denials.get_mut(&entry) {
            *previous = error;
            return;
        }
        // The bounded status cache evicts an arbitrary entry, plus its matching thumbnail block.
        if self.access_denials.len() >= MAX_THUMBS
            && let Some(evicted) = self.access_denials.keys().next().cloned()
        {
            self.access_denials.remove(&evicted);
            self.thumb_denials.retain(|(thumb, denied_scope)| thumb.0 != evicted.0 || denied_scope != &evicted.1);
        }
        self.access_denials.insert(entry, error);
    }

    fn clear_access_denial(&mut self, key: MovieKey, scope: &ReadScope) {
        if self.access_denials.remove(&(key, scope.clone())).is_some() {
            self.thumb_denials.retain(|(thumb, denied_scope)| thumb.0 != key || denied_scope != scope);
        }
    }

    fn frame_request_is_cached(&self, scope: &ReadScope, request: &FrameRequest) -> bool {
        self.last_req.get(scope).is_some_and(|cached| {
            !cached.outdated
                && cached.movie == request.movie
                && cached.bucket == request.bucket
                && cached.in_leading_gap == request.in_leading_gap
                && (request.in_leading_gap.is_some() || cached.secs == request.secs)
        })
    }

    fn remember_frame_request(&mut self, scope: ReadScope, request: FrameRequest) {
        if !self.last_req.contains_key(&scope)
            && self.last_req.len() >= MAX_FRAME_SCOPES
            && let Some(evicted) = self.last_req.keys().next().cloned()
        {
            self.last_req.remove(&evicted);
        }
        self.last_req.insert(scope, request);
    }

    fn admit_thumb(&mut self, key: ThumbKey, scope: &ReadScope, now: f64) -> ThumbAdmission {
        let thumb = (key, scope.clone());
        if self.thumb_denials.contains(&thumb) {
            return ThumbAdmission::Denied;
        }
        match self.thumbs.get(&thumb) {
            Some(ThumbSlot::Ready(texture)) => return ThumbAdmission::Ready(texture.clone()),
            Some(ThumbSlot::Pending { .. }) => return ThumbAdmission::Pending,
            Some(ThumbSlot::Failed) => return ThumbAdmission::Failed,
            None => {}
        }
        if self.thumbs.len() >= MAX_THUMBS {
            self.thumbs.retain(|_, slot| matches!(slot, ThumbSlot::Pending { .. }));
            // Keep the cache bounded when every retained slot is pending.
            if self.thumbs.len() >= MAX_THUMBS
                && let Some(evicted) = self.thumbs.keys().next().cloned()
            {
                self.thumbs.remove(&evicted);
            }
        }
        let request_id = self.next_thumb_request_id;
        self.next_thumb_request_id = self.next_thumb_request_id.wrapping_add(1);
        self.thumbs.insert(thumb, ThumbSlot::Pending { since: now, request_id });
        ThumbAdmission::Submit(request_id)
    }

    /// Try again, now and then, to open a movie that couldn't be opened for the current read scope.
    pub fn retry_open(&mut self, ctx: &egui::Context, key: MovieKey, path: &str) {
        let scope = read_scope(soundcraft_engine::file_access::current().as_ref());
        if self.reopen_due(key, &scope, ctx.input(|i| i.time)) {
            // Any picture opens the movie. A thumbnail doesn't displace the playhead's request.
            let (secs, h) = (0.0, 16);
            let thumb = ((key, 0, h), scope);
            self.thumbs.remove(&thumb);
            // A refusal of the last retry doesn't block this one: the worker checks the access again,
            // and the refusal shown stays until it has.
            self.thumb_denials.remove(&thumb);
            self.request_thumb(ctx, key, path, secs, h, true);
        }
    }

    /// A thumbnail at `secs`, `h` pixels high; requested in the background when missing.
    pub fn thumb(&mut self, ctx: &egui::Context, key: MovieKey, path: &str, secs: f64, h: u32) -> Option<egui::TextureHandle> {
        self.retry_open(ctx, key, path);
        self.request_thumb(ctx, key, path, secs, h, false)
    }

    fn request_thumb(&mut self, ctx: &egui::Context, key: MovieKey, path: &str, secs: f64, h: u32, reopen: bool) -> Option<egui::TextureHandle> {
        let tk = (key, (secs * 1000.0).round() as i64, h);
        let roots = soundcraft_engine::file_access::current();
        let scope = read_scope(roots.as_ref());
        let request_id = match self.admit_thumb(tk, &scope, ctx.input(|i| i.time)) {
            ThumbAdmission::Ready(texture) => return Some(texture),
            ThumbAdmission::Denied | ThumbAdmission::Pending | ThumbAdmission::Failed => return None,
            ThumbAdmission::Submit(request_id) => request_id,
        };
        let path = path.to_string();
        if let Some(b) = self.backend(ctx) {
            b.submit(Job::Thumb { key, path, secs, h, tk, request_id, reopen, roots });
        }
        None
    }
}

fn thumb_cleanup_due(thumbs: &HashMap<(ThumbKey, ReadScope), ThumbSlot>, now: f64) -> bool {
    thumbs.values().any(|slot| matches!(slot, ThumbSlot::Pending { since, .. } if thumb_expiry_due(*since, now)))
}

fn thumb_expiry_due(since: f64, now: f64) -> bool {
    now - since > 2.0
}

fn pending_thumb_expired(key: ThumbKey, request_id: u64, since: f64, now: f64, live: &HashSet<(ThumbKey, u64)>) -> bool {
    thumb_expiry_due(since, now) && !live.contains(&(key, request_id))
}

fn color_image(f: &Frame) -> egui::ColorImage {
    let (w, h) = (f.width as usize, f.height as usize);
    if f.rgba.len() == w * h * 4 {
        egui::ColorImage::from_rgba_unmultiplied([w, h], &f.rgba)
    } else {
        egui::ColorImage::new([1, 1], vec![Color32::BLACK])
    }
}

/// True unless Options › Video Track Online is off.
pub fn online(s: &Session) -> bool {
    !s.edit.flag(OFFLINE_FLAG)
}

/// Movie time (seconds) shown at timeline position `at` by a video clip, including the session's
/// Video Sync Offset (positive delays the picture).
pub fn movie_secs(s: &Session, clip_start: Samples, offset: Samples, at: Samples) -> f64 {
    let sync = s.edit.value("video.sync_offset", 0.0);
    let sync = if sync.is_finite() { sync } else { 0.0 };
    (at.saturating_sub(clip_start).saturating_add(offset) as f64 - sync) / s.sample_rate.as_f64().max(1.0)
}

/// The picture at `at`: the topmost active Video track with an unmuted clip there. The path is
/// the movie's, or why it is offline.
pub fn picture_at(s: &Session, at: Samples) -> Option<(MovieKey, Result<String, String>, f64, f64)> {
    for t in s.tracks.iter().filter(|t| t.kind == soundcraft_model::TrackKind::Video && !t.inactive) {
        for c in t.clips() {
            if c.muted || !c.range().contains(at) {
                continue;
            }
            if let ClipContent::Video { source, offset } = c.content
                && let Some(v) = s.video(source)
            {
                let path = v.offline.clone().map_or_else(|| Ok(v.path.clone()), Err);
                return Some((MovieKey::new(source, &v.path), path, movie_secs(s, c.start, offset, at), v.frame_rate));
            }
        }
    }
    None
}

/// Draw thumbnails inside the video clips of a track lane (called from the Edit window's track row,
/// after the clip blocks are painted).
/// `clips`: the lane's clips in the order they are drawn, which during a trim drag holds the
/// previewed clip.
pub fn draw_lane(app: &mut SoundApp, painter: &Painter, s: &Session, clips: &[&Clip], tl: Rect, lane: Rect) {
    if !clips.iter().any(|c| c.is_video()) {
        return;
    }
    let ctx = painter.ctx().clone();
    app.video.poll(&ctx);
    let on = online(s);
    let ppp = ctx.pixels_per_point();
    for &clip in clips {
        let ClipContent::Video { source, offset } = clip.content else { continue };
        'thumbs: {
            let x0 = x_of(s, tl, clip.start);
            let x1 = x_of(s, tl, clip.end()).max(x0 + 1.0);
            let body = Rect::from_min_max(pos2(x0 + 1.0, lane.min.y + 2.0), pos2(x1 - 1.0, lane.max.y - 2.0));
            let vis = body.intersect(lane);
            if vis.width() < 2.0 || vis.height() < 6.0 {
                break 'thumbs;
            }
            let p = painter.with_clip_rect(vis);
            let Some(v) = s.video(source) else {
                p.text(
                    vis.center(),
                    egui::Align2::CENTER_CENTER,
                    crate::localization::text("movie missing from session"),
                    regular(10.0),
                    Color32::from_rgb(220, 120, 120),
                );
                break 'thumbs;
            };
            if !on {
                p.text(
                    vis.center(),
                    egui::Align2::CENTER_CENTER,
                    crate::localization::text("Video Track Offline"),
                    regular(10.0),
                    Color32::from_gray(170),
                );
                break 'thumbs;
            }
            if let Some(why) = &v.offline {
                p.text(
                    vis.center(),
                    egui::Align2::CENTER_CENTER,
                    crate::localized_format!("media offline: {why}", why = crate::localization::text(why)),
                    regular(10.0),
                    Color32::from_rgb(220, 120, 120),
                );
                break 'thumbs;
            }
            let key = MovieKey::new(source, &v.path);
            if let Some(e) = app.video.status_error(key) {
                p.text(
                    vis.center(),
                    egui::Align2::CENTER_CENTER,
                    crate::localized_format!("media offline: {e}", e = crate::localization::text(e)),
                    regular(10.0),
                    Color32::from_rgb(220, 120, 120),
                );
                app.video.retry_open(&ctx, key, &v.path);
                break 'thumbs;
            }
            let aspect = app.video.info(key).and_then(|i| i.as_ref().ok()).map_or(v.aspect(), MovieInfo::display_aspect) as f32;
            let th = body.height();
            let tw = (th * aspect).clamp(8.0, 600.0);
            // Pixel height bucket (multiples of 16) so zooming the track does not re-decode constantly.
            let hpx = (((th * ppp) / 16.0).ceil() * 16.0).clamp(16.0, 256.0) as u32;
            let first = ((vis.min.x - body.min.x) / tw).floor().max(0.0) as i64;
            let mut k = first;
            loop {
                let tx = body.min.x + k as f32 * tw;
                if tx > vis.max.x || k > first + 400 {
                    break;
                }
                let at = sample_at(s, tl, tx);
                let secs = movie_secs(s, clip.start, offset, at.max(clip.start));
                let r = Rect::from_min_max(pos2(tx, body.min.y), pos2((tx + tw).min(body.max.x), body.max.y));
                match app.video.thumb(&ctx, key, &v.path, secs.max(0.0), hpx) {
                    Some(tex) => {
                        let full = Rect::from_min_size(r.min, egui::vec2(tw, th));
                        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2((r.width() / tw).clamp(0.0, 1.0), 1.0));
                        p.image(tex.id(), Rect::from_min_max(full.min, pos2(r.max.x, full.max.y)), uv, Color32::WHITE);
                    }
                    None => {
                        p.rect_filled(r.shrink(1.0), 0.0, Color32::from_rgb(24, 24, 26));
                    }
                }
                p.line_segment([pos2(tx, body.min.y), pos2(tx, body.max.y)], egui::Stroke::new(1.0, Color32::from_black_alpha(160)));
                k += 1;
            }
        }
        // The name pill goes over the thumbnails.
        crate::edit_window::draw_clip_labels(painter, s, tl, lane, clip);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{
        AccessDenial, Arc, Color32, Done, Frame, FrameRequest, Job, MAX_THUMBS, MovieKey, PlayheadFrame, REOPEN_SECS, ReadScope, SourceId,
        ThumbAdmission, ThumbSlot, VideoPool, Worker, open_movie, read_scope, submit_frame, submit_thumb, supersede_retries, thumb_cleanup_due,
    };

    fn picture(index: usize, pixel: Color32) -> Arc<Frame> {
        Arc::new(Frame { width: 1, height: 1, rgba: pixel.to_array().to_vec(), index, time: index as f64 / 30.0 })
    }

    /// The last frame request of the unconfined (person) scope the tests run in.
    fn last_request(video: &VideoPool) -> Result<&FrameRequest, &'static str> {
        video.last_req.get(&ReadScope(None)).ok_or("the person scope has no frame request")
    }

    fn frame_request(movie: MovieKey, bucket: i64) -> FrameRequest {
        FrameRequest { movie, bucket, secs: bucket as f64, in_leading_gap: Some(false), outdated: false }
    }

    fn submitted_request_id(admission: ThumbAdmission) -> Result<u64, &'static str> {
        match admission {
            ThumbAdmission::Submit(request_id) => Ok(request_id),
            _ => Err("thumbnail request was not submitted"),
        }
    }

    fn complete_in_ui_frame(
        ctx: &egui::Context,
        video: &mut VideoPool,
        movie: MovieKey,
        result: Result<Arc<Frame>, String>,
    ) -> Result<(egui::TextureId, Vec<egui::epaint::ImageDelta>), &'static str> {
        let mut result = Some(result);
        let scope = read_scope(soundcraft_engine::file_access::current().as_ref());
        let mut delta = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                if let Some(result) = result.take() {
                    video.complete_frame(ui.ctx(), movie, &scope, result);
                }
            })
            .textures_delta;
        let Some(texture) = video.current(movie).map(egui::TextureHandle::id) else {
            delta.clear();
            return Err("the completed video frame has no texture");
        };
        let updates = delta.set.remove(&texture).unwrap_or_default().into_vec();
        assert!(!delta.free.contains(&texture));
        delta.clear();
        Ok((texture, updates))
    }

    fn assert_full_upload(updates: &[egui::epaint::ImageDelta], pixel: Color32) {
        assert_eq!(updates.len(), 1);
        assert!(updates[0].is_whole());
        let egui::ImageData::Color(image) = &updates[0].image;
        assert_eq!(image.size, [1, 1]);
        assert_eq!(image.pixels.as_slice(), &[pixel]);
    }

    #[test]
    fn playhead_texture_uploads_only_when_the_movie_or_frame_allocation_changes() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let mut video = VideoPool::default();
        let movie = MovieKey::new(SourceId(1), "first.mp4");
        let first = picture(0, Color32::RED);
        let (texture, updates) = complete_in_ui_frame(&ctx, &mut video, movie, Ok(first.clone()))?;
        assert_full_upload(&updates, Color32::RED);

        let (current, updates) = complete_in_ui_frame(&ctx, &mut video, movie, Ok(first.clone()))?;
        assert_eq!(current, texture);
        assert!(updates.is_empty(), "a separate UI frame should reuse the uploaded pixels");

        let (current, updates) = complete_in_ui_frame(&ctx, &mut video, movie, Err("decode failed".to_owned()))?;
        assert_eq!(current, texture);
        assert!(updates.is_empty());
        assert_eq!(video.current_error(movie), Some("decode failed"));

        let released = Arc::downgrade(&first);
        let (current, updates) = complete_in_ui_frame(&ctx, &mut video, movie, Ok(first))?;
        assert_eq!(current, texture);
        assert!(updates.is_empty());
        assert_eq!(video.current_error(movie), None);
        assert_eq!(video.frames_shown, 3);
        assert!(released.upgrade().is_none(), "the texture should not keep the decoded pixels alive");
        drop(released);

        let next = picture(1, Color32::GREEN);
        let other = MovieKey::new(SourceId(1), "other.mp4");
        for (key, frame, pixel) in
            [(movie, picture(0, Color32::BLUE), Color32::BLUE), (movie, next.clone(), Color32::GREEN), (other, next, Color32::GREEN)]
        {
            let (current, updates) = complete_in_ui_frame(&ctx, &mut video, key, Ok(frame))?;
            assert_eq!(current, texture);
            assert_full_upload(&updates, pixel);
        }
        assert!(video.current(movie).is_none());
        Ok(())
    }

    #[test]
    fn matroska_leading_gap_clears_only_the_current_request_and_allows_a_same_bucket_seek() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let mut video = VideoPool { backend_failed: true, ..VideoPool::default() };
        let key = MovieKey::new(SourceId(1), "gap.mkv");
        let mut movie = soundcraft_video::Movie::open(soundcraft_video::synth::h264_mkv(25_000_000, None).unwrap()).unwrap();
        let earlier_gap_time = 0.004;
        let before = 0.024;
        let after = 0.026;
        let fps = 25.0;
        let frame = movie.frame_at(after).unwrap();
        assert!(movie.info().in_leading_gap(before));
        assert!(!movie.info().in_leading_gap(after));
        assert_eq!(movie.frame_index_at(before), None);
        video.infos.insert((key, ReadScope(None)), Ok(movie.info().clone()));
        complete_in_ui_frame(&ctx, &mut video, key, Ok(frame.clone()))?;

        assert!(movie.info().in_leading_gap(earlier_gap_time));
        video.request_frame(&ctx, key, "gap.mkv", earlier_gap_time, fps);
        let earlier_bucket = last_request(&video)?.bucket;
        video.request_frame(&ctx, key, "gap.mkv", before, fps);
        let bucket = last_request(&video)?.bucket;
        assert_ne!(earlier_bucket, bucket);
        video.complete_requested_frame(
            &ctx,
            MovieKey::new(SourceId(2), "other.mkv"),
            &ReadScope(None),
            earlier_gap_time,
            Ok(PlayheadFrame::LeadingGap),
        );
        assert!(video.current(key).is_some(), "another movie's blank must not clear the current picture");
        video.complete_requested_frame(&ctx, key, &ReadScope(None), earlier_gap_time, Ok(PlayheadFrame::LeadingGap));
        assert!(video.current(key).is_none(), "an earlier blank covers the new time in the same leading gap");
        video.complete_requested_frame(&ctx, key, &ReadScope(None), after, Ok(PlayheadFrame::Picture(frame.clone())));
        assert!(video.current(key).is_none(), "an earlier decode must not fill the gap");
        assert!(video.current_error(key).is_none());

        video.request_frame(&ctx, key, "gap.mkv", after, fps);
        let request = last_request(&video)?;
        assert_eq!(request.bucket, bucket);
        assert_eq!(request.in_leading_gap, Some(false));
        assert_eq!(request.secs, after);
        let mut delta = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                video.complete_requested_frame(ui.ctx(), key, &ReadScope(None), after - 0.0005, Ok(PlayheadFrame::Picture(frame.clone())));
            })
            .textures_delta;
        let updates = video.current(key).map(egui::TextureHandle::id).and_then(|texture| delta.set.remove(&texture));
        delta.clear();
        assert!(updates.is_some_and(|updates| !updates.into_vec().is_empty()), "the first picture after the gap must be uploaded");
        video.complete_requested_frame(&ctx, key, &ReadScope(None), before, Ok(PlayheadFrame::LeadingGap));
        assert!(video.current(key).is_some(), "a late blank must not clear the newer picture");
        Ok(())
    }

    #[test]
    fn a_same_bucket_request_can_cross_the_leading_gap_while_metadata_is_pending() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let mut video = VideoPool { backend_failed: true, ..VideoPool::default() };
        let key = MovieKey::new(SourceId(1), "opening.mkv");
        let mut movie = soundcraft_video::Movie::open(soundcraft_video::synth::h264_mkv(25_000_000, None).unwrap()).unwrap();
        let (before, after, fps) = (0.024, 0.026, 25.0);
        assert!(movie.info().in_leading_gap(before));
        assert!(!movie.info().in_leading_gap(after));
        let frame = movie.frame_at(after).unwrap();
        complete_in_ui_frame(&ctx, &mut video, key, Ok(frame.clone()))?;

        video.request_frame(&ctx, key, "opening.mkv", before, fps);
        let bucket = last_request(&video)?.bucket;
        assert_eq!(last_request(&video)?.in_leading_gap, None);
        video.request_frame(&ctx, key, "opening.mkv", after, fps);
        let request = last_request(&video)?;
        assert_eq!(request.bucket, bucket);
        assert_eq!(request.secs, after, "an unknown request must retain the newer playhead time");

        // The worker sends metadata before delivering its first frame result.
        video.infos.insert((key, ReadScope(None)), Ok(movie.info().clone()));
        video.complete_requested_frame(&ctx, key, &ReadScope(None), before, Ok(PlayheadFrame::LeadingGap));
        assert!(video.current(key).is_some(), "the earlier blank must not clear a request after the gap");
        video.request_frame(&ctx, key, "opening.mkv", after, fps);
        assert_eq!(last_request(&video)?.in_leading_gap, Some(false));
        video.request_frame(&ctx, key, "opening.mkv", after + 0.001, fps);
        assert_eq!(last_request(&video)?.secs, after, "known requests still deduplicate inside a bucket");

        let second = MovieKey::new(SourceId(2), "second.mkv");
        video.request_frame(&ctx, second, "second.mkv", after, fps);
        video.request_frame(&ctx, second, "second.mkv", before, fps);
        video.infos.insert((second, ReadScope(None)), Ok(movie.info().clone()));
        let mut delta = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                video.complete_requested_frame(ui.ctx(), second, &ReadScope(None), after, Ok(PlayheadFrame::Picture(frame.clone())));
            })
            .textures_delta;
        delta.clear();
        assert!(video.current(second).is_none(), "metadata arriving before an older picture keeps the current gap blank");
        Ok(())
    }

    #[test]
    fn only_a_regular_movie_file_is_opened() {
        let dir = std::env::temp_dir().join(format!("soundcraft-open-movie-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (folder, missing, junk, movie) = (dir.to_string_lossy().to_string(), dir.join("none.mp4"), dir.join("junk.mp4"), dir.join("a.mp4"));
        assert!(open_movie(&folder).err().unwrap_or_default().contains("not a regular file"));
        assert!(open_movie(&missing.to_string_lossy()).is_err());
        std::fs::write(&junk, b"not a movie").unwrap();
        let err = open_movie(&junk.to_string_lossy()).err().unwrap_or_default();
        assert!(!err.is_empty() && !err.contains("not a regular file"), "{err}");
        std::fs::write(&movie, soundcraft_video::synth::h264_mp4(2, 2).unwrap()).unwrap();
        assert!(open_movie(&movie.to_string_lossy()).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn video_worker_reapplies_captured_roots_on_each_request() {
        let dir = std::env::temp_dir().join(format!("soundcraft-video-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("movie.mp4");
        std::fs::write(&path, soundcraft_video::synth::h264_mp4(2, 2).unwrap()).unwrap();
        let roots = soundcraft_engine::file_access::AutomationRoots::new(&[dir.as_path()], &[]).unwrap().unwrap();
        let denied = soundcraft_engine::file_access::AutomationRoots::none();
        let key = MovieKey::new(SourceId(1), &path.to_string_lossy());
        let make_job = |roots: &std::sync::Arc<soundcraft_engine::file_access::AutomationRoots>| {
            soundcraft_engine::file_access::confine(Some(roots), || Job::Frame {
                key,
                path: path.to_string_lossy().into_owned(),
                secs: 0.0,
                reopen: false,
                roots: soundcraft_engine::file_access::current(),
            })
        };
        let allowed_job = make_job(&roots);
        let denied_job = make_job(&denied);

        // The worker thread starts without inheriting the UI thread's thread-local scope.
        let (allowed, denied) = std::thread::spawn(move || {
            let mut worker = Worker::default();
            (worker.run(allowed_job), worker.run(denied_job))
        })
        .join()
        .unwrap();

        assert!(matches!(allowed.first(), Some(Done::Info(_, _, Ok(_)))));
        let denial = denied.iter().find_map(|done| match done {
            Done::AccessDenied(AccessDenial::Frame { error, .. }) => Some(error),
            _ => None,
        });
        let expected_denial = format!("automation filesystem access is not granted: read authority is absent: {}", path.display());
        assert_eq!(denial.map(String::as_str), Some(expected_denial.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn video_denials_remain_per_movie_and_scope() {
        let key = MovieKey::new(SourceId(2), "movie-a.mp4");
        let other_key = MovieKey::new(SourceId(3), "movie-b.mp4");
        let denied_scope = ReadScope(Some(soundcraft_engine::file_access::AutomationRoots::none()));
        let allowed_scope = ReadScope(None);
        let mut video = VideoPool::default();

        video.record_access_denial(AccessDenial::Frame { key, scope: denied_scope.clone(), error: "read authority is absent".into() });
        video.record_access_denial(AccessDenial::Frame {
            key: other_key,
            scope: denied_scope.clone(),
            error: "other movie read authority is absent".into(),
        });
        video.remember_frame_request(denied_scope.clone(), frame_request(key, 0));
        assert!(video.infos.is_empty(), "access denial is not a cached media failure");
        assert!(video.frame_errors.is_empty(), "access denial is not a decode failure");
        assert!(video.frame_request_is_cached(&denied_scope, &frame_request(key, 0)));
        assert!(!video.frame_request_is_cached(&allowed_scope, &frame_request(key, 0)), "a later local request may retry the same frame");
        assert_eq!(video.access_denial_error_for(key, &denied_scope), Some("read authority is absent"));
        assert_eq!(video.access_denial_error_for(other_key, &denied_scope), Some("other movie read authority is absent"));
        soundcraft_engine::file_access::confine(denied_scope.0.as_ref(), || {
            assert_eq!(video.current_error(key), Some("read authority is absent"));
            assert_eq!(video.status_error(other_key), Some("other movie read authority is absent"));
        });

        video.frame_errors.insert(allowed_scope.clone(), (key, "ordinary frame decode failure".into()));
        assert!(video.status_error(key).is_none(), "playhead decode failures do not mark the timeline source offline");
        assert_eq!(video.current_error(key), Some("ordinary frame decode failure"));
        video.frame_errors.clear();
        let ctx = egui::Context::default();
        video.complete_frame(&ctx, key, &allowed_scope, Ok(picture(0, Color32::WHITE)));
        assert!(video.access_denial_error_for(key, &denied_scope).is_some(), "an older completion from another scope must not clear the denial");
        video.complete_frame(&ctx, key, &denied_scope, Ok(picture(1, Color32::WHITE)));
        assert!(video.access_denial_error_for(key, &denied_scope).is_none(), "a successful completion clears its scoped denial");
        assert_eq!(video.access_denial_error_for(other_key, &denied_scope), Some("other movie read authority is absent"));
    }

    #[test]
    fn denied_thumbnail_requests_retry_when_read_scope_changes() -> Result<(), &'static str> {
        let key = MovieKey::new(SourceId(2), "movie.mp4");
        let thumb = (key, 0, 128);
        let denied_scope = ReadScope(Some(soundcraft_engine::file_access::AutomationRoots::none()));
        let allowed_scope = ReadScope(None);
        let mut video = VideoPool::default();

        let request_id = submitted_request_id(video.admit_thumb(thumb, &denied_scope, 0.0))?;
        video.record_access_denial(AccessDenial::Thumb {
            key: thumb,
            request_id,
            scope: denied_scope.clone(),
            error: "read authority is absent".into(),
        });
        assert!(video.thumbs.is_empty(), "a denied request need not create a thumbnail slot");
        assert!(video.thumb_denials.contains(&(thumb, denied_scope.clone())));
        assert!(matches!(video.admit_thumb(thumb, &denied_scope, 1.0), ThumbAdmission::Denied));
        assert!(matches!(video.admit_thumb(thumb, &allowed_scope, 1.0), ThumbAdmission::Submit(_)));
        soundcraft_engine::file_access::confine(denied_scope.0.as_ref(), || {
            assert_eq!(video.status_error(key), Some("read authority is absent"));
        });
        assert!(video.infos.is_empty(), "thumbnail access denial must not populate movie info");
        Ok(())
    }

    #[test]
    fn another_scope_denial_preserves_a_ready_thumbnail_without_exposing_it() -> Result<(), &'static str> {
        let key = MovieKey::new(SourceId(2), "movie.mp4");
        let ready_thumb = (key, 1000, 128);
        let denied_scope = ReadScope(Some(soundcraft_engine::file_access::AutomationRoots::none()));
        let allowed_scope = ReadScope(None);
        let mut video = VideoPool::default();
        let ctx = egui::Context::default();
        let texture = ctx.load_texture("valid-thumb", egui::ColorImage::new([1, 1], vec![Color32::WHITE]), egui::TextureOptions::LINEAR);
        let (allowed, denied) = ((ready_thumb, allowed_scope.clone()), (ready_thumb, denied_scope.clone()));
        video.thumbs.insert(allowed.clone(), ThumbSlot::Ready(texture));

        let request_id = submitted_request_id(video.admit_thumb(ready_thumb, &denied_scope, 2.0))?;
        assert!(matches!(video.thumbs.get(&denied), Some(ThumbSlot::Pending { request_id: pending_id, .. }) if *pending_id == request_id));
        assert!(matches!(video.thumbs.get(&allowed), Some(ThumbSlot::Ready(_))));
        video.record_access_denial(AccessDenial::Thumb {
            key: ready_thumb,
            request_id,
            scope: denied_scope.clone(),
            error: "read authority is absent".into(),
        });
        assert!(matches!(video.thumbs.get(&allowed), Some(ThumbSlot::Ready(_))), "denial in another scope retains the ready texture");
        assert!(matches!(video.admit_thumb(ready_thumb, &denied_scope, 3.0), ThumbAdmission::Denied));
        assert!(matches!(video.admit_thumb(ready_thumb, &allowed_scope, 3.0), ThumbAdmission::Ready(_)));
        assert!(video.infos.is_empty(), "thumbnail access denial must not populate movie info");
        Ok(())
    }

    #[test]
    fn thumbnail_expiry_only_needs_the_worker_queue_after_the_grace_period() -> Result<(), &'static str> {
        let mut video = VideoPool::default();
        let thumb = (MovieKey::new(SourceId(2), "movie.mp4"), 0, 128);
        let scope = ReadScope(None);
        assert!(!thumb_cleanup_due(&video.thumbs, 60.0));
        submitted_request_id(video.admit_thumb(thumb, &scope, 10.0))?;
        assert!(!thumb_cleanup_due(&video.thumbs, 11.0));
        assert!(!thumb_cleanup_due(&video.thumbs, 12.0));
        assert!(thumb_cleanup_due(&video.thumbs, 12.25));
        Ok(())
    }

    #[test]
    fn stale_thumbnail_completions_cannot_replace_a_newer_pending_request() -> Result<(), &'static str> {
        let key = MovieKey::new(SourceId(2), "synthetic-movie.mp4");
        let thumb = (key, 0, 128);
        let scope = ReadScope(None);
        let slot = (thumb, scope.clone());
        let mut video = VideoPool::default();
        let ctx = egui::Context::default();

        let first_id = submitted_request_id(video.admit_thumb(thumb, &scope, 0.0))?;
        // The slot expired or made room for others, and the thumbnail is asked for again.
        video.thumbs.clear();
        let current_id = submitted_request_id(video.admit_thumb(thumb, &scope, 2.0))?;
        let current_is_pending =
            |video: &VideoPool| matches!(video.thumbs.get(&slot), Some(ThumbSlot::Pending { request_id, .. }) if *request_id == current_id);
        assert!(current_is_pending(&video));

        video.complete_thumb(&ctx, thumb, &scope, first_id, Err("stale failure".into()));
        assert!(current_is_pending(&video), "an older same-scope completion cannot consume the current pending slot");
        video.record_access_denial(AccessDenial::Thumb {
            key: thumb,
            request_id: first_id,
            scope: scope.clone(),
            error: "read authority is absent".into(),
        });
        assert!(current_is_pending(&video) && !video.thumb_denials.contains(&slot), "a replaced request cannot install a stale denial");

        video.complete_thumb(&ctx, thumb, &scope, current_id, Ok(picture(0, Color32::WHITE)));
        video.record_access_denial(AccessDenial::Thumb { key: thumb, request_id: first_id, scope: scope.clone(), error: "stale denial".into() });
        assert!(matches!(video.admit_thumb(thumb, &scope, 3.0), ThumbAdmission::Ready(_)));
        assert!(!video.thumb_denials.contains(&slot));
        Ok(())
    }

    #[test]
    fn each_read_scope_keeps_its_own_thumbnail_and_request() -> Result<(), &'static str> {
        let thumb = (MovieKey::new(SourceId(2), "movie.mp4"), 0, 128);
        let person = ReadScope(None);
        let agent = ReadScope(Some(soundcraft_engine::file_access::AutomationRoots::none()));
        let ctx = egui::Context::default();
        let mut video = VideoPool::default();

        // The agent asks while the person's request is on its way, and both get their picture.
        let person_id = submitted_request_id(video.admit_thumb(thumb, &person, 0.0))?;
        let agent_id = submitted_request_id(video.admit_thumb(thumb, &agent, 0.1))?;
        assert!(matches!(video.admit_thumb(thumb, &person, 0.2), ThumbAdmission::Pending), "the person's request still stands");
        video.complete_thumb(&ctx, thumb, &person, person_id, Ok(picture(0, Color32::WHITE)));
        video.complete_thumb(&ctx, thumb, &agent, agent_id, Ok(picture(0, Color32::WHITE)));

        // From then on, switching between the two asks for nothing.
        let mut texture = |scope: &ReadScope| match video.admit_thumb(thumb, scope, 1.0) {
            ThumbAdmission::Ready(texture) => Ok(texture.id()),
            _ => Err("the scope has lost its thumbnail"),
        };
        let first = (texture(&person)?, texture(&agent)?);
        assert_ne!(first.0, first.1, "each scope draws the picture that it was allowed to read");
        assert_eq!((texture(&person)?, texture(&agent)?), first);
        Ok(())
    }

    #[test]
    fn the_thumbnails_of_all_read_scopes_share_one_budget() -> Result<(), &'static str> {
        let movie = MovieKey::new(SourceId(2), "movie.mp4");
        let scopes = [ReadScope(None), ReadScope(Some(soundcraft_engine::file_access::AutomationRoots::none()))];
        let ctx = egui::Context::default();
        let mut video = VideoPool::default();
        for ms in 0..MAX_THUMBS as i64 {
            for scope in &scopes {
                let request_id = submitted_request_id(video.admit_thumb((movie, ms, 16), scope, 0.0))?;
                video.complete_thumb(&ctx, (movie, ms, 16), scope, request_id, Ok(picture(0, Color32::WHITE)));
                assert!(video.thumbs.len() <= MAX_THUMBS);
            }
        }
        Ok(())
    }

    #[test]
    fn playhead_texture_is_visible_only_in_its_decoding_scope() {
        let key = MovieKey::new(SourceId(2), "synthetic-movie.mp4");
        let person_scope = ReadScope(None);
        let agent_scope = ReadScope(Some(soundcraft_engine::file_access::AutomationRoots::none()));
        let frame = picture(0, Color32::WHITE);
        let ctx = egui::Context::default();
        let mut video = VideoPool::default();

        video.complete_frame(&ctx, key, &person_scope, Ok(frame.clone()));
        soundcraft_engine::file_access::unconfined(|| assert!(video.current(key).is_some()));
        soundcraft_engine::file_access::confine(agent_scope.0.as_ref(), || assert!(video.current(key).is_none()));

        video.record_access_denial(AccessDenial::Frame { key, scope: agent_scope.clone(), error: "read authority is absent".into() });
        video.complete_frame(&ctx, key, &person_scope, Ok(frame.clone()));
        soundcraft_engine::file_access::confine(agent_scope.0.as_ref(), || {
            assert!(video.current(key).is_none(), "an out-of-order person-scope completion stays hidden");
            assert_eq!(video.current_error(key), Some("read authority is absent"));
        });

        video.complete_frame(&ctx, key, &agent_scope, Ok(frame));
        soundcraft_engine::file_access::confine(agent_scope.0.as_ref(), || {
            assert!(video.current(key).is_some(), "a successful request in the active scope may present the frame");
            assert!(video.current_error(key).is_none());
        });
        soundcraft_engine::file_access::unconfined(|| assert!(video.current(key).is_some(), "another scope's decode keeps this scope's picture"));
    }

    #[test]
    fn a_refusal_in_the_presenting_scope_withdraws_its_playhead_texture() {
        let key = MovieKey::new(SourceId(2), "synthetic-movie.mp4");
        let person_scope = ReadScope(None);
        let agent_scope = ReadScope(Some(soundcraft_engine::file_access::AutomationRoots::none()));
        let ctx = egui::Context::default();
        let mut video = VideoPool::default();

        video.complete_frame(&ctx, key, &person_scope, Ok(picture(0, Color32::WHITE)));
        video.record_access_denial(AccessDenial::Frame { key, scope: agent_scope, error: "read authority is absent".into() });
        soundcraft_engine::file_access::unconfined(|| assert!(video.current(key).is_some(), "another scope's refusal keeps the picture"));

        video.record_access_denial(AccessDenial::Frame { key, scope: person_scope, error: "read authority is absent".into() });
        soundcraft_engine::file_access::unconfined(|| {
            assert!(video.current(key).is_none(), "the refusal replaces the older picture");
            assert_eq!(video.current_error(key), Some("read authority is absent"));
        });
    }

    #[test]
    fn playhead_texture_id_changes_only_when_read_scope_changes() {
        let key = MovieKey::new(SourceId(2), "synthetic-movie.mp4");
        let person_scope = ReadScope(None);
        let agent_scope = ReadScope(Some(soundcraft_engine::file_access::AutomationRoots::none()));
        let frame = picture(0, Color32::WHITE);
        let ctx = egui::Context::default();
        let mut video = VideoPool::default();

        video.complete_frame(&ctx, key, &person_scope, Ok(frame.clone()));
        let person_texture = video.current.get(&person_scope).map(|current| current.texture.id());
        assert!(person_texture.is_some());

        // Re-presenting the same frame in the same authority keeps its texture ID.
        video.complete_frame(&ctx, key, &person_scope, Ok(frame.clone()));
        assert_eq!(video.current.get(&person_scope).map(|current| current.texture.id()), person_texture);

        // Even an identical decoded frame must get a separate ID for another authority.
        // Shapes already recorded with the previous ID therefore retain its pixels.
        video.complete_frame(&ctx, key, &agent_scope, Ok(frame));
        let agent_texture = video.current.get(&agent_scope).map(|current| current.texture.id());
        assert!(agent_texture.is_some());
        assert_ne!(agent_texture, person_texture);
        assert_eq!(video.current.get(&person_scope).map(|current| current.texture.id()), person_texture, "the other scope's decode leaves it alone");
    }

    #[test]
    fn queued_frames_are_replaced_only_within_their_read_scope() {
        let key = MovieKey::new(SourceId(2), "movie.mp4");
        let person_scope = ReadScope(None);
        let agent_roots = soundcraft_engine::file_access::AutomationRoots::none();
        let agent_scope = ReadScope(Some(agent_roots.clone()));
        let job = |roots: Option<Arc<soundcraft_engine::file_access::AutomationRoots>>, secs: f64| Job::Frame {
            key,
            path: "movie.mp4".into(),
            secs,
            reopen: false,
            roots,
        };

        // A request under another scope leaves the queued job in place; the same scope replaces it.
        let mut frames = std::collections::VecDeque::new();
        submit_frame(&mut frames, job(None, 1.0));
        submit_frame(&mut frames, job(Some(agent_roots), 1.0));
        assert!(frames.iter().any(|queued| queued.scope() == person_scope));
        assert!(frames.iter().any(|queued| queued.scope() == agent_scope));
        submit_frame(&mut frames, job(None, 2.0));
        assert_eq!(frames.iter().filter(|queued| queued.scope() == person_scope).count(), 1);
        assert!(frames.iter().any(|queued| queued.scope() == agent_scope));
        assert!(frames.iter().any(|queued| matches!(queued, Job::Frame { secs, roots: None, .. } if *secs > 1.5)));
    }

    #[test]
    fn frame_request_memo_is_kept_per_read_scope() {
        let key = MovieKey::new(SourceId(2), "movie.mp4");
        let person_scope = ReadScope(None);
        let agent_scope = ReadScope(Some(soundcraft_engine::file_access::AutomationRoots::none()));

        // The other scope's request does not forget this one.
        let mut video = VideoPool::default();
        video.remember_frame_request(person_scope.clone(), frame_request(key, 3));
        video.remember_frame_request(agent_scope.clone(), frame_request(key, 3));
        assert!(video.frame_request_is_cached(&person_scope, &frame_request(key, 3)));
        assert!(video.frame_request_is_cached(&agent_scope, &frame_request(key, 3)));
        video.remember_frame_request(person_scope.clone(), frame_request(key, 4));
        assert!(!video.frame_request_is_cached(&person_scope, &frame_request(key, 3)));
        assert!(video.frame_request_is_cached(&agent_scope, &frame_request(key, 3)));
    }

    #[test]
    fn a_failed_open_in_one_read_scope_leaves_the_status_of_another_scope() {
        let dir = std::env::temp_dir().join(format!("soundcraft-video-status-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("movie.mp4");
        std::fs::write(&path, soundcraft_video::synth::h264_mp4(2, 2).unwrap()).unwrap();
        let path_str = path.to_string_lossy().into_owned();
        let key = MovieKey::new(SourceId(1), &path_str);
        let agent_roots = soundcraft_engine::file_access::AutomationRoots::new(&[dir.as_path()], &[]).unwrap();
        let mut worker = Worker::default();
        let mut video = VideoPool::default();
        let mut run = |video: &mut VideoPool, roots: &Option<Arc<soundcraft_engine::file_access::AutomationRoots>>| {
            for done in worker.run(Job::Frame { key, path: path_str.clone(), secs: 0.0, reopen: false, roots: roots.clone() }) {
                if let Done::Info(k, scope, info) = done {
                    video.infos.insert((k, scope), info);
                }
            }
        };
        // The person opens the movie; the agent then finds the file unreadable.
        run(&mut video, &None);
        std::fs::remove_file(&path).unwrap();
        run(&mut video, &agent_roots);
        // The person's jobs use the open movie and send no new result.
        run(&mut video, &None);
        let status = |video: &VideoPool, roots: Option<&Arc<soundcraft_engine::file_access::AutomationRoots>>| {
            soundcraft_engine::file_access::confine(roots, || video.status_error(key).map(str::to_owned))
        };
        assert_eq!(status(&video, None), None, "the person's open movie is not offline");
        assert!(video.info_for(key, &ReadScope(None)).is_some_and(|info| info.is_ok()));
        assert!(status(&video, agent_roots.as_ref()).is_some(), "the agent's failed open is its own status");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_open_in_one_read_scope_is_not_the_error_of_another_scope() {
        let ctx = egui::Context::default();
        let key = MovieKey::new(SourceId(1), "movie.mp4");
        let person = ReadScope(None);
        let agent = ReadScope(Some(soundcraft_engine::file_access::AutomationRoots::none()));
        let error = |video: &VideoPool, scope: &ReadScope| {
            soundcraft_engine::file_access::confine(scope.0.as_ref(), || video.current_error(key).map(str::to_owned))
        };
        let mut video = VideoPool::default();
        video.complete_frame(&ctx, key, &agent, Err("movie offline".into()));
        assert_eq!(error(&video, &person), None, "the person's window stays as it is");
        assert!(error(&video, &agent).is_some());
        // A picture of one scope doesn't take back what another was told.
        video.complete_frame(&ctx, key, &person, Ok(picture(0, Color32::WHITE)));
        assert!(error(&video, &agent).is_some());
    }

    /// A drive that wasn't connected when the movie was first asked for comes back.
    #[test]
    fn a_movie_that_could_not_be_opened_is_tried_again() {
        let dir = std::env::temp_dir().join(format!("soundcraft-video-reopen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("movie.mp4");
        let path = file.to_string_lossy().into_owned();
        let key = MovieKey::new(SourceId(1), &path);
        // What the Video window, a lane that says the movie is offline, and Video Universe ask for.
        type Ask = fn(&mut VideoPool, &egui::Context, MovieKey, &str);
        let window: Ask = |video, ctx, key, path| video.request_frame(ctx, key, path, 0.0, 30.0);
        let lane: Ask = |video, ctx, key, path| video.retry_open(ctx, key, path);
        let universe: Ask = |video, ctx, key, path| {
            video.thumb(ctx, key, path, 0.0, 32);
        };
        for (name, ask) in [("window", window), ("lane", lane), ("universe", universe)] {
            let _ = std::fs::remove_file(&file);
            let ctx = egui::Context::default();
            let mut video = VideoPool::default();
            let frame = |video: &mut VideoPool, time: f64, ask: Option<Ask>| {
                let input = egui::RawInput { time: Some(time), ..Default::default() };
                let mut output = ctx.run_ui(input, |ui| {
                    video.poll(ui.ctx());
                    if let Some(ask) = ask {
                        ask(video, ui.ctx(), key, &path);
                    }
                });
                output.textures_delta.clear();
            };
            // Both the playhead's picture and a thumbnail are asked for, and fail.
            frame(&mut video, 0.0, Some(window));
            frame(&mut video, 0.0, Some(universe));
            let slot = ((key, 0, 32), ReadScope(None));
            let waiting = |video: &VideoPool| matches!(video.thumbs.get(&slot), Some(ThumbSlot::Pending { .. }));
            let started = std::time::Instant::now();
            while video.current_error(key).is_none() || waiting(&video) {
                assert!(started.elapsed().as_secs() < 30, "{name}: no answer");
                std::thread::sleep(std::time::Duration::from_millis(2));
                frame(&mut video, 0.0, None);
            }
            assert!(video.status_error(key).is_some(), "{name}");

            std::fs::write(&file, soundcraft_video::synth::h264_mp4(2, 2).unwrap()).unwrap();
            let started = std::time::Instant::now();
            while video.status_error(key).is_some() {
                assert!(started.elapsed().as_secs() < 30, "{name}: the movie is not tried again");
                std::thread::sleep(std::time::Duration::from_millis(2));
                frame(&mut video, REOPEN_SECS, Some(ask));
            }
            // The playhead's picture and the thumbnail that failed come too, with nothing moved.
            let started = std::time::Instant::now();
            while video.current(key).is_none() || !matches!(video.thumbs.get(&slot), Some(ThumbSlot::Ready(_))) {
                assert!(started.elapsed().as_secs() < 30, "{name}: a picture is missing");
                std::thread::sleep(std::time::Duration::from_millis(2));
                frame(&mut video, REOPEN_SECS, Some(window));
                frame(&mut video, REOPEN_SECS, Some(universe));
            }
            assert!(video.current_error(key).is_none(), "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_queued_retry_of_an_open_is_not_lost_when_its_job_is_replaced() {
        let (movie, other) = (MovieKey::new(SourceId(2), "movie.mp4"), MovieKey::new(SourceId(3), "other.mp4"));
        let agent_roots = soundcraft_engine::file_access::AutomationRoots::none();
        let job = |key: MovieKey, roots: Option<Arc<soundcraft_engine::file_access::AutomationRoots>>, secs: f64, reopen: bool| Job::Frame {
            key,
            path: "movie.mp4".into(),
            secs,
            reopen,
            roots,
        };
        let queued_reopen =
            |frames: &std::collections::VecDeque<Job>, scope: ReadScope| frames.iter().any(|queued| queued.scope() == scope && queued.reopen());

        let mut frames = std::collections::VecDeque::new();
        submit_frame(&mut frames, job(movie, None, 1.0, true));
        submit_frame(&mut frames, job(movie, None, 2.0, false));
        assert!(queued_reopen(&frames, ReadScope(None)), "the newer request of the same movie takes the retry over");
        // Another scope's request is not a replacement.
        submit_frame(&mut frames, job(movie, Some(agent_roots.clone()), 2.0, false));
        assert!(!queued_reopen(&frames, ReadScope(Some(agent_roots))));
        // Another movie asks for nothing of the first one's retry.
        submit_frame(&mut frames, job(other, None, 3.0, false));
        assert!(!queued_reopen(&frames, ReadScope(None)));
    }

    #[test]
    fn only_the_newest_queued_retry_of_an_open_stays() {
        let (movie, other) = (MovieKey::new(SourceId(2), "movie.mp4"), MovieKey::new(SourceId(3), "other.mp4"));
        let agent_roots = soundcraft_engine::file_access::AutomationRoots::none();
        let job = |key: MovieKey, roots: Option<Arc<soundcraft_engine::file_access::AutomationRoots>>, request_id: u64, reopen: bool| Job::Thumb {
            key,
            path: "movie.mp4".into(),
            secs: 0.0,
            h: 16,
            tk: (key, 0, 16),
            request_id,
            reopen,
            roots,
        };
        let ids = |thumbs: &std::collections::VecDeque<Job>| {
            thumbs.iter().filter_map(|queued| if let Job::Thumb { request_id, .. } = queued { Some(*request_id) } else { None }).collect::<Vec<_>>()
        };

        let mut thumbs = std::collections::VecDeque::new();
        submit_thumb(&mut thumbs, job(movie, None, 1, true));
        submit_thumb(&mut thumbs, job(movie, Some(agent_roots.clone()), 2, true));
        submit_thumb(&mut thumbs, job(other, None, 3, true));
        submit_thumb(&mut thumbs, job(movie, None, 4, false));
        submit_thumb(&mut thumbs, job(movie, None, 5, true));
        assert_eq!(ids(&thumbs), [2, 3, 4, 5], "a retry of the same movie and scope replaces the older one only");
    }

    #[test]
    fn a_retry_of_an_open_is_asked_for_again_after_a_refusal() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let key = MovieKey::new(SourceId(2), "movie.mp4");
        let scope = ReadScope(None);
        let retry = ((key, 0, 16), scope.clone());
        let mut video = VideoPool { backend_failed: true, ..VideoPool::default() };
        video.failed_opens.insert((key, scope.clone()), 0.0);
        let retry_at = |video: &mut VideoPool, time: f64| {
            let input = egui::RawInput { time: Some(time), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| video.retry_open(ui.ctx(), key, "movie.mp4"));
            output.textures_delta.clear();
        };

        // The first retry is refused: the path is outside the roots for the moment.
        retry_at(&mut video, REOPEN_SECS);
        let request_id = match video.thumbs.get(&retry) {
            Some(ThumbSlot::Pending { request_id, .. }) => *request_id,
            _ => return Err("the retry was not asked for"),
        };
        video.record_access_denial(AccessDenial::Thumb { key: retry.0, request_id, scope: scope.clone(), error: "read authority is absent".into() });
        assert!(video.thumb_denials.contains(&retry));

        // Not yet due: nothing is asked for, and the denial stands.
        retry_at(&mut video, REOPEN_SECS + 1.0);
        assert!(video.thumb_denials.contains(&retry) && !video.thumbs.contains_key(&retry));
        // Due: the retry is asked for again, though the refusal is still shown until the worker has checked.
        retry_at(&mut video, REOPEN_SECS * 2.0);
        assert!(matches!(video.thumbs.get(&retry), Some(ThumbSlot::Pending { .. })));
        assert!(!video.thumb_denials.contains(&retry));
        assert_eq!(video.access_denial_error_for(key, &scope), Some("read authority is absent"));
        Ok(())
    }

    #[test]
    fn a_retry_of_an_open_waits_in_one_queue_only() {
        let (movie, other) = (MovieKey::new(SourceId(2), "movie.mp4"), MovieKey::new(SourceId(3), "other.mp4"));
        let agent_roots = soundcraft_engine::file_access::AutomationRoots::none();
        let frame = |key: MovieKey, roots: Option<Arc<soundcraft_engine::file_access::AutomationRoots>>| Job::Frame {
            key,
            path: "movie.mp4".into(),
            secs: 0.0,
            reopen: true,
            roots,
        };
        let thumb = |key: MovieKey, roots: Option<Arc<soundcraft_engine::file_access::AutomationRoots>>| Job::Thumb {
            key,
            path: "movie.mp4".into(),
            secs: 0.0,
            h: 16,
            tk: (key, 0, 16),
            request_id: 1,
            reopen: true,
            roots,
        };
        let retries = |queue: &std::collections::VecDeque<Job>| queue.iter().map(Job::reopen).collect::<Vec<_>>();

        // A thumbnail's retry waits; the frame's retry of the same movie and scope takes it over.
        let mut thumbs = std::collections::VecDeque::from([thumb(movie, None), thumb(movie, Some(agent_roots.clone())), thumb(other, None)]);
        supersede_retries(thumbs.iter_mut(), &frame(movie, None));
        assert_eq!(retries(&thumbs), [false, true, true], "only the retry of the same movie and scope is taken over");

        // And the other way round.
        let mut frames = std::collections::VecDeque::from([frame(movie, None)]);
        supersede_retries(frames.iter_mut(), &thumb(movie, None));
        assert_eq!(retries(&frames), [false]);

        // A request that is no retry takes nothing over.
        let mut frames = std::collections::VecDeque::from([frame(movie, None)]);
        let mut plain = thumb(movie, None);
        plain.set_reopen(false);
        supersede_retries(frames.iter_mut(), &plain);
        assert_eq!(retries(&frames), [true]);
    }

    #[test]
    fn a_movie_that_opens_again_keeps_the_request_that_its_completions_belong_to() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let mut video = VideoPool { backend_failed: true, ..VideoPool::default() };
        let key = MovieKey::new(SourceId(1), "gap.mkv");
        let scope = ReadScope(None);
        let mut movie = soundcraft_video::Movie::open(soundcraft_video::synth::h264_mkv(25_000_000, None).unwrap()).unwrap();
        let (gap, after, fps) = (0.004, 0.026, 25.0);
        // A picture is presented; the movie was closed, and its next open failed.
        complete_in_ui_frame(&ctx, &mut video, key, Ok(movie.frame_at(after).unwrap()))?;
        video.failed_opens.insert((key, scope.clone()), 0.0);
        video.request_frame(&ctx, key, "gap.mkv", gap, fps);
        let request = last_request(&video)?;
        let (bucket, secs) = (request.bucket, request.secs);

        // The file can be read again: the metadata comes before the blank of the leading gap.
        video.complete_open(key, scope.clone(), Ok(movie.info().clone()), 1.0);
        assert!(
            !video.frame_request_is_cached(&scope, &FrameRequest { movie: key, bucket, secs, in_leading_gap: Some(true), outdated: false }),
            "the request is asked for again"
        );
        video.complete_requested_frame(&ctx, key, &scope, secs, Ok(PlayheadFrame::LeadingGap));
        assert!(video.current(key).is_none(), "the blank of the leading gap replaces the earlier picture");
        Ok(())
    }

    #[test]
    fn the_worker_opens_a_movie_once_for_each_read_scope() {
        let dir = std::env::temp_dir().join(format!("soundcraft-video-scopes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("movie.mp4");
        std::fs::write(&path, soundcraft_video::synth::h264_mp4(2, 2).unwrap()).unwrap();
        let key = MovieKey::new(SourceId(1), &path.to_string_lossy());
        let agent = soundcraft_engine::file_access::AutomationRoots::new(&[dir.as_path()], &[]).unwrap();
        let mut worker = Worker::default();
        let mut opened = |roots: &Option<Arc<soundcraft_engine::file_access::AutomationRoots>>| {
            let done = worker.run(Job::Frame { key, path: path.to_string_lossy().into_owned(), secs: 0.0, reopen: false, roots: roots.clone() });
            done.iter().filter(|done| matches!(done, Done::Info(_, _, Ok(_)))).count()
        };
        // Each scope opens the file under its own authority, and then keeps it.
        assert_eq!([&None, &agent, &None, &agent].map(&mut opened), [1, 1, 0, 0]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
