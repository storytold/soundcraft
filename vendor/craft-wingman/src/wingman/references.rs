use std::ops::Range;

/// Visit explicit @tokens in prose, including an empty token at the caret.
pub(super) fn tokens(text: &str, mut visit: impl FnMut(Range<usize>)) {
    if !text.contains('@') {
        return;
    }
    super::transcript::message_parts(text, |language, offset, prose, _| {
        if language.is_some() {
            return;
        }
        // A lone delimiter is literal prose. Index the last possible closer of
        // each width in one pass rather than searching the tail at each opener.
        let mut last_run = std::collections::HashMap::new();
        let mut raw = prose.bytes().enumerate().peekable();
        while let Some((at, b'`')) = raw.find(|&(_, b)| b == b'`') {
            let mut n = 1;
            while raw.next_if(|&(_, b)| b == b'`').is_some() {
                n += 1;
            }
            last_run.insert(n, at);
        }
        let mut ticks = 0;
        let mut chars = prose.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            if c == '`' {
                if ticks == 0 && prose[..at].bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1 {
                    continue;
                }
                let mut n = 1;
                while chars.next_if(|(_, c)| *c == '`').is_some() {
                    n += 1;
                }
                if ticks == n {
                    ticks = 0;
                } else if ticks == 0 && last_run.get(&n).is_some_and(|&last| last > at) {
                    ticks = n;
                }
            } else if ticks == 0 && c == '@' && prose[..at].chars().next_back().is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[')) {
                let mut end = at + 1;
                while let Some((pos, ch)) = chars.next_if(|(_, ch)| ch.is_alphanumeric() || matches!(ch, '_' | '-')) {
                    end = pos + ch.len_utf8();
                }
                visit(offset + at..offset + end);
            }
        }
    });
}

pub(super) fn matching<'a>(text: &str, refs: &'a [&str], mut visit: impl FnMut(Range<usize>, &'a str)) {
    tokens(text, |range| {
        let name = &text[range.start + 1..range.end];
        if let Some(&entry) = refs.iter().find(|r| r.trim_start_matches('@') == name) {
            visit(range, entry);
        }
    });
}
