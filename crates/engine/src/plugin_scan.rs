//! A plugin scan that runs while the window keeps drawing: `plugins.scan` with `background` starts it on the hosts'
//! own background scans (in helper processes), and [`PluginScan::status`] says how far it got and what it read. One
//! runs at a time.

use crate::plugin_catalog::Format;
use serde::Serialize;
use soundcraft_clap_host as clap;
use soundcraft_vst3_host as vst3;
use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError};

/// Which files a scan reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanMode {
    /// The new and changed ones.
    #[default]
    New,
    /// Every one again.
    All,
    /// One again, picked by its plugin or by its path.
    File,
}

/// What a finished scan took in, over every format it scanned.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PluginScanResult {
    pub mode: ScanMode,
    /// The plugins in the files read.
    pub scanned: usize,
    /// The files read.
    pub files: usize,
    /// How many of those files couldn't be loaded.
    pub failures: usize,
    /// A format's scan ended without a result, so the counts leave its files out.
    pub incomplete: bool,
    /// Why the file of a [`ScanMode::File`] scan couldn't be loaded. It names the file, so it isn't part of the result
    /// as every caller gets it: the command adds it for one that may read any file.
    #[serde(skip)]
    pub reason: Option<String>,
}

impl PluginScanResult {
    pub(crate) fn add(&mut self, files: usize, plugins: usize, failures: usize) {
        self.files += files;
        self.scanned += plugins;
        self.failures += failures;
    }
}

/// Where the background scan is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PluginScanStatus {
    pub running: bool,
    /// Files handled so far, of `total` (0 until the folders are listed).
    pub done: usize,
    pub total: usize,
    /// How many scans asked for in the background have finished, so a caller sees a new `last`.
    pub finished: u64,
    /// What the last of them read.
    pub last: Option<PluginScanResult>,
}

/// Why a background scan can't start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanBlocked {
    /// This build hosts no CLAP or VST3 plugins (the web).
    Unavailable,
    /// Automation roots are in force here, which a scan on another thread would not keep to.
    Confined,
    /// CLAP and VST3 are both switched off.
    FormatsOff,
}

impl ScanBlocked {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Unavailable => "this version of Orion-Studio can't scan for CLAP and VST3 plugins",
            Self::Confined => "a background scan can't run under automation roots: leave `background` out",
            Self::FormatsOff => "CLAP and VST3 are switched off (plugins.set_format)",
        }
    }
}

/// What a host's scan answered so far.
enum Answer {
    Running,
    Read {
        files: usize,
        plugins: usize,
        failures: usize,
        /// Why the one file it was asked for couldn't be loaded.
        reason: Option<String>,
    },
    /// It ended without a result.
    Lost,
}

/// One host's part of the scan.
struct Job {
    ask: Box<dyn FnMut() -> Answer + Send>,
    progress: fn() -> Option<(usize, usize)>,
    answer: Answer,
    done: usize,
    total: usize,
}

impl Job {
    /// `told`: where the host sends what it read.
    fn new<R: Send + 'static>(told: Receiver<R>, counts: fn(R) -> (usize, usize, usize), progress: fn() -> Option<(usize, usize)>) -> Self {
        let read = move |r| {
            let (files, plugins, failures) = counts(r);
            Answer::Read { files, plugins, failures, reason: None }
        };
        Self::told(told, read, progress)
    }

    /// The scan of one file, whose host answers with its plugins or why it couldn't be loaded.
    fn file<E: ToString + Send + 'static>(told: Receiver<Result<usize, E>>, progress: fn() -> Option<(usize, usize)>) -> Self {
        let read = |r: Result<usize, E>| match r {
            Ok(plugins) => Answer::Read { files: 1, plugins, failures: 0, reason: None },
            Err(why) => Answer::Read { files: 1, plugins: 0, failures: 1, reason: Some(why.to_string()) },
        };
        Self::told(told, read, progress)
    }

    fn told<R: Send + 'static>(told: Receiver<R>, read: impl Fn(R) -> Answer + Send + 'static, progress: fn() -> Option<(usize, usize)>) -> Self {
        let ask = move || match told.try_recv() {
            Ok(r) => read(r),
            Err(TryRecvError::Empty) => Answer::Running,
            Err(TryRecvError::Disconnected) => Answer::Lost,
        };
        Self { ask: Box::new(ask), progress, answer: Answer::Running, done: 0, total: 0 }
    }

    /// The part of a host that got no thread for its scan: over, without a result.
    fn lost() -> Self {
        Self { ask: Box::new(|| Answer::Lost), progress: || None, answer: Answer::Lost, done: 0, total: 0 }
    }
}

/// The background scan and what the last one read.
#[derive(Default)]
pub struct PluginScan {
    /// The hosts of the running scan, those that answered too; empty when none runs.
    jobs: Vec<Job>,
    /// What the running scan reads.
    mode: ScanMode,
    finished: u64,
    last: Option<PluginScanResult>,
}

impl PluginScan {
    /// Starts the hosts' background scans, for new and changed files or with `all` for every file. `false`, with
    /// nothing started, where a scan loads plugins in this process: that stays on the thread that asks. An error when no
    /// host got a thread for its scan; with one that did, the scan runs and ends `incomplete`.
    pub(crate) fn start(&mut self, all: bool, clap_on: bool, vst3_on: bool) -> Result<bool, &'static str> {
        if (clap_on && clap::scans_in_process()) || (vst3_on && vst3::scans_in_process()) {
            return Ok(false);
        }
        let clap = clap_on
            .then(|| clap::scan_reporting_in_background(all).map(|told| Job::new(told, |r| (r.files, r.plugins, r.failures), clap::scan_progress)));
        let vst3 = vst3_on
            .then(|| vst3::scan_reporting_in_background(all).map(|told| Job::new(told, |r| (r.files, r.plugins, r.failures), vst3::scan_progress)));
        self.follow([clap, vst3].into_iter().flatten().collect())?;
        self.mode = if all { ScanMode::All } else { ScanMode::New };
        Ok(true)
    }

    /// Counts `units` Audio Units, read beside the scan that just started, as its plugins.
    pub(crate) fn count_units(&mut self, units: usize) {
        self.jobs.push(Job { answer: Answer::Read { files: 0, plugins: units, failures: 0, reason: None }, ..Job::lost() });
    }

    /// Starts reading one file again on its host's background thread, answered as [`Self::start`] is.
    pub(crate) fn start_file(&mut self, format: Format, path: &Path) -> Result<bool, &'static str> {
        let job = match format {
            Format::Clap if clap::scans_in_process() => return Ok(false),
            Format::Clap => clap::rescan_file_in_background(path.to_path_buf()).map(|told| Job::file(told, clap::scan_progress)),
            _ if vst3::scans_in_process() => return Ok(false),
            _ => vst3::rescan_file_in_background(path.to_path_buf()).map(|told| Job::file(told, vst3::scan_progress)),
        };
        self.follow(vec![job])?;
        self.mode = ScanMode::File;
        Ok(true)
    }

    /// Follows the hosts asked to scan; `None` is one that couldn't start.
    fn follow(&mut self, hosts: Vec<Option<Job>>) -> Result<(), &'static str> {
        if hosts.iter().all(Option::is_none) {
            return Err("the plugin scan couldn't start: the system gave it no thread");
        }
        self.jobs = hosts.into_iter().map(|job| job.unwrap_or_else(Job::lost)).collect();
        Ok(())
    }

    /// Takes the result of a scan that is over.
    pub(crate) fn finish(&mut self, result: PluginScanResult) {
        self.jobs.clear();
        self.finished += 1;
        self.last = Some(result);
    }

    /// How far the scan got. Never waits for it.
    pub fn status(&mut self) -> PluginScanStatus {
        for job in self.jobs.iter_mut().filter(|j| matches!(j.answer, Answer::Running)) {
            job.answer = (job.ask)();
            match job.answer {
                Answer::Running => (job.done, job.total) = (job.progress)().unwrap_or((job.done, job.total)),
                Answer::Read { files, .. } => (job.done, job.total) = (files, files),
                Answer::Lost => {}
            }
        }
        if !self.jobs.is_empty() && !self.jobs.iter().any(|j| matches!(j.answer, Answer::Running)) {
            let mut result = PluginScanResult { mode: self.mode, ..Default::default() };
            for job in &mut self.jobs {
                match &mut job.answer {
                    Answer::Read { files, plugins, failures, reason } => {
                        result.add(*files, *plugins, *failures);
                        result.reason = result.reason.take().or_else(|| reason.take());
                    }
                    _ => result.incomplete = true,
                }
            }
            self.finish(result);
        }
        PluginScanStatus {
            running: !self.jobs.is_empty(),
            done: self.jobs.iter().map(|j| j.done).sum(),
            total: self.jobs.iter().map(|j| j.total).sum(),
            finished: self.finished,
            last: self.last.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Job, PluginScan, ScanMode};
    use crate::file_access::{AutomationRoots, confine};
    use serde_json::json;
    use std::sync::mpsc::channel;

    /// The scan is over once every host answered, with their counts together; one that ended without an answer is
    /// said, never taken for a host with nothing new.
    #[test]
    fn a_scan_ends_when_every_host_answered_and_says_when_one_did_not() {
        let ((clap, from_clap), (vst3, from_vst3)) = (channel(), channel());
        let mut scan = PluginScan::default();
        scan.jobs.push(Job::new(from_clap, |r| r, || Some((1, 4))));
        scan.jobs.push(Job::new(from_vst3, |r| r, || Some((2, 6))));
        let now = scan.status();
        assert!(now.running && now.last.is_none());
        assert_eq!((now.done, now.total), (3, 10), "both hosts' files are counted");
        clap.send((4, 7, 1)).unwrap();
        let now = scan.status();
        assert!(now.running, "one host is still reading");
        assert_eq!(now.done, 6, "the finished host's files stay counted");
        drop(vst3);
        let now = scan.status();
        let last = now.last.expect("it is over");
        assert!(!now.running && last.incomplete, "{last:?}");
        assert_eq!((last.files, last.scanned, last.failures), (4, 7, 1));
        assert_eq!(scan.status().finished, now.finished, "and finishes once");
    }

    /// A host that couldn't start doesn't hide the scan of the one that did: it is followed to its end, which says that
    /// it isn't the whole result. With neither started, there is no scan.
    #[test]
    fn a_host_that_cant_start_leaves_the_other_ones_scan_followed() {
        let (host, told) = channel();
        let mut scan = PluginScan::default();
        scan.follow(vec![Some(Job::new(told, |r| r, || Some((1, 4)))), None]).unwrap();
        assert!(scan.status().running);
        host.send((4, 7, 1)).unwrap();
        let now = scan.status();
        let last = now.last.expect("it is over");
        assert!(!now.running && last.incomplete && last.scanned == 7, "{last:?}");
        assert!(scan.follow(vec![None, None]).is_err());
        assert!(!scan.status().running);
    }

    /// A file read again on its own answers with its plugins, or why it couldn't be loaded. That names the file, so a
    /// call that may not read every file isn't told.
    #[test]
    fn a_file_that_cant_be_loaded_says_why_except_under_an_agents_roots() {
        let dir = tempfile::tempdir().unwrap();
        let roots = AutomationRoots::new(&[dir.path()], &[dir.path()]).unwrap().unwrap();
        let mut e = crate::Engine::default();
        let (host, told) = channel::<Result<usize, String>>();
        e.plugin_scan.jobs.push(Job::file(told, || Some((0, 1))));
        e.plugin_scan.mode = ScanMode::File;
        host.send(Err("no plugin in /somewhere/Broken.clap".into())).unwrap();
        let last = |e: &mut crate::Engine| e.execute("plugins.scan_status", &json!({})).unwrap()["last"].clone();
        let open = last(&mut e);
        assert_eq!((&open["mode"], &open["failures"]), (&json!("file"), &json!(1)));
        assert!(open["reason"].as_str().is_some_and(|r| r.contains("Broken.clap")), "{open}");
        let confined = confine(Some(&roots), || last(&mut e));
        assert!(!confined.to_string().contains("Broken.clap") && confined["failures"] == 1, "{confined}");
    }

    /// A scan or a removed folder would wait for the running scan, and the window with it: refused until it ends.
    #[test]
    fn what_would_wait_for_a_running_scan_is_refused() {
        let mut e = crate::Engine::default();
        // Nothing here may load this machine's plugins.
        for format in ["clap", "vst3"] {
            e.execute("plugins.set_format", &json!({"format": format, "on": false})).unwrap();
        }
        let (host, told) = channel();
        e.plugin_scan.jobs.push(Job::new(told, |r| r, || None));
        for (id, params) in [
            ("plugins.scan", json!({})),
            ("plugins.list", json!({"scan": true})),
            ("plugins.remove_folder", json!({"format": "clap", "path": "anywhere"})),
        ] {
            let err = e.execute(id, &params).unwrap_err().to_string();
            assert!(err.contains("is running"), "{id}: {err}");
        }
        assert!(e.execute("plugins.list", &json!({})).is_ok(), "reading the list doesn't wait");
        host.send((1, 2, 0)).unwrap();
        assert_eq!(e.execute("plugins.scan_status", &json!({})).unwrap()["last"]["scanned"], 2);
        assert!(e.execute("plugins.scan", &json!({})).is_ok(), "over, so a scan runs again");
    }

    /// A background scan says why it can't start: under an agent's roots, which another thread wouldn't keep to, with
    /// both formats off, or asked for a plugin that has no file.
    #[test]
    fn a_background_scan_that_cant_start_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let roots = AutomationRoots::new(&[dir.path()], &[dir.path()]).unwrap().unwrap();
        let mut e = crate::Engine::default();
        for format in ["clap", "vst3"].into_iter().chain(cfg!(target_os = "macos").then_some("au")) {
            e.execute("plugins.set_format", &json!({"format": format, "on": false})).unwrap();
        }
        let refused = |e: &mut crate::Engine, p: serde_json::Value| e.execute("plugins.scan", &p).unwrap_err().to_string();
        let background = json!({"background": true});
        assert!(refused(&mut e, background.clone()).contains("switched off"));
        let confined = confine(Some(&roots), || refused(&mut e, background.clone()));
        assert!(confined.contains("automation roots") && !confined.contains("switched off"), "{confined}");
        assert!(refused(&mut e, json!({"background": true, "plugin": "compressor"})).contains("no file to scan"));
        assert_eq!(e.plugin_scan_status().finished, 0, "a refused scan isn't one that finished");
    }
}
