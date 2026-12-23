//! How much memory files played from disk may keep (`setup.disk_cache`): one limit for the whole
//! app, kept in the settings folder because it suits the computer, not the session.
use crate::cmd::bad;
use crate::{Engine, EngineError, Result};
use serde_json::{Value, json};
use soundcraft_mix::{STREAM_CACHE_DEFAULT, STREAM_CACHE_MAX, STREAM_CACHE_MIN, set_stream_cache_limit, stream_cache_limit, stream_cache_used};
use std::path::Path;

const FILE: &str = "disk-cache.json";
const MB: u64 = 1 << 20;
const MIN_MB: u64 = STREAM_CACHE_MIN / MB;
const MAX_MB: u64 = STREAM_CACHE_MAX / MB;

/// Puts the limit saved in the settings folder `dir` in force. Without one, or with a file that
/// can't be used, the limit stays as it is.
pub(crate) fn load(dir: &Path) {
    let file = dir.join(FILE);
    // The app's own folder, which automation roots leave out.
    crate::file_access::unconfined(|| {
        if !matches!(crate::io::file_stamp(&file), Ok(Some(_))) {
            return;
        }
        let saved = crate::io::read_file_capped(&file, 4096).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        match saved.and_then(|v| v.get("limit_mb")?.as_u64()) {
            Some(mb) => set_stream_cache_limit(mb.saturating_mul(MB)),
            None => log::warn!("the saved memory limit for files played from disk can't be read; using {} MB", stream_cache_limit() / MB),
        }
    });
}

fn save(dir: &Path, mb: u64) -> Result<()> {
    crate::io::make_dir(dir)?;
    let tmp = dir.join(format!("{FILE}.{}.tmp", std::process::id()));
    crate::io::replace_file(&tmp, &dir.join(FILE), json!({"limit_mb": mb}).to_string().as_bytes())
}

pub(crate) fn command(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "setup.disk_cache";
    let mut out = json!({"default_mb": STREAM_CACHE_DEFAULT / MB, "min_mb": MIN_MB, "max_mb": MAX_MB});
    if let Some(v) = p.get("limit_mb") {
        if cfg!(target_arch = "wasm32") {
            return Err(bad(id, "nothing plays from disk in the browser"));
        }
        let mb = match v {
            Value::Null => STREAM_CACHE_DEFAULT / MB,
            v => v
                .as_u64()
                .filter(|mb| (MIN_MB..=MAX_MB).contains(mb))
                .ok_or_else(|| bad(id, format!("`limit_mb` must be a whole number from {MIN_MB} to {MAX_MB}, or null for the default")))?,
        };
        set_stream_cache_limit(mb * MB);
        let saved = match &e.settings_dir {
            Some(dir) => save(dir, mb),
            None => Err(EngineError::Io("there is no settings folder".into())),
        };
        out["saved"] = json!(saved.is_ok());
        if let Err(err) = saved {
            out["note"] = json!(format!("in force until the app closes, but not saved: {err}"));
        }
    }
    out["limit_mb"] = json!(stream_cache_limit() / MB);
    out["used_mb"] = json!(stream_cache_used().div_ceil(MB));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("sc-disk-cache-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// One test, because the limit is the whole process's.
    #[test]
    fn the_limit_is_checked_saved_and_read_back() {
        let id = "setup.disk_cache";
        let settings = dir("saved");
        let mut e = Engine::default();
        let r = e.execute(id, &json!({"limit_mb": 2048})).unwrap();
        assert_eq!((&r["limit_mb"], &r["saved"]), (&json!(2048), &json!(false)), "nowhere to save it: {r}");
        e.set_settings_dir(&settings);
        for wrong in [json!(1), json!(MAX_MB + 1), json!(-5), json!("2048"), json!(512.5)] {
            assert!(e.execute(id, &json!({"limit_mb": wrong})).is_err(), "{wrong}");
        }
        assert_eq!(e.execute(id, &json!({})).unwrap()["limit_mb"], 2048, "a refused limit changes nothing");
        let r = e.execute(id, &json!({"limit_mb": 3072})).unwrap();
        assert_eq!((&r["limit_mb"], &r["saved"]), (&json!(3072), &json!(true)), "{r}");
        assert!(!e.is_dirty(), "it is not the session's");

        set_stream_cache_limit(STREAM_CACHE_DEFAULT);
        let mut next = Engine::default();
        next.set_settings_dir(&settings);
        assert_eq!(next.execute(id, &json!({})).unwrap()["limit_mb"], 3072, "the next run has it");

        // An agent kept to its folders can't write the app's settings: said, not hidden.
        let work = dir("work");
        std::fs::create_dir_all(&work).unwrap();
        let roots = crate::file_access::AutomationRoots::new(&[&work], &[&work]).unwrap();
        let r = crate::file_access::confine(roots.as_ref(), || next.execute(id, &json!({"limit_mb": 4096})).unwrap());
        assert_eq!((&r["limit_mb"], &r["saved"]), (&json!(4096), &json!(false)), "{r}");

        for broken in ["{", r#"{"limit_mb": "lots"}"#] {
            std::fs::write(settings.join(FILE), broken).unwrap();
            next.set_settings_dir(&settings);
            assert_eq!(stream_cache_limit(), 4096 * MB);
        }
        assert_eq!(next.execute(id, &json!({"limit_mb": null})).unwrap()["limit_mb"], STREAM_CACHE_DEFAULT / MB);
        std::fs::remove_dir_all(&settings).unwrap();
        std::fs::remove_dir_all(&work).unwrap();
    }
}
