//! The little XML that Daft Mug's presets and kits are written in: elements with attributes, and no text.

/// An element as it opens, or closes.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Tag {
    Open { name: String, attributes: Vec<(String, String)>, empty: bool },
    Close,
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let code = &rest[1..end];
        let number = match code.strip_prefix('#') {
            Some(n) => n.strip_prefix('x').map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32),
            None => match code {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => None,
            },
        };
        match number {
            Some(c) => out.push(c),
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

pub(super) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// The name and the attributes between the angle brackets.
fn open(inside: &str) -> Option<(String, Vec<(String, String)>)> {
    let name_end = inside.find(char::is_whitespace).unwrap_or(inside.len());
    let (name, mut rest) = inside.split_at(name_end);
    let mut attributes = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return Some((name.to_string(), attributes));
        }
        let (key, after) = rest.split_once('=')?;
        let after = after.trim_start();
        let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, next) = after[1..].split_once(quote)?;
        attributes.push((key.trim().to_string(), unescape(value)));
        rest = next;
    }
}

/// Where the `>` that ends a tag is: one within quotes is part of a value.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '>') => return Some(i),
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            _ => {}
        }
    }
    None
}

/// The tags of a file in order, or `None` when it is not XML.
pub(super) fn tags(text: &str) -> Option<Vec<Tag>> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            rest = &comment[comment.find("-->")? + 3..];
            continue;
        }
        let end = tag_end(rest)?;
        let inside = &rest[..end];
        rest = &rest[end + 1..];
        if inside.starts_with(['?', '!']) {
            continue;
        }
        if inside.starts_with('/') {
            out.push(Tag::Close);
            continue;
        }
        let empty = inside.ends_with('/');
        let (name, attributes) = open(inside.trim_end_matches('/'))?;
        out.push(Tag::Open { name, attributes, empty });
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_read_with_their_attributes() {
        let text = "<?xml version=\"1.0\"?>\n<!-- a > b -->\n<KIT name=\"Rock &amp; Roll &#233;\" n='2'>\n  <P id=\"a>b\" value=\"-0.5\"/></KIT>";
        let read = tags(text).unwrap();
        let attribute = |k: &str, v: &str| (k.to_string(), v.to_string());
        assert_eq!(
            read,
            [
                Tag::Open { name: "KIT".into(), attributes: vec![attribute("name", "Rock & Roll é"), attribute("n", "2")], empty: false },
                Tag::Open { name: "P".into(), attributes: vec![attribute("id", "a>b"), attribute("value", "-0.5")], empty: true },
                Tag::Close,
            ]
        );
        assert_eq!(unescape(&escape("<a & \"b\">")), "<a & \"b\">");
        for bad in ["", "hello", "<a b>", "<a b=c>", "<a b=\"c>", "<!-- x"] {
            assert_eq!(tags(bad), None, "{bad}");
        }
        assert_eq!(unescape("a & b &nope; &"), "a & b &nope; &");
    }
}
