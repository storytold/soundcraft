//! Video track: the movie pool (opened from `Session::videos` paths, decoded off the UI thread)
//! and thumbnails drawn along video clips in the Edit window.
//!
//! Decoding runs on one background thread on native targets: the playhead frame request always
//! replaces the previous one (latest wins), thumbnails queue behind it. On the web there are no
//! threads, so the same worker runs inline on the UI thread with a per-frame budget.

use crate::SoundApp;
use crate::edit_window::{sample_at, x_of};
use crate::theme::regular;
use egui::{Color32, Painter, Rect, pos2};
use soundcraft_model::{Clip, ClipContent, Session, SourceId};
use soundcraft_time::Samples;
use soundcraft_video::{Frame, Movie, MovieInfo};
use std::collections::HashMap;
use std::sync::{Arc, Weak};

/// `edit.flags` key set while the Video track is offline (Options › Video Track Online).
pub const OFFLINE_FLAG: &str = "video.offline";
/// Most thumbnail textures kept; beyond that the cache is cleared and refilled on demand.
const MAX_THUMBS: usize = 600;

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

enum Job {
    Frame { key: MovieKey, path: String, secs: f64 },
    Thumb { key: MovieKey, path: String, secs: f64, h: u32, tk: ThumbKey },
}

enum PlayheadFrame {
    Picture(Arc<Frame>),
    LeadingGap,
}

enum Done {
    Info(MovieKey, Result<MovieInfo, String>),
    Frame(MovieKey, f64, Result<PlayheadFrame, String>),
    Thumb(ThumbKey, Result<Arc<Frame>, String>),
}

/// Owns the open movies; runs jobs (on the worker thread, or inline on wasm).
#[derive(Default)]
struct Worker {
    movies: HashMap<MovieKey, Result<Movie, String>>,
}

impl Worker {
    fn open(&mut self, key: MovieKey, path: &str, out: &mut Vec<Done>) -> Option<&mut Movie> {
        if !self.movies.contains_key(&key) {
            let m = open_movie(path);
            out.push(Done::Info(key, m.as_ref().map(|m| m.info().clone()).map_err(Clone::clone)));
            // Keep a handful of movies open.
            if self.movies.len() >= 8 {
                self.movies.clear();
            }
            self.movies.insert(key, m);
        }
        self.movies.get_mut(&key).and_then(|m| m.as_mut().ok())
    }

    fn run(&mut self, job: Job) -> Vec<Done> {
        let mut out = Vec::new();
        match job {
            Job::Frame { key, path, secs } => {
                let r = match self.open(key, &path, &mut out) {
                    Some(m) if m.info().in_leading_gap(secs) => Ok(PlayheadFrame::LeadingGap),
                    Some(m) => m.frame_at(secs).map(PlayheadFrame::Picture).map_err(|e| e.to_string()),
                    None => Err("movie offline".to_string()),
                };
                out.push(Done::Frame(key, secs, r));
            }
            Job::Thumb { key, path, secs, h, tk } => {
                let r = match self.open(key, &path, &mut out) {
                    Some(m) => m.thumbnail_at(secs, h).map_err(|e| e.to_string()),
                    None => Err("movie offline".to_string()),
                };
                out.push(Done::Thumb(tk, r));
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
        frame: Option<Job>,
        thumbs: VecDeque<Job>,
        quit: bool,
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
                    Job::Frame { .. } => q.frame = Some(job),
                    Job::Thumb { .. } => {
                        q.thumbs.push_back(job);
                        // Stale requests (scrolled away) are dropped; their slots are freed so
                        // they can be asked again.
                        while q.thumbs.len() > 96 {
                            q.thumbs.pop_front();
                        }
                    }
                }
                cv.notify_one();
            }
        }

        /// Finished jobs.
        pub fn poll(&mut self) -> Vec<Done> {
            self.rx.try_iter().collect()
        }

        /// Thumbnail jobs still waiting (pending slots not listed here were dropped or are running).
        pub fn queued_thumbs(&self) -> Vec<super::ThumbKey> {
            let (lock, _) = &*self.shared;
            lock.lock()
                .map(|q| q.thumbs.iter().filter_map(|j| if let Job::Thumb { tk, .. } = j { Some(*tk) } else { None }).collect())
                .unwrap_or_default()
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
                while q.frame.is_none() && q.thumbs.is_empty() && !q.quit {
                    q = match cv.wait(q) {
                        Ok(q) => q,
                        Err(_) => return,
                    };
                }
                if q.quit {
                    return;
                }
                match q.frame.take() {
                    Some(j) => j,
                    None => match q.thumbs.pop_back() {
                        // Newest first: what is on screen now.
                        Some(j) => j,
                        None => continue,
                    },
                }
            };
            // A decoder bug must not take the app down: contain it to this job.
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker.run(job)));
            match done {
                Ok(done) => {
                    for d in done {
                        if tx.send(d).is_err() {
                            return;
                        }
                    }
                }
                Err(_) => worker = Worker::default(),
            }
            ctx.request_repaint();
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
        frame: Option<Job>,
        thumbs: VecDeque<Job>,
        ctx: egui::Context,
    }

    impl Backend {
        pub fn new(ctx: egui::Context) -> Option<Backend> {
            Some(Backend { worker: Worker::default(), frame: None, thumbs: VecDeque::new(), ctx })
        }
        pub fn submit(&mut self, job: Job) {
            match job {
                Job::Frame { .. } => self.frame = Some(job),
                Job::Thumb { .. } => {
                    self.thumbs.push_back(job);
                    while self.thumbs.len() > 96 {
                        self.thumbs.pop_front();
                    }
                }
            }
        }
        /// Run at most one frame and two thumbnails per UI frame.
        pub fn poll(&mut self) -> Vec<Done> {
            let mut out = Vec::new();
            if let Some(j) = self.frame.take() {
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
        pub fn queued_thumbs(&self) -> Vec<super::ThumbKey> {
            self.thumbs.iter().filter_map(|j| if let Job::Thumb { tk, .. } = j { Some(*tk) } else { None }).collect()
        }
    }
}

enum Slot {
    /// Requested at this UI time (seconds).
    Pending(f64),
    Ready(egui::TextureHandle),
    Failed,
}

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
}

/// The UI's movie cache: decoded pictures as textures (never serialised; rebuilt from paths).
#[derive(Default)]
pub struct VideoPool {
    backend: Option<backend::Backend>,
    backend_failed: bool,
    infos: HashMap<MovieKey, Result<MovieInfo, String>>,
    thumbs: HashMap<ThumbKey, Slot>,
    current: Option<PresentedFrame>,
    current_err: Option<(MovieKey, String)>,
    /// Last frame request (to avoid re-sending identical requests).
    last_req: Option<FrameRequest>,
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
        let done = b.poll();
        let queued: std::collections::HashSet<ThumbKey> = b.queued_thumbs().into_iter().collect();
        for d in done {
            match d {
                Done::Info(k, info) => {
                    self.infos.insert(k, info);
                }
                Done::Frame(k, secs, r) => self.complete_requested_frame(ctx, k, secs, r),
                Done::Thumb(tk, r) => {
                    let slot = match r {
                        Ok(f) => Slot::Ready(ctx.load_texture(format!("video-thumb-{tk:?}"), color_image(&f), egui::TextureOptions::LINEAR)),
                        Err(_) => Slot::Failed,
                    };
                    self.thumbs.insert(tk, slot);
                }
            }
        }
        // Pending slots whose job fell off the queue (scrolled away) may be asked for again; the
        // one being decoded right now is not queued either, so give it a moment.
        let now = ctx.input(|i| i.time);
        self.thumbs.retain(|k, s| !matches!(s, Slot::Pending(t) if now - *t > 2.0 && !queued.contains(k)));
    }

    fn complete_requested_frame(&mut self, ctx: &egui::Context, movie: MovieKey, secs: f64, result: Result<PlayheadFrame, String>) {
        let current_in_gap = self
            .last_req
            .as_ref()
            .is_some_and(|request| request.movie == movie && request.in_leading_gap.or_else(|| self.leading_gap(movie, request.secs)) == Some(true));
        match result {
            Ok(PlayheadFrame::LeadingGap) => {
                // Blank completions are interchangeable within the same movie's leading gap.
                let Some(request) = self.last_req.as_mut().filter(|request| request.movie == movie && (request.secs == secs || current_in_gap))
                else {
                    return;
                };
                // The first request can precede receipt of the movie metadata.
                request.in_leading_gap = Some(true);
                if self.current.as_ref().is_some_and(|frame| frame.movie == movie) {
                    self.current = None;
                }
                if self.current_err.as_ref().is_some_and(|(key, _)| *key == movie) {
                    self.current_err = None;
                }
            }
            // Playback can advance while a decode is running. Continue displaying those frames
            // during playback, but discard an earlier completion while the playhead is in a gap.
            _ if current_in_gap && self.last_req.as_ref().is_some_and(|request| request.secs != secs) => {}
            Ok(PlayheadFrame::Picture(frame)) => self.complete_frame(ctx, movie, Ok(frame)),
            Err(error) => self.complete_frame(ctx, movie, Err(error)),
        }
    }

    fn complete_frame(&mut self, ctx: &egui::Context, movie: MovieKey, result: Result<Arc<Frame>, String>) {
        let frame = match result {
            Ok(frame) => frame,
            Err(error) => {
                self.current_err = Some((movie, error));
                return;
            }
        };
        self.current_err = None;
        self.frames_shown += 1;

        match &mut self.current {
            Some(current) if current.movie == movie && std::ptr::eq(current.frame.as_ptr(), Arc::as_ptr(&frame)) => {}
            Some(current) => {
                current.texture.set(color_image(&frame), egui::TextureOptions::LINEAR);
                current.movie = movie;
                current.frame = Arc::downgrade(&frame);
            }
            None => {
                self.current = Some(PresentedFrame {
                    movie,
                    frame: Arc::downgrade(&frame),
                    texture: ctx.load_texture("video-frame", color_image(&frame), egui::TextureOptions::LINEAR),
                });
            }
        }
    }

    pub fn info(&self, key: MovieKey) -> Option<&Result<MovieInfo, String>> {
        self.infos.get(&key)
    }

    fn leading_gap(&self, key: MovieKey, secs: f64) -> Option<bool> {
        // A failed open has a known outcome. An opening movie still has an unknown frame boundary.
        self.info(key).map(|info| info.as_ref().is_ok_and(|info| info.in_leading_gap(secs)))
    }

    /// Ask for the picture at `secs` of the movie (the Video window).
    pub fn request_frame(&mut self, ctx: &egui::Context, key: MovieKey, path: &str, secs: f64, fps: f64) {
        let bucket = (secs * fps.max(1.0) * 4.0).floor() as i64;
        let in_leading_gap = self.leading_gap(key, secs);
        if self.last_req.as_ref().is_some_and(|request| {
            request.movie == key
                && request.bucket == bucket
                && request.in_leading_gap == in_leading_gap
                && (in_leading_gap.is_some() || request.secs == secs)
        }) {
            return;
        }
        self.last_req = Some(FrameRequest { movie: key, bucket, secs, in_leading_gap });
        let path = path.to_string();
        if let Some(b) = self.backend(ctx) {
            b.submit(Job::Frame { key, path, secs });
        }
    }

    /// The current playhead picture for `key`, if one has been decoded.
    pub fn current(&self, key: MovieKey) -> Option<&egui::TextureHandle> {
        self.current.as_ref().filter(|c| c.movie == key).map(|c| &c.texture)
    }

    pub fn current_error(&self, key: MovieKey) -> Option<&str> {
        self.current_err.as_ref().filter(|c| c.0 == key).map(|c| c.1.as_str())
    }

    /// A thumbnail at `secs`, `h` pixels high; requested in the background when missing.
    pub fn thumb(&mut self, ctx: &egui::Context, key: MovieKey, path: &str, secs: f64, h: u32) -> Option<egui::TextureHandle> {
        let tk = (key, (secs * 1000.0).round() as i64, h);
        match self.thumbs.get(&tk) {
            Some(Slot::Ready(t)) => return Some(t.clone()),
            Some(Slot::Pending(_) | Slot::Failed) => return None,
            None => {}
        }
        if self.thumbs.len() >= MAX_THUMBS {
            self.thumbs.retain(|_, s| matches!(s, Slot::Pending(_)));
        }
        self.thumbs.insert(tk, Slot::Pending(ctx.input(|i| i.time)));
        let path = path.to_string();
        if let Some(b) = self.backend(ctx) {
            b.submit(Job::Thumb { key, path, secs, h, tk });
        }
        None
    }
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
            if let Some(Err(e)) = app.video.info(key) {
                p.text(
                    vis.center(),
                    egui::Align2::CENTER_CENTER,
                    crate::localized_format!("media offline: {e}", e = crate::localization::text(e)),
                    regular(10.0),
                    Color32::from_rgb(220, 120, 120),
                );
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
    use super::{Arc, Color32, Frame, MovieKey, PlayheadFrame, SourceId, VideoPool, open_movie};

    fn picture(index: usize, pixel: Color32) -> Arc<Frame> {
        Arc::new(Frame { width: 1, height: 1, rgba: pixel.to_array().to_vec(), index, time: index as f64 / 30.0 })
    }

    fn complete_in_ui_frame(
        ctx: &egui::Context,
        video: &mut VideoPool,
        movie: MovieKey,
        result: Result<Arc<Frame>, String>,
    ) -> Result<(egui::TextureId, Vec<egui::epaint::ImageDelta>), &'static str> {
        let mut result = Some(result);
        let mut delta = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                if let Some(result) = result.take() {
                    video.complete_frame(ui.ctx(), movie, result);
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
        video.infos.insert(key, Ok(movie.info().clone()));
        complete_in_ui_frame(&ctx, &mut video, key, Ok(frame.clone()))?;

        assert!(movie.info().in_leading_gap(earlier_gap_time));
        video.request_frame(&ctx, key, "gap.mkv", earlier_gap_time, fps);
        let earlier_bucket = video.last_req.as_ref().unwrap().bucket;
        video.request_frame(&ctx, key, "gap.mkv", before, fps);
        let bucket = video.last_req.as_ref().unwrap().bucket;
        assert_ne!(earlier_bucket, bucket);
        video.complete_requested_frame(&ctx, MovieKey::new(SourceId(2), "other.mkv"), earlier_gap_time, Ok(PlayheadFrame::LeadingGap));
        assert!(video.current(key).is_some(), "another movie's blank must not clear the current picture");
        video.complete_requested_frame(&ctx, key, earlier_gap_time, Ok(PlayheadFrame::LeadingGap));
        assert!(video.current(key).is_none(), "an earlier blank covers the new time in the same leading gap");
        video.complete_requested_frame(&ctx, key, after, Ok(PlayheadFrame::Picture(frame.clone())));
        assert!(video.current(key).is_none(), "an earlier decode must not fill the gap");
        assert!(video.current_error(key).is_none());

        video.request_frame(&ctx, key, "gap.mkv", after, fps);
        let request = video.last_req.as_ref().unwrap();
        assert_eq!(request.bucket, bucket);
        assert_eq!(request.in_leading_gap, Some(false));
        assert_eq!(request.secs, after);
        let mut delta = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                video.complete_requested_frame(ui.ctx(), key, after - 0.0005, Ok(PlayheadFrame::Picture(frame.clone())));
            })
            .textures_delta;
        let updates = video.current(key).map(egui::TextureHandle::id).and_then(|texture| delta.set.remove(&texture));
        delta.clear();
        assert!(updates.is_some_and(|updates| !updates.into_vec().is_empty()), "the first picture after the gap must be uploaded");
        video.complete_requested_frame(&ctx, key, before, Ok(PlayheadFrame::LeadingGap));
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
        let bucket = video.last_req.as_ref().unwrap().bucket;
        assert_eq!(video.last_req.as_ref().unwrap().in_leading_gap, None);
        video.request_frame(&ctx, key, "opening.mkv", after, fps);
        let request = video.last_req.as_ref().unwrap();
        assert_eq!(request.bucket, bucket);
        assert_eq!(request.secs, after, "an unknown request must retain the newer playhead time");

        // The worker sends metadata before delivering its first frame result.
        video.infos.insert(key, Ok(movie.info().clone()));
        video.complete_requested_frame(&ctx, key, before, Ok(PlayheadFrame::LeadingGap));
        assert!(video.current(key).is_some(), "the earlier blank must not clear a request after the gap");
        video.request_frame(&ctx, key, "opening.mkv", after, fps);
        assert_eq!(video.last_req.as_ref().unwrap().in_leading_gap, Some(false));
        video.request_frame(&ctx, key, "opening.mkv", after + 0.001, fps);
        assert_eq!(video.last_req.as_ref().unwrap().secs, after, "known requests still deduplicate inside a bucket");

        let second = MovieKey::new(SourceId(2), "second.mkv");
        video.request_frame(&ctx, second, "second.mkv", after, fps);
        video.request_frame(&ctx, second, "second.mkv", before, fps);
        video.infos.insert(second, Ok(movie.info().clone()));
        let mut delta = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                video.complete_requested_frame(ui.ctx(), second, after, Ok(PlayheadFrame::Picture(frame.clone())));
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
}
