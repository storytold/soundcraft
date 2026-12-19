use super::{
    Editor, SoundApp, Ui, Value, json,
    lab::{Action, check, slider},
    text,
};

fn stamp(seconds: f64, vtt: bool) -> String {
    let t = (seconds * 1000.).round() as u64;
    let sep = if vtt { '.' } else { ',' };
    format!("{:02}:{:02}:{:02}{sep}{:03}", t / 3600000, t / 60000 % 60, t / 1000 % 60, t % 1000)
}
fn captions(words: &[Value], vtt: bool) -> String {
    let mut s = if vtt { "WEBVTT\n\n".to_string() } else { String::new() };
    for (i, w) in words.iter().enumerate() {
        let a = stamp(w["start"].as_f64().unwrap_or_default(), vtt);
        let b = stamp(w["end"].as_f64().unwrap_or_default(), vtt);
        let word = w["text"].as_str().unwrap_or_default().replace(['\n', '\r'], " ");
        let word = if vtt { word.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") } else { word };
        s.push_str(&format!("{}\n{a} --> {b}\n{word}\n\n", i + 1));
    }
    s
}
impl Editor {
    pub(super) fn word_cuts(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        let key = self.params("word_cuts");
        let lab = &mut self.studio.lab;
        if lab.config["word_cuts"]["key"] != key {
            lab.config["word_cuts"] = json!({"key":key});
            lab.reports["word_cuts"] = Value::Null;
        }
        let busy = (crate::control::gesture_pending(app) && std::env::var("SOUNDCRAFT_CONTROL_AUDIO_WORKERS").as_deref() != Ok("1"))
            || lab.running()
            || soundcraft_engine::file_access::current().is_some_and(|r| !r.is_local());
        let p = &mut lab.config["word_cuts"];
        ui.horizontal(|ui| {
            for (code, name) in [("", "Auto"), ("de", "German"), ("en", "English")] {
                if ui.selectable_label(p["language"].as_str().unwrap_or_default() == code, text(name)).clicked() {
                    p["language"] = json!(code);
                }
            }
        });
        check(ui, p, "speakers", "Estimate two speakers", false);
        if ui.add_enabled(!busy, egui::Button::new(text("Transcribe selection"))).clicked() {
            for k in ["fillers", "repeats", "pauses"] {
                p[k] = json!(false);
            }
            p["words"] = Value::Null;
            lab.reports["word_cuts"] = Value::Null;
            self.launch(ui, app, "word_cuts", Action::Analyze);
            return;
        }
        let report = &lab.reports["word_cuts"];
        if p["words"].is_null() {
            p["words"] = report["source_words"].clone();
        }
        if p["words"].is_null() {
            return;
        }
        ui.label(text("Check words to cut. Review suggestions before applying."));
        check(ui, p, "fillers", "Cut fillers", false);
        check(ui, p, "repeats", "Cut repeated words", false);
        check(ui, p, "pauses", "Shorten pauses", false);
        slider(ui, p, "pause", "Pause limit (s)", 0.45, 0.05, 5.);
        if let Some(words) = p["words"].as_array_mut() {
            egui::ScrollArea::vertical().id_salt("words").max_height(155.).show(ui, |ui| {
                for (i, w) in words.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        let mut cut = w["cut"] == true;
                        let marker = if w["suggest"] == true { "*" } else { "" };
                        let speaker = w["speaker"].as_u64().map(|n| format!("S{n} ")).unwrap_or_default();
                        let label =
                            format!("{speaker}{:.2}  {marker}{}", w["start"].as_f64().unwrap_or_default(), w["text"].as_str().unwrap_or_default());
                        ui.horizontal(|ui| {
                            let r = ui.checkbox(&mut cut, label);
                            let mut word = w["text"].as_str().unwrap_or_default().to_owned();
                            if ui.add(egui::TextEdit::singleline(&mut word).desired_width(90.)).labelled_by(r.id).changed() {
                                w["text"] = json!(word);
                            }
                        });
                        w["cut"] = json!(cut);
                    });
                }
            });
        }
        if let Some(words) = report["words"].as_array() {
            ui.label(text("Subtitles use the last analysis or preview."));
            let r = ui.label(text("New subtitle file path"));
            ui.text_edit_singleline(&mut lab.subtitle_path).labelled_by(r.id);
            ui.horizontal(|ui| {
                for (vtt, label) in [(false, "Save SRT"), (true, "Save VTT")] {
                    if ui.button(text(label)).clicked() {
                        let ext = if vtt { "vtt" } else { "srt" };
                        let path = std::path::Path::new(&lab.subtitle_path).with_extension(ext);
                        {
                            self.message = soundcraft_engine::io::save_subtitles(&path, &captions(words, vtt))
                                .map_or_else(|e| e.to_string(), |warning| warning.unwrap_or_else(|| text("Subtitles saved").to_string()));
                        }
                    }
                }
            });
        }
        self.process_buttons(ui, app, "word_cuts");
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waveform_caption_clock() {
        assert!(captions(&[json!({"start":0,"end":1,"text":"<a&b>"})], true).contains("&lt;a&amp;b&gt;"));
        let v = [json!({"start":59.9998,"end":61.010,"text":"Word"})];
        assert!(captions(&v, false).contains("00:01:00,000 --> 00:01:01,010"));
        assert!(captions(&v, true).starts_with("WEBVTT\n\n1\n00:01:00.000"));
    }
}
