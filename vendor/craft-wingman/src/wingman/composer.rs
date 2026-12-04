use super::Wingman;
use egui::{Key, Ui};

#[derive(Default)]
pub(super) struct CompletionPicker {
    query: Option<(usize, String)>,
    selected: usize,
    count: usize,
    dismissed: bool,
    pub(super) row: Option<egui::Id>,
    rect: Option<egui::Rect>,
}

impl CompletionPicker {
    pub(super) fn visible_rows(&self) -> usize {
        if self.dismissed { 0 } else { self.count.min(4) }
    }
    fn sync(&mut self, start: usize, prefix: &str, count: usize) {
        if !self.query.as_ref().is_some_and(|(s, p)| *s == start && p == prefix) {
            *self = Self { query: Some((start, prefix.into())), ..Default::default() };
        }
        self.selected = self.selected.min(count - 1);
        self.count = count;
    }
}

impl Wingman {
    pub(super) fn composer(&mut self, ui: &mut Ui, refs: &[&str]) -> bool {
        let ctx = ui.ctx().clone();
        let mut send = false;
        let mut complete = false;
        let mut move_focus = false;
        let composer_id = ui.make_persistent_id("wingman_draft");
        self.composer_id = Some(composer_id);
        if self.focus_draft {
            ui.memory_mut(|m| m.request_focus(composer_id));
            self.focus_draft = false;
        }
        let mut on_row = self.picker.row.is_some_and(|id| ctx.memory(|m| m.has_focus(id)));
        if on_row && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_) | egui::Event::Text(_) | egui::Event::Ime(_)))) {
            ui.memory_mut(|m| m.request_focus(composer_id));
            on_row = false;
        }
        if self.composer_focused(&ctx) {
            let was_composing = self.ime_active;
            let ime_event = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))));
            ui.input(|i| {
                for event in &i.events {
                    if let egui::Event::Ime(ime) = event {
                        match ime {
                            egui::ImeEvent::Preedit { text, .. } => self.ime_active = !text.is_empty(),
                            egui::ImeEvent::Commit(_) => self.ime_active = false,
                            _ => {}
                        }
                    }
                }
            });
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::O)) {
                self.show_tools = !self.show_tools;
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::T)) {
                self.show_thinking = !self.show_thinking;
            }
            if !was_composing && !ime_event && !self.ime_active {
                send = plain_key(ui, Key::Enter);
                if let Some(range) = egui::TextEdit::load_state(&ctx, composer_id).and_then(|s| s.cursor.char_range()).filter(|r| r.is_empty()) {
                    let cursor = self.draft.char_indices().nth(range.primary.index.into()).map_or(self.draft.len(), |(b, _)| b);
                    if let Some((start, choices)) = completions(&self.draft, cursor, refs) {
                        let p = &mut self.picker;
                        p.sync(start, &self.draft[start..cursor], choices.len());
                        if !p.dismissed {
                            if ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::Tab)) || on_row && plain_key(ui, Key::Tab) {
                                let direction =
                                    if ui.input(|i| i.modifiers.shift) { egui::FocusDirection::Previous } else { egui::FocusDirection::Next };
                                p.dismissed = true;
                                ui.memory_mut(|m| m.move_focus(direction));
                            } else if plain_key(ui, Key::Escape) {
                                p.dismissed = true;
                                ui.memory_mut(|m| m.request_focus(composer_id));
                            } else if plain_key(ui, Key::ArrowDown) {
                                p.selected = (p.selected + 1) % choices.len();
                                move_focus = true;
                            } else if plain_key(ui, Key::ArrowUp) {
                                p.selected = (p.selected + choices.len() - 1) % choices.len();
                                move_focus = true;
                            } else {
                                let prefix = &self.draft[start..cursor];
                                let exact = choices.iter().any(|v| v.trim_start_matches('@') == prefix.trim_start_matches('@'));
                                complete = plain_key(ui, Key::Tab) || send && (on_row || !exact);
                                if complete {
                                    send = false;
                                }
                            }
                        }
                    }
                }
            }
        } else {
            self.ime_active = false;
        }
        let mut output = egui::TextEdit::multiline(&mut self.draft)
            .id(composer_id)
            .layouter(&mut |ui, buf, width| {
                let mut job = super::panel::reference_layout(ui, buf.as_str(), refs);
                job.wrap.max_width = width;
                ui.fonts_mut(|f| f.layout_job(job))
            })
            .event_filter(egui::EventFilter {
                tab: self.picker.row.is_some(),
                escape: self.picker.row.is_some(),
                horizontal_arrows: true,
                vertical_arrows: true,
            })
            .return_key(Some(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, Key::Enter)))
            .char_limit(256 * 1024)
            .desired_width(f32::INFINITY)
            .desired_rows(2)
            .hint_text("Message Wingman · @ to attach context")
            .show(ui);
        ctx.accesskit_node_builder(output.response.id, |node| node.set_label("Wingman message"));
        let over_menu = self.picker.rect.is_some_and(|r| ui.rect_contains_pointer(r));
        // Clicking Send transfers focus on pointer-down. Keep the suggestion layout
        // until pointer-up so the same button receives both halves of the click.
        let finishing_click = self.picker.rect.is_some() && ui.input(|i| i.pointer.any_down() || i.pointer.any_released());
        let mut has_query = false;
        if let Some(range) = output.cursor_range.or_else(|| output.state.cursor.char_range()).filter(|r| r.is_empty())
            && (output.response.has_focus() || over_menu || on_row || finishing_click)
        {
            let cursor = self.draft.char_indices().nth(range.primary.index.into()).map_or(self.draft.len(), |(b, _)| b);
            if let Some((start, choices)) = completions(&self.draft, cursor, refs) {
                has_query = true;
                self.picker.sync(start, &self.draft[start..cursor], choices.len());
                let p = &mut self.picker;
                let mut pick = None;
                if !p.dismissed {
                    let area =
                        egui::ScrollArea::vertical().id_salt("wingman_suggestions").max_height(ui.spacing().interact_size.y * 4.).show(ui, |ui| {
                            for (i, &v) in choices.iter().enumerate() {
                                let row = ui.selectable_label(
                                    i == p.selected,
                                    if v.starts_with('/') { v.to_owned() } else { format!("@{}", v.trim_start_matches('@')) },
                                );
                                if row.clicked() {
                                    pick = Some(v);
                                }
                                if i == p.selected {
                                    p.row = Some(row.id);
                                    if move_focus {
                                        row.request_focus();
                                        row.scroll_to_me(None);
                                    }
                                    if row.has_focus() {
                                        ui.memory_mut(|m| {
                                            m.set_focus_lock_filter(
                                                row.id,
                                                egui::EventFilter { tab: true, escape: true, horizontal_arrows: false, vertical_arrows: true },
                                            )
                                        });
                                    }
                                    ctx.accesskit_node_builder(composer_id, |n| {
                                        n.set_active_descendant(row.id.accesskit_id());
                                        n.set_expanded(true);
                                    });
                                }
                            }
                        });
                    p.rect = Some(area.inner_rect);
                    if complete {
                        pick = choices.get(p.selected).copied();
                    }
                } else {
                    p.row = None;
                    p.rect = None;
                }
                if let Some(v) = pick {
                    let mut token = if v.starts_with('/') { v.to_owned() } else { format!("@{}", v.trim_start_matches('@')) };
                    let end = completion_end(&self.draft, cursor, v.starts_with('/'));
                    let reuse_space = self.draft[end..].starts_with(' ');
                    if !reuse_space {
                        token.push(' ');
                    }
                    self.draft.replace_range(start..end, &token);
                    let cc = egui::text::CCursor::new(self.draft[..start + token.len()].chars().count() + usize::from(reuse_space));
                    output.state.cursor.set_char_range(Some(egui::text::CCursorRange::one(cc)));
                    output.state.store(&ctx, composer_id);
                    output.response.request_focus();
                    has_query = false;
                }
            }
        }
        if !has_query {
            self.picker = Default::default();
        }
        send
    }
}

// egui shortcut matching intentionally ignores some extra modifiers; editing must not.
fn plain_key(ui: &Ui, key: Key) -> bool {
    ui.input_mut(|input| {
        let mut first = false;
        input.events.retain(|e| {
            if let egui::Event::Key { key: k, pressed: true, modifiers, repeat, .. } = e
                && *k == key
                && modifiers.is_none()
            {
                first |= !repeat || matches!(key, Key::ArrowDown | Key::ArrowUp);
                false
            } else {
                true
            }
        });
        first
    })
}

fn completions<'a>(text: &str, cursor: usize, refs: &'a [&str]) -> Option<(usize, Vec<&'a str>)> {
    let before = text.get(..cursor)?;
    if before.starts_with('/') {
        const COMMANDS: &[&str] = &["/help", "/new", "/clear", "/compact", "/settings", "/mode chat", "/mode read", "/mode write", "/mode mcp"];
        let choices: Vec<_> = COMMANDS.iter().copied().filter(|v| v.starts_with(before)).collect();
        return (!choices.is_empty()).then_some((0, choices));
    }
    let mut start = None;
    super::references::tokens(before, |token| {
        if token.end == cursor {
            start = Some(token.start);
        }
    });
    let start = start?;
    let prefix = &before[start + 1..];
    let choices: Vec<_> = refs
        .iter()
        .copied()
        .filter(|r| r.trim_start_matches('@') == prefix)
        .chain(refs.iter().copied().filter(|r| r.trim_start_matches('@') != prefix && r.trim_start_matches('@').starts_with(prefix)))
        .take(12)
        .collect();
    (!choices.is_empty()).then_some((start, choices))
}

fn completion_end(text: &str, cursor: usize, slash: bool) -> usize {
    cursor
        + text[cursor..]
            .find(|c: char| if slash { matches!(c, '\r' | '\n') } else { !c.is_alphanumeric() && !matches!(c, '_' | '-') })
            .unwrap_or(text.len() - cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_respects_prose_boundaries_and_existing_command_arguments() {
        let choices = ["documentary", "document"];
        for text in ["help+@doc", "user@doc", "\\@doc", "`@doc", "```rs\n@doc", "~~~\n@doc"] {
            assert!(completions(text, text.len(), &choices).is_none(), "{text}");
        }
        assert_eq!(completions("(@document", 10, &choices).unwrap().1, ["document", "documentary"]);
        let escaped = r"\` see @doc";
        assert!(completions(escaped, escaped.len(), &choices).is_some());
        let mut draft = String::from("/mode write");
        draft.replace_range(..completion_end(&draft, 3, true), "/mode read");
        assert_eq!(draft, "/mode read");
        let mut prose = String::from("See @documen later.");
        prose.replace_range(4..completion_end(&prose, 7, false), "@document");
        assert_eq!(prose, "See @document later.");
    }
}
