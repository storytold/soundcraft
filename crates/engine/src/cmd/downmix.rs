//! Trim and Downmix: how a surround or height mix is folded down to fewer speakers, to listen to it and to bounce it.

use super::{CommandSpec, always, bad, str_param};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_mix::downmix::{CENTER, CENTER_DB, Downmix, LFE, MATRIX, MONITOR, OFF_DB};
use soundcraft_model::Session;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        noundo "setup.downmix",
        "Trim and Downmix",
        [],
        None,
        "{monitor?: off|2.0|5.1|7.1 (what the main output is listened to in; a bounce chooses with fold_down), for?: 2.0|5.1|7.1 with surround_db?: -60..12, height_db?: -60..12, height_place?: 0 (front)..1 (surrounds), stereo?: lo_ro|lt_rt, center_db?: -60..12, lfe_db?: -60 (off)..12, reset?: bool} → the settings",
        always,
        set
    )]
}

/// Gives a new session the trims of Preferences › Routing Coefficients, where they aren't the usual ones.
pub(super) fn start_with(s: &mut Session, prefs: &crate::prefs::Prefs) {
    let [stereo, height, _] = Downmix::Stereo.keys();
    let trims = [
        (stereo, "fold_surround"),
        (height, "fold_height"),
        (CENTER, "fold_center"),
        (Downmix::Surround51.keys()[0], "fold_51"),
        (Downmix::Surround71.keys()[0], "fold_71"),
    ];
    for (key, name) in trims {
        let db = prefs.number(name);
        if crate::prefs::pref(name).is_some_and(|p| p.default() != db) {
            s.edit.values.insert(key.to_string(), db);
        }
    }
    if prefs.on("fold_lfe") {
        s.edit.values.insert(LFE.to_string(), 0.0);
    }
    s.edit.set_flag(MATRIX, prefs.choice("fold_matrix") == 1);
}

fn settings(s: &Session) -> Value {
    let monitor = s.edit.value(MONITOR, 0.0);
    let mut out = json!({
        "monitor": Downmix::ALL.iter().find(|d| d.channels() as f64 == monitor).map_or("off", |d| d.label()),
        "stereo": if s.edit.flag(MATRIX) { "lt_rt" } else { "lo_ro" },
        "center_db": s.edit.value(CENTER, CENTER_DB),
        "lfe_db": s.edit.value(LFE, OFF_DB),
    });
    for d in Downmix::ALL {
        let [surround, height, place] = d.keys();
        out[d.label()] =
            json!({"surround_db": s.edit.value(surround, 0.0), "height_db": s.edit.value(height, 0.0), "height_place": s.edit.value(place, 0.5)});
    }
    out
}

fn set(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "setup.downmix";
    let target =
        |key: &str| str_param(p, key).map(|l| Downmix::from_label(l).ok_or_else(|| bad(ID, format!("`{key}` must be 2.0, 5.1 or 7.1")))).transpose();
    let mut values: Vec<(&str, f64)> = Vec::new();
    let mut take = |name: &str, key: &'static str, low: f64, high: f64| match p.get(name) {
        None => Ok(()),
        Some(v) => match v.as_f64().filter(|v| (low..=high).contains(v)) {
            Some(v) => {
                values.push((key, v));
                Ok(())
            }
            None => Err(bad(ID, format!("`{name}` goes from {low} to {high}"))),
        },
    };
    if let Some(d) = target("for")? {
        let [surround, height, place] = d.keys();
        take("surround_db", surround, -60.0, 12.0)?;
        take("height_db", height, -60.0, 12.0)?;
        take("height_place", place, 0.0, 1.0)?;
    } else if let Some(name) = ["surround_db", "height_db", "height_place"].into_iter().find(|n| p.get(n).is_some()) {
        return Err(bad(ID, format!("`{name}` needs `for`")));
    }
    take("center_db", CENTER, -60.0, 12.0)?;
    take("lfe_db", LFE, -60.0, 12.0)?;
    let matrix = match str_param(p, "stereo") {
        None => None,
        Some("lo_ro") => Some(false),
        Some("lt_rt") => Some(true),
        Some(_) => return Err(bad(ID, "`stereo` must be lo_ro or lt_rt")),
    };
    let monitor = if str_param(p, "monitor") == Some("off") { Some(0.0) } else { target("monitor")?.map(|d| d.channels() as f64) };
    let reset = p.get("reset").and_then(Value::as_bool) == Some(true);
    if reset || monitor.is_some() || matrix.is_some() || !values.is_empty() {
        let edit = &mut e.session_mut().edit;
        if reset {
            let trims = Downmix::ALL.into_iter().flat_map(Downmix::keys).chain([CENTER, LFE]);
            for key in trims {
                edit.values.remove(key);
            }
            edit.set_flag(MATRIX, false);
        }
        edit.values.extend(values.into_iter().chain(monitor.map(|m| (MONITOR, m))).map(|(key, v)| (key.to_owned(), v)));
        if let Some(on) = matrix {
            edit.set_flag(MATRIX, on);
        }
    }
    Ok(settings(e.session()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_checked_kept_and_reset() {
        let mut e = Engine::default();
        let before = e.execute("setup.downmix", &json!({})).unwrap();
        assert_eq!(before["monitor"], "off");
        let set = e.execute("setup.downmix", &json!({"monitor": "5.1", "for": "5.1", "surround_db": -3, "stereo": "lt_rt"})).unwrap();
        assert_eq!((&set["monitor"], &set["5.1"]["surround_db"], &set["2.0"]["surround_db"]), (&json!("5.1"), &json!(-3.0), &json!(0.0)));
        for wrong in [json!({"monitor": "9.1"}), json!({"surround_db": -3}), json!({"for": "2.0", "height_db": 40}), json!({"stereo": "mono"})] {
            assert!(e.execute("setup.downmix", &wrong).is_err(), "{wrong}");
        }
        e.execute("setup.downmix", &json!({"reset": true, "monitor": "off"})).unwrap();
        assert_eq!(e.execute("setup.downmix", &json!({})).unwrap(), before);
    }
}
