/// Some local chat templates return a leading tagged block inside the answer instead of
/// a separate field. Interpret it only for display, never inside prose or a code example.
pub fn assistant_parts<'a>(thinking: &'a str, content: &'a str, finished: bool) -> (&'a str, &'a str) {
    if !thinking.is_empty() {
        return (thinking, content);
    }
    let leading = content.trim_start();
    if let Some(block) = leading.strip_prefix("<think>") {
        if let Some((thought, answer)) = block.split_once("</think>") {
            return (thought.trim(), answer.trim_start_matches(['\r', '\n']));
        }
        return (block, "");
    } else if !finished && !leading.is_empty() && "<think>".starts_with(leading) {
        return (thinking, "");
    }
    (thinking, content)
}

/// Borrow the original code, including indentation and line endings, for the clipboard.
/// Only a matching fence with no trailing text can close a block.
pub fn message_parts<'a>(text: &'a str, emit: impl FnMut(Option<&'a str>, usize, &'a str, bool)) {
    preview_parts(text, text.len(), emit);
}

/// A visible fence keeps its complete body for copying. Once past it, skip the
/// invisible suffix rather than scanning the rest of the message on repaint.
pub(super) fn preview_parts<'a>(text: &'a str, end: usize, mut emit: impl FnMut(Option<&'a str>, usize, &'a str, bool)) {
    let mut fence: Option<(u8, usize, &str)> = None;
    let (mut start, mut offset) = (0, 0);
    for line in text.split_inclusive('\n') {
        if offset >= end && fence.is_none() {
            if start < end {
                emit(None, start, &text[start..end], true);
            }
            return;
        }
        let bare = line.trim_end_matches(['\r', '\n']);
        let rest = bare.trim_start_matches(' ');
        let next = offset + line.len();
        if bare.len() - rest.len() < 4
            && let Some(&mark @ (b'`' | b'~')) = rest.as_bytes().first()
        {
            let count = rest.bytes().take_while(|&b| b == mark).count();
            let info = rest[count..].trim();
            match fence {
                Some((open, n, lang)) if open == mark && count >= n && info.is_empty() => {
                    emit(Some(lang), start, &text[start..offset], true);
                    fence = None;
                    start = next;
                }
                None if count >= 3 && (mark != b'`' || !info.contains('`')) => {
                    if offset > start {
                        emit(None, start, &text[start..offset], true);
                    }
                    fence = Some((mark, count, info.split_whitespace().next().unwrap_or("")));
                    start = next;
                }
                _ => {}
            }
        }
        offset = next;
        if start >= end {
            return;
        }
    }
    if start < text.len() {
        emit(fence.map(|(_, _, lang)| lang), start, &text[start..], fence.is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::preview_parts;

    #[test]
    fn visible_fence_keeps_copy_bytes_beyond_the_preview() {
        let text = "before\n~~~rust\r\none\r\ntwo\r\n~~~\nnot visible\n~~~\nmore\n~~~";
        let limit = text.find("two").unwrap();
        let mut seen = Vec::new();
        preview_parts(text, limit, |language, _, part, closed| seen.push((language, part, closed)));
        assert_eq!(seen, [(None, "before\n", true), (Some("rust"), "one\r\ntwo\r\n", true)]);
    }
}
