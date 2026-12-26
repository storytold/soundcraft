//! `cargo xtask exchange <song.aaf|song.omf> [options]`: imports a song from another program (or one of
//! ours) through `soundcraft-cli`, saves and reopens it, and writes what came in as a page to compare
//! with the other program. See `docs/exchange-tries/README.md`.

use super::plugins::{Ended, Runner, answer, cli, far_apart, read_wav, remove_run, remove_stopped_runs, work_folder};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

const USAGE: &str =
    "usage: cargo xtask exchange <song.aaf|song.omf> [--media <folder>] [--from <session.scraft>] [--cli <soundcraft-cli>] [--out <page.md>]";
/// How far apart two renders may be, sample by sample, and still count as the same: about -100 dB.
const SAME: f32 = 1e-5;

struct Options {
    song: PathBuf,
    /// Where its audio files are: the song's own folder when not given.
    media: Option<PathBuf>,
    /// The SoundCraft session it was exported from.
    from: Option<PathBuf>,
    cli: Option<PathBuf>,
    out: PathBuf,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let path = |p: &String| std::path::absolute(p).map_err(|e| format!("{p}: {e}"));
        let (mut song, mut media, mut from, mut cli) = (None, None, None, None);
        let mut out = super::root().join("target/exchange/result.md");
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let mut value = || path(args.next().ok_or_else(|| format!("{arg} needs a value\n{USAGE}"))?);
            match arg.as_str() {
                "--media" => media = Some(value()?),
                "--from" => from = Some(value()?),
                "--cli" => cli = Some(value()?),
                "--out" => out = value()?,
                _ if arg.starts_with("--") || song.is_some() => return Err(format!("unknown option {arg}\n{USAGE}")),
                _ => song = Some(path(arg)?),
            }
        }
        // It replaces what is there, which must not be the song or the session.
        if !out.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) {
            return Err(format!("--out needs a page whose name ends in .md\n{USAGE}"));
        }
        Ok(Self { song: song.ok_or(USAGE)?, media, from, cli, out })
    }
}

/// Runs engine commands in a `soundcraft-cli` of their own, on the session `from` if there is one, and
/// returns what it printed. They go through a file: a long song's plan is too long for a command line.
fn script(r: &Runner, from: Option<&Path>, commands: &[(&str, Value)]) -> Result<String, String> {
    let file = r.file("commands.txt");
    let lines: String = commands.iter().map(|(id, params)| format!("{id} {params}\n")).collect();
    std::fs::write(&file, lines).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut c = r.command()?;
    c.arg("script").arg(&file);
    if let Some(from) = from {
        c.arg("--in").arg(from);
    }
    match r.wait(c, r.timeout)? {
        Ended::Fine(out, _) => Ok(out),
        Ended::Error(why, _) => Err(why),
        Ended::Crashed(how) => Err(format!("soundcraft-cli crashed: {how}")),
        Ended::TimedOut => Err("soundcraft-cli took more than an hour".into()),
    }
}

/// The whole song: without a `start` only the time selection saved with a session would be rendered.
fn bounce(to: &Path) -> (&'static str, Value) {
    ("file.bounce_mix", json!({"path": to, "format": "wav", "bit_depth": "32f", "start": 0}))
}

/// A place or a length in samples, as minutes and seconds with the samples in brackets.
fn time(samples: &Value, rate: f64) -> String {
    let samples = samples.as_f64().unwrap_or(0.0);
    let ms = (samples / rate * 1000.0).round() as i64;
    format!("{}:{:02}.{:03} ({samples})", ms / 60_000, ms / 1000 % 60, ms % 1000)
}

/// The clips of an inspected session, a row for each: track, clip, start, length, where it starts in
/// its file, the file's channels, fades, gain (and if a gain line comes on top).
fn clips(session: &Value) -> Vec<[String; 8]> {
    let rate = session["sample_rate"].as_f64().unwrap_or(1.0);
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let at = |v: &Value| time(v, rate);
    let fade = |v: &Value| if v.as_f64().unwrap_or(0.0) > 0.0 { at(v) } else { "none".into() };
    let text = |v: &Value| v.as_str().unwrap_or_default().replace('|', "/");
    let sources = list(&session["sources"]);
    let mut rows = Vec::new();
    for track in list(&session["tracks"]) {
        for clip in list(&track["clips"]) {
            let file = sources.iter().find(|s| s["id"] == clip["source"]);
            let channels = file.map_or("?".into(), |f| format!("{}{}", f["channels"], if f["loaded"] == false { ", offline" } else { "" }));
            rows.push([
                text(&track["name"]),
                text(&clip["name"]),
                at(&clip["start"]),
                at(&clip["length"]),
                at(&clip["offset"]),
                channels,
                format!("{} / {}", fade(&clip["fade_in"]), fade(&clip["fade_out"])),
                format!(
                    "{:.1} dB{}",
                    clip["gain_db"].as_f64().unwrap_or(0.0),
                    if clip["gain_envelope"].is_null() { "" } else { ", with a gain line" }
                ),
            ]);
        }
    }
    rows
}

/// What an inspected session says about each clip, as it is: what tells a changed song from the same one.
/// The rows of `clips` are for reading and round, and leave out which file a clip plays and if it is muted.
fn clip_data(session: &Value) -> Vec<Value> {
    const KEYS: [&str; 10] = ["name", "start", "length", "offset", "source", "muted", "fade_in", "fade_out", "gain_db", "gain_envelope"];
    let tracks = session["tracks"].as_array().into_iter().flatten();
    let clips = tracks.flat_map(|t| t["clips"].as_array().into_iter().flatten().map(move |c| (t, c)));
    clips.map(|(t, c)| json!({"track": t["name"], "clip": KEYS.map(|k| c[k].clone())})).collect()
}

/// What an inspected session says about each marker, as it is: name, kind and both ends.
fn marker_data(session: &Value) -> Vec<Value> {
    let markers = session["markers"].as_array().into_iter().flatten();
    markers.map(|m| json!({"name": m["name"], "kind": m["kind"], "start": m["start"], "end": m["end"]})).collect()
}

/// The markers of an inspected session, each with its place.
fn markers(session: &Value) -> Vec<String> {
    let rate = session["sample_rate"].as_f64().unwrap_or(1.0);
    let list = session["markers"].as_array().into_iter().flatten();
    list.map(|m| format!("{} at {}", m["name"].as_str().unwrap_or_default(), time(&m["start"], rate))).collect()
}

/// A note of the import without the folders in it, which can be somebody's name. A song also names those of
/// the computer it was made on, so everything from the first folder to the last file name goes.
fn without_folders(note: &str) -> String {
    // The AAF's own spelling of a path can have its slashes encoded: %2F and %5C.
    let slash = |at: &usize| {
        ["/", "\\", "%2f", "%5c"].iter().any(|s| note.as_bytes()[*at..].get(..s.len()).is_some_and(|b| b.eq_ignore_ascii_case(s.as_bytes())))
    };
    let (Some(first), Some(last)) = ((0..note.len()).find(slash), (0..note.len()).rfind(slash)) else { return note.into() };
    let before = &note[..first];
    let drive = before.strip_suffix(':').and_then(|b| b.strip_suffix(|c: char| c.is_ascii_alphabetic()));
    let before = drive.filter(|b| b.is_empty() || b.ends_with(' ')).unwrap_or(before);
    format!("{before}…{}", &note[last..])
}

/// How two renders of a song compare, in words.
fn compared(a: &[Vec<f32>], b: &[Vec<f32>]) -> String {
    match far_apart(a, b) {
        far if far <= SAME => "the same".into(),
        far if far.is_finite() => format!("different, by up to {:.0} dBFS", 20.0 * far.log10()),
        _ => "different in length or channels".into(),
    }
}

/// Imports the song and writes the page. An error when what was saved doesn't come back the same.
fn check(r: &Runner, o: &Options) -> Result<(), String> {
    let folder = o.media.as_deref().or(o.song.parent()).ok_or("the song has no folder")?;
    let preview = answer(&script(r, None, &[("file.preview_aaf", json!({"path": o.song, "media_dir": folder}))])?, "file.preview_aaf")?;
    let plan = &preview["plan"];
    let tracks = preview["tracks"].as_array().or(plan["tracks"].as_array()).ok_or("the preview lists no tracks")?;
    let (selected, left_out): (Vec<usize>, Vec<usize>) = (0..tracks.len()).partition(|i| tracks[*i]["importable"] != false);
    let rate = preview["sample_rate"].as_u64().or(plan["sample_rate"].as_u64()).ok_or("the preview names no sample rate")?;

    let (session, first, again) = (r.file("song.scraft"), r.file("first.wav"), r.file("again.wav"));
    let out = script(
        r,
        None,
        &[
            ("session.new", json!({"sample_rate": rate})),
            ("file.import_aaf", json!({"plan": plan, "media_dir": folder, "selected": selected, "mapping": "relative"})),
            ("session.inspect", json!({"detail": "full"})),
            bounce(&first),
            ("session.save_as", json!({"path": session})),
        ],
    )?;
    let (report, imported) = (answer(&out, "file.import_aaf")?, answer(&out, "session.inspect")?);
    let out = script(r, Some(&session), &[("session.inspect", json!({"detail": "full"})), bounce(&again)])?;
    let reopened = answer(&out, "session.inspect")?;
    let (was, is) = (clips(&imported), clips(&reopened));
    let (marked, still_marked) = (markers(&imported), markers(&reopened));
    let clips_same = was == is && clip_data(&imported) == clip_data(&reopened);
    let markers_same = marked == still_marked && marker_data(&imported) == marker_data(&reopened);
    let sound = read_wav(&first)?;
    let same_sound = compared(&sound, &read_wav(&again)?);

    let file_name = o.song.file_name().unwrap_or_default().to_string_lossy();
    let mut page = format!("# {file_name} in Orion-Studio {}\n\n", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(page, "{} {}, {rate} Hz, {} of {} tracks.\n", std::env::consts::OS, std::env::consts::ARCH, selected.len(), tracks.len());
    let same = |same: bool| if same { "the same" } else { "different" };
    let _ = writeln!(page, "- Clips after save and reopen: {}", same(clips_same));
    let _ = writeln!(page, "- Markers after save and reopen: {}", same(markers_same));
    let _ = writeln!(page, "- Sound after save and reopen: {same_sound}");
    if let Some(from) = &o.from {
        let original = r.file("original.wav");
        let rendered = answer(&script(r, Some(from), &[bounce(&original)])?, "file.bounce_mix")?;
        // With audio files missing or a plugin failed, the bounce is a WAV of the rest: not a reference.
        let whole =
            rendered["warning"].is_null() && ["missing_audio", "failed_plugins"].iter().all(|k| rendered[*k].as_array().is_none_or(Vec::is_empty));
        let against = if whole {
            compared(&read_wav(&original)?, &sound)
        } else {
            "not compared, that session could not be rendered whole (audio files missing or plugins that failed)".into()
        };
        let _ = writeln!(page, "- Sound against the session it was exported from: {against}");
    }
    page.push_str("\nTimes are minutes:seconds from the start of the song, with samples in brackets.\n");
    page.push_str(
        "\n| Track | Clip | Start | Length | Starts in its file at | Channels | Fade in / out | Gain |\n|---|---|---|---|---|---|---|---|\n",
    );
    for row in &was {
        let _ = writeln!(page, "| {} |", row.join(" | "));
    }
    if !marked.is_empty() {
        let _ = writeln!(page, "\n## Markers\n\n- {}", marked.join("\n- "));
    }
    let names = |of: &Value| of.as_array().into_iter().flatten().filter_map(Value::as_str).map(without_folders).collect::<Vec<_>>();
    let missed = left_out.iter().map(|i| {
        let text = |key: &str| tracks[*i][key].as_str().unwrap_or_default();
        format!("Track left out: {} ({})", text("name"), without_folders(text("problem")))
    });
    let notes: Vec<String> = missed.chain(names(&report["warnings"])).chain(names(&report["offline"])).collect();
    if !notes.is_empty() {
        page.push_str(
            "\n## Notes from the import\n\nFolder names are left out. File, track and clip names are not: read the page before you share it.\n\n",
        );
        for note in notes {
            let _ = writeln!(page, "- {}", note.replace('\n', " "));
        }
    }
    not_an_input(o)?;
    if let Some(dir) = o.out.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(&o.out, page).map_err(|e| format!("{}: {e}", o.out.display()))?;
    println!("{}", o.out.display());
    if clips_same && markers_same && same_sound == "the same" { Ok(()) } else { Err("the song isn't the same after save and reopen".into()) }
}

/// An error when the page would be written over the song or the session, through a link or another
/// spelling of its path. A page that is not there yet, or that is one already, is fine.
fn not_an_input(o: &Options) -> Result<(), String> {
    let Ok(out) = std::fs::canonicalize(&o.out) else { return Ok(()) };
    for input in std::iter::once(&o.song).chain(&o.from) {
        if std::fs::canonicalize(input).is_ok_and(|i| i == out) {
            return Err(format!("--out would replace {}", input.display()));
        }
    }
    Ok(())
}

pub fn run(args: &[String]) -> Result<(), String> {
    let o = Options::parse(args)?;
    not_an_input(&o)?;
    let dir = super::root().join("target/exchange");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let cli = cli(o.cli.clone())?;
    remove_stopped_runs(&dir);
    let (work, running) = work_folder(&dir)?;
    let r = Runner { cli, dir: work, timeout: Duration::from_secs(3_600) };
    let done = check(&r, &o);
    drop(running);
    remove_run(&r.dir);
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What people compare with the other program, and what tells a changed song from the same one.
    #[test]
    fn a_clip_is_described_and_a_change_is_seen() {
        let song = |offset: u32, loaded: bool| {
            json!({"sample_rate": 48_000, "sources": [{"id": 7, "channels": 2, "loaded": loaded}],
                "tracks": [{"name": "Lead | Vox", "clips": [{"name": "Take", "source": 7, "start": 48_000 * 61, "length": 24_000, "offset": offset}]}]})
        };
        let rows = clips(&song(4_800, true));
        assert_eq!(rows[0][..6], ["Lead / Vox", "Take", "1:01.000 (2928000)", "0:00.500 (24000)", "0:00.100 (4800)", "2"]);
        assert_ne!(rows, clips(&song(4_801, true)), "one sample off");
        assert!(clips(&song(4_800, false))[0][5].contains("offline"));
        let mut with_line = song(4_800, true);
        with_line["tracks"][0]["clips"][0]["gain_envelope"] = json!([[0, -6.0]]);
        assert!(clips(&with_line)[0][7].contains("gain line"), "a clip that plays at -6 dB isn't shown as 0 dB");

        let sound = vec![vec![0.5, 0.25]];
        assert_eq!(compared(&sound, &sound), "the same");
        assert!(compared(&sound, &[vec![0.5, 0.15]]).contains("-20 dBFS"));
        assert!(compared(&sound, &[vec![0.5]]).contains("length"));
    }

    /// What the page rounds or leaves out still counts when the song is checked after reopening.
    #[test]
    fn a_change_the_page_does_not_show_is_seen() {
        let song = |source: u32, gain: f64, line: f64, end: u32| {
            json!({"sample_rate": 48_000, "sources": [{"id": 7, "channels": 2, "loaded": true}, {"id": 8, "channels": 2, "loaded": true}],
                "tracks": [{"name": "Vox", "clips": [{"name": "Take", "source": source, "muted": true, "start": 0, "length": 100, "offset": 0,
                    "fade_in": 0, "fade_out": 0, "gain_db": gain, "gain_envelope": [[0, line]]}]}],
                "markers": [{"name": "Verse", "kind": "selection", "start": 10, "end": end}]})
        };
        let base = song(7, -6.01, -3.0, 20);
        for (changed, what) in [(song(8, -6.01, -3.0, 20), "source"), (song(7, -6.04, -3.0, 20), "gain"), (song(7, -6.01, -2.0, 20), "gain line")] {
            assert_eq!(clips(&base), clips(&changed), "the page can't tell: {what}");
            assert_ne!(clip_data(&base), clip_data(&changed), "{what}");
        }
        assert_eq!(markers(&base), markers(&song(7, -6.01, -3.0, 30)));
        assert_ne!(marker_data(&base), marker_data(&song(7, -6.01, -3.0, 30)), "end of a marker");
        assert_eq!(clip_data(&base), clip_data(&song(7, -6.01, -3.0, 20)));
    }

    /// The page is not written over the song or the session, nor through a link to them.
    #[test]
    fn the_page_does_not_replace_an_input() {
        let dir = std::env::temp_dir().join(format!("xtask-exchange-out-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (song, page) = (dir.join("song.md"), dir.join("page.md"));
        std::fs::write(&song, "song").unwrap();
        std::fs::write(&page, "page").unwrap();
        let options = |out: &Path| Options { song: song.clone(), media: None, from: None, cli: None, out: out.to_owned() };
        assert!(not_an_input(&options(&song)).is_err());
        assert!(not_an_input(&options(&page)).is_ok(), "an earlier page is refreshed");
        assert!(not_an_input(&options(&dir.join("new.md"))).is_ok(), "a page that is not there yet");
        let mut from = options(&page);
        from.from = Some(page.clone());
        assert!(not_an_input(&from).is_err(), "the session");
        #[cfg(unix)]
        {
            let link = dir.join("link.md");
            std::os::unix::fs::symlink(&song, &link).unwrap();
            assert!(not_an_input(&options(&link)).is_err(), "a link to the song");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// People post the page. The folders in a note are those of this computer and of the one the song is from.
    #[test]
    fn notes_name_files_but_no_folders() {
        for (note, shared) in [
            (
                "Missing media: /Users/Kim Doe/A; B/Vox 1.wav; locator=file:///C:/Users/kim/Vox%201.wav; 2 edit(s) skipped",
                "Missing media: …/Vox%201.wav; 2 edit(s) skipped",
            ),
            (r"Relinked D:\Kim -> Lee\Vox.wav -> E:\Client\Vox.wav", r"Relinked …\Vox.wav"),
            (r"Relinked \\kims-pc\Songs\Vox.wav -> /home/kim/Vox.wav", "Relinked …/Vox.wav"),
            (
                "Missing media: /C:\\Users\\kim\\Vox.wav; locator=file:///C%3A%5CUsers%5ckim%5CVox.wav; 1 edit(s) skipped",
                "Missing media: …%5CVox.wav; 1 edit(s) skipped",
            ),
            ("Offline: Take 1: /Volumes/Kim/Take 1.mxf can't be read", "Offline: Take 1: …/Take 1.mxf can't be read"),
            ("Marker colors are not imported (1 occurrences)", "Marker colors are not imported (1 occurrences)"),
        ] {
            assert_eq!(without_folders(note), shared);
        }
    }

    /// A session is saved with its time selection, and a bounce without a start renders only that.
    #[test]
    fn a_saved_selection_does_not_shorten_the_render() {
        let (_, params) = bounce(Path::new("original.wav"));
        assert_eq!((&params["start"], &params["end"]), (&json!(0), &Value::Null), "from the start to the end of the session");
    }

    #[test]
    fn options_are_read() {
        let parse = |args: &[&str]| Options::parse(&args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>());
        let o = parse(&["song.aaf", "--media", "Audio", "--from", "song.scraft"]).unwrap();
        assert!(o.song.is_absolute() && o.song.ends_with("song.aaf") && o.media.unwrap().ends_with("Audio") && o.from.is_some());
        for wrong in [&[][..], &["--media"], &["a.aaf", "b.aaf"], &["a.aaf", "--nope", "x"], &["a.aaf", "--out", "a.aaf"]] {
            assert!(parse(wrong).is_err(), "{wrong:?}");
        }
    }
}
