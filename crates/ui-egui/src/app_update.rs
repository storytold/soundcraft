//! Updates of Orion-Studio from the releases of its GitHub repository: looked for from the About window, downloaded, checked
//! against the sum GitHub gives, and put in place once the app has closed. Nothing is asked of the network unless the user
//! does. How a release is made: docs/mises-a-jour.md.

use crate::SoundApp;
use crate::localization::text;
use craft_update::http::{Fetched, Stop, Transfer};
use craft_update::{Http, Release};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// Where the releases are.
pub const REPOSITORY: &str = "declic29/ORION-STUDIO";
/// The program's name in a release. A copy built from the source has another one, and isn't replaced.
pub const PROGRAM: &str = "Orion-Studio.exe";
/// The argument that has a copy of the program put the update in place.
const FINISH: &str = "--finish-orion-update";
const OUTCOME: &str = "outcome.txt";
/// The copy of the program that puts the update in place.
const HELPER: &str = "finish-update.exe";

/// A newer release, and its file for this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Offer {
    version: String,
    notes: String,
    page: String,
    file: Option<File>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct File {
    name: String,
    url: String,
    size: u64,
    sha256: String,
}

#[derive(Debug)]
enum Step {
    Checked(Option<Offer>),
    Progress(u64, u64),
    Downloaded(PathBuf),
    Failed(String),
}

#[derive(Debug, Default)]
enum State {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Offered(Offer),
    Downloading(Offer, u64, u64),
    /// Downloaded and checked: goes in place when the app closes.
    Ready(Offer, PathBuf),
    Failed(String),
}

/// What the About window shows of it.
#[derive(Default)]
pub(crate) struct AppUpdate {
    state: State,
    steps: Option<Receiver<Step>>,
    stop: Arc<Stop>,
}

/// The newest release in GitHub's `list` when it is newer than `running`.
fn offer(list: &str, running: &str) -> Result<Option<Offer>, String> {
    let Some(running) = craft_update::parse_version(running) else { return Ok(None) };
    let latest = craft_update::parse_github_release_list(list, REPOSITORY, false)?;
    let newer = |r: &Release| r.version.as_ref().is_some_and(|v| craft_update::version::offers_update(v, &running));
    Ok(latest.filter(newer).map(|r| Offer {
        version: r.version_label(),
        file: r.assets.iter().find_map(|a| {
            let ours = a.name.starts_with("Orion-Studio-") && a.name.ends_with("-windows-x64.zip");
            // Without its sum it can't be checked, so it isn't installed.
            ours.then(|| Some(File { name: a.name.clone(), url: a.url.clone(), size: a.size, sha256: a.sha256.clone()? })).flatten()
        }),
        notes: r.notes,
        page: r.html_url,
    }))
}

fn http() -> Result<Http, String> {
    Http::new(concat!("Orion-Studio/", env!("CARGO_PKG_VERSION")))
}

fn look() -> Result<Option<Offer>, String> {
    match http()?.get_api(&format!("https://api.github.com/repos/{REPOSITORY}/releases?per_page=30"), None)? {
        Fetched::Body { text, .. } => offer(&text, env!("CARGO_PKG_VERSION")),
        Fetched::NotModified => Ok(None),
        Fetched::RateLimited { .. } => Err("GitHub was asked too often: try again in an hour".into()),
        Fetched::NotFound => Err("the Orion-Studio repository can't be read on GitHub".into()),
    }
}

/// Where a download and what became of it are kept.
fn folder() -> PathBuf {
    std::env::temp_dir().join("orion-studio-update")
}

fn download(file: &File, stop: &Stop, steps: &Sender<Step>) -> Result<PathBuf, String> {
    let folder = folder();
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let to = folder.join(&file.name);
    http()?.download(&file.url, &to, file.size, &file.sha256, stop, &mut |t| {
        if let Transfer::Bytes { done, total } = t {
            let _ = steps.send(Step::Progress(done, total));
        }
    })?;
    Ok(to)
}

/// Whether this copy can be replaced: one from a release, in a folder that can be written to.
fn replaceable() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let named = exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case(PROGRAM));
    let writable = |dir: &Path| {
        let probe = dir.join(".orion-update");
        std::fs::write(&probe, b"").is_ok() && std::fs::remove_file(&probe).is_ok()
    };
    // `packaging/windows/orion.ps1` says that it makes a release; a copy built with cargo has the same name on Windows.
    cfg!(windows) && option_env!("ORION_RELEASE").is_some() && named && exe.parent().is_some_and(writable)
}

impl AppUpdate {
    fn run(&mut self, ctx: &egui::Context, work: impl FnOnce(&Stop, &Sender<Step>) -> Step + Send + 'static) {
        let (sender, steps) = channel();
        self.stop = Arc::default();
        let (stop, ctx) = (self.stop.clone(), ctx.clone());
        let started = std::thread::Builder::new().name("app-update".into()).spawn(move || {
            let last = work(&stop, &sender);
            let _ = sender.send(last);
            ctx.request_repaint();
        });
        match started {
            Ok(_) => self.steps = Some(steps),
            Err(e) => self.state = State::Failed(e.to_string()),
        }
    }

    fn check(&mut self, ctx: &egui::Context) {
        self.state = State::Checking;
        self.run(ctx, |_, _| look().map_or_else(Step::Failed, Step::Checked));
    }

    fn fetch(&mut self, ctx: &egui::Context, offer: Offer) {
        let Some(file) = offer.file.clone() else { return };
        self.state = State::Downloading(offer, 0, file.size);
        self.run(ctx, move |stop, steps| download(&file, stop, steps).map_or_else(Step::Failed, Step::Downloaded));
    }

    /// Takes what the work in hand has said since the last frame.
    fn follow(&mut self) {
        while let Some(step) = self.steps.as_ref().and_then(|s| s.try_recv().ok()) {
            let state = std::mem::take(&mut self.state);
            self.state = match (step, state) {
                (Step::Checked(Some(offer)), _) => State::Offered(offer),
                (Step::Checked(None), _) => State::UpToDate,
                (Step::Progress(done, total), State::Downloading(offer, ..)) => State::Downloading(offer, done, total),
                (Step::Downloaded(file), State::Downloading(offer, ..)) => State::Ready(offer, file),
                (Step::Failed(why), _) => State::Failed(why),
                (_, state) => state,
            };
        }
    }
}

/// The updates' part of the About window.
pub(crate) fn section(app: &mut SoundApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    app.app_update.follow();
    ui.add_space(6.0);
    ui.separator();
    if matches!(app.app_update.state, State::Checking | State::Downloading(..)) {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    let state = std::mem::take(&mut app.app_update.state);
    let mut check = false;
    let mut fetch = None;
    let mut quit = false;
    match &state {
        State::Idle => check = ui.button(text("Check for Updates")).clicked(),
        State::Checking => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(text("Looking for updates on GitHub…"));
            });
        }
        State::UpToDate => {
            ui.label(text("Orion-Studio is up to date."));
            check = ui.button(text("Check Again")).clicked();
        }
        State::Failed(why) => {
            ui.label(crate::localized_format!("The update failed: {reason}", reason = crate::localization::error_text(why)));
            check = ui.button(text("Try Again")).clicked();
        }
        State::Offered(offer) => {
            news(ui, offer);
            if offer.file.is_some() && replaceable() {
                if ui.button(text("Download and Install")).clicked() {
                    fetch = Some(offer.clone());
                }
            } else {
                ui.label(text("This copy isn't replaced by itself: download the new one from its page."));
                if ui.button(text("Open the Download Page")).clicked() {
                    ctx.open_url(egui::OpenUrl::new_tab(&offer.page));
                }
            }
        }
        State::Downloading(offer, done, total) => {
            news(ui, offer);
            let part = if *total == 0 { 0.0 } else { (*done as f64 / *total as f64) as f32 };
            ui.add(egui::ProgressBar::new(part).show_percentage());
            if ui.button(text("Cancel")).clicked() {
                app.app_update.stop.cancel();
                app.app_update.steps = None;
                app.app_update.state = State::Offered(offer.clone());
                return;
            }
        }
        State::Ready(offer, _) => {
            news(ui, offer);
            ui.label(text("The update is installed when Orion-Studio closes."));
            quit = ui.button(text("Restart Now")).clicked();
        }
    }
    app.app_update.state = state;
    if check {
        app.app_update.check(&ctx);
    }
    if let Some(offer) = fetch {
        app.app_update.fetch(&ctx, offer);
    }
    if quit {
        // It asks about a session that isn't saved first.
        let _ = crate::dialogs::run_or_ask(app, "app.quit", json!({}));
    }
}

fn news(ui: &mut egui::Ui, offer: &Offer) {
    ui.strong(crate::localized_format!("Version {version} is available", version = offer.version));
    if !offer.notes.trim().is_empty() {
        egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| ui.label(offer.notes.trim()));
    }
}

/// As the app ends: has a copy of the program put a downloaded update in place and start it.
pub(crate) fn start_pending(app: &mut SoundApp) {
    let State::Ready(offer, file) = std::mem::take(&mut app.app_update.state) else { return };
    let Some(sum) = offer.file.map(|f| f.sha256) else { return };
    let started = std::env::current_exe().and_then(|exe| {
        let helper = folder().join(HELPER);
        std::fs::copy(&exe, &helper)?;
        let into = exe.parent().unwrap_or(Path::new(".")).to_path_buf();
        // On a computer without them, the program needs the libraries beside it wherever it runs.
        for library in ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll"] {
            if into.join(library).is_file() {
                std::fs::copy(into.join(library), folder().join(library))?;
            }
        }
        std::process::Command::new(helper).arg(FINISH).arg(std::process::id().to_string()).arg(&file).arg(sum).arg(into).arg(offer.version).spawn()
    });
    if let Err(e) = started {
        log::error!("the update can't be put in place: {e}");
    }
}

/// What the last update came to, once.
pub(crate) fn report(app: &mut SoundApp) {
    let file = folder().join(OUTCOME);
    let Ok(outcome) = std::fs::read_to_string(&file) else { return };
    if let Err(e) = std::fs::remove_file(file) {
        log::warn!("update outcome: {e}");
    }
    // It has ended by now, or goes at the next update.
    let _ = std::fs::remove_file(folder().join(HELPER));
    match outcome.split_once('\n') {
        Some(("done", version)) => app.ui.say(crate::localized_format!("Orion-Studio was updated to version {version}", version = version)),
        Some((_, why)) => {
            app.app_update.state = State::Failed(why.to_owned());
            app.ui.show_about = true;
        }
        None => {}
    }
}

/// The helper's side of [`start_pending`]: `None` for any other start of the program. The exit code when it was one.
pub fn finish(args: &[std::ffi::OsString]) -> Option<i32> {
    let [flag, pid, zip, sum, into, version] = args else { return None };
    if flag != FINISH {
        return None;
    }
    let (zip, into, version) = (Path::new(zip), Path::new(into), version.to_string_lossy());
    let done = put_in_place(pid.to_string_lossy().parse().unwrap_or(0), zip, &sum.to_string_lossy(), into);
    let outcome = match &done {
        Ok(()) => format!("done\n{version}"),
        Err(why) => format!("failed\n{why}"),
    };
    let _ = std::fs::write(folder().join(OUTCOME), outcome);
    let _ = std::fs::remove_file(zip);
    let _ = std::process::Command::new(into.join(PROGRAM)).current_dir(into).spawn();
    Some(i32::from(done.is_err()))
}

#[cfg(windows)]
fn put_in_place(pid: u32, zip: &Path, sum: &str, into: &Path) -> Result<(), String> {
    use std::time::Duration;
    if !craft_update::process::wait_for_exit(pid, Duration::from_secs(120)) {
        return Err("Orion-Studio was still running".into());
    }
    let found = craft_update::http::sha256_file(zip)?;
    if !found.eq_ignore_ascii_case(sum) {
        return Err("the downloaded file was changed".into());
    }
    let unpack = || craft_update::portable::unpack_over(zip, &folder().join("unpacked"), into, std::ffi::OsStr::new(PROGRAM), &|_| Ok(()));
    let mut done = unpack();
    // The plug-ins' own processes may take a moment longer to let go of their files.
    for _ in 0..5 {
        if done.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
        done = unpack();
    }
    done
}

#[cfg(not(windows))]
fn put_in_place(_: u32, _: &Path, _: &str, _: &Path) -> Result<(), String> {
    Err("updates are installed on Windows only".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, name: &str, digest: bool) -> String {
        let sum = if digest { format!(r#","digest":"sha256:{}""#, "ab".repeat(32)) } else { String::new() };
        format!(
            r#"{{"tag_name":"{tag}","name":"x","body":"Nouveau","draft":false,"prerelease":false,
            "html_url":"https://github.com/declic29/ORION-STUDIO/releases/tag/{tag}",
            "assets":[{{"name":"{name}","size":42,"browser_download_url":"https://github.com/declic29/ORION-STUDIO/releases/download/{tag}/{name}"{sum}}}]}}"#
        )
    }

    #[test]
    fn a_newer_release_is_offered_with_the_file_for_windows() {
        let list = format!("[{},{}]", release("v1.2.0", "Orion-Studio-1.2.0-windows-x64.zip", true), release("v1.1.0", "autre.zip", true));
        let found = offer(&list, "1.1.0").unwrap().unwrap();
        assert_eq!((found.version.as_str(), found.notes.as_str()), ("1.2.0", "Nouveau"));
        let file = found.file.unwrap();
        assert_eq!((file.name.as_str(), file.size, file.sha256.len()), ("Orion-Studio-1.2.0-windows-x64.zip", 42, 64));
        assert_eq!(offer(&list, "1.2.0").unwrap(), None);
        assert_eq!(offer("[]", "1.2.0").unwrap(), None, "nothing was released yet");
        // Without its sum the file isn't installed: only the page is offered.
        let list = format!("[{}]", release("v2.0.0", "Orion-Studio-2.0.0-windows-x64.zip", false));
        assert_eq!(offer(&list, "1.2.0").unwrap().unwrap().file, None);
    }

    #[test]
    fn only_the_helpers_arguments_start_the_helper() {
        let args = |list: &[&str]| list.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        assert_eq!(finish(&args(&[])), None);
        assert_eq!(finish(&args(&["session.scraft"])), None);
        assert_eq!(finish(&args(&["a", "b", "c", "d", "e", "f"])), None);
    }

    #[test]
    fn the_steps_of_a_download_lead_to_a_file_that_is_ready() {
        let mut u = AppUpdate::default();
        let (steps, received) = channel();
        u.steps = Some(received);
        let new = Offer { version: "9.0.0".into(), notes: String::new(), page: String::new(), file: None };
        steps.send(Step::Checked(Some(new.clone()))).unwrap();
        u.follow();
        assert!(matches!(u.state, State::Offered(_)));
        u.state = State::Downloading(new, 0, 10);
        steps.send(Step::Progress(5, 10)).unwrap();
        u.follow();
        assert!(matches!(u.state, State::Downloading(_, 5, 10)));
        steps.send(Step::Downloaded("x.zip".into())).unwrap();
        u.follow();
        assert!(matches!(u.state, State::Ready(..)));
        steps.send(Step::Failed("offline".into())).unwrap();
        u.follow();
        assert!(matches!(u.state, State::Failed(_)));
    }
}
