//! Edit window preferences for waveforms, clips and the Edit timeline.
use crate::localization::text;
use crate::theme::{composite, relative_luminance, rgb};
use egui::{Color32, Stroke, Ui};

#[cfg(all(feature = "waveform-gpu", not(target_arch = "wasm32")))]
pub(crate) mod gpu_coverage;
pub(crate) mod peak_smoothing;
pub(crate) mod pixel_coverage;
pub(crate) mod zoom_granularity;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WaveformAppearance {
    original: bool,
    // Saves written before these settings were independent followed the renderer choice.
    custom_appearance: Option<bool>,
    values: Values,
    pub(crate) zoom: zoom_granularity::ZoomGranularity,
}

impl Default for WaveformAppearance {
    fn default() -> Self {
        Self { original: true, custom_appearance: None, values: Values::default(), zoom: Default::default() }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Values {
    selected: ClipColors,
    unselected: ClipColors,
    timeline_mix: u8,
    #[serde(default)]
    timeline_tint: Option<f32>,
    folder_timeline_tint: bool,
    timeline_base: Option<[u8; 3]>,
    timeline_hex: String,
    timeline_brightness: i8,
    #[serde(deserialize_with = "GridOpacity::deserialize_bounded")]
    grid_opacity: GridOpacity,
    #[serde(deserialize_with = "GridOpacity::deserialize_bounded")]
    bar_opacity: GridOpacity,
    bar_width: f32,
    grid_width: f32,
    custom_grid_colors: bool,
    grid_base: [u8; 3],
    bar_base: [u8; 3],
    #[serde(default)]
    grid_opacity_on_clips: Option<u8>,
    #[serde(default, skip_serializing)]
    grid_layer: Option<LegacyGridLayer>,
    pixel_coverage: bool,
    gpu_coverage: bool,
    thickness_percent: u8,
    peak_window_pixels: f32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct ClipColors {
    use_theme_wave: bool,
    base: [u8; 3],
    hex: String,
    track_tint: u8,
    wave_brightness: i8,
    background_tint: u8,
    background_base: [u8; 3],
    background_hex: String,
    background_mix: u8,
    background_brightness: i8,
    minimum_contrast: bool,
    border_color: [u8; 3],
    border_hex: String,
    border_width: f32,
    border_opacity: u8,
}

impl Default for ClipColors {
    fn default() -> Self {
        Self {
            use_theme_wave: false,
            base: [0x20, 0x21, 0x24],
            hex: "#202124".into(),
            track_tint: 20,
            wave_brightness: 0,
            background_tint: 100,
            background_base: [0x50; 3],
            background_hex: "#505050".into(),
            background_mix: 0,
            background_brightness: 0,
            minimum_contrast: true,
            border_color: [10; 3],
            border_hex: "#0A0A0A".into(),
            border_width: 1.0,
            border_opacity: 100,
        }
    }
}

impl Default for Values {
    fn default() -> Self {
        Self {
            selected: ClipColors { track_tint: 10, ..ClipColors::default() },
            unselected: ClipColors {
                use_theme_wave: true,
                base: [0xC0, 0xC0, 0xC0],
                hex: "#C0C0C0".into(),
                minimum_contrast: false,
                ..ClipColors::default()
            },
            timeline_mix: 50,
            timeline_tint: Some(0.0),
            folder_timeline_tint: false,
            timeline_base: None,
            timeline_hex: String::new(),
            timeline_brightness: 0,
            grid_opacity: GridOpacity::Automatic,
            bar_opacity: GridOpacity::Automatic,
            bar_width: 1.0,
            grid_width: 1.0,
            custom_grid_colors: false,
            grid_base: [0x90; 3],
            bar_base: [0xC0; 3],
            grid_opacity_on_clips: Some(100),
            grid_layer: None,
            pixel_coverage: true,
            gpu_coverage: true,
            thickness_percent: 100,
            peak_window_pixels: 2.0,
        }
    }
}

const GRID_OPACITY: (u8, u8) = (78, 15);
const BAR_OPACITY: (u8, u8) = (33, 65);
const GRID_LINE_WIDTH: std::ops::RangeInclusive<f32> = 0.25..=4.0;

/// Older preferences wrote numbers even for defaults. An explicit override now has its own representation.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum GridOpacity {
    Override { percent: u8 },
    Legacy(u8),
    Automatic,
}

impl GridOpacity {
    const RANGE: std::ops::RangeInclusive<u8> = 10..=100;

    fn bounded(percent: u8) -> u8 {
        percent.clamp(*Self::RANGE.start(), *Self::RANGE.end())
    }

    fn deserialize_bounded<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::Deserialize as _;
        Ok(match Self::deserialize(deserializer)? {
            Self::Legacy(percent) => Self::Legacy(Self::bounded(percent)),
            Self::Override { percent } => Self::Override { percent: Self::bounded(percent) },
            Self::Automatic => Self::Automatic,
        })
    }

    fn effective(self, defaults: (u8, u8), preset: bool) -> (u8, u8) {
        let default = if preset { defaults.1 } else { defaults.0 };
        let percent = match self {
            Self::Automatic => default,
            Self::Legacy(percent) if percent == defaults.0 => default,
            Self::Legacy(percent) | Self::Override { percent } => Self::bounded(percent),
        };
        (percent, default)
    }

    fn adjust(&mut self, defaults: (u8, u8), preset: bool, value: Option<&serde_json::Value>) -> Result<serde_json::Value, String> {
        let (mut percent, default) = self.effective(defaults, preset);
        let result = crate::look::adjust_percent(&mut percent, default, i64::from(*Self::RANGE.start())..=i64::from(*Self::RANGE.end()), value)?;
        if let Some(value) = value {
            *self = if value.is_null() { Self::Automatic } else { Self::Override { percent } };
        }
        Ok(result)
    }

    fn control(&mut self, ui: &mut Ui, label: &'static str, defaults: (u8, u8), preset: bool) {
        let (mut percent, _) = self.effective(defaults, preset);
        let label = ui.label(text(label));
        if ui.add(egui::Slider::new(&mut percent, Self::RANGE).suffix("%")).labelled_by(label.id).changed() {
            *self = Self::Override { percent };
        }
        ui.end_row();
    }
}

pub(crate) const MAX_PEAK_WINDOW_PIXELS: u32 = 6;
const PEAK_WINDOW: std::ops::RangeInclusive<f32> = 1.0..=MAX_PEAK_WINDOW_PIXELS as f32;
const PEAK_WINDOW_STEP: f32 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyGridLayer {
    AboveClips,
    BehindWaveforms,
    BehindClips,
}

impl WaveformAppearance {
    pub(crate) fn take_legacy_grid_color(&mut self) -> Option<Color32> {
        if !std::mem::take(&mut self.values.custom_grid_colors) {
            return None;
        }
        let v = &mut self.values;
        let color = if v.grid_base == [0x90; 3] && v.bar_base != [0xC0; 3] { v.bar_base } else { v.grid_base };
        v.grid_base = [0x90; 3];
        v.bar_base = [0xC0; 3];
        Some(rgb(color))
    }

    pub(crate) fn migrate_timeline_tint(&mut self, track_tint: f32) {
        let folder_only = self.appearance().is_some_and(Values::folder_tint_only);
        let legacy = if folder_only { f32::from(self.values.timeline_mix.min(100)) / 100.0 } else { track_tint.clamp(0.0, 1.0) };
        self.values.timeline_tint.get_or_insert(legacy);
    }

    pub(crate) fn migrate_clip_grid_opacity(&mut self) {
        self.values.grid_opacity_on_clips = Some(self.values.clip_grid_percent());
        self.values.grid_layer = None;
    }

    pub(crate) fn clip_grid_opacity(&self) -> f32 {
        f32::from(self.values.clip_grid_percent()) / 100.0
    }

    pub(crate) fn timeline_tint(&self) -> f32 {
        self.values.timeline_tint.unwrap_or_default().clamp(0.0, 1.0)
    }

    pub(crate) fn track_timeline_background(&self, base: Color32, track_color: Option<[u8; 3]>, folder_color: Option<[u8; 3]>) -> Color32 {
        let appearance = self.appearance();
        let color = if appearance.is_some_and(Values::folder_tint_only) { folder_color } else { track_color };
        // Give light surfaces more tint without clipping the range of the tint control.
        let positive_brightness = appearance.map_or(0, |values| values.timeline_brightness.clamp(0, 100));
        let max_tint = 0.2 + 0.8 * f32::from(positive_brightness) / 100.0;
        let base = color.map_or(base, |color| base.lerp_to_gamma(rgb(color), max_tint * self.timeline_tint()));
        appearance.map_or(base, |values| values.timeline_background(base))
    }

    pub(crate) fn appearance(&self) -> Option<&Values> {
        self.custom_appearance.unwrap_or(!self.original).then_some(&self.values)
    }

    pub(crate) fn render_style(&self) -> Option<WaveformStyle> {
        (!self.original).then(|| self.values.waveform())
    }

    fn set_original(&mut self, original: bool) {
        if self.original != original {
            self.custom_appearance = Some(self.appearance().is_some());
            self.original = original;
            self.zoom.clear_motion();
        }
    }

    fn reset_rendering(&mut self) {
        let defaults = Values::default();
        self.set_original(Self::default().original);
        self.values.pixel_coverage = defaults.pixel_coverage;
        self.values.gpu_coverage = defaults.gpu_coverage;
        self.values.thickness_percent = defaults.thickness_percent;
        self.values.peak_window_pixels = defaults.peak_window_pixels;
    }

    pub(crate) fn adjust(
        &mut self,
        setting: &str,
        value: Option<&serde_json::Value>,
        preset_grid: bool,
        mode: craft_theme::Mode,
    ) -> Result<serde_json::Value, String> {
        use crate::look::adjust_percent;
        static DEFAULTS: std::sync::LazyLock<Values> = std::sync::LazyLock::new(Values::default);
        let defaults = &*DEFAULTS;
        if setting == "original_rendering" {
            if let Some(original) = toggle_value(value, true)? {
                self.set_original(original);
            }
            return Ok(serde_json::json!({"value": self.original, "custom": !self.original}));
        }
        if setting == "custom_appearance" {
            if let Some(value) = toggle_value(value, false)? {
                self.custom_appearance = Some(value);
            }
            let on = self.appearance().is_some();
            return Ok(serde_json::json!({"value": on, "custom": on}));
        }
        if matches!(setting, "zoom_granularity" | "scroll_granularity") {
            return self.zoom.adjust(setting, value);
        }
        let v = &mut self.values;
        match setting {
            "timeline_tint" => {
                let mut percent = (v.timeline_tint.unwrap_or_default().clamp(0.0, 1.0) * 100.0).round() as u8;
                let result = adjust_percent(&mut percent, 0, 0..=100, value)?;
                if value.is_some() {
                    v.timeline_tint = Some(f32::from(percent) / 100.0);
                }
                Ok(result)
            }
            "grid_opacity" => v.grid_opacity.adjust(GRID_OPACITY, preset_grid, value),
            "bar_opacity" => v.bar_opacity.adjust(BAR_OPACITY, preset_grid, value),
            "bar_line_width" => adjust_grid_width(&mut v.bar_width, defaults.bar_width, value),
            "grid_line_width" => adjust_grid_width(&mut v.grid_width, defaults.grid_width, value),
            "pixel_coverage" => adjust_toggle(&mut v.pixel_coverage, defaults.pixel_coverage, value),
            "gpu_pixel_coverage" => adjust_toggle(&mut v.gpu_coverage, defaults.gpu_coverage, value),
            "peak_window" => {
                if let Some(value) = value {
                    v.peak_window_pixels = if value.is_null() {
                        defaults.peak_window_pixels
                    } else {
                        let peak = value
                            .as_f64()
                            .filter(|peak| (f64::from(*PEAK_WINDOW.start())..=f64::from(*PEAK_WINDOW.end())).contains(peak))
                            .ok_or("value must be from 1 to 6 pixels, or null")?;
                        peak as f32
                    };
                }
                Ok(serde_json::json!({
                    "value": v.peak_window_pixels, "custom": v.peak_window_pixels != defaults.peak_window_pixels,
                    "min": PEAK_WINDOW.start(), "max": PEAK_WINDOW.end()
                }))
            }
            "waveform_thickness" => adjust_percent(&mut v.thickness_percent, defaults.thickness_percent, 50..=250, value),
            "grid_opacity_on_clips" => {
                let mut opacity = v.clip_grid_percent();
                let result = adjust_percent(&mut opacity, 100, 0..=100, value)?;
                if value.is_some() {
                    v.grid_opacity_on_clips = Some(opacity);
                }
                Ok(result)
            }
            "timeline_mix" => adjust_percent(&mut v.timeline_mix, defaults.timeline_mix, 0..=100, value),
            "folder_timeline_tint" => {
                if let Some(value) = value {
                    v.folder_timeline_tint =
                        if value.is_null() { defaults.folder_timeline_tint } else { value.as_bool().ok_or("value must be true, false, or null")? };
                }
                Ok(serde_json::json!({"value": v.folder_timeline_tint, "custom": v.folder_timeline_tint != defaults.folder_timeline_tint}))
            }
            "timeline_brightness" => adjust_percent(&mut v.timeline_brightness, defaults.timeline_brightness, -100..=100, value),
            "clip_tint" => adjust_percent(&mut v.unselected.background_tint, defaults.unselected.background_tint, 0..=100, value),
            "selected_clip_tint" => adjust_percent(&mut v.selected.background_tint, defaults.selected.background_tint, 0..=100, value),
            "clip_overlay_mix" => adjust_percent(&mut v.unselected.background_mix, defaults.unselected.background_mix, 0..=100, value),
            "clip_overlay_color" => {
                adjust_color(&mut v.unselected.background_base, &mut v.unselected.background_hex, defaults.unselected.background_base, value)
            }
            "clip_brightness" => {
                adjust_percent(&mut v.unselected.background_brightness, defaults.unselected.background_brightness, -100..=100, value)
            }
            "selected_clip_brightness" => {
                adjust_percent(&mut v.selected.background_brightness, defaults.selected.background_brightness, -100..=100, value)
            }
            "timeline_color" => {
                let default = timeline_default(mode);
                let mut current = v.timeline_base.unwrap_or(default);
                adjust_color(&mut current, &mut v.timeline_hex, default, value)?;
                if let Some(value) = value {
                    v.timeline_base = (!value.is_null()).then_some(current);
                }
                Ok(serde_json::json!({"value": hex(current), "custom": v.timeline_base.is_some()}))
            }
            _ => Err(format!("unknown appearance setting `{setting}`")),
        }
    }

    pub(crate) fn controls(app: &mut crate::SoundApp, ui: &mut Ui, preset_grid: bool) {
        Self::render_controls(app, ui, true);
        let mode = crate::look::chosen(app);
        let grid_color = crate::look::effective(&app.ui.custom_look, mode, craft_theme::ColorToken::OverlayGrid);
        Self::color_controls(app, ui, preset_grid, mode, grid_color);
    }

    fn color_controls(app: &mut crate::SoundApp, ui: &mut Ui, preset_grid: bool, mode: craft_theme::Mode, grid_color: Color32) {
        let appearance = &mut app.ui.waveform_appearance;
        ui.separator();
        let mut custom = appearance.appearance().is_some();
        if ui.checkbox(&mut custom, text("Customize timeline and clips")).changed() {
            appearance.custom_appearance = Some(custom);
        }
        ui.add_enabled_ui(custom, |ui| {
            egui::CollapsingHeader::new(text("Selected Clips")).show(ui, |ui| appearance.values.selected.controls(ui));
            egui::CollapsingHeader::new(text("Unselected Clips")).show(ui, |ui| appearance.values.unselected.controls(ui));
            egui::CollapsingHeader::new(text("Timeline Background")).show(ui, |ui| appearance.values.timeline_controls(ui, mode));
        });
        egui::CollapsingHeader::new(text("Timeline Grid")).default_open(true).show(ui, |ui| {
            egui::Grid::new("shared_grid_color").show(ui, |ui| {
                crate::panels::look_window::adjustment_row(app, ui, "grid_color", "Grid color");
                crate::panels::look_window::adjustment_row(app, ui, "grid_opacity_on_clips", "Grid opacity on clips");
            });
            ui.add_enabled_ui(custom, |ui| {
                app.ui.waveform_appearance.values.grid_controls(ui, preset_grid);
            });
        });
        let appearance = &mut app.ui.waveform_appearance;
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button(text("Reset Waveform Rendering")).clicked() {
                appearance.reset_rendering();
            }
            if ui.button(text("Copy Values")).clicked() {
                ui.ctx().copy_text(appearance.values.export(
                    appearance.original,
                    appearance.appearance().is_some(),
                    preset_grid,
                    mode,
                    grid_color,
                    &appearance.zoom,
                ));
            }
        });
    }

    pub(crate) fn render_controls(app: &mut crate::SoundApp, ui: &mut Ui, renderer_toggle: bool) {
        use serde_json::json;
        let mut original = app.ui.waveform_appearance.original;
        if renderer_toggle && ui.checkbox(&mut original, text("Use Original Rendering")).changed() {
            let _ = app.run("ui.theme.adjust", json!({"setting": "original_rendering", "value": original}));
        }
        ui.add_enabled_ui(!original, |ui| {
            let values = &app.ui.waveform_appearance.values;
            let (mut pixel, mut thickness, mut peak) = (values.pixel_coverage, values.thickness_percent, values.peak_window_pixels);
            #[cfg(all(feature = "waveform-gpu", not(target_arch = "wasm32")))]
            let mut gpu = values.gpu_coverage;
            if ui
                .checkbox(&mut pixel, text("Pixel Coverage"))
                .on_hover_text(text("Rasterize the waveform by its coverage of each screen pixel."))
                .changed()
            {
                let _ = app.run("ui.theme.adjust", json!({"setting": "pixel_coverage", "value": pixel}));
            }
            #[cfg(all(feature = "waveform-gpu", not(target_arch = "wasm32")))]
            {
                let available = gpu_coverage::available(ui.ctx());
                if ui
                    .add_enabled(pixel && available, egui::Checkbox::new(&mut gpu, text("Use GPU for pixel coverage")))
                    .on_disabled_hover_text(text("Pixel Coverage must be on and the renderer must support GPU coverage."))
                    .changed()
                {
                    let _ = app.run("ui.theme.adjust", json!({"setting": "gpu_pixel_coverage", "value": gpu}));
                }
                if pixel && gpu && !available {
                    ui.label(text("GPU coverage unavailable. Using CPU coverage."));
                }
            }
            ui.horizontal(|ui| {
                let label = ui.label(text("Waveform thickness"));
                if ui.add(egui::Slider::new(&mut thickness, 50..=250).suffix("%")).labelled_by(label.id).changed() {
                    let _ = app.run("ui.theme.adjust", json!({"setting": "waveform_thickness", "value": thickness}));
                }
            });
            ui.horizontal(|ui| {
                let label = ui.label(text("Wide Peak Window"));
                if ui
                    .add(egui::Slider::new(&mut peak, PEAK_WINDOW).step_by(f64::from(PEAK_WINDOW_STEP)).suffix(" px"))
                    .labelled_by(label.id)
                    .on_hover_text(text("Increase the window to keep unresolved cycles in the peak envelope at middle zoom."))
                    .changed()
                {
                    let _ = app.run("ui.theme.adjust", json!({"setting": "peak_window", "value": peak}));
                }
                let reset = ui.button(text("Reset"));
                let name = crate::localized_format!("Reset, {}", text("Wide Peak Window"));
                reset.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name.as_str()));
                if reset.clicked() {
                    let _ = app.run("ui.theme.adjust", json!({"setting": "peak_window", "value": null}));
                }
            });
        });
        zoom_granularity::ZoomGranularity::show(app, ui);
    }
}

pub(crate) fn adjust_toggle(current: &mut bool, default: bool, value: Option<&serde_json::Value>) -> Result<serde_json::Value, String> {
    if let Some(on) = toggle_value(value, default)? {
        *current = on;
    }
    Ok(serde_json::json!({"value": current, "custom": *current != default}))
}

fn timeline_default(mode: craft_theme::Mode) -> [u8; 3] {
    if mode == craft_theme::Mode::Dark {
        [0x24, 0x24, 0x25]
    } else {
        let color = crate::theme::builtin_tokens(mode).window_bg;
        [color.r(), color.g(), color.b()]
    }
}

fn toggle_value(value: Option<&serde_json::Value>, default: bool) -> Result<Option<bool>, String> {
    value
        .map(|value| if value.is_null() { Ok(default) } else { value.as_bool().ok_or_else(|| "value must be true, false, or null".into()) })
        .transpose()
}

impl Values {
    fn timeline_controls(&mut self, ui: &mut Ui, mode: craft_theme::Mode) {
        egui::Grid::new("timeline_background_values").show(ui, |ui| {
            let base = self.timeline_base.unwrap_or_else(|| timeline_default(mode));
            let mut picked = base;
            if self.timeline_hex.is_empty()
                || self.timeline_base.is_none()
                    && [craft_theme::Mode::Dark, craft_theme::Mode::Light].into_iter().any(|mode| self.timeline_hex == hex(timeline_default(mode)))
            {
                self.timeline_hex = hex(base);
            }
            if color(ui, "Timeline overlay color", &mut picked, &mut self.timeline_hex) {
                self.timeline_base = Some(picked);
            }
            percent(ui, "Timeline overlay strength", &mut self.timeline_mix, 0..=100);
            percent(ui, "Timeline Background Brightness", &mut self.timeline_brightness, -100..=100);
        });
        ui.checkbox(&mut self.folder_timeline_tint, text("Use folder colors only"));
    }

    fn grid_controls(&mut self, ui: &mut Ui, preset_grid: bool) {
        egui::Grid::new("waveform_grid_values").show(ui, |ui| {
            self.bar_opacity.control(ui, "Bar Line Opacity", BAR_OPACITY, preset_grid);
            points(ui, "Bar Line Width", &mut self.bar_width, GRID_LINE_WIDTH);
            self.grid_opacity.control(ui, "Grid Line Opacity", GRID_OPACITY, preset_grid);
            points(ui, "Grid Line Width", &mut self.grid_width, GRID_LINE_WIDTH);
        });
    }

    pub(crate) fn clip(&self, selected: bool) -> &ClipColors {
        if selected { &self.selected } else { &self.unselected }
    }

    pub(crate) fn timeline_background(&self, base: Color32) -> Color32 {
        // Profiles without an explicit overlay color keep the theme surface.
        let base = self.timeline_base.map_or(base, |color| base.lerp_to_gamma(rgb(color), f32::from(self.timeline_mix.min(100)) / 100.0));
        crate::look::shade_surface(base, self.timeline_brightness)
    }

    pub(crate) fn folder_tint_only(&self) -> bool {
        self.folder_timeline_tint
    }

    fn export(
        &self,
        original: bool,
        custom_appearance: bool,
        preset_grid: bool,
        mode: craft_theme::Mode,
        grid_color: Color32,
        zoom: &zoom_granularity::ZoomGranularity,
    ) -> String {
        let (zoom, scroll) = zoom.mode_ids();
        serde_json::json!({
            "selected_clips": self.selected.export(),
            "unselected_clips": self.unselected.export(),
            "timeline_background_color": hex(self.timeline_base.unwrap_or_else(|| timeline_default(mode))),
            "timeline_background_mix_percent": self.timeline_mix,
            "timeline_tint_percent": self.timeline_tint.unwrap_or_default() * 100.0,
            "folder_timeline_tint": self.folder_timeline_tint,
            "timeline_background_brightness_percent": self.timeline_brightness,
            "grid_line_color": crate::look::hex(grid_color),
            "grid_opacity_percent": self.grid_opacity.effective(GRID_OPACITY, preset_grid).0,
            "bar_line_opacity_percent": self.bar_opacity.effective(BAR_OPACITY, preset_grid).0,
            "grid_opacity_on_clips_percent": self.clip_grid_percent(),
            "experimental_pixel_coverage": self.pixel_coverage,
            "bar_line_width_points": self.bar_width,
            "grid_line_width_points": self.grid_width,
            "waveform_thickness_percent": self.thickness_percent,
            "peak_window_pixels": self.peak_window_pixels,
            "original": original,
            "custom_appearance": custom_appearance,
            "gpu_coverage": self.gpu_coverage,
            "zoom_granularity": zoom,
            "scroll_granularity": scroll,
        })
        .to_string()
    }

    pub(crate) fn grid(&self, preset_grid: bool) -> GridStyle {
        GridStyle {
            bars: f32::from(self.bar_opacity.effective(BAR_OPACITY, preset_grid).0) / 100.0,
            subdivisions: f32::from(self.grid_opacity.effective(GRID_OPACITY, preset_grid).0) / 100.0,
            bar_width: self.bar_width,
            subdivision_width: self.grid_width,
        }
    }

    fn clip_grid_percent(&self) -> u8 {
        self.grid_opacity_on_clips
            .unwrap_or(match self.grid_layer {
                Some(LegacyGridLayer::BehindClips) => 0,
                _ => 100,
            })
            .min(100)
    }

    pub(crate) fn waveform(&self) -> WaveformStyle {
        WaveformStyle {
            pixel_coverage: self.pixel_coverage,
            gpu_coverage: self.gpu_coverage,
            thickness_scale: f32::from(self.thickness_percent.clamp(50, 250)) / 100.0,
            peak_window_pixels: self.peak_window_pixels.clamp(1.0, 6.0),
        }
    }
}

impl ClipColors {
    fn controls(&mut self, ui: &mut Ui) {
        ui.checkbox(&mut self.use_theme_wave, text("Use Theme Waveform Color"));
        ui.add_enabled_ui(!self.use_theme_wave, |ui| {
            egui::Grid::new("waveform_color").show(ui, |ui| {
                color(ui, "Waveform Base Color", &mut self.base, &mut self.hex);
                percent(ui, "Track Color Tint", &mut self.track_tint, 0..=100);
                if self.track_tint == 100 {
                    ui.label(text("Base color contribution"));
                    ui.label(text("0% at full track tint"));
                    ui.end_row();
                }
            });
        });
        egui::Grid::new("waveform_clip_values").show(ui, |ui| {
            percent(ui, "Waveform Brightness", &mut self.wave_brightness, -100..=100);
            if color(ui, "Clip Background Color", &mut self.background_base, &mut self.background_hex) && self.background_mix == 0 {
                self.background_mix = 75;
            }
            percent(ui, "Clip Background Mix", &mut self.background_mix, 0..=100);
            percent(ui, "Clip Background Color Tint", &mut self.background_tint, 0..=100);
            percent(ui, "Clip Background Brightness", &mut self.background_brightness, -100..=100);
            color(ui, "Clip Border Color", &mut self.border_color, &mut self.border_hex);
            points(ui, "Clip Border Width", &mut self.border_width, 0.25..=4.0);
            percent(ui, "Clip Border Opacity", &mut self.border_opacity, 0..=100);
        });
        ui.checkbox(&mut self.minimum_contrast, text("Minimum Contrast 4.5:1"));
    }

    fn export(&self) -> serde_json::Value {
        serde_json::json!({
            "use_theme_waveform_color": self.use_theme_wave,
            "waveform_base_color": hex(self.base),
            "track_color_tint_percent": self.track_tint,
            "waveform_brightness_percent": self.wave_brightness,
            "clip_background_color": hex(self.background_base),
            "clip_background_mix_percent": self.background_mix,
            "clip_background_tint_percent": self.background_tint,
            "clip_border_color": hex(self.border_color),
            "clip_border_width_points": self.border_width,
            "clip_border_opacity_percent": self.border_opacity,
            "clip_background_brightness_percent": self.background_brightness,
            "minimum_contrast_4_5_to_1": self.minimum_contrast,
        })
    }

    pub(crate) fn body(&self, original: Color32) -> Color32 {
        if self.background_tint == 100 && self.background_brightness == 0 && self.background_mix == 0 {
            return original;
        }
        let [r, g, b, a] = original.to_srgba_unmultiplied();
        let gray = (0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)).round() as u8;
        let tinted = rgb([gray; 3]).lerp_to_gamma(rgb([r, g, b]), f32::from(self.background_tint) / 100.0);
        let mixed = tinted.lerp_to_gamma(rgb(self.background_base), f32::from(self.background_mix) / 100.0);
        let adjusted = brightness(mixed, self.background_brightness);
        Color32::from_rgba_unmultiplied(adjusted.r(), adjusted.g(), adjusted.b(), a)
    }

    pub(crate) fn border(&self) -> Stroke {
        Stroke::new(self.border_width, rgb(self.border_color).gamma_multiply(f32::from(self.border_opacity) / 100.0))
    }

    pub(crate) fn minimum_contrast(&self) -> bool {
        self.minimum_contrast
    }

    #[cfg(test)]
    pub(crate) fn wave(&self, original: Color32, clip_color: [u8; 3], body: Color32, backdrop: Color32) -> Color32 {
        let wave = self.raw_wave(original, clip_color);
        if self.minimum_contrast { ensure_contrast(wave, composite(body, backdrop)) } else { wave }
    }

    pub(crate) fn raw_wave(&self, original: Color32, clip_color: [u8; 3]) -> Color32 {
        let tinted = if self.use_theme_wave { original } else { rgb(self.base).lerp_to_gamma(rgb(clip_color), f32::from(self.track_tint) / 100.0) };
        self.preset_wave(tinted)
    }

    pub(crate) fn preset_wave(&self, color: Color32) -> Color32 {
        brightness(color, self.wave_brightness)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct GridStyle {
    pub bars: f32,
    pub subdivisions: f32,
    pub bar_width: f32,
    pub subdivision_width: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct WaveformStyle {
    pub pixel_coverage: bool,
    pub gpu_coverage: bool,
    pub thickness_scale: f32,
    pub peak_window_pixels: f32,
}

fn color(ui: &mut Ui, title: &'static str, rgb: &mut [u8; 3], input: &mut String) -> bool {
    let before = *rgb;
    let label = ui.label(text(title));
    ui.horizontal(|ui| {
        if ui.color_edit_button_srgb(rgb).labelled_by(label.id).changed() {
            *input = hex(*rgb);
        }
        let hex_label = ui.label(text("HEX"));
        let field = ui.add(egui::TextEdit::singleline(input).desired_width(68.0)).labelled_by(label.id).labelled_by(hex_label.id);
        if field.changed() || field.lost_focus() {
            let digits = input.trim();
            let digits = digits.strip_prefix('#').unwrap_or(digits);
            if digits.len() == 6
                && digits.bytes().all(|digit| digit.is_ascii_hexdigit())
                && let Ok(value) = u32::from_str_radix(digits, 16)
            {
                let [_, r, g, b] = value.to_be_bytes();
                *rgb = [r, g, b];
            }
        }
        if field.lost_focus() {
            *input = hex(*rgb);
        }
    });
    ui.end_row();
    *rgb != before
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn adjust_color(current: &mut [u8; 3], input: &mut String, default: [u8; 3], value: Option<&serde_json::Value>) -> Result<serde_json::Value, String> {
    if let Some(value) = value {
        *current = if value.is_null() {
            default
        } else {
            let [r, g, b, _] = crate::look::opaque_color(value)?.to_srgba_unmultiplied();
            [r, g, b]
        };
        *input = hex(*current);
    }
    Ok(serde_json::json!({"value": hex(*current), "custom": *current != default}))
}

fn adjust_grid_width(current: &mut f32, default: f32, value: Option<&serde_json::Value>) -> Result<serde_json::Value, String> {
    let min = *GRID_LINE_WIDTH.start();
    let max = *GRID_LINE_WIDTH.end();
    if let Some(value) = value {
        *current = if value.is_null() {
            default
        } else {
            value.as_f64().filter(|width| (f64::from(min)..=f64::from(max)).contains(width)).ok_or("value must be from 0.25 to 4 points, or null")?
                as f32
        };
    }
    Ok(serde_json::json!({"value": *current, "custom": *current != default, "min": min, "max": max}))
}

fn points(ui: &mut Ui, label: &'static str, value: &mut f32, range: std::ops::RangeInclusive<f32>) {
    let label = ui.label(text(label));
    ui.add(egui::Slider::new(value, range).step_by(0.25).suffix(" pt")).labelled_by(label.id);
    ui.end_row();
}

fn percent<T: egui::emath::Numeric>(ui: &mut Ui, label: &'static str, value: &mut T, range: std::ops::RangeInclusive<T>) {
    let label = ui.label(text(label));
    ui.add(egui::Slider::new(value, range).suffix("%")).labelled_by(label.id);
    ui.end_row();
}

fn brightness(color: Color32, value: i8) -> Color32 {
    let target = if value < 0 { Color32::BLACK } else { Color32::WHITE };
    color.lerp_to_gamma(target, f32::from(value).abs() / 100.0)
}

pub(crate) fn ensure_contrast(wave: Color32, background: Color32) -> Color32 {
    let bg = relative_luminance(background);
    let passes = |color| {
        let lum = relative_luminance(color);
        (lum.max(bg) + 0.05) / (lum.min(bg) + 0.05) >= 4.5
    };
    let target = if passes(Color32::BLACK) { Color32::BLACK } else { Color32::WHITE };
    mix_to_contrast(wave, target, passes)
}

fn mix_to_contrast(color: Color32, target: Color32, passes: impl Fn(Color32) -> bool) -> Color32 {
    if passes(color) {
        return color;
    }
    // Search the rounded sRGB colors and keep the last known passing color.
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        if passes(color.lerp_to_gamma(target, mid)) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    color.lerp_to_gamma(target, hi)
}

fn polarity_contrast(ink: f32, background: f32, light_ink: bool) -> bool {
    let (high, low) = if light_ink { (ink, background) } else { (background, ink) };
    (high + 0.05) / (low + 0.05) >= 4.5
}

pub(crate) fn wave_with_polarity(wave: Color32, background: Color32, light_ink: bool) -> Color32 {
    let target = if light_ink { Color32::WHITE } else { Color32::BLACK };
    let luminance = relative_luminance(background);
    mix_to_contrast(wave, target, |ink| polarity_contrast(relative_luminance(ink), luminance, light_ink))
}

/// Keep the waveform polarity across track colors. If even black or white would be
/// unreadable, move the clip fill just enough to make room for that polarity.
pub(crate) fn clip_with_wave_polarity(body: Color32, wave: Color32, backdrop: Color32, light_ink: bool) -> (Color32, Color32) {
    let ink_limit = if light_ink { 1.0 } else { 0.0 };
    let passes = |fill| polarity_contrast(ink_limit, relative_luminance(composite(fill, backdrop)), light_ink);
    let body = if passes(body) {
        body
    } else {
        let extreme = |alpha| if light_ink { Color32::from_black_alpha(alpha) } else { Color32::from_white_alpha(alpha) };
        let target = extreme(body.a());
        // Preserve transparency whenever the lane behind the clip still permits the requested contrast.
        mix_to_contrast(body, if passes(target) { target } else { extreme(u8::MAX) }, passes)
    };
    (body, wave_with_polarity(wave, composite(body, backdrop), light_ink))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{clip_colors, selected_body_over};
    use serde_json::json;

    #[test]
    fn appearance_overrides_survive_renderer_changes_and_round_trip() {
        use serde_json::json;

        let mut settings = WaveformAppearance::default();
        assert!(settings.render_style().is_none() && settings.appearance().is_none());
        for (setting, value) in [("custom_appearance", json!(true)), ("grid_opacity", json!(19)), ("clip_brightness", json!(-30))] {
            settings.adjust(setting, Some(&value), false, craft_theme::Mode::Dark).unwrap();
        }
        settings.adjust("original_rendering", Some(&json!(false)), false, craft_theme::Mode::Dark).unwrap();
        assert!(settings.render_style().is_some());
        settings.adjust("original_rendering", Some(&json!(true)), false, craft_theme::Mode::Dark).unwrap();
        assert!(settings.render_style().is_none());
        let stored = serde_json::to_value(settings).unwrap();
        let mut settings: WaveformAppearance = serde_json::from_value(stored).unwrap();
        let appearance = settings.appearance().unwrap();
        assert!(appearance.grid(false).subdivisions < Values::default().grid(false).subdivisions);
        assert_eq!(settings.adjust("clip_brightness", None, false, craft_theme::Mode::Dark).unwrap()["value"], -30);

        let mut legacy: WaveformAppearance = serde_json::from_value(json!({"original": false})).unwrap();
        assert!(legacy.appearance().is_some());
        legacy.adjust("original_rendering", Some(&json!(true)), false, craft_theme::Mode::Dark).unwrap();
        assert!(legacy.appearance().is_some() && legacy.render_style().is_none());

        let mut renderer_only = WaveformAppearance::default();
        renderer_only.adjust("original_rendering", Some(&json!(false)), false, craft_theme::Mode::Dark).unwrap();
        assert!(renderer_only.render_style().is_some() && renderer_only.appearance().is_none());
    }

    #[test]
    fn reset_rendering_preserves_independent_appearance_and_navigation() {
        let defaults = serde_json::to_value(WaveformAppearance::default()).unwrap();
        for custom in [None, Some(false), Some(true)] {
            let mut settings: WaveformAppearance = serde_json::from_value(json!({
                "original": false,
                "custom_appearance": custom,
                "values": {
                    "pixel_coverage": false,
                    "gpu_coverage": false,
                    "thickness_percent": 135,
                    "peak_window_pixels": 4.25,
                    "selected": {"background_brightness": 23},
                    "unselected": {"background_brightness": -30},
                    "timeline_tint": 0.7,
                    "timeline_base": [32, 64, 128],
                    "timeline_brightness": 55,
                    "bar_width": 2.75,
                    "grid_width": 0.5,
                    "grid_opacity_on_clips": 32
                },
                "zoom": {"mode": "Coarse", "scroll_mode": "Original"}
            }))
            .unwrap();
            let mut expected = serde_json::to_value(&settings).unwrap();
            expected["original"] = defaults["original"].clone();
            expected["custom_appearance"] = json!(custom.unwrap_or(true));
            for key in ["pixel_coverage", "gpu_coverage", "thickness_percent", "peak_window_pixels"] {
                expected["values"][key] = defaults["values"][key].clone();
            }

            settings.reset_rendering();

            assert_eq!(settings.appearance().is_some(), custom.unwrap_or(true));
            assert_eq!(serde_json::to_value(settings).unwrap(), expected);
        }
    }

    #[test]
    fn grid_line_width_commands_read_set_and_reset() {
        let mut settings = WaveformAppearance::default();
        let mode = craft_theme::Mode::Dark;
        let initial = json!({"value": 1.0, "custom": false, "min": 0.25, "max": 4.0});
        for setting in ["bar_line_width", "grid_line_width"] {
            assert_eq!(settings.adjust(setting, None, false, mode).unwrap(), initial);
            let changed = settings.adjust(setting, Some(&json!(1.75)), false, mode).unwrap();
            assert_eq!(changed, json!({"value": 1.75, "custom": true, "min": 0.25, "max": 4.0}));
            for invalid in [json!(0.24), json!(4.01), json!("1.5"), json!(true)] {
                assert!(settings.adjust(setting, Some(&invalid), false, mode).is_err());
            }
            assert_eq!(settings.adjust(setting, None, false, mode).unwrap(), changed);
            let stored = serde_json::to_value(&settings).unwrap();
            let mut stored: WaveformAppearance = serde_json::from_value(stored).unwrap();
            assert_eq!(stored.adjust(setting, None, false, mode).unwrap(), changed);
            assert_eq!(settings.adjust(setting, Some(&serde_json::Value::Null), false, mode).unwrap(), initial);
        }
    }

    #[test]
    fn legacy_timeline_tint_migrates_once() {
        let mut old: WaveformAppearance = serde_json::from_value(json!({"values": {}})).unwrap();
        old.migrate_timeline_tint(0.4);
        assert_eq!(old.timeline_tint(), 0.4);
        old.migrate_timeline_tint(0.8);
        assert_eq!(old.timeline_tint(), 0.4);

        let mut fresh = WaveformAppearance::default();
        fresh.migrate_timeline_tint(0.8);
        assert_eq!(fresh.timeline_tint(), 0.0);
    }

    #[test]
    fn folder_tint_changes_only_lanes_with_a_folder_color() {
        let base = Color32::from_gray(64);
        let folder = [120, 60, 210];
        let track = Some([200, 40, 70]);
        let mut appearance = WaveformAppearance {
            custom_appearance: Some(true),
            values: Values { folder_timeline_tint: true, timeline_tint: Some(0.5), ..Values::default() },
            ..WaveformAppearance::default()
        };
        assert_eq!(appearance.track_timeline_background(base, track, None), base);
        let from_folder = appearance.track_timeline_background(base, track, Some(folder));
        assert_ne!(from_folder, base);
        appearance.values.timeline_base = Some([0; 3]);
        assert_eq!(appearance.track_timeline_background(base, track, Some(folder)), from_folder.lerp_to_gamma(Color32::BLACK, 0.5));
        appearance.values.timeline_tint = Some(0.0);
        assert_eq!(appearance.track_timeline_background(base, track, Some(folder)), base.lerp_to_gamma(Color32::BLACK, 0.5));
    }

    #[test]
    fn selected_wave_polarity_and_contrast_survive_clip_brightness_changes() {
        for color in [[117, 46, 162], [42, 132, 135], [229, 182, 62]] {
            for backdrop in [Color32::BLACK, Color32::WHITE] {
                for light in [false, true] {
                    let (normal, _, _) = crate::theme::clip_colors_in_mode(color, false, light);
                    let (selected, _, wave) = crate::theme::clip_colors_in_mode(color, !light, false);
                    for strength in [0.35, 0.6, 0.89, 1.0] {
                        for brightness in [-45, -10, 0] {
                            let fill = normal.lerp_to_gamma(selected, strength);
                            let body = super::brightness(fill, brightness).gamma_multiply(0.55);
                            let (body, ink) = clip_with_wave_polarity(body, wave, backdrop, light);
                            let background = composite(body, backdrop);
                            assert_eq!(relative_luminance(ink) > relative_luminance(background), light, "{color:?}: {ink:?} over {background:?}");
                            assert!(crate::theme::contrast_ratio(ink, background) >= 4.5);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn clip_grid_opacity_migrates_old_modes_and_round_trips() {
        for (values, expected) in [
            (json!({"hide_grid_over_waveform": true}), 100),
            (json!({"hide_grid_over_waveform": false}), 100),
            (json!({"grid_layer": "above_clips"}), 100),
            (json!({"grid_layer": "behind_waveforms"}), 100),
            (json!({"grid_layer": "behind_clips"}), 0),
            (json!({"grid_layer": "behind_clips", "grid_opacity_on_clips": 50}), 50),
        ] {
            let mut appearance: WaveformAppearance = serde_json::from_value(json!({"values": values})).unwrap();
            appearance.migrate_clip_grid_opacity();
            let saved = serde_json::to_value(appearance).unwrap();
            let mut reloaded: WaveformAppearance = serde_json::from_value(saved).unwrap();
            assert_eq!(reloaded.values.clip_grid_percent(), expected);
            reloaded.adjust("grid_opacity_on_clips", Some(&json!(0)), false, craft_theme::Mode::Dark).unwrap();
            assert_eq!(reloaded.clip_grid_opacity(), 0.0);
            reloaded.adjust("grid_opacity_on_clips", Some(&json!(null)), false, craft_theme::Mode::Dark).unwrap();
            assert_eq!(reloaded.clip_grid_opacity(), 1.0);
        }
    }

    #[test]
    fn imported_grid_opacity_uses_the_same_minimum_as_the_command() {
        use serde_json::json;

        let mut settings: WaveformAppearance = serde_json::from_value(json!({"values": {"grid_opacity": 0, "bar_opacity": {"percent": 3}}})).unwrap();
        let mode = craft_theme::Mode::Dark;
        for name in ["grid_opacity", "bar_opacity"] {
            let read = settings.adjust(name, None, false, mode).unwrap();
            assert_eq!(read["value"], read["min"]);
            assert!(settings.adjust(name, Some(&json!(9)), false, mode).is_err());
            assert_eq!(settings.adjust(name, Some(&json!(10)), false, mode).unwrap()["value"], 10);
        }
    }

    #[test]
    fn waveform_preferences_round_trip() {
        let mut ui = crate::UiState::default();
        assert_eq!(ui.waveform_appearance.values.peak_window_pixels, 2.0);
        ui.waveform_appearance.values.peak_window_pixels = 1.75;
        let saved = serde_json::to_value(&ui).unwrap();
        let loaded: crate::UiState = serde_json::from_value(saved).unwrap();
        assert_eq!(loaded.waveform_appearance.values.peak_window_pixels, 1.75);
    }
    #[test]
    fn pixel_coverage_still_toggles_when_loading_removed_waveform_options() {
        use egui::accesskit::Role;
        use egui_kittest::{Harness, kittest::Queryable};

        let state: WaveformAppearance = serde_json::from_value(serde_json::json!({
            "original": false,
            "values": {"antialias": true, "adaptive_thickness": true, "adaptive_softness": true, "pixel_coverage": false}
        }))
        .unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ui.waveform_appearance = state;
        let mut harness = Harness::builder()
            .with_size(egui::vec2(720.0, 540.0))
            .build_ui_state(|ui, app: &mut crate::SoundApp| WaveformAppearance::controls(app, ui, false), app);
        harness.run_steps(3);

        assert!(harness.query_by_role_and_label(Role::ComboBox, "Peak Smoothing").is_none());
        for label in ["Waveform Anti-Aliasing", "Adaptive Thickness", "Adaptive Edge Softness"] {
            assert!(harness.query_by_role_and_label(Role::CheckBox, label).is_none());
        }
        assert!(!harness.state().ui.waveform_appearance.values.waveform().pixel_coverage);

        harness.get_by_role_and_label(Role::CheckBox, "Pixel Coverage").click();
        harness.run_steps(2);
        assert!(harness.state().ui.waveform_appearance.values.waveform().pixel_coverage);
    }

    #[test]
    fn timeline_overlay_and_track_tint_are_independent_in_both_modes() {
        let track = [80, 180, 240];
        let mut appearance = WaveformAppearance { custom_appearance: Some(true), ..WaveformAppearance::default() };
        for mode in [craft_theme::Mode::Dark, craft_theme::Mode::Light] {
            let base = crate::theme::builtin_tokens(mode).playlist_bg;
            let full_tint = base.lerp_to_gamma(rgb(track), 0.2);
            let half_tint = base.lerp_to_gamma(rgb(track), 0.1);
            for (tint, opacity, overlay, expected) in [
                (0.0, 0, [0; 3], base),
                (1.0, 0, [0; 3], full_tint),
                (0.0, 50, [0; 3], base.lerp_to_gamma(Color32::BLACK, 0.5)),
                (1.0, 50, [0; 3], full_tint.lerp_to_gamma(Color32::BLACK, 0.5)),
                (0.0, 100, [255; 3], Color32::WHITE),
                (0.5, 50, [255, 0, 0], half_tint.lerp_to_gamma(Color32::RED, 0.5)),
            ] {
                appearance.values.timeline_tint = Some(tint);
                appearance.values.timeline_mix = opacity;
                appearance.values.timeline_base = Some(overlay);
                assert_eq!(appearance.track_timeline_background(base, Some(track), None), expected);
            }
            appearance.values.timeline_brightness = 20;
            assert!(
                relative_luminance(appearance.track_timeline_background(base, Some(track), None))
                    > relative_luminance(half_tint.lerp_to_gamma(Color32::RED, 0.5))
            );
            appearance.values.timeline_brightness = 0;
        }
    }

    #[test]
    fn positive_timeline_brightness_increases_the_usable_tint_range() {
        let track = [224, 58, 63];
        let mut appearance = WaveformAppearance { custom_appearance: Some(true), ..WaveformAppearance::default() };
        let spread = |color: Color32| color.r().max(color.g()).max(color.b()) - color.r().min(color.g()).min(color.b());
        for mode in [craft_theme::Mode::Dark, craft_theme::Mode::Light] {
            let base = crate::theme::builtin_tokens(mode).playlist_bg;
            let faded_tint = base.lerp_to_gamma(rgb(track), 0.2);
            for brightness in [-60, 0] {
                appearance.values.timeline_brightness = brightness;
                appearance.values.timeline_tint = Some(1.0);
                assert_eq!(appearance.track_timeline_background(base, Some(track), None), appearance.values.timeline_background(faded_tint));
            }
            for brightness in [50, 75] {
                appearance.values.timeline_brightness = brightness;
                appearance.values.timeline_tint = Some(0.0);
                let neutral = appearance.track_timeline_background(base, Some(track), None);
                assert_eq!(neutral, appearance.values.timeline_background(base));

                appearance.values.timeline_tint = Some(0.75);
                let partial = appearance.track_timeline_background(base, Some(track), None);
                appearance.values.timeline_tint = Some(1.0);
                let full = appearance.track_timeline_background(base, Some(track), None);
                assert!(spread(full) > spread(partial));
                assert!(spread(full) > spread(appearance.values.timeline_background(faded_tint)));
            }
        }
    }

    #[test]
    fn the_timeline_background_and_clip_profiles_are_independent() {
        let mut values = Values::default();
        let background = Color32::from_rgb(25, 30, 35);
        assert_eq!(values.timeline_background(background), background);
        values.timeline_mix = 0;
        values.timeline_base = Some([0; 3]);
        assert_eq!(values.timeline_background(background), background);
        assert_eq!(values.clip(false).wave(Color32::WHITE, [90; 3], background, Color32::BLACK), Color32::WHITE);
        let before = values.clip(true).body(background);
        values.timeline_mix = 100;
        values.unselected.background_brightness = 50;
        assert_ne!(values.timeline_background(background), background);
        assert_ne!(values.clip(false).body(background), background);
        assert_eq!(values.clip(true).body(background), before);
    }

    #[test]
    fn default_wave_contrasts_with_the_original_opaque_and_translucent_bodies() {
        let values = ClipColors::default();
        for r in [0, 85, 170, 255] {
            for g in [0, 85, 170, 255] {
                for b in [0, 85, 170, 255] {
                    let color = [r, g, b];
                    for backdrop in [Color32::BLACK, Color32::WHITE] {
                        for body in [clip_colors(color, true).0, selected_body_over(color, backdrop, 0.55)] {
                            assert_eq!(values.body(body), body);
                            let bg = relative_luminance(composite(body, backdrop));
                            let wave = relative_luminance(values.wave(Color32::BLACK, color, body, backdrop));
                            assert!((bg + 0.05) / (wave + 0.05) >= 4.5);
                        }
                    }
                }
            }
        }
        // On bright bodies both waves can keep the requested tint.
        assert_ne!(
            values.wave(Color32::BLACK, [255, 0, 0], Color32::WHITE, Color32::BLACK),
            values.wave(Color32::BLACK, [0, 255, 0], Color32::WHITE, Color32::BLACK)
        );
    }

    #[test]
    fn the_base_color_only_contributes_below_full_track_tint() {
        let mut values = ClipColors { track_tint: 100, ..ClipColors::default() };
        let draw = |values: &ClipColors| values.wave(Color32::BLACK, [80, 120, 10], Color32::WHITE, Color32::BLACK);
        let full_tint = draw(&values);
        values.base = [255, 0, 0];
        assert_eq!(draw(&values), full_tint);
        values.track_tint = 50;
        assert_ne!(draw(&values), full_tint);
    }

    #[test]
    fn a_dark_calibrated_background_can_use_a_lighter_wave() {
        let values = ClipColors { background_brightness: -100, ..ClipColors::default() };
        let body = values.body(Color32::WHITE);
        let wave = values.wave(Color32::BLACK, [255, 0, 0], body, Color32::BLACK);
        assert!((relative_luminance(wave) + 0.05) / (relative_luminance(body) + 0.05) >= 4.5);
    }
}
