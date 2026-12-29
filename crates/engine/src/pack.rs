//! The plug-ins offered in place of the built-in effects: free ones by other authors, each a file of its own that the
//! CLAP and VST3 hosts load, from the folder [`FOLDER`] beside the app or the system's plug-in folders. They keep their
//! own licences and are no part of the app: nothing of them is compiled into it. Two are the exception, built in: Daft Mug, whose
//! author made it for this app too, and the guitar rig.
//!
//! The built-in effects they replace are still there for the sessions that use them, and for what uses them inside the
//! app (clip effects, the fader's console color): they are only no longer offered ([`built_ins`]).

use soundcraft_dsp::PluginInfo;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The folder looked for beside the app.
pub const FOLDER: &str = "plug-ins";

/// How a plug-in is found among those the hosts list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// By its CLAP id, which is the same everywhere.
    Clap(&'static str),
    /// It is built in, by its id.
    BuiltIn(&'static str),
}

/// What choosing one does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Effect,
    /// It shows the sound and leaves it as it is.
    Analyzer,
    Instrument,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackPlugin {
    pub name: &'static str,
    pub kind: Kind,
    pub found: Found,
    /// Where it comes from.
    pub home: &'static str,
}

const fn effect(name: &'static str, id: &'static str, home: &'static str) -> PackPlugin {
    PackPlugin { name, kind: Kind::Effect, found: Found::Clap(id), home }
}

const fn analyzer(name: &'static str, id: &'static str, home: &'static str) -> PackPlugin {
    PackPlugin { name, kind: Kind::Analyzer, found: Found::Clap(id), home }
}

/// The menu that Audio Processing has beside its built-in plug-ins, not in them.
pub const PITCH_MENU: &str = "Pitch Shift";

/// The menus they are in, and what each holds.
pub const MENUS: &[(&str, &[PackPlugin])] = &[
    ("Equalization", &[effect("Parametric EQ", "clap:com.hamelatoire.parametric-eq", "https://github.com/hamelatoire-plugins/open-parametric-eq")]),
    (
        "Dynamics",
        &[
            effect("Compressor", "clap:com.hamelatoire.compressor", "https://github.com/hamelatoire-plugins/open-compressor"),
            effect("Gate", "clap:com.hamelatoire.gate", "https://github.com/hamelatoire-plugins/open-gate"),
            effect("De-Esser", "clap:com.hamelatoire.de-esser", "https://github.com/hamelatoire-plugins/open-de-esser"),
            effect("Limiter", "clap:com.hamelatoire.limiter", "https://github.com/hamelatoire-plugins/open-limiter"),
            effect(
                "Multiband Compressor",
                "clap:com.hamelatoire.multiband-compressor",
                "https://github.com/hamelatoire-plugins/open-multiband-compressor",
            ),
            effect("Transient Shaper", "clap:com.hamelatoire.transient-shaper", "https://github.com/hamelatoire-plugins/open-transient-shaper"),
        ],
    ),
    (
        "Delay and Reverb",
        &[
            effect("Stereo Delay", "clap:com.hamelatoire.delay", "https://github.com/hamelatoire-plugins/open-delay"),
            effect("Reverberation", "clap:com.hamelatoire.reverb", "https://github.com/hamelatoire-plugins/open-reverb"),
        ],
    ),
    (
        PITCH_MENU,
        &[
            effect("Auto Pitch", "clap:com.hamelatoire.auto-pitch", "https://github.com/hamelatoire-plugins/open-auto-pitch"),
            effect("Pitch Shifter", "clap:com.hamelatoire.pitch-shifter", "https://github.com/hamelatoire-plugins/open-pitch-shifter"),
        ],
    ),
    (
        "Effects",
        &[
            effect("Chorus", "clap:com.hamelatoire.chorus", "https://github.com/hamelatoire-plugins/open-chorus"),
            effect("Flanger", "clap:com.hamelatoire.flanger", "https://github.com/hamelatoire-plugins/open-flanger"),
            effect("Phaser", "clap:com.hamelatoire.phaser", "https://github.com/hamelatoire-plugins/open-phaser"),
        ],
    ),
    (
        "Analyzers",
        &[
            analyzer("Loudness Meter", "clap:com.hamelatoire.loudness", "https://github.com/hamelatoire-plugins/open-loudness-meter"),
            analyzer("Spectrum Analyzer", "clap:com.hamelatoire.spectrum-analyzer", "https://github.com/hamelatoire-plugins/open-spectrum-analyzer"),
            analyzer("Stereo Scope", "clap:com.hamelatoire.stereo-scope", "https://github.com/hamelatoire-plugins/open-stereo-scope"),
        ],
    ),
    (
        "Sampler",
        &[PackPlugin {
            name: "Daft Mug",
            kind: Kind::Instrument,
            found: Found::BuiltIn(soundcraft_dsp::plugins::daft_mug::INFO.id),
            home: "https://github.com/Tigroufou29/daft_mug",
        }],
    ),
    (
        "Guitar",
        &[PackPlugin {
            name: soundcraft_dsp::plugins::guitar::INFO.name,
            kind: Kind::Effect,
            found: Found::BuiltIn(soundcraft_dsp::plugins::guitar::ID),
            home: "https://github.com/webprofusion/soundshed-guitar",
        }],
    ),
];

/// The built-in effects they stand in for. What they don't replace stays: RELAY, the utilities, dither, and the
/// instruments, among them the sampler that plays what is dropped on an instrument track.
const REPLACED: &[&str] = &[
    "eq_1band",
    "eq_7band",
    "cleanq",
    "compressor",
    "expander_gate",
    "de_esser",
    "maximizer",
    "channel_strip",
    "room_reverb",
    "plate_reverb",
    "ir_reverb",
    "mod_delay",
    "auto_pan",
    "chorus",
    "flanger",
    "phaser",
    "ring_mod",
    "freq_shifter",
    "console_color",
    "saturator",
    "lofi",
    "rectifier",
    "subharmonic",
    "pitch_shifter",
];

static IN_USE: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// Offers the pack in place of the built-in effects from here on, for the whole run: what the desktop app does as it
/// starts. `folders` are searched for plug-ins on top of the others. Without this call the built-in ones are offered.
pub fn use_pack(folders: Vec<PathBuf>) {
    let _ = IN_USE.set(folders);
}

pub fn in_use() -> bool {
    IN_USE.get().is_some()
}

/// Whether the plug-in `id` is one of the pack's, which the menus of the built-in plug-ins offer.
pub fn holds(id: &str) -> bool {
    in_use() && in_menus(id)
}

fn in_menus(id: &str) -> bool {
    MENUS.iter().flat_map(|(_, list)| *list).any(|p| matches!(p.found, Found::Clap(own) if own == id))
}

/// The pack's own folders.
pub(crate) fn folders() -> impl Iterator<Item = PathBuf> {
    IN_USE.get().into_iter().flatten().cloned()
}

/// Where the pack's folder may be for an app at `exe`: beside it, or up to three folders above, where a build of the
/// source has it. Those that are there.
pub fn folders_beside(exe: &Path) -> Vec<PathBuf> {
    exe.ancestors().skip(1).take(4).map(|d| d.join(FOLDER)).filter(|d| crate::io::folder_found(d)).take(1).collect()
}

/// The built-in plug-ins to offer: all of them, or with the pack in use those it doesn't replace.
pub fn built_ins() -> impl Iterator<Item = &'static PluginInfo> {
    let all = !in_use();
    soundcraft_dsp::plugins().iter().copied().filter(move |p| all || !REPLACED.contains(&p.id))
}

/// Whether a scan has read what is there to find `p` in, and its id if it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    /// The id `mix.insert` and `mix.instrument` take.
    Yes(String),
    No,
    NotScanned,
}

impl PackPlugin {
    /// Looks it up in the hosts' last scans. Nothing is scanned or loaded.
    pub fn installed(&self) -> Installed {
        let clap = |id: &str| soundcraft_clap_host::cached().map(|l| l.iter().any(|d| d.id == id).then(|| id.to_owned()));
        let id = match self.found {
            Found::Clap(id) => clap(id),
            Found::BuiltIn(id) => Some(Some(id.to_owned())),
        };
        match id {
            None => Installed::NotScanned,
            Some(None) => Installed::No,
            Some(Some(id)) => Installed::Yes(id),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn what_is_replaced_is_built_in_and_the_menus_hold_each_plug_in_once() {
        for id in REPLACED {
            assert!(soundcraft_dsp::plugin_info(id).is_some_and(|p| !p.is_instrument), "{id}");
        }
        let all: Vec<&PackPlugin> = MENUS.iter().flat_map(|(_, l)| *l).collect();
        assert_eq!(all.len(), 19);
        let sampler = all.iter().find(|p| p.kind == Kind::Instrument).unwrap();
        assert_eq!(sampler.installed(), Installed::Yes("daft_mug".into()));
        assert!(soundcraft_dsp::plugin_info("daft_mug").is_some_and(|p| p.is_instrument));
        assert!(in_menus("clap:com.hamelatoire.delay") && !in_menus("clap:com.other.delay"));
        for (i, p) in all.iter().enumerate() {
            assert!(all[..i].iter().all(|o| o.found != p.found && o.name != p.name), "{}", p.name);
            assert!(p.home.starts_with("https://"));
        }
    }

    #[test]
    fn the_folder_is_found_beside_the_app_or_above_a_build() {
        let root = std::env::temp_dir().join(format!("orion-pack-{}", std::process::id()));
        let exe = root.join("target/release/soundcraft");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert!(folders_beside(&exe).is_empty());
        std::fs::create_dir_all(root.join(FOLDER)).unwrap();
        assert_eq!(folders_beside(&exe), [root.join(FOLDER)]);
        std::fs::create_dir_all(root.join("target/release").join(FOLDER)).unwrap();
        assert_eq!(folders_beside(&exe), [root.join("target/release").join(FOLDER)], "the nearest one");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
