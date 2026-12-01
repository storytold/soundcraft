/// Some local chat templates return a leading tagged block inside the answer instead of
/// a separate field. Interpret it only for display, never inside prose or a code example.
pub fn assistant_parts<'a>(thinking: &'a str, content: &'a str, finished: bool) -> (&'a str, &'a str) {
    let leading = content.trim_start();
    if let Some(block) = leading.strip_prefix("<think>") {
        if let Some((thought, answer)) = block.split_once("</think>") {
            return (if thinking.is_empty() { thought.trim() } else { thinking }, answer.trim_start_matches(['\r', '\n']));
        }
        return (if thinking.is_empty() { block } else { thinking }, "");
    } else if !finished && !leading.is_empty() && "<think>".starts_with(leading) {
        return (thinking, "");
    }
    (thinking, content)
}

/// Borrow the original code, including indentation and line endings, for the clipboard.
/// Only a matching fence with no trailing text can close a block.
pub fn message_parts<'a>(text: &'a str, mut emit: impl FnMut(Option<&'a str>, usize, &'a str, bool)) {
    let mut fence: Option<(u8, usize, &str)> = None;
    let (mut start, mut offset) = (0, 0);
    for line in text.split_inclusive('\n') {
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
    }
    if start < text.len() {
        emit(fence.map(|(_, _, lang)| lang), start, &text[start..], fence.is_none());
    }
}
