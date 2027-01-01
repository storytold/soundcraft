//! MXF recordings an AAF names by file package. They stay where they are: the import finds each in
//! the media folder or the Media Folders, checks that it is the recording the AAF means, and keeps
//! the edits of one it can't find, which come online when the Media Folders are searched later.
use super::bad;
use crate::io::managed::Finder;
use crate::{Engine, Result};
use soundcraft_interchange::{Media, Plan};
use soundcraft_model::{MediaIdentity, Source, SourceAudio};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// What the preview found of a plan's MXF recordings.
pub(super) struct Located {
    pub linked: usize,
    /// Those that can't be found now, with why.
    pub offline: Vec<String>,
}

/// Says where each MXF recording of `plan` is to be looked for, and which aren't found now. Preview
/// can hash competing copies but never decodes them. Import checks them again.
pub(super) fn locate(engine: &Engine, plan: &mut Plan, media_dir: &str) -> Result<Located> {
    let mut finder = Finder::for_import(engine, Path::new(media_dir));
    let mut found = Located { linked: 0, offline: Vec::new() };
    for media in &mut plan.sources {
        let Some(identity) = media.file_reference.clone() else { continue };
        found.linked += 1;
        media.path = hint(engine, media, Path::new(media_dir))?;
        if let Err(why) = finder.peek(&identity, Path::new(&media.path)) {
            found.offline.push(format!("Offline: {}: {why}", media.name));
        }
    }
    Ok(found)
}

/// Where to look first for a recording: where the AAF says when that is inside a Media Folder, and
/// otherwise its file name in `media_dir`. The plan comes from the caller, so an import asks again.
pub(super) fn hint(engine: &Engine, media: &Media, media_dir: &Path) -> Result<String> {
    if !matches!(&media.file_reference, Some(MediaIdentity::Mxf { file_package_umid, .. }) if *file_package_umid != [0; 32]) || media.channels != 1 {
        return Err(bad(format!("{}: not a mono MXF recording", media.name)));
    }
    let named = crate::io::local_spelling(Path::new(&media.path));
    let named = named.as_ref();
    // A name on another computer or a device, or one reached through a link to one, isn't looked
    // up in the catalog (that would contact the host): its file name is looked for in `media_dir`.
    let plain = named.is_absolute() && !named.components().any(|c| c == Component::ParentDir) && crate::io::may_look_up(named);
    let dir = std::path::absolute(media_dir).map_err(|e| bad(e.to_string()))?;
    let path = if plain && engine.media_catalog.holds(named) {
        named.to_owned()
    } else {
        // A name no file here can have (`A:take.mxf` on Windows, which joined on would name
        // another drive) is looked for under the recording's own name instead.
        match crate::io::locator_name_in(named, &dir).filter(|name| !crate::file_access::names_no_file(name)) {
            Some(name) => dir.join(name),
            None => dir.join(crate::io::with_ending(&crate::io::sanitize_name(&media.name), ".mxf")),
        }
    };
    // A file there that is a link to another computer isn't looked up: no hint, so the recording
    // is looked for by its identity in the Media Folders, or stays offline.
    // The media folder was chosen, so its own share (through a folder link too) is looked in.
    let real = crate::io::canonical_path(&dir).ok();
    let folders: Vec<&Path> = std::iter::once(dir.as_path()).chain(real.as_deref()).collect();
    if !crate::io::may_look_up_in(&path, &folders) {
        return Ok(String::new());
    }
    crate::file_access::check_read(&path).map_err(bad)?;
    // A missing hint is valid for offline edits. An existing entry must resolve
    // inside the selected folder or one of the explicitly enabled Media Folders.
    if path.try_exists().map_err(|e| bad(e.to_string()))? && !engine.media_catalog.holds(&path) {
        crate::io::check_in_media_dir(&path, media_dir, false)?;
    }
    path.to_str().map(str::to_owned).ok_or_else(|| bad(format!("{}: its name isn't valid Unicode", path.display())))
}

/// Reads a recording of the session being built and notes where it is, or why it is offline.
pub(super) fn load(finder: &mut Finder, src: &mut Source, rate: u32, stopped: &dyn Fn() -> bool) -> Option<Arc<SourceAudio>> {
    src.reference.external = true;
    match find(finder, src, rate, stopped) {
        Ok((path, digest, audio)) => {
            if let Some(path) = path.to_str() {
                src.path = path.to_owned();
            }
            src.reference.digest = Some(digest);
            src.reference.location = Some(Ok(path));
            Some(audio)
        }
        Err(why) => {
            src.reference.location = Some(Err(why.to_string()));
            None
        }
    }
}

/// An AAF doesn't say what audio a recording holds, so files that share its identity must agree.
fn find(finder: &mut Finder, src: &Source, rate: u32, stopped: &dyn Fn() -> bool) -> Result<(PathBuf, [u8; 32], Arc<SourceAudio>)> {
    let identity = src.media_identity.as_ref().ok_or_else(|| bad("not a recording"))?;
    let path = PathBuf::from(&src.path);
    match finder.load_aaf(src, &path, None, rate, stopped) {
        Ok(direct) => {
            finder.agrees(identity, &path, direct.digest, stopped)?;
            Ok((path, direct.digest, direct.audio))
        }
        Err(why) if !finder.enabled() || stopped() => Err(why),
        Err(why) => {
            let found = finder
                .find_instead_of(identity, &path, stopped)
                .and_then(|(path, digest)| Ok((finder.load_aaf(src, &path, Some(digest), rate, stopped)?, path)));
            let (loaded, path) = found.map_err(|err| bad(format!("{why}; {err}")))?;
            Ok((path, loaded.digest, loaded.audio))
        }
    }
}

#[cfg(test)]
mod tests {
    /// On Windows an MXF locator whose name holds a colon (`A:take.mxf`) is looked for under the
    /// recording's own name in the media folder, not joined on as a path on drive `A:`.
    #[cfg(windows)]
    #[test]
    fn an_mxf_name_with_a_colon_stays_in_the_media_folder() {
        use super::*;
        let dir = std::env::temp_dir().join(format!("sc-mxf-colon-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let identity = MediaIdentity::Mxf { file_package_umid: [1; 32], aaf_source_slot: None, mxf_track_id: None, material_package_umid: None };
        let media = Media {
            file_reference: Some(identity),
            aiff: false,
            key: "k".into(),
            name: "Dialogue".into(),
            path: "/Audio/A:take.mxf".into(),
            channels: 1,
            frames: 0,
            sample_rate: 48_000,
            missing: false,
        };
        let got = hint(&Engine::default(), &media, &dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got.unwrap(), std::path::absolute(&dir).unwrap().join("Dialogue.mxf").to_str().unwrap());
    }

    /// On Windows an MXF locator reached through a folder link to another computer isn't looked up
    /// in the Media Folders (that would contact the share, a TEST-NET address): its file name is
    /// looked for in the media folder.
    #[cfg(windows)]
    #[test]
    fn an_mxf_locator_through_a_link_to_a_share_is_not_looked_up() {
        use super::*;
        let dir = std::env::temp_dir().join(format!("sc-mxf-share-link-{}", std::process::id()));
        let media_dir = dir.join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        let link = dir.join("remote");
        if let Err(e) = std::os::windows::fs::symlink_dir(r"\\203.0.113.5\s\media", &link) {
            eprintln!("skipped: cannot make a folder link: {e}");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let mut e = Engine::default();
        e.execute("media.configure", &serde_json::json!({"enabled": true, "folders": [media_dir]})).unwrap();
        let identity = MediaIdentity::Mxf { file_package_umid: [1; 32], aaf_source_slot: None, mxf_track_id: None, material_package_umid: None };
        let path = link.join("take.mxf").to_str().unwrap().to_owned();
        let media = Media {
            file_reference: Some(identity),
            aiff: false,
            key: "k".into(),
            name: "Dialogue".into(),
            path,
            channels: 1,
            frames: 0,
            sample_rate: 48_000,
            missing: false,
        };
        let started = std::time::Instant::now();
        let got = hint(&e, &media, &media_dir);
        let elapsed = started.elapsed();
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got.unwrap(), std::path::absolute(&media_dir).unwrap().join("take.mxf").to_str().unwrap());
        assert!(elapsed < std::time::Duration::from_secs(5), "looked up the share: {elapsed:?}");
    }

    /// On Windows an MXF in the media folder that is a link to another computer gives no hint,
    /// decided from the link's text: the share (a TEST-NET address) is never contacted.
    #[cfg(windows)]
    #[test]
    fn a_media_folder_mxf_linking_to_a_share_gives_no_hint() {
        use super::*;
        let dir = std::env::temp_dir().join(format!("sc-mxf-file-share-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        if let Err(e) = std::os::windows::fs::symlink_file(r"\\203.0.113.5\s\take.mxf", dir.join("take.mxf")) {
            eprintln!("skipped: cannot make a file link: {e}");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let identity = MediaIdentity::Mxf { file_package_umid: [1; 32], aaf_source_slot: None, mxf_track_id: None, material_package_umid: None };
        let path = "/elsewhere/take.mxf".to_owned();
        let media = Media {
            file_reference: Some(identity),
            aiff: false,
            key: "k".into(),
            name: "Dialogue".into(),
            path,
            channels: 1,
            frames: 0,
            sample_rate: 48_000,
            missing: false,
        };
        let started = std::time::Instant::now();
        let got = hint(&Engine::default(), &media, &dir);
        let elapsed = started.elapsed();
        let _ = std::fs::remove_file(dir.join("take.mxf"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got.unwrap(), "");
        assert!(elapsed < std::time::Duration::from_secs(5), "looked up the share: {elapsed:?}");
    }
}
