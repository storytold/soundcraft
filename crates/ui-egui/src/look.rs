//! The custom look: the user's own colours over SoundCraft's built-in theme, the sections the UI Customization
//! window groups them in, and the `ui.theme.*` commands that change, reset, export and import it.
//!
//! A custom look holds one colour per craft-theme token and mode, and only for the tokens a craft-theme definition
//! carries (the semantic tokens of `theme::SEMANTIC`), so the theme in force stays an ordinary craft-theme theme:
//! SoundCraft's painting and craft-ui's widgets both follow it. It is saved with the per-user preferences
//! (`UiState::custom_look`), never in the session.
//!
//! When a change takes effect: one made between frames (a panel, `SoundApp::run`) is in force for the whole next
//! frame. One the control channel delivers is accepted by `logic`'s drain, partway through a pass: that frame paints
//! SoundCraft's own painting and egui's widgets with it, and craft-ui's widgets follow from the next frame, because
//! craft-ui takes its root theme when the pass begins and craft-libs has no way to refresh it within a pass.

use crate::SoundApp;
use crate::theme::to_rgba;
use craft_theme::edit::{Edit, PinSlot};
use craft_theme::{Appearance, ColorToken, Contrast, ContrastCheck, Mode, Size, TextSize, ThemeDef, format};
use egui::Color32;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Read as _;

/// The user's colours, per mode: craft-theme token path to `#rrggbb` (or `#rrggbbaa`). Entries naming a token the
/// look cannot carry, or a colour that does not parse, are ignored (a hand-edited preferences file can hold them).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CustomLook {
    #[serde(deserialize_with = "with_current_names")]
    pub dark: BTreeMap<String, String>,
    #[serde(deserialize_with = "with_current_names")]
    pub light: BTreeMap<String, String>,
}

/// Appearance preferences that do not belong to the editable theme palette.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ThemeAdjustments {
    pub(crate) selection_strength: u8,
    pub(crate) light_clip_inversion: bool,
    pub(crate) waveform_tint: u8,
    pub(crate) insert_tint: u8,
    pub(crate) folder_indentation_and_spacing: bool,
    track_display: Option<[u8; 3]>,
    transport_display: Option<[u8; 3]>,
    track_palette: Option<DisplayPalette>,
    transport_palette: Option<DisplayPalette>,
    apply_active_brightness_to_tcp: bool,
    dark_surfaces: SurfaceBrightness,
    light_surfaces: SurfaceBrightness,
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct SurfaceBrightness {
    pub(crate) inserts: i8,
    pub(crate) active_slots: i8,
    pub(crate) empty_slots: i8,
    pub(crate) ruler: i8,
    pub(crate) tcp: i8,
    pub(crate) toolbar: i8,
}

pub(crate) fn shade_surface(base: Color32, brightness: i8) -> Color32 {
    crate::theme::surface_color(base, None, 0, brightness)
}

/// Fit the full tint to the surface before interpolating so the gamut limit does not flatten the slider.
pub(crate) fn insert_send_surface(base: Color32, tint: Option<(Color32, f32)>, brightness: i8) -> Color32 {
    let neutral = shade_surface(base, brightness);
    tint.map_or(neutral, |(color, mix)| {
        let full = crate::theme::surface_color(base, Some((color, 1.0)), 0, brightness);
        neutral.lerp_to_gamma(full, mix)
    })
}

pub(crate) fn tcp_control_ink(ink: Color32, fill: Color32) -> Color32 {
    let t = crate::theme::Tokens::current();
    let ink = if crate::theme::is_light() && ink == t.text { t.text_on(fill) } else { ink };
    crate::waveform_appearance::ensure_contrast(ink, fill)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct DisplayPalette {
    hue: i16,
    saturation: i8,
    lightness: i8,
    contrast: i8,
    #[serde(skip)]
    protect_neutrals: bool,
}

impl DisplayPalette {
    // Keep the individual hues of active mode buttons. Hue rotates the entire palette together.
    pub(crate) fn color(self, base: Color32) -> Color32 {
        if base.a() == 0 || (self.hue == 0 && self.saturation == 0 && self.lightness == 0) {
            return base;
        }
        let mut hsv = egui::ecolor::Hsva::from(base);
        let [r, g, b, _] = base.to_srgba_unmultiplied();
        let chroma = r.max(g).max(b) - r.min(g).min(b);
        let weight = if self.protect_neutrals { (f32::from(chroma.saturating_sub(6)) / 32.0).min(1.0) } else { 1.0 };
        hsv.h = (hsv.h + f32::from(self.hue) / 360.0 * weight).rem_euclid(1.0);
        let saturation = f32::from(self.saturation.clamp(-100, 100)) / 100.0;
        let saturation = if saturation > 0.0 { saturation * weight } else { saturation };
        if hsv.s > 0.0 {
            hsv.s = if saturation < 0.0 { hsv.s * (1.0 + saturation) } else { hsv.s + (1.0 - hsv.s) * saturation };
        }
        let lightness = f32::from(self.lightness.clamp(-100, 100)) / 100.0;
        let color = Color32::from(hsv);
        let target = if lightness < 0.0 { Color32::from_black_alpha(base.a()) } else { Color32::from_white_alpha(base.a()) };
        color.lerp_to_gamma(target, lightness.abs())
    }

    /// Keep the colour that identifies the active edit mode at either end of the brightness slider.
    pub(crate) fn active_mode_key(self) -> Self {
        Self { lightness: self.lightness.clamp(-85, 85), ..self }
    }

    pub(crate) fn pair(self, ink: Color32, fill: Color32) -> (Color32, Color32) {
        let fill = self.color(fill);
        (self.ink_on(ink, fill), fill)
    }

    pub(crate) fn key(self, [fill, ink]: [Color32; 2]) -> [Color32; 2] {
        let (ink, fill) = self.pair(ink, fill);
        [fill, ink]
    }

    /// Decorative rules follow the display tint while keeping their original visual weight.
    pub(crate) fn detail(self, color: Color32) -> Color32 {
        let adjusted = Self { lightness: 0, contrast: 0, ..self }.color(color);
        // A restrained response keeps rules distinct from the foreground and the display edge.
        adjusted.lerp_to_gamma(self.color(color), 0.25)
    }

    /// Use a real surface colour when a display shares a surface with regular controls.
    pub(crate) fn ink_on(self, ink: Color32, fill: Color32) -> Color32 {
        if self == Self::default() {
            return ink;
        }
        let ink = self.color(ink);
        let black = crate::theme::contrast_ratio(Color32::BLACK, fill);
        let white = crate::theme::contrast_ratio(Color32::WHITE, fill);
        let limit = if black >= white { Color32::BLACK } else { Color32::WHITE };
        let contrast = f32::from(self.contrast.clamp(-100, 100)) / 100.0;
        let target = if contrast < 0.0 { fill } else { limit };
        let adjusted = ink.lerp_to_gamma(target, contrast.abs());
        let correction = self.hue.unsigned_abs() as f32 / 180.0;
        let correction =
            correction.max(f32::from(self.saturation.unsigned_abs().max(self.lightness.unsigned_abs()).max(self.contrast.unsigned_abs())) / 100.0);
        adjusted.lerp_to_gamma(crate::waveform_appearance::ensure_contrast(adjusted, fill), (correction * 8.0).min(1.0))
    }

    fn from_legacy(base: Color32, tint: [u8; 3]) -> Self {
        let base = egui::ecolor::Hsva::from(base);
        let tint = egui::ecolor::Hsva::from(crate::theme::rgb(tint));
        let hue = if tint.s == 0.0 { 0 } else { (((tint.h - base.h + 0.5).rem_euclid(1.0) - 0.5) * 360.0).round() as i16 };
        let relative = |from: f32, to: f32| {
            let span = if to < from { from } else { 1.0 - from };
            ((to - from) / span.max(f32::EPSILON) * 100.0).round() as i8
        };
        Self { hue, saturation: relative(base.s, tint.s), lightness: relative(base.v, tint.v), ..Self::default() }
    }

    fn adjust(&mut self, name: &str, value: Option<&Value>) -> Result<Value, String> {
        match name {
            "hue" => adjust_percent(&mut self.hue, 0, -180..=180, value),
            "saturation" => adjust_percent(&mut self.saturation, 0, -100..=100, value),
            "lightness" => adjust_percent(&mut self.lightness, 0, -100..=100, value),
            "contrast" => adjust_percent(&mut self.contrast, 0, -100..=100, value),
            _ => Err(format!("unknown display adjustment `{name}`")),
        }
    }
}

impl Default for ThemeAdjustments {
    fn default() -> Self {
        Self {
            selection_strength: 100,
            light_clip_inversion: false,
            waveform_tint: 0,
            insert_tint: 0,
            folder_indentation_and_spacing: true,
            track_display: None,
            transport_display: None,
            track_palette: None,
            transport_palette: None,
            apply_active_brightness_to_tcp: false,
            dark_surfaces: SurfaceBrightness::default(),
            light_surfaces: SurfaceBrightness::default(),
        }
    }
}

impl ThemeAdjustments {
    pub(crate) fn toolbar_palette(&self) -> DisplayPalette {
        self.transport_palette.unwrap_or_else(|| {
            self.transport_display
                .map_or_else(DisplayPalette::default, |tint| DisplayPalette::from_legacy(crate::theme::Tokens::DARK.counter_text, tint))
        })
    }

    pub(crate) fn track_palette(&self) -> DisplayPalette {
        self.track_palette.unwrap_or_else(|| {
            self.track_display.map_or_else(DisplayPalette::default, |tint| DisplayPalette::from_legacy(crate::theme::Tokens::DARK.counter_text, tint))
        })
    }

    fn surfaces_mut(&mut self, mode: Mode) -> &mut SurfaceBrightness {
        if mode == Mode::Light { &mut self.light_surfaces } else { &mut self.dark_surfaces }
    }

    fn surfaces(&self, mode: Mode) -> SurfaceBrightness {
        if mode == Mode::Light { self.light_surfaces } else { self.dark_surfaces }
    }
}

impl SoundApp {
    pub(crate) fn surface_brightness(&self) -> SurfaceBrightness {
        self.ui.theme_adjustments.surfaces(chosen(self))
    }

    pub(crate) fn toolbar_display_palette(&self) -> DisplayPalette {
        let mut palette = self.ui.theme_adjustments.toolbar_palette();
        palette.protect_neutrals = palette.hue != 0 || palette.saturation != 0;
        palette
    }

    pub(crate) fn tcp_control_brightness(&self) -> i8 {
        if self.ui.theme_adjustments.apply_active_brightness_to_tcp { self.surface_brightness().active_slots } else { 0 }
    }

    pub(crate) fn insert_send_background(&self, base: Color32, tint: Color32) -> Color32 {
        insert_send_surface(base, self.insert_send_tint(tint), self.surface_brightness().inserts)
    }

    pub(crate) fn insert_send_tint(&self, color: Color32) -> Option<(Color32, f32)> {
        let mix = f32::from(self.ui.theme_adjustments.insert_tint.min(100)) / 100.0;
        (mix > 0.0).then_some((color, mix))
    }
}

pub(crate) fn migrate_grid_color(ui: &mut crate::UiState) {
    if let Some(color) = ui.waveform_appearance.take_legacy_grid_color() {
        for mode in [Mode::Dark, Mode::Light] {
            if ui.custom_look.color(mode, ColorToken::OverlayGrid).is_none() {
                ui.custom_look.set(mode, ColorToken::OverlayGrid, Some(color));
            }
        }
    }
}

pub(crate) fn adjustment(app: &mut SoundApp, setting: &str, value: Option<&Value>) -> Result<Value, String> {
    let preset_grid = uses_preset_grid(app);
    let mode = chosen(app);
    if setting == "grid_color" {
        let mut params = json!({"token": ColorToken::OverlayGrid.path()});
        if let Some(value) = value {
            params["color"] = value.clone();
        }
        let color = set_color(app, &params)?;
        return Ok(json!({"value": color["color"], "custom": color["custom"]}));
    }
    let adjustments = &mut app.ui.theme_adjustments;
    let defaults = ThemeAdjustments::default();
    match setting {
        "track_tint" => {
            let mut percent = (app.ui.track_tint.clamp(0.0, 1.0) * 100.0).round() as u8;
            let default = (crate::theme::DEFAULT_TRACK_TINT * 100.0).round() as u8;
            let result = adjust_percent(&mut percent, default, 0..=100, value)?;
            if value.is_some() {
                app.ui.track_tint = f32::from(percent) / 100.0;
            }
            Ok(result)
        }
        "selection_strength" => adjust_percent(&mut adjustments.selection_strength, defaults.selection_strength, 0..=100, value),
        "light_clip_inversion" => {
            if let Some(value) = value {
                adjustments.light_clip_inversion =
                    if value.is_null() { defaults.light_clip_inversion } else { value.as_bool().ok_or("value must be true, false, or null")? };
            }
            Ok(json!({"value": adjustments.light_clip_inversion, "custom": adjustments.light_clip_inversion != defaults.light_clip_inversion}))
        }
        "waveform_tint" => adjust_percent(&mut adjustments.waveform_tint, defaults.waveform_tint, 0..=100, value),
        "insert_tint" => adjust_percent(&mut adjustments.insert_tint, defaults.insert_tint, 0..=100, value),
        "folder_indentation_and_spacing" => {
            crate::waveform_appearance::adjust_toggle(&mut adjustments.folder_indentation_and_spacing, defaults.folder_indentation_and_spacing, value)
        }
        "inserts_brightness" => adjust_percent(&mut adjustments.surfaces_mut(mode).inserts, 0, -100..=100, value),
        "active_slot_brightness" => adjust_percent(&mut adjustments.surfaces_mut(mode).active_slots, 0, -100..=100, value),
        "empty_slot_brightness" => adjust_percent(&mut adjustments.surfaces_mut(mode).empty_slots, 0, -100..=100, value),
        "apply_active_brightness_to_tcp" => crate::waveform_appearance::adjust_toggle(&mut adjustments.apply_active_brightness_to_tcp, false, value),
        "ruler_brightness" => adjust_percent(&mut adjustments.surfaces_mut(mode).ruler, 0, -100..=100, value),
        "tcp_background_brightness" => adjust_percent(&mut adjustments.surfaces_mut(mode).tcp, 0, -100..=100, value),
        "toolbar_background_brightness" => adjust_percent(&mut adjustments.surfaces_mut(mode).toolbar, 0, -100..=100, value),
        _ if setting.starts_with("toolbar_") || setting.starts_with("tcp_") => {
            let (mut palette, saved, name) = if let Some(name) = setting.strip_prefix("toolbar_") {
                (adjustments.toolbar_palette(), &mut adjustments.transport_palette, name)
            } else {
                (adjustments.track_palette(), &mut adjustments.track_palette, setting.trim_start_matches("tcp_"))
            };
            let result = palette.adjust(name, value)?;
            if value.is_some() {
                *saved = Some(palette);
            }
            Ok(result)
        }
        _ => app.ui.waveform_appearance.adjust(setting, value, preset_grid, mode),
    }
}

pub(crate) fn adjust_percent<T: Copy + Into<i64> + TryFrom<i64>>(
    current: &mut T,
    default: T,
    range: std::ops::RangeInclusive<i64>,
    value: Option<&Value>,
) -> Result<Value, String> {
    if let Some(value) = value {
        *current = if value.is_null() {
            default
        } else {
            value
                .as_i64()
                .filter(|v| range.contains(v))
                .and_then(|v| T::try_from(v).ok())
                .ok_or_else(|| format!("value must be an integer from {} to {}, or null", range.start(), range.end()))?
        };
    }
    let number: i64 = (*current).into();
    let default: i64 = default.into();
    Ok(json!({"value": number, "custom": number != default, "min": range.start(), "max": range.end()}))
}

pub(crate) fn opaque_color(value: &Value) -> Result<Color32, String> {
    value.as_str().and_then(parse_color).filter(|c| c.is_opaque()).ok_or_else(|| "value must be an opaque color such as #33cc99, or null".into())
}

/// The accent colour's token path before craft-theme renamed it, which saved looks and scripts still use.
const OLD_ACCENT: &str = "accent.solid";

/// The path craft-theme uses now for a token path.
fn current_name(path: &str) -> &str {
    if path == OLD_ACCENT { ColorToken::AccentIndicator.path() } else { path }
}

/// Reads a mode's colours, taking the ones saved under an older token name along.
fn with_current_names<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, String>, D::Error> {
    let mut colors: BTreeMap<String, String> = serde::Deserialize::deserialize(d)?;
    if let Some(accent) = colors.remove(OLD_ACCENT) {
        colors.entry(current_name(OLD_ACCENT).to_owned()).or_insert(accent);
    }
    Ok(colors)
}

impl CustomLook {
    fn colors(&self, mode: Mode) -> &BTreeMap<String, String> {
        match mode {
            Mode::Dark => &self.dark,
            Mode::Light => &self.light,
        }
    }

    fn colors_mut(&mut self, mode: Mode) -> &mut BTreeMap<String, String> {
        match mode {
            Mode::Dark => &mut self.dark,
            Mode::Light => &mut self.light,
        }
    }

    /// The custom colour of `token` in `mode`, when there is a usable one.
    pub fn color(&self, mode: Mode, token: ColorToken) -> Option<Color32> {
        self.colors(mode).get(token.path()).and_then(|c| parse_color(c))
    }

    /// Set (`Some`) or clear (`None`) the custom colour of `token` in `mode`.
    pub fn set(&mut self, mode: Mode, token: ColorToken, color: Option<Color32>) {
        let colors = self.colors_mut(mode);
        match color {
            Some(c) => colors.insert(token.path().to_owned(), hex(c)),
            None => colors.remove(token.path()),
        };
    }
}

/// One sidebar section of the window: the colours it edits, each with its English label.
pub struct LookSection {
    /// The id `ui.theme.reset {"section": …}` takes.
    pub id: &'static str,
    pub label: &'static str,
    pub colors: &'static [(ColorToken, &'static str)],
}

/// The sections, in sidebar order. Every token here must be one of `theme::SEMANTIC`'s: those are the colours
/// SoundCraft reads back from the resolved theme.
pub const SECTIONS: &[LookSection] = &[
    LookSection {
        id: "general",
        label: "General",
        colors: &[
            (ColorToken::SurfaceBackground, "Window background"),
            (ColorToken::SurfacePanel, "Panels"),
            (ColorToken::SurfaceRaised, "Raised panels"),
            (ColorToken::SurfaceChrome, "Toolbars"),
            (ColorToken::LineBorder, "Borders"),
            (ColorToken::TextNormal, "Text"),
            (ColorToken::TextMuted, "Dim text"),
            (ColorToken::AccentIndicator, "Accent"),
        ],
    },
    LookSection {
        id: "edit",
        label: "Edit window",
        colors: &[
            (ColorToken::SurfaceLane, "Track lanes"),
            (ColorToken::StateSelected, "Selected rows"),
            (ColorToken::OverlayGrid, "Grid lines"),
            (ColorToken::OverlayCaret, "Insertion point"),
        ],
    },
];

fn editable() -> impl Iterator<Item = ColorToken> {
    SECTIONS.iter().flat_map(|s| s.colors.iter().map(|(token, _)| *token))
}

fn editable_token(path: &str) -> Option<ColorToken> {
    editable().find(|t| t.path() == current_name(path))
}

/// `#rrggbb`, or `#rrggbbaa` for a translucent colour.
pub fn hex(c: Color32) -> String {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    if a == u8::MAX { format!("#{r:02x}{g:02x}{b:02x}") } else { format!("#{r:02x}{g:02x}{b:02x}{a:02x}") }
}

/// A colour typed as `#rrggbb` or `#rrggbbaa` (the `#` is optional).
pub fn parse_color(s: &str) -> Option<Color32> {
    let digits = s.trim().trim_start_matches('#');
    if !matches!(digits.len(), 6 | 8) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(digits.get(i..i + 2)?, 16).ok();
    let a = if digits.len() == 8 { byte(6)? } else { u8::MAX };
    Some(Color32::from_rgba_unmultiplied(byte(0)?, byte(2)?, byte(4)?, a))
}

/// `theme` with each colour of `look` pinned. A colour the theme refuses (a translucent surface) is left out.
pub(crate) fn theme_with(mut theme: ThemeDef, look: &CustomLook) -> ThemeDef {
    for mode in [Mode::Dark, Mode::Light] {
        for token in editable() {
            if let Some(c) = look.color(mode, token) {
                match pinned(&theme, mode, token, c) {
                    Ok(next) => theme = next,
                    Err(e) => log::warn!("custom colour for {} left out: {e}", token.path()),
                }
            }
        }
    }
    theme
}

pub(crate) fn pinned(theme: &ThemeDef, mode: Mode, token: ColorToken, color: Color32) -> Result<ThemeDef, String> {
    craft_theme::edit::apply(theme, &Edit::SetPin { slot: PinSlot::theme(), mode, token, color: to_rgba(color) }).map_err(|e| e.to_string())
}

fn resolved(theme: &ThemeDef, mode: Mode) -> craft_theme::ColorTokens {
    resolve(theme, mode).tokens.color
}

fn resolve(theme: &ThemeDef, mode: Mode) -> craft_theme::Resolved {
    let appearance = Appearance { mode, contrast: Contrast::Standard, size: Size::Compact, text_size: TextSize::Small, reduced_motion: false };
    craft_theme::resolve(theme, appearance, None)
}

/// The contrast pairs SoundCraft's own theme already fails in each mode: a custom look is not blamed for them unless
/// it makes them worse.
static BUILTIN_WARNINGS: std::sync::LazyLock<[Vec<ContrastCheck>; 2]> = std::sync::LazyLock::new(|| {
    let builtin = crate::theme::builtin_theme();
    [Mode::Dark, Mode::Light].map(|mode| failing_pairs(&resolve(&builtin, mode)))
});

/// The pairs below their minimum in `resolved`, of those craft-theme checks. Ordinary text on a selected row is not one:
/// the lists change its colour where it would not read (`Tokens::on_row`).
pub(crate) fn failing_pairs(resolved: &craft_theme::Resolved) -> Vec<ContrastCheck> {
    resolved.warnings.iter().copied().filter(|w| !w.passes()).collect()
}

/// The share of the built-in ratio a pair SoundCraft's own theme fails has to drop below before a custom look is told
/// about it, so rounding a colour or nudging it a step stays quiet.
const WORSE_THAN_BUILTIN: f64 = 0.9;

/// `warnings` from resolving a custom look in `mode`, without the pairs SoundCraft's own theme fails about as badly.
pub(crate) fn new_warnings(mode: Mode, warnings: Vec<ContrastCheck>) -> Vec<ContrastCheck> {
    let builtin = &BUILTIN_WARNINGS[usize::from(mode == Mode::Light)];
    let ours = |w: &ContrastCheck| builtin.iter().find(|b| (b.fg, b.bg) == (w.fg, w.bg));
    warnings.into_iter().filter(|w| !w.passes() && ours(w).is_none_or(|b| w.ratio < b.ratio * WORSE_THAN_BUILTIN)).collect()
}

/// The warnings that involve `token`, each with the token on the other side of the pair.
pub(crate) fn warnings_for(token: ColorToken, warnings: &[ContrastCheck]) -> impl Iterator<Item = (ColorToken, &ContrastCheck)> {
    warnings.iter().filter_map(move |w| {
        if w.fg == token {
            Some((w.bg, w))
        } else if w.bg == token {
            Some((w.fg, w))
        } else {
            None
        }
    })
}

/// The English label the window gives `token`; for a colour no section edits, what it is in plain words, since a
/// warning can pair an editable colour with one craft-theme derives.
pub(crate) fn label_of(token: ColorToken) -> &'static str {
    use ColorToken as T;
    if let Some((_, label)) = SECTIONS.iter().flat_map(|s| s.colors.iter()).find(|(t, _)| *t == token) {
        return label;
    }
    match token {
        T::SurfaceSunken => "Input fields",
        T::SurfaceTitle => "Title bars",
        T::SurfaceControl => "Buttons",
        T::StateHover => "Buttons under the pointer",
        T::StatePressed => "Pressed buttons",
        T::LineFocus => "Focus outline",
        T::LineMark => "Check marks",
        T::TextFaint => "Faint text",
        T::TextOnSelected => "Text on selected rows",
        T::TextOnAccentIndicator => "Text on the accent",
        T::AccentText => "Accent-colored text",
        T::StatusGoodText | T::StatusGoodOnNeutral => "Success text",
        T::StatusWarnText | T::StatusWarnOnNeutral => "Warning text",
        T::StatusBadText | T::StatusBadOnNeutral => "Error text",
        T::StatusInfoText | T::StatusInfoOnNeutral => "Info text",
        T::OverlayHalo => "Dark outline",
        _ => OTHER_COLOR,
    }
}

/// What a warning calls a colour [`label_of`] has no words for.
const OTHER_COLOR: &str = "another color";

fn to_color32(c: craft_theme::Rgba) -> Color32 {
    let [r, g, b, a] = c.0;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// Editable colours SoundCraft's built-in theme had in earlier versions, each with the mode it was used in. An export
/// writes every colour, so a file from then holds them although nobody chose them. When an editable colour of the
/// built-in theme changes, its old value goes in here.
const RETIRED: &[(Mode, ColorToken, Color32)] = &[(Mode::Dark, ColorToken::TextMuted, Color32::from_rgb(150, 150, 152))];

/// The look a theme file shows: each editable colour of each mode the theme has, where it differs from SoundCraft's
/// built-in theme, now and in earlier versions ([`RETIRED`]). A mode the theme lacks keeps SoundCraft's colours.
fn look_of(theme: &ThemeDef) -> CustomLook {
    let builtin = crate::theme::builtin_theme();
    let mut look = CustomLook::default();
    for mode in [Mode::Dark, Mode::Light] {
        if theme.variants.mode_for(mode) != mode {
            continue;
        }
        let (theirs, ours) = (resolved(theme, mode), resolved(&builtin, mode));
        for token in editable() {
            let c = theirs.get(token);
            let color = to_color32(c);
            if c != ours.get(token) && !RETIRED.contains(&(mode, token, color)) {
                look.set(mode, token, Some(color));
            }
        }
    }
    look
}

/// A ready-made look: its id for `ui.theme.look`, its name and its colours.
pub(crate) struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub look: CustomLook,
}

/// The looks to choose from: SoundCraft's own, which has no colours of its own, then craft-theme's built-in themes.
pub(crate) static PRESETS: std::sync::LazyLock<Vec<Preset>> = std::sync::LazyLock::new(|| {
    let themes = craft_theme::builtins().iter().map(|t| Preset { id: t.id.as_str(), name: t.name.as_str(), look: look_of(t) });
    std::iter::once(Preset { id: "soundcraft", name: "SoundCraft", look: CustomLook::default() }).chain(themes).collect()
});

/// The id of colours of the user's own, which match no preset.
const CUSTOM: &str = "custom";

fn preset_of(look: &CustomLook) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.look == *look)
}

/// The id of the look in force; `None` for what a reset leaves of a preset, and for a preset's colours from before an update.
pub(crate) fn chosen_look(app: &SoundApp) -> Option<&'static str> {
    look_choices(app).into_iter().find(|(.., look)| **look == app.ui.custom_look).map(|(id, ..)| id)
}

/// The preset the colours in force were taken from, though a reset or an update may have made them differ from it.
pub(crate) fn taken_from(app: &SoundApp) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| Some(p.id) == app.ui.look_id.as_deref())
}

pub(crate) fn uses_preset_grid(app: &SoundApp) -> bool {
    taken_from(app).or_else(|| preset_of(&app.ui.custom_look)).is_some_and(|preset| preset.id != "soundcraft")
}

/// The colours `custom` stands for: the user's own in force, else the ones a preset last replaced.
fn own_look(app: &SoundApp) -> Option<&CustomLook> {
    let in_force = taken_from(app).is_none().then_some(&app.ui.custom_look);
    in_force.into_iter().chain(&app.ui.kept_look).find(|look| preset_of(look).is_none())
}

/// The entries of the list as (id, name, colours): the presets, and `custom` second while there are colours for it.
pub(crate) fn look_choices(app: &SoundApp) -> Vec<(&'static str, &'static str, &CustomLook)> {
    let mut list: Vec<_> = PRESETS.iter().map(|p| (p.id, p.name, &p.look)).collect();
    if let Some(own) = own_look(app) {
        list.insert(1, (CUSTOM, "Custom", own));
    }
    list
}

/// `ui.theme.look {id}`: put a look in force; without `id` it reads.
fn choose_look(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if let Some(id) = optional_str(p, "id")? {
        let look = look_choices(app).into_iter().find(|(of, ..)| *of == id).map(|(.., look)| look.clone()).ok_or_else(|| {
            let ids: Vec<&str> = look_choices(app).into_iter().map(|(id, ..)| id).collect();
            format!("unknown look `{id}` ({})", ids.join(", "))
        })?;
        let was_own = taken_from(app).is_none() && preset_of(&app.ui.custom_look).is_none();
        let replaced = std::mem::replace(&mut app.ui.custom_look, look);
        app.ui.look_id = (id != CUSTOM).then(|| id.to_owned());
        // A colour still being typed was meant for the look before; the window's list applies it first.
        crate::panels::look_window::drop_drafts(app);
        // Only what a preset replaced: kept colours that `custom` put in force again are not kept twice.
        match (id == CUSTOM, was_own) {
            (false, true) => app.ui.kept_look = Some(replaced),
            (true, false) => app.ui.kept_look = None,
            _ => {}
        }
    }
    let looks: Vec<Value> = look_choices(app).into_iter().map(|(id, name, _)| json!({"id": id, "name": name})).collect();
    Ok(json!({"id": chosen_look(app), "looks": looks}))
}

/// `ui.set`: new colours that come without the look they are from are the user's own. A colour still being typed was
/// meant for the colours it replaces, so it is dropped as `ui.theme.look` drops it.
pub(crate) fn check_state(app: &mut SoundApp, new: &mut crate::UiState, look_named: bool) {
    if new.custom_look != app.ui.custom_look {
        crate::panels::look_window::drop_drafts(app);
        if !look_named {
            new.look_id = None;
        }
    }
}

/// An optional string parameter. Present with another JSON type (a number, `null`) is refused: treating it as
/// omitted would widen what the command touches.
pub(crate) fn optional_str<'a>(p: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match p.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(other) => Err(format!("`{key}` must be a string, not {other}")),
    }
}

fn mode_param(p: &Value) -> Result<Option<Mode>, String> {
    match optional_str(p, "mode")? {
        None => Ok(None),
        Some("dark") => Ok(Some(Mode::Dark)),
        Some("light") => Ok(Some(Mode::Light)),
        Some(other) => Err(format!("unknown mode `{other}` (dark or light)")),
    }
}

pub(crate) fn mode_id(mode: Mode) -> &'static str {
    match mode {
        Mode::Dark => "dark",
        Mode::Light => "light",
    }
}

/// The mode on screen, which the window edits.
pub(crate) fn showing() -> Mode {
    if crate::theme::is_light() { Mode::Light } else { Mode::Dark }
}

/// The mode a command means when it names none: the one chosen in Appearance, which a `ui.theme` just before it may
/// have changed without a frame in between. Follow System is the mode on screen.
pub(crate) fn chosen(app: &SoundApp) -> Mode {
    match app.ui.theme {
        crate::theme::ThemeMode::Dark => Mode::Dark,
        crate::theme::ThemeMode::Light => Mode::Light,
        crate::theme::ThemeMode::System => showing(),
    }
}

/// The editable colours that can be translucent: the theme refuses a surface that isn't opaque.
static TRANSLUCENT: std::sync::LazyLock<Vec<ColorToken>> = std::sync::LazyLock::new(|| {
    let builtin = crate::theme::builtin_theme();
    let half = Color32::from_rgba_unmultiplied(128, 128, 128, 128);
    editable().filter(|token| pinned(&builtin, Mode::Dark, *token, half).is_ok()).collect()
});

/// Whether `token` can be translucent; see [`TRANSLUCENT`].
pub(crate) fn can_be_translucent(token: ColorToken) -> bool {
    TRANSLUCENT.contains(&token)
}

/// The colour `token` of the palette `t`, for the tokens SoundCraft reads back from the theme.
pub(crate) fn token_color(t: &crate::theme::Tokens, token: ColorToken) -> Option<Color32> {
    crate::theme::SEMANTIC.iter().find(|(tk, _)| *tk == token).map(|(_, field)| {
        let mut t = *t;
        *field(&mut t)
    })
}

/// The colour `token` shows in `mode` with `look` in force.
pub(crate) fn effective(look: &CustomLook, mode: Mode, token: ColorToken) -> Color32 {
    look.color(mode, token).unwrap_or_else(|| to_color32(resolved(&crate::theme::theme_in_force(look), mode).get(token)))
}

/// The parameters of the look commands and `window.ui_customization`, as `engine.commands` lists them; `None` for
/// other ids.
pub(crate) fn params_doc(id: &str) -> Option<&'static str> {
    Some(match id {
        "ui.theme.color" => concat!(
            "{token: \"surface.panel\"|…, color?: \"#rrggbb\"|\"#rrggbbaa\"|null, mode?: \"dark\"|\"light\"} — set one custom colour; ",
            "null goes back to SoundCraft's, and without `color` it reads. ui.theme.colors lists the tokens. `mode` is the one ",
            "on screen when left out. Reply: {token, mode, color, custom: bool, warnings: [{with, ratio, minimum}]}"
        ),
        "ui.theme.adjust" => concat!(
            "{setting: \"grid_opacity\"|\"bar_opacity\"|\"timeline_color\"|\"timeline_mix\"|\"timeline_brightness\"|\"folder_timeline_tint\"|\"track_tint\"|",
            "\"clip_brightness\"|\"selected_clip_brightness\"|\"clip_tint\"|\"selected_clip_tint\"|\"clip_overlay_color\"|\"clip_overlay_mix\"|\"waveform_tint\"|",
            "\"light_clip_inversion\"|\"selection_strength\"|\"insert_tint\"|\"toolbar_hue\"|\"toolbar_saturation\"|\"toolbar_lightness\"|",
            "\"toolbar_contrast\"|\"tcp_hue\"|\"tcp_saturation\"|\"tcp_lightness\"|\"tcp_contrast\"|",
            "\"inserts_brightness\"|\"active_slot_brightness\"|\"ruler_brightness\"|\"tcp_background_brightness\"|\"toolbar_background_brightness\", ",
            "Additional settings: folder_indentation_and_spacing (bool), empty_slot_brightness, apply_active_brightness_to_tcp, custom_appearance, timeline_tint, grid_color, grid_opacity_on_clips (0..100), ",
            "original_rendering, waveform_thickness, bar_line_width and grid_line_width (0.25..4 pt). ",
            "Renderer and navigation: pixel_coverage, gpu_pixel_coverage, peak_window (1..6 px), ",
            "zoom_granularity and scroll_granularity (smooth or stepped). ",
            "value?: number|boolean|string|null} — read, set, or reset one appearance setting. Reply: {value, custom, min?, max?}"
        ),
        "ui.insert_slots" => concat!(
            "{layout?: \"sections\"|\"list\"} — show each track's insert slots in sections of five, or in one list that ",
            "scrolls. Without `layout` it reads."
        ),
        "ui.theme.reset" => concat!(
            "{section?: \"general\"|\"edit\", mode?: \"dark\"|\"light\", settings?: bool} — clear custom colours: every section without `section`, ",
            "both modes without `mode`. With settings, also restore appearance preferences for the requested section or all sections. Reply: {reset: n}"
        ),
        "ui.theme.export" => {
            "{path, colors_only?: bool} — export a portable color theme by default. Set colors_only to false for a full SoundCraft skin. Reply: {path}"
        }
        "ui.theme.import" => "{path} — load a complete SoundCraft skin or a portable color theme. Reply: {path, colors: n, settings: bool}",
        "ui.theme.look" => concat!(
            "{id?: string} — replace the custom colours with a ready-made look, or with \"custom\", your own colours as they ",
            "were before; without `id` it reads. Reply: {id, looks: [{id, name}]}, where `looks` lists the ids to take",
            " and `id` is null for what a reset leaves of a look, and \"soundcraft\" once no custom colour is left"
        ),
        "ui.plugin_skin" => concat!(
            "{plugin?: \"eq_7band\"|\"compressor\", skin?: \"flat\"|\"stock\"|\"metal\"|\"hardware\"|\"preferences\"} — set how the windows of ",
            "`plugin` look, or without it those of every built-in plugin without a skin of its own; \"preferences\" takes a ",
            "plugin's own away. Without `skin` it reads. Reply: {plugin, skin, same_as_preferences}, or {skin}"
        ),
        "ui.reverb_advanced" => concat!(
            "{value?: bool} — whether the Convolution Reverb's windows show the graph of how long each band rings (true) or the ",
            "response's picture (false); without `value` it reads. Reply: {value}"
        ),
        "ui.plugin_display" => concat!(
            "{plugin: \"compressor\"|\"expander_gate\", display?: \"meter\"|\"graph\"|\"skin\"} — set what the display in the windows of `plugin` shows in ",
            "every skin; \"skin\" goes back to what each skin shows. Without `display` it reads. ",
            "Reply: {plugin, display, same_as_skin}"
        ),
        "ui.interface_scale" => "{scale?: 0.75..1.5} — set the interface scale (1 is 100 %); without `scale` it reads. Reply: {scale}",
        "window.ui_customization" => concat!(
            "{value?: bool, section?: \"basics\"|\"general\"|\"edit\"} — open (true) or close (false) the window; `section` shows that section, ",
            "and opens the window without `value`. With neither, toggle it. Reply: {value, section}"
        ),
        _ => return None,
    })
}

/// `ui.theme.colors`, `ui.theme.color`, `ui.theme.reset`, `ui.theme.export`, `ui.theme.import`; `None` for other ids.
pub fn command(app: &mut SoundApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    let ours = matches!(
        id,
        "ui.theme.colors"
            | "ui.theme.color"
            | "ui.theme.adjust"
            | "ui.theme.reset"
            | "ui.theme.export"
            | "ui.theme.import"
            | "ui.theme.look"
            | "ui.interface_scale"
    );
    // Parameters are named, so anything but an object is a mistake: an array or a string read as "no scope" would
    // make `ui.theme.reset` clear every colour. The control channel passes `{}` when a request has no parameters.
    if ours && !p.is_object() {
        return Some(Err(format!("`{id}` takes named parameters (a JSON object), not {p}")));
    }
    Some(match id {
        "ui.theme.colors" => Ok(colors(app)),
        "ui.theme.color" => set_color(app, p),
        "ui.theme.adjust" => optional_str(p, "setting")
            .and_then(|setting| setting.ok_or_else(|| "ui.theme.adjust needs a setting".into()))
            .and_then(|setting| adjustment(app, setting, p.get("value"))),
        "ui.theme.reset" => reset(app, p),
        "ui.theme.export" => export(app, p),
        "ui.theme.import" => import(app, p),
        "ui.theme.look" => choose_look(app, p),
        "ui.interface_scale" => interface_scale(app, p),
        _ => return None,
    })
}

fn colors(app: &SoundApp) -> Value {
    let look = &app.ui.custom_look;
    let theme = crate::theme::theme_in_force(look);
    let shown = [resolved(&theme, Mode::Dark), resolved(&theme, Mode::Light)];
    let sections: Vec<Value> = SECTIONS
        .iter()
        .map(|s| {
            let colors: Vec<Value> = s
                .colors
                .iter()
                .map(|(token, label)| {
                    let value = |mode: Mode, i: usize| hex(look.color(mode, *token).unwrap_or_else(|| to_color32(shown[i].get(*token))));
                    json!({
                        "token": token.path(),
                        "label": label,
                        "dark": value(Mode::Dark, 0),
                        "light": value(Mode::Light, 1),
                        "custom_dark": look.color(Mode::Dark, *token).is_some(),
                        "custom_light": look.color(Mode::Light, *token).is_some(),
                    })
                })
                .collect();
            json!({"id": s.id, "label": s.label, "colors": colors})
        })
        .collect();
    json!({"mode": mode_id(chosen(app)), "sections": sections})
}

/// The manual grid override is shared by both editors. A preset's own palette stays the reset baseline.
pub(crate) fn grid_color_override(app: &SoundApp, mode: Mode) -> Option<Color32> {
    let original = taken_from(app).and_then(|preset| preset.look.color(mode, ColorToken::OverlayGrid));
    app.ui.custom_look.color(mode, ColorToken::OverlayGrid).filter(|color| Some(*color) != original)
}

fn set_color(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let path = p.get("token").and_then(Value::as_str).ok_or("ui.theme.color needs a `token`, such as \"surface.panel\"")?;
    let token = editable_token(path).ok_or_else(|| format!("`{path}` is not a colour the look can change; ui.theme.colors lists them"))?;
    let mode = mode_param(p)?.unwrap_or_else(|| chosen(app));
    let grid = token == ColorToken::OverlayGrid;
    if let Some(value) = p.get("color") {
        let color = match value {
            Value::Null if grid => taken_from(app).and_then(|preset| preset.look.color(mode, token)),
            Value::Null => None,
            Value::String(s) => Some(parse_color(s).ok_or_else(|| format!("`{s}` is not a colour; use #rrggbb"))?),
            _ => return Err("`color` is a string such as \"#2b2d31\", or null to go back to SoundCraft's colour".into()),
        };
        if let Some(c) = color {
            pinned(&crate::theme::builtin_theme(), mode, token, c)?;
        }
        if app.ui.custom_look.color(mode, token) != color {
            app.ui.custom_look.set(mode, token, color);
            // What a reset leaves of a look is still that look, as in `reset`.
            if color.is_some() && !grid {
                app.ui.look_id = None;
            }
        }
    }
    let look = &app.ui.custom_look;
    // Not refused: a pair below its minimum is the user's call. Said, so an agent can tell the user too.
    let theme = crate::theme::theme_in_force(look);
    let warnings = new_warnings(mode, failing_pairs(&resolve(&theme, mode)));
    let warnings: Vec<Value> = warnings_for(token, &warnings)
        .map(|(other, w)| json!({"with": other.path(), "ratio": (w.ratio * 100.0).round() / 100.0, "minimum": w.minimum}))
        .collect();
    Ok(json!({
        "token": token.path(),
        "mode": mode_id(mode),
        "color": hex(effective(look, mode, token)),
        "custom": if grid { grid_color_override(app, mode).is_some() } else { look.color(mode, token).is_some() },
        "warnings": warnings,
    }))
}

fn reset(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let modes = mode_param(p)?.map_or_else(|| vec![Mode::Dark, Mode::Light], |m| vec![m]);
    let section = optional_str(p, "section")?;
    let settings = optional_bool(p, "settings")?;
    let tokens: Vec<ColorToken> = match section {
        None => editable().collect(),
        Some(id) => {
            let section = SECTIONS.iter().find(|s| s.id == id).ok_or_else(|| {
                let ids: Vec<&str> = SECTIONS.iter().map(|s| s.id).collect();
                format!("unknown section `{id}` ({})", ids.join(", "))
            })?;
            section.colors.iter().map(|(token, _)| *token).collect()
        }
    };
    for mode in &modes {
        for token in &tokens {
            app.ui.custom_look.set(*mode, *token, None);
            // Else `custom` would bring them back.
            if let Some(kept) = &mut app.ui.kept_look {
                kept.set(*mode, *token, None);
            }
        }
    }
    if settings {
        let defaults = crate::UiState::default();
        if section != Some("edit") {
            app.ui.reduce_visual_effects = defaults.reduce_visual_effects;
            app.ui.insert_slots = defaults.insert_slots;
            app.ui.ui_scale = defaults.ui_scale;
            app.extra.ui_scale = defaults.ui_scale;
        }
        if section != Some("general") {
            app.ui.waveform_appearance = defaults.waveform_appearance;
            app.ui.theme_adjustments = defaults.theme_adjustments;
            app.ui.track_tint = defaults.track_tint;
        }
        if section.is_none() {
            app.ui.pin_appearance = defaults.pin_appearance;
            if modes.len() == 2 {
                app.ui.custom_look = defaults.custom_look;
                app.ui.kept_look = None;
                app.ui.look_id = None;
            }
        }
    }
    Ok(json!({"reset": tokens.len() * modes.len()}))
}

fn optional_bool(params: &Value, key: &str) -> Result<bool, String> {
    params.get(key).map_or(Ok(false), |value| value.as_bool().ok_or_else(|| format!("`{key}` must be true or false")))
}

/// `ui.interface_scale {scale}`: the interface scale, 0.75 to 1.5 (1 is 100 %); without `scale` it reads.
fn interface_scale(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if let Some(v) = p.get("scale") {
        let scale = v.as_f64().filter(|s| s.is_finite()).ok_or_else(|| format!("`scale` must be a number such as 1.25, not {v}"))?;
        app.extra.ui_scale = (scale as f32).clamp(0.75, 1.5);
    }
    Ok(json!({"scale": app.extra.ui_scale}))
}

fn path_param(p: &Value, id: &str) -> Result<std::path::PathBuf, String> {
    p.get("path").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(std::path::PathBuf::from).ok_or_else(|| format!("{id} needs a `path`"))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SkinFile {
    schema: String,
    version: u8,
    look: CustomLook,
    look_id: Option<String>,
    mode: crate::theme::ThemeMode,
    adjustments: ThemeAdjustments,
    waveform: crate::waveform_appearance::WaveformAppearance,
    track_tint: f32,
    interface_scale: f32,
    pin_appearance: bool,
    insert_slots: crate::mix_window::InsertLayout,
    reduce_visual_effects: crate::preferences::ReduceVisualEffects,
}

const SKIN_SCHEMA: &str = "soundcraft-skin";

impl SkinFile {
    fn from_app(app: &SoundApp) -> Self {
        let ui = &app.ui;
        Self {
            schema: SKIN_SCHEMA.into(),
            version: 1,
            look: ui.custom_look.clone(),
            look_id: ui.look_id.clone(),
            mode: ui.theme,
            adjustments: ui.theme_adjustments.clone(),
            waveform: ui.waveform_appearance.clone(),
            track_tint: ui.track_tint,
            interface_scale: app.extra.ui_scale,
            pin_appearance: ui.pin_appearance,
            insert_slots: ui.insert_slots,
            reduce_visual_effects: ui.reduce_visual_effects,
        }
    }

    fn apply(self, app: &mut SoundApp) {
        let ui = &mut app.ui;
        ui.custom_look = self.look;
        ui.look_id = self.look_id.filter(|id| PRESETS.iter().any(|preset| preset.id == id.as_str()));
        ui.theme = self.mode;
        ui.theme_adjustments = self.adjustments;
        ui.waveform_appearance = self.waveform;
        migrate_grid_color(ui);
        ui.track_tint = self.track_tint.clamp(0.0, 1.0);
        ui.waveform_appearance.migrate_timeline_tint(ui.track_tint);
        ui.waveform_appearance.migrate_clip_grid_opacity();
        ui.ui_scale = self.interface_scale.clamp(0.75, 1.5);
        ui.pin_appearance = self.pin_appearance;
        ui.insert_slots = self.insert_slots;
        ui.reduce_visual_effects = self.reduce_visual_effects;
        app.extra.ui_scale = ui.ui_scale;
    }
}

fn export(app: &SoundApp, p: &Value) -> Result<Value, String> {
    let path = path_param(p, "ui.theme.export")?;
    let colors_only = if p.get("colors_only").is_some() { optional_bool(p, "colors_only")? } else { true };
    let text = if colors_only {
        let theme = theme_with(crate::theme::builtin_theme(), &app.ui.custom_look);
        format::to_file(&theme).and_then(|f| format::write(&f)).map_err(|e| e.to_string())?
    } else {
        serde_json::to_string_pretty(&SkinFile::from_app(app)).map_err(|e| e.to_string())?
    };
    if text.len() as u64 > format::MAX_THEME_BYTES as u64 {
        return Err("the skin exceeds the theme file size limit".into());
    }
    soundcraft_engine::io::write_file(&path.to_string_lossy(), text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(json!({"path": path.display().to_string()}))
}

enum ImportedLook {
    Skin(Box<SkinFile>),
    Colors(CustomLook),
}

fn read_theme(path: &std::path::Path) -> Result<ImportedLook, String> {
    soundcraft_engine::file_access::check_read(path)?;
    let file = std::fs::File::open(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    // One byte past the limit, so the parser reports a file that is too large instead of reading all of it.
    file.take(format::MAX_THEME_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    if bytes.len() as u64 > format::MAX_THEME_BYTES as u64 {
        return Err(format!("{} exceeds the theme file size limit", path.display()));
    }
    if let Ok(json) = serde_json::from_slice::<Value>(&bytes)
        && json["schema"].as_str() == Some(SKIN_SCHEMA)
    {
        if json["version"].as_u64() != Some(1) {
            return Err(format!("{} uses an unsupported SoundCraft skin version", path.display()));
        }
        let skin = serde_json::from_value(json).map_err(|e| format!("could not read skin {}: {e}", path.display()))?;
        return Ok(ImportedLook::Skin(Box::new(skin)));
    }
    let theme = format::parse(&bytes).map_err(|e| format!("{} is not a theme file SoundCraft can read: {e}", path.display()))?.theme;
    Ok(ImportedLook::Colors(look_of(&theme)))
}

fn import(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let path = path_param(p, "ui.theme.import")?;
    // An export that stopped partway over an old theme left it cut short, which never parses, and what it held beside
    // it. A whole theme is read as it is. If putting the old one back is refused (a file that may only be read), the
    // error is still the one the file itself gave.
    let theme = match read_theme(&path) {
        Ok(theme) => theme,
        Err(unread) => {
            if soundcraft_engine::io::recover_interrupted_save(&path).is_err() {
                return Err(unread);
            }
            read_theme(&path)?
        }
    };
    let applied_settings = match theme {
        ImportedLook::Skin(skin) => {
            skin.apply(app);
            true
        }
        ImportedLook::Colors(look) => {
            app.ui.custom_look = look;
            app.ui.look_id = None;
            false
        }
    };
    crate::panels::look_window::drop_drafts(app);
    let taken = app.ui.custom_look.dark.len() + app.ui.custom_look.light.len();
    Ok(json!({"path": path.display().to_string(), "colors": taken, "settings": applied_settings}))
}

impl SoundApp {
    /// Put this app's custom look in force when it changed since this app last did: at the start of each frame
    /// (before the craft-ui root takes the theme) and in `logic`. Only a change touches the process-wide theme, so an
    /// app that never changes its look leaves another's in force (tests run several apps at once).
    pub(crate) fn sync_look(&mut self) {
        if self.look_applied != self.ui.custom_look {
            crate::theme::set_custom_look(&self.ui.custom_look);
            self.look_applied = self.ui.custom_look.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use crate::theme::{Tokens, lock_test_palette};

    #[test]
    fn insert_send_tint_keeps_its_endpoints_and_spreads_the_intermediate_colors() {
        let mut app = app();
        let color = Color32::from_rgb(245, 74, 37);
        for tokens in [Tokens::DARK, Tokens::LIGHT] {
            for base in [tokens.column_bg, tokens.column_slot] {
                for brightness in [-30, 0, 40] {
                    let neutral = shade_surface(base, brightness);
                    let full = crate::theme::surface_color(base, Some((color, 1.0)), 0, brightness);
                    let distance = |c: Color32| c.to_array().into_iter().zip(neutral.to_array()).map(|(a, b)| u32::from(a.abs_diff(b))).sum::<u32>();
                    let mut before = 0;
                    for percent in [0, 1, 5, 10, 20, 25, 50, 75, 90, 100] {
                        app.ui.theme_adjustments.insert_tint = percent;
                        let actual = insert_send_surface(base, app.insert_send_tint(color), brightness);
                        match percent {
                            0 => assert_eq!(actual, neutral),
                            100 => assert_eq!(actual, full),
                            5..=90 => assert_ne!(actual, full),
                            _ => {}
                        }
                        let current = distance(actual);
                        assert!(current >= before, "tint must not recede at {percent}%");
                        before = current;
                    }
                }
            }
        }
    }

    /// Puts SoundCraft's own colours back in force when a test ends, even a failing one, so the process-wide theme
    /// is the built-in one for the next test that takes the palette lock. Declare it after that lock.
    struct BuiltinAfter;

    impl Drop for BuiltinAfter {
        fn drop(&mut self) {
            crate::theme::set_custom_look(&CustomLook::default());
        }
    }

    fn app() -> SoundApp {
        SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default())
    }

    #[test]
    fn grid_color_from_either_editor_preserves_grid_settings_and_resets_to_the_preset() {
        let mut app = app();
        let preset = PRESETS.iter().find(|preset| preset.id != "soundcraft").unwrap();
        choose_look(&mut app, &json!({"id": preset.id})).unwrap();
        let before = adjustment(&mut app, "grid_color", None).unwrap();
        let opacity = adjustment(&mut app, "bar_opacity", None).unwrap();
        let token = ColorToken::OverlayGrid.path();
        set_color(&mut app, &json!({"token": token, "color": "#1294c0"})).unwrap();
        assert_eq!(adjustment(&mut app, "grid_color", None).unwrap()["value"], "#1294c0");
        assert_eq!(adjustment(&mut app, "bar_opacity", None).unwrap(), opacity);
        assert_eq!(adjustment(&mut app, "grid_color", Some(&Value::Null)).unwrap(), before);
        assert_eq!(adjustment(&mut app, "bar_opacity", None).unwrap(), opacity);
    }

    #[test]
    fn preset_grid_defaults_follow_the_look_and_manual_overrides_survive_a_switch() {
        let mut app = app();
        let preset = PRESETS.iter().find(|p| p.id != "soundcraft").unwrap();
        let grid = |app: &mut SoundApp, setting: &str, value: Option<&Value>| adjustment(app, setting, value).unwrap()["value"].as_i64().unwrap();
        let standard_grid = grid(&mut app, "grid_opacity", None);
        let standard_bars = grid(&mut app, "bar_opacity", None);
        choose_look(&mut app, &json!({"id": preset.id})).unwrap();
        assert!(grid(&mut app, "grid_opacity", None) < standard_grid);
        assert!(grid(&mut app, "bar_opacity", None) > standard_bars);
        let manual = json!(standard_grid);
        grid(&mut app, "grid_opacity", Some(&manual));
        let saved = serde_json::to_value(&app.ui).unwrap();
        app.ui = serde_json::from_value(saved).unwrap();
        choose_look(&mut app, &json!({"id": "soundcraft"})).unwrap();
        choose_look(&mut app, &json!({"id": preset.id})).unwrap();
        assert_eq!(grid(&mut app, "grid_opacity", None), standard_grid);
        assert!(grid(&mut app, "grid_opacity", Some(&Value::Null)) < standard_grid);
    }

    /// A selected row's shade follows a light panel in Dark; the commands name the shade on show, not SoundCraft's own.
    #[test]
    fn a_shade_that_follows_the_panel_is_the_one_reported() {
        let mut app = app();
        let read = json!({"token": "state.selected", "mode": "dark"});
        let own = app.run("ui.theme.color", read.clone()).unwrap();
        for (token, color) in [("surface.panel", "#f3e3c3"), ("text.normal", "#33220f"), ("text.muted", "#4a3a22")] {
            app.run("ui.theme.color", json!({"token": token, "color": color, "mode": "dark"})).unwrap();
        }
        let followed = app.run("ui.theme.color", read).unwrap();
        assert_ne!(followed["color"], own["color"]);
        assert_eq!((&followed["custom"], &followed["warnings"]), (&json!(false), &json!([])), "{followed}");
        let listed = app.run("ui.theme.colors", json!({})).unwrap();
        let row =
            listed["sections"].as_array().unwrap().iter().flat_map(|s| s["colors"].as_array().unwrap()).find(|c| c["token"] == "state.selected");
        assert_eq!(row.unwrap()["dark"], followed["color"]);
    }

    /// An export writes every colour, so a file from before Dim text changed in Dark holds the old one.
    #[test]
    fn a_look_exported_before_dim_text_changed_brings_only_the_users_colours() {
        let mut file = CustomLook::default();
        file.set(Mode::Dark, ColorToken::AccentIndicator, parse_color("#c04000"));
        file.set(Mode::Dark, ColorToken::TextMuted, parse_color("#969698"));
        file.set(Mode::Light, ColorToken::TextMuted, parse_color("#969698"));
        let look = look_of(&theme_with(crate::theme::builtin_theme(), &file));
        assert_eq!(look.dark.keys().collect::<Vec<_>>(), [ColorToken::AccentIndicator.path()], "{:?}", look.dark);
        assert_eq!(look.light.keys().collect::<Vec<_>>(), ["text.muted"], "the same grey in Light was picked");
    }

    #[test]
    fn a_custom_colour_reaches_soundcraft_and_craft_ui_in_the_same_frame_and_resets() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut app = app();
        let frame = |app: &mut SoundApp| {
            app.before_input(&ctx, &egui::RawInput::default());
            let mut panel = None;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.logic(ui.ctx());
                panel = Some(craft_ui::runtime::env::Env::of(ui).tokens.color.get(ColorToken::SurfacePanel));
            });
            output.textures_delta.clear();
            (Tokens::current().panel_bg, panel, ctx.global_style().visuals.panel_fill)
        };
        let builtin = frame(&mut app);
        let ours = Color32::from_rgb(0x12, 0x34, 0x56);
        assert_ne!(builtin.0, ours);
        app.run("ui.theme.color", json!({"token": "surface.panel", "color": "#123456", "mode": "dark"})).unwrap();
        let (tokens, craft_ui, egui) = frame(&mut app);
        assert_eq!(tokens, ours, "SoundCraft's painting must take the custom colour");
        assert_eq!(craft_ui, Some(to_rgba(ours)), "craft-ui's widgets must take it in the same frame");
        assert_eq!(egui, ours, "egui's own widgets must take it too");
        app.run("ui.theme.reset", json!({})).unwrap();
        assert_eq!(frame(&mut app), builtin, "reset must bring back SoundCraft's colours everywhere");
    }

    #[test]
    fn your_own_colors_come_back_after_a_ready_made_look_and_a_restart() {
        let mut first = app();
        first.run("ui.theme.color", json!({"token": "accent.solid", "color": "#c04000", "mode": "dark"})).unwrap();
        let ours = first.ui.custom_look.clone();
        let other = first.run("ui.theme.look", json!({"id": "soundcraft"})).unwrap();
        assert_eq!(other["id"], "soundcraft");
        assert_ne!(first.ui.custom_look, ours);
        let mut later = app();
        later.ui = serde_json::from_str(&serde_json::to_string(&first.ui).unwrap()).unwrap();
        assert_eq!(later.run("ui.theme.look", json!({"id": "custom"})).unwrap()["id"], "custom");
        assert_eq!(later.ui.custom_look, ours);
        // A window layout saved before does not bring older colours of your own with it.
        let layout = serde_json::to_value(crate::UiState::default()).unwrap();
        crate::panels::windows::recall_configuration(&mut first, &layout).unwrap();
        first.run("ui.theme.look", json!({"id": "custom"})).unwrap();
        assert_eq!(first.ui.custom_look, ours);
    }

    #[test]
    fn colors_you_reset_are_not_offered_again() {
        for back in [false, true] {
            let mut app = app();
            app.run("ui.theme.color", json!({"token": "accent.solid", "color": "#c04000", "mode": "dark"})).unwrap();
            if back {
                app.run("ui.theme.look", json!({"id": "soundcraft"})).unwrap();
            }
            app.run("ui.theme.look", json!({"id": "custom"})).unwrap();
            app.run("ui.theme.reset", json!({})).unwrap();
            assert!(look_choices(&app).iter().all(|(id, ..)| *id != CUSTOM), "back from another look: {back}");
        }
        // Reset while another look is in force.
        let mut app = app();
        app.run("ui.theme.color", json!({"token": "accent.solid", "color": "#c04000", "mode": "dark"})).unwrap();
        app.run("ui.theme.look", json!({"id": "craft.nord"})).unwrap();
        app.run("ui.theme.reset", json!({})).unwrap();
        assert!(app.run("ui.theme.look", json!({"id": "custom"})).is_err());
        // Kept colours that a later built-in look has too are that look.
        app.ui.kept_look = Some(CustomLook::default());
        assert!(app.run("ui.theme.look", json!({"id": "custom"})).is_err());
    }

    #[test]
    fn what_a_reset_leaves_of_a_look_does_not_replace_your_own_colors() {
        let mut app = app();
        app.run("ui.theme.color", json!({"token": "accent.solid", "color": "#c04000", "mode": "light"})).unwrap();
        let ours = app.ui.custom_look.clone();
        let both = PRESETS.iter().find(|p| !p.look.dark.is_empty() && !p.look.light.is_empty()).unwrap();
        for scope in [json!({"mode": "dark"}), json!({"mode": "dark", "section": "edit"})] {
            app.run("ui.theme.look", json!({"id": both.id})).unwrap();
            app.run("ui.theme.reset", scope).unwrap();
            assert_eq!(app.ui.custom_look.light, both.look.light);
            // Neither a colour set to what it is nor a window layout makes it the user's own.
            app.run("ui.theme.color", json!({"token": "surface.lane", "color": null, "mode": "dark"})).unwrap();
            let layout = serde_json::to_value(crate::UiState::default()).unwrap();
            crate::panels::windows::recall_configuration(&mut app, &layout).unwrap();
            assert_eq!(chosen_look(&app), None, "`custom` is the kept colours here, not those in force");
            app.run("ui.theme.look", json!({"id": "craft.nord"})).unwrap();
            app.run("ui.theme.look", json!({"id": "custom"})).unwrap();
            assert_eq!(app.ui.custom_look, ours);
        }
    }

    #[test]
    fn a_look_with_one_color_reset_does_not_replace_your_own_colors() {
        let mut app = app();
        app.run("ui.theme.color", json!({"token": "accent.solid", "color": "#c04000", "mode": "dark"})).unwrap();
        let ours = app.ui.custom_look.clone();
        app.run("ui.theme.look", json!({"id": "craft.nord"})).unwrap();
        app.run("ui.theme.color", json!({"token": "surface.panel", "color": null, "mode": "dark"})).unwrap();
        assert_eq!(chosen_look(&app), None);
        app.run("ui.theme.look", json!({"id": "soundcraft"})).unwrap();
        app.run("ui.theme.look", json!({"id": "custom"})).unwrap();
        assert_eq!(app.ui.custom_look, ours);
    }

    #[test]
    fn colors_set_with_the_ui_state_are_your_own() {
        let mut app = app();
        app.run("ui.theme.look", json!({"id": "craft.nord"})).unwrap();
        let nord = app.ui.custom_look.clone();
        // The same colours again change nothing.
        app.run("ui.set", json!({"custom_look": nord})).unwrap();
        assert_eq!(app.ui.look_id.as_deref(), Some("craft.nord"));
        let mut ours = nord;
        ours.set(Mode::Dark, ColorToken::SurfacePanel, Some(Color32::from_rgb(1, 2, 3)));
        app.run("ui.set", json!({"custom_look": ours})).unwrap();
        app.run("ui.theme.look", json!({"id": "soundcraft"})).unwrap();
        app.run("ui.theme.look", json!({"id": "custom"})).unwrap();
        assert_eq!(app.ui.custom_look, ours);
        // A whole saved state keeps the look it names.
        app.run("ui.theme.look", json!({"id": "craft.nord"})).unwrap();
        let saved = serde_json::to_value(&app.ui).unwrap();
        app.run("ui.theme.look", json!({"id": "soundcraft"})).unwrap();
        app.run("ui.set", saved).unwrap();
        assert_eq!(app.ui.look_id.as_deref(), Some("craft.nord"));
    }

    #[test]
    fn a_look_that_an_update_changed_does_not_replace_your_own_colors() {
        let mut app = app();
        app.run("ui.theme.color", json!({"token": "accent.solid", "color": "#c04000", "mode": "dark"})).unwrap();
        let ours = app.ui.custom_look.clone();
        app.run("ui.theme.look", json!({"id": "craft.nord"})).unwrap();
        // As an earlier version saved it, with another colour.
        app.ui.custom_look.set(Mode::Dark, ColorToken::SurfacePanel, Some(Color32::from_rgb(1, 2, 3)));
        app.ui = serde_json::from_str(&serde_json::to_string(&app.ui).unwrap()).unwrap();
        app.run("ui.theme.look", json!({"id": "soundcraft"})).unwrap();
        app.run("ui.theme.look", json!({"id": "custom"})).unwrap();
        assert_eq!(app.ui.custom_look, ours);
    }

    #[test]
    fn each_look_in_the_list_is_recognised_once_chosen() {
        let mut app = app();
        for preset in PRESETS.iter() {
            let reply = app.run("ui.theme.look", json!({"id": preset.id})).unwrap();
            assert_eq!(reply["id"], preset.id, "{} has the colours of another look", preset.name);
        }
    }

    #[test]
    fn an_unknown_look_is_refused_and_changes_nothing() {
        let mut app = app();
        // Nothing of your own to go back to yet.
        assert!(app.run("ui.theme.look", json!({"id": "custom"})).is_err());
        app.run("ui.theme.color", json!({"token": "accent.solid", "color": "#c04000", "mode": "dark"})).unwrap();
        let ours = app.ui.custom_look.clone();
        for id in [json!("nowhere"), json!(7)] {
            assert!(app.run("ui.theme.look", json!({"id": id})).is_err(), "{id}");
        }
        assert_eq!(app.ui.custom_look, ours);
        assert!(app.ui.kept_look.is_none());
    }

    #[test]
    fn reset_clears_only_the_section_and_mode_it_names() {
        let mut app = app();
        let set = |app: &mut SoundApp, token: &str, mode: &str| {
            app.run("ui.theme.color", json!({"token": token, "color": "#405060", "mode": mode})).unwrap();
        };
        for mode in ["dark", "light"] {
            set(&mut app, "surface.panel", mode);
            set(&mut app, "overlay.grid", mode);
        }
        app.run("ui.theme.reset", json!({"section": "edit", "mode": "light"})).unwrap();
        let look = &app.ui.custom_look;
        assert!(look.color(Mode::Light, ColorToken::OverlayGrid).is_none(), "the named section and mode are cleared");
        assert!(look.color(Mode::Dark, ColorToken::OverlayGrid).is_some(), "the other mode keeps its colour");
        assert!(look.color(Mode::Light, ColorToken::SurfacePanel).is_some(), "another section keeps its colour");
        app.run("ui.theme.reset", json!({"section": "general"})).unwrap();
        assert!(app.ui.custom_look.color(Mode::Dark, ColorToken::SurfacePanel).is_none());
        assert!(app.ui.custom_look.color(Mode::Light, ColorToken::SurfacePanel).is_none(), "without a mode, both modes");
        assert!(app.ui.custom_look.color(Mode::Dark, ColorToken::OverlayGrid).is_some());
    }

    #[test]
    fn reset_params_that_are_not_an_object_are_refused() {
        let mut app = app();
        app.run("ui.theme.color", json!({"token": "surface.panel", "color": "#405060", "mode": "dark"})).unwrap();
        let ours = app.ui.custom_look.clone();
        for params in [json!(["general"]), json!("general"), json!(7), json!(null)] {
            assert!(app.run("ui.theme.reset", params.clone()).is_err(), "{params}");
        }
        assert_eq!(app.ui.custom_look, ours, "a refused reset clears nothing");
        app.run("ui.theme.reset", json!({})).unwrap();
        assert_eq!(app.ui.custom_look, CustomLook::default(), "`{{}}` is still the deliberate full reset");
    }

    #[test]
    fn refused_colours_leave_the_look_unchanged() {
        let mut app = app();
        for params in [
            json!({"token": "surface.panel", "color": "#12345"}),
            json!({"token": "surface.panel", "color": "#gg3456"}),
            json!({"token": "surface.panel", "color": 7}),
            json!({"token": "surface.panel", "color": "#123456", "mode": "dim"}),
            // A theme refuses a see-through surface.
            json!({"token": "surface.panel", "color": "#12345680"}),
            json!({"token": "surface.knob", "color": "#123456"}),
            json!({"color": "#123456"}),
        ] {
            assert!(app.run("ui.theme.color", params.clone()).is_err(), "{params}");
        }
        assert!(app.run("ui.theme.reset", json!({"section": "nowhere"})).is_err());
        assert_eq!(app.ui.custom_look, CustomLook::default());
    }

    #[test]
    fn an_accent_saved_under_its_old_name_is_kept() {
        let accent = Color32::from_rgb(0xc0, 0x40, 0x00);
        let look: CustomLook = serde_json::from_value(json!({"dark": {"accent.solid": "#c04000"}})).unwrap();
        assert_eq!(look.color(Mode::Dark, ColorToken::AccentIndicator), Some(accent));
        let saved_again = serde_json::from_value(serde_json::to_value(&look).unwrap()).unwrap();
        assert_eq!(look, saved_again);
    }

    #[test]
    fn an_exported_skin_brings_back_appearance_settings_and_respects_file_roots() {
        let dir = std::env::temp_dir().join(format!("soundcraft-look-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("look.json");
        let path = file.display().to_string();
        let mut app = app();
        app.run("ui.theme.color", json!({"token": "accent.solid", "color": "#c04000", "mode": "dark"})).unwrap();
        app.run("ui.theme.color", json!({"token": "overlay.grid", "color": "#10203080", "mode": "light"})).unwrap();
        app.run("ui.theme.adjust", json!({"setting": "timeline_mix", "value": 31})).unwrap();
        app.run("ui.theme.adjust", json!({"setting": "toolbar_background_brightness", "value": -38})).unwrap();
        app.run("ui.interface_scale", json!({"scale": 1.2})).unwrap();
        let settings = serde_json::to_value(SkinFile::from_app(&app)).unwrap();
        let ours = app.ui.custom_look.clone();
        app.run("ui.theme.export", json!({"path": path, "colors_only": false})).unwrap();
        // Written as other exports are, never into the old file: one with a second name is refused.
        let (twice, other_name) = (dir.join("twice.json"), dir.join("kept.json"));
        std::fs::write(&twice, "the old look").unwrap();
        std::fs::hard_link(&twice, &other_name).unwrap();
        assert!(app.run("ui.theme.export", json!({"path": twice})).is_err());
        assert_eq!(std::fs::read_to_string(&other_name).unwrap(), "the old look");
        app.run("ui.theme.reset", json!({"settings": true})).unwrap();
        assert_ne!(serde_json::to_value(SkinFile::from_app(&app)).unwrap(), settings);
        app.ui.show_transport = true;
        let imported = app.run("ui.theme.import", json!({"path": path})).unwrap();
        assert_eq!(app.ui.custom_look, ours, "the file brings back exactly the custom colours");
        assert_eq!(imported["colors"], 2);
        assert_eq!(imported["settings"], true);
        assert_eq!(serde_json::to_value(SkinFile::from_app(&app)).unwrap(), settings);
        assert!(app.ui.show_transport, "import leaves open windows alone");
        let portable = dir.join("portable.json");
        app.run("ui.theme.export", json!({"path": portable, "colors_only": true})).unwrap();
        app.run("ui.theme.adjust", json!({"setting": "timeline_mix", "value": 55})).unwrap();
        let imported = app.run("ui.theme.import", json!({"path": portable})).unwrap();
        assert_eq!(imported["settings"], false);
        assert_eq!(app.run("ui.theme.adjust", json!({"setting": "timeline_mix"})).unwrap()["value"], 55);
        // An agent confined to no folders can neither write nor read a look.
        let none = soundcraft_engine::file_access::AutomationRoots::none();
        assert!(soundcraft_engine::file_access::confine(Some(&none), || app.run("ui.theme.export", json!({"path": path}))).is_err());
        assert!(soundcraft_engine::file_access::confine(Some(&none), || app.run("ui.theme.import", json!({"path": path}))).is_err());
        std::fs::write(&file, b"{\"schema\": \"something else\"}").unwrap();
        assert!(app.run("ui.theme.import", json!({"path": path})).is_err());
        assert_eq!(app.ui.custom_look, ours, "a file that is not a theme leaves the look alone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_colour_set_through_the_control_channel_paints_the_frame_that_accepts_it() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut app = app().with_control(rx);
        // What each frame paints with once `logic` has run, as `ui` would read it: SoundCraft's tokens, egui's own
        // visuals, and craft-ui's shared theme (the root `Env` the framework took from `shared_theme`).
        let frame = |app: &mut SoundApp| {
            app.before_input(&ctx, &egui::RawInput::default());
            let mut painted = None;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.logic(ui.ctx());
                let shared = craft_ui::runtime::env::Env::of(ui).tokens.color.get(ColorToken::SurfacePanel);
                painted = Some((Tokens::current().panel_bg, ui.ctx().global_style().visuals.panel_fill, shared));
            });
            output.textures_delta.clear();
            painted.unwrap()
        };
        let (builtin, _, builtin_shared) = frame(&mut app);
        let ours = Color32::from_rgb(0x12, 0x34, 0x56);
        assert_ne!(builtin, ours);
        assert_eq!(builtin_shared, to_rgba(builtin), "before the change, craft-ui and SoundCraft agree");
        let params = json!({"id": "ui.theme.color", "params": {"token": "surface.panel", "color": "#123456", "mode": "dark"}});
        let (request, reply) = crate::control::ControlRequest::new("engine.execute", params);
        tx.send(request).unwrap();
        let (tokens, native, shared) = frame(&mut app);
        assert_eq!((tokens, native), (ours, ours), "the frame whose drain accepted the colour paints with it");
        // The contract for craft-ui is the next frame: it installs its root `Env` when the pass begins, before `logic`
        // drains the request, and craft-libs has no way to replace it within the pass, so its widgets take the colour
        // from the next frame's `before_input`.
        assert!(
            shared == to_rgba(builtin) || shared == to_rgba(ours),
            "craft-ui is promised the colour only from the next frame; in the draining frame it shows the old one or the new one"
        );
        assert_eq!(reply.try_recv().unwrap()["ok"], true);
        let (tokens, native, shared) = frame(&mut app);
        assert_eq!((tokens, native, shared), (ours, ours, to_rgba(ours)), "from the next frame all three agree");
    }

    #[test]
    fn an_unreadable_pair_is_applied_and_said() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = app();
        let first = app.run("ui.theme.color", json!({"token": "surface.panel", "color": "#202020", "mode": "dark"})).unwrap();
        assert_eq!(first["warnings"], json!([]), "a dark panel under SoundCraft's light text reads well");
        let second = app.run("ui.theme.color", json!({"token": "text.normal", "color": "#202020", "mode": "dark"})).unwrap();
        assert_eq!(second["custom"], true, "a hard-to-read pair is the user's call, not refused");
        let warnings = second["warnings"].as_array().unwrap();
        let text = warnings.iter().find(|w| w["with"] == "surface.panel").expect("the pair with the panel is reported");
        assert!(text["ratio"].as_f64().unwrap() < text["minimum"].as_f64().unwrap());
        // The window reads the same warnings from the look in force.
        app.sync_look();
        let in_force = crate::theme::look_warnings(Mode::Dark);
        assert!(warnings_for(ColorToken::TextNormal, &in_force).any(|(other, _)| other == ColorToken::SurfacePanel));
        assert!(crate::theme::look_warnings(Mode::Light).is_empty(), "the light look is untouched");
    }

    #[test]
    fn a_selected_row_the_list_names_change_colour_on_brings_no_warning_about_them() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = app();
        for (mode, row) in [("dark", "#e0e0e0"), ("light", "#202020")] {
            let reply = app.run("ui.theme.color", json!({"token": "state.selected", "color": row, "mode": mode})).unwrap();
            let with: Vec<&str> = reply["warnings"].as_array().unwrap().iter().filter_map(|w| w["with"].as_str()).collect();
            assert!(!with.contains(&"text.normal") && !with.contains(&"text.muted"), "{mode}: {with:?}");
        }
    }

    #[test]
    fn a_colour_set_right_after_a_mode_change_goes_to_the_new_mode() {
        let _palette = lock_test_palette();
        let _builtin = BuiltinAfter;
        let mut app = app();
        for (mode, color) in [("light", "#d0e0f0"), ("dark", "#203040")] {
            app.run("ui.theme", json!({"mode": mode})).unwrap();
            // No frame in between, as with two requests the control channel delivers together.
            let reply = app.run("ui.theme.color", json!({"token": "surface.panel", "color": color})).unwrap();
            assert_eq!((&reply["mode"], &reply["color"]), (&json!(mode), &json!(color)));
            assert_eq!(app.run("ui.theme.colors", json!({})).unwrap()["mode"], mode);
        }
        assert_ne!(app.ui.custom_look.dark, app.ui.custom_look.light, "each mode has its own");
    }

    #[test]
    fn a_pair_the_builtin_theme_fails_is_said_only_when_the_look_makes_it_worse() {
        let mut worsened = 0;
        for mode in [Mode::Dark, Mode::Light] {
            let builtin = resolve(&crate::theme::builtin_theme(), mode);
            for pair in &builtin.warnings {
                let said = |ratio: f64| {
                    let check = ContrastCheck { fg: pair.fg, bg: pair.bg, ratio, minimum: pair.minimum };
                    !new_warnings(mode, vec![check]).is_empty()
                };
                let better = f64::midpoint(pair.ratio, pair.minimum);
                assert!(!said(pair.ratio), "{mode:?} {pair:?}: the built-in theme's own failure is not the user's");
                assert!(!said(pair.ratio * 0.99), "{mode:?} {pair:?}: a rounding step stays quiet");
                assert!(!said(better), "{mode:?} {pair:?}: better, though still below the minimum, stays quiet");
                assert!(said(pair.ratio * 0.5), "{mode:?} {pair:?}: clearly worse is said");
                // The same through a real look: a colour the window edits, set to the other side's, reads on nothing.
                let Some((token, other)) = [(pair.fg, pair.bg), (pair.bg, pair.fg)].into_iter().find(|(t, _)| editable().any(|e| e == *t)) else {
                    continue;
                };
                let mut look = CustomLook::default();
                look.set(mode, token, Some(to_color32(builtin.tokens.color.get(other))));
                let theme = theme_with(crate::theme::builtin_theme(), &look);
                if look_ratio(&theme, mode, pair).is_some_and(|r| r < pair.ratio * 0.5) {
                    let warnings = new_warnings(mode, resolve(&theme, mode).warnings);
                    assert!(warnings_for(token, &warnings).any(|(t, _)| t == other), "{mode:?} {pair:?}: {} must say it", token.path());
                    worsened += 1;
                }
            }
        }
        assert!(worsened > 0, "at least one built-in failure must be one the window's colours can make worse");
    }

    /// `pair`'s ratio in `theme`, when it is below its minimum there.
    fn look_ratio(theme: &ThemeDef, mode: Mode, pair: &ContrastCheck) -> Option<f64> {
        resolve(theme, mode).warnings.iter().find(|w| (w.fg, w.bg) == (pair.fg, pair.bg)).map(|w| w.ratio)
    }

    #[test]
    fn a_warning_names_every_colour_in_plain_words() {
        // Every editable colour at each of a few greys, so most of the pairs craft-theme checks fail in one look or
        // another, those with colours the window does not list too.
        let mut unlisted = 0;
        for mode in [Mode::Dark, Mode::Light] {
            for (token, grey) in editable().flat_map(|t| [0, 90, 128, 170, 255].map(|g| (t, Color32::from_gray(g)))) {
                let mut look = CustomLook::default();
                look.set(mode, token, Some(grey));
                let theme = theme_with(crate::theme::builtin_theme(), &look);
                let warnings = new_warnings(mode, failing_pairs(&resolve(&theme, mode)));
                for (other, _) in warnings_for(token, &warnings) {
                    assert_ne!(label_of(other), OTHER_COLOR, "{} needs a plain label", other.path());
                    unlisted += usize::from(editable_token(other.path()).is_none());
                }
            }
        }
        assert!(unlisted > 0, "some of the pairs must be with a colour the window does not list");
    }

    #[test]
    fn a_scope_of_the_wrong_type_is_refused_not_widened() {
        let mut app = app();
        app.run("ui.theme.color", json!({"token": "surface.panel", "color": "#405060", "mode": "dark"})).unwrap();
        let before = app.ui.custom_look.clone();
        for params in
            [json!({"section": 7, "mode": 7}), json!({"section": 7}), json!({"mode": 7}), json!({"section": null}), json!({"mode": ["dark"]})]
        {
            assert!(app.run("ui.theme.reset", params.clone()).is_err(), "{params}");
        }
        assert_eq!(app.ui.custom_look, before, "nothing was reset");
        assert!(app.run("window.ui_customization", json!({"section": 7})).is_err());
        assert!(app.run("window.ui_customization", json!({"value": "yes"})).is_err());
    }

    #[test]
    fn interface_scale_is_a_command() {
        let mut app = app();
        let before = app.extra.ui_scale;
        app.run("ui.interface_scale", json!({"scale": 1.25})).unwrap();
        assert!(app.extra.ui_scale > before, "an agent can scale the interface as the slider does");
        app.run("ui.interface_scale", json!({"scale": 40.0})).unwrap();
        assert!(app.extra.ui_scale <= 1.5, "kept inside the slider's range");
        assert!(app.run("ui.interface_scale", json!({"scale": "big"})).is_err());
    }
}
