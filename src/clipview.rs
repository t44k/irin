//! How a copy reads: what kind of thing it is (markup, JSON, a link, something that looks like a
//! password…), a one-line summary for the list under the menubar, and a peek, the start of it
//! formatted (markup indented, JSON pretty-printed), for the copy chosen with the keys. Secrets
//! never show: a password or token reads as dots.

/// Lines a peek has at most.
pub const PEEK_LINES: usize = 10;
/// Characters a peek's line has at most (the card cuts it shorter).
const PEEK_WIDTH: usize = 120;
/// How much of a copy is looked at.
const LOOK: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Text,
    /// Several lines that look like code.
    Code,
    Html,
    Xml,
    Json,
    Link,
    /// Looks like a password, a token or a key: shown as dots.
    Secret,
}

impl Kind {
    /// The label shown with the copy (none for plain text).
    pub fn label(self) -> Option<&'static str> {
        match self {
            Kind::Text => None,
            Kind::Code => Some("Code"),
            Kind::Html => Some("HTML"),
            Kind::Xml => Some("XML"),
            Kind::Json => Some("JSON"),
            Kind::Link => Some("Link"),
            Kind::Secret => Some("Hidden"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Shown {
    pub kind: Kind,
    /// One line, at most `max` characters of `describe`.
    pub summary: String,
    /// The start of it, formatted: at most `PEEK_LINES` lines.
    pub peek: Vec<String>,
    /// The peek reads best in a monospace font (code, markup, JSON).
    pub mono: bool,
}

/// What `text` is and how it shows; the summary is at most `max` characters.
pub fn describe(text: &str, max: usize) -> Shown {
    let text = cut(text, LOOK);
    let trimmed = text.trim();
    if let Some(kind) = markup_kind(trimmed) {
        let words = markup_text(trimmed);
        let root = root_name(trimmed);
        let gist = match (kind, title(trimmed), root) {
            (Kind::Html, Some(title), _) => title,
            (Kind::Xml, _, Some(root)) => format!("<{root}> {words}"),
            _ if !words.is_empty() => words,
            _ => "Markup".to_string(),
        };
        return Shown { kind, summary: one_line(&gist, max), peek: pretty_markup(trimmed), mono: true };
    }
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed)
    {
        let compact = value.to_string();
        let pretty = serde_json::to_string_pretty(&value).unwrap_or(compact.clone());
        return Shown { kind: Kind::Json, summary: one_line(&compact, max), peek: lines(&pretty), mono: true };
    }
    // Structured text first: compact JSON has no spaces and mixes letters, digits and symbols.
    if is_secret(trimmed) {
        let dots = "•".repeat(trimmed.chars().count().clamp(8, 16));
        return Shown { kind: Kind::Secret, summary: dots.clone(), peek: vec![dots], mono: false };
    }
    if let Some(masked) = mask_assignment(trimmed) {
        return Shown { kind: Kind::Secret, summary: one_line(&masked, max), peek: vec![masked], mono: true };
    }
    if is_link(trimmed) {
        return Shown { kind: Kind::Link, summary: one_line(trimmed, max), peek: vec![shorten(trimmed)], mono: false };
    }
    let code = looks_like_code(trimmed);
    Shown {
        kind: if code { Kind::Code } else { Kind::Text },
        summary: one_line(trimmed, max),
        peek: lines(text.trim_matches('\n')),
        mono: code,
    }
}

/// At most `max` bytes of `text`, cut at a character boundary.
fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `text` on one line, at most `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        if line.chars().count() > max {
            break;
        }
    }
    if line.chars().count() > max { line.chars().take(max).chain(std::iter::once('…')).collect() } else { line }
}

fn shorten(line: &str) -> String {
    if line.chars().count() > PEEK_WIDTH { line.chars().take(PEEK_WIDTH).chain(std::iter::once('…')).collect() } else { line.to_string() }
}

/// The first lines of `text`, tabs as spaces, each cut short; "…" when there's more.
fn lines(text: &str) -> Vec<String> {
    let mut out: Vec<String> = text.lines().take(PEEK_LINES).map(|l| shorten(&l.trim_end().replace('\t', "    "))).collect();
    if text.lines().nth(PEEK_LINES).is_some() {
        out.pop();
        out.push("…".into());
    }
    out
}

/// A password, a token or a key: one word, no spaces, mixing letters with digits and symbols, or
/// shaped like a known token, or a private key block. Links, paths, addresses, numbers, plain
/// words, hashes and ids are not.
pub fn is_secret(text: &str) -> bool {
    if text.contains("-----BEGIN") && text.contains("PRIVATE KEY") {
        return true;
    }
    let n = text.chars().count();
    if !(8..=200).contains(&n) || text.chars().any(char::is_whitespace) {
        return false;
    }
    const TOKENS: [&str; 10] = ["ghp_", "gho_", "ghs_", "github_pat_", "glpat-", "xoxb-", "xoxp-", "sk-", "AKIA", "AIza"];
    if TOKENS.iter().any(|p| text.starts_with(p)) {
        return true;
    }
    // A JSON web token: three base64url parts.
    let parts: Vec<&str> = text.split('.').collect();
    if text.starts_with("eyJ") && parts.len() == 3 && parts.iter().all(|p| p.len() >= 4) {
        return true;
    }
    if text.contains("://") || text.contains('@') && text.contains('.') && !text.contains(':') {
        return false;
    }
    if text.starts_with('/') || text.starts_with("~/") || text.starts_with("./") {
        return false;
    }
    let is_hex = |s: &str| s.chars().all(|c| c.is_ascii_hexdigit());
    // Hashes and UUIDs.
    if is_hex(text) || (text.len() == 36 && text.split('-').map(str::len).eq([8, 4, 4, 4, 12]) && is_hex(&text.replace('-', ""))) {
        return false;
    }
    // Symbols that join words (versions, names, paths) don't make a password; others do.
    let class = |c: char| match c {
        c if c.is_lowercase() => 0,
        c if c.is_uppercase() => 1,
        c if c.is_ascii_digit() => 2,
        c if "_-./:+".contains(c) => 3,
        _ => 4,
    };
    let has = |k: u8| text.chars().any(|c| class(c) == k);
    let (lower, upper, digit, symbol) = (has(0), has(1), has(2), has(4));
    if !(lower || upper) || [lower, upper, digit, symbol].iter().filter(|c| **c).count() < 3 {
        return false;
    }
    // Words in CamelCase with a number (`Base64Encoder`, `MyClass2`) come in runs of a class;
    // random strings change class almost every character (runs of 1.5 on average at most).
    let chars: Vec<u8> = text.chars().map(class).collect();
    let runs = 1 + chars.windows(2).filter(|w| w[0] != w[1]).count();
    symbol || runs * 3 >= n * 2
}

/// A line that sets a password, token or key (`PASSWORD=…`, `api_key: …`), with the value as dots.
fn mask_assignment(text: &str) -> Option<String> {
    if text.contains('\n') || text.chars().count() > 200 {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    const KEYS: [&str; 7] = ["password", "passwd", "secret", "token", "api_key", "apikey", "private_key"];
    let key_end = KEYS.iter().filter_map(|k| lower.find(k).map(|i| i + k.len())).min()?;
    let after = &text[key_end..];
    let sep = after.find(['=', ':'])?;
    // Only the key's own name may sit between it and the `=` (`PASSWORD_HASH=`), no spaces.
    if after[..sep].trim().contains(' ') {
        return None;
    }
    let value_start = key_end + sep + 1;
    let value = text[value_start..].trim();
    if value.is_empty() {
        return None;
    }
    let dots = "•".repeat(value.chars().count().clamp(8, 16));
    Some(format!("{} {dots}", text[..value_start].trim_end()))
}

fn is_link(text: &str) -> bool {
    !text.contains(char::is_whitespace)
        && ["http://", "https://", "ftp://", "file://", "mailto:", "www."].iter().any(|p| text.starts_with(p))
}

/// Several lines with the marks of code: braces, semicolons, indentation, `=>`, `fn `, `def `…
fn looks_like_code(text: &str) -> bool {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.len() < 2 {
        return false;
    }
    let marks = lines
        .iter()
        .filter(|l| {
            let t = l.trim_end();
            t.ends_with('{') || t.ends_with('}') || t.ends_with(';') || t.ends_with(':') || l.starts_with("    ") || l.starts_with('\t')
                || t.contains("=>") || t.contains("->") || t.contains(" = ")
        })
        .count();
    marks * 2 >= lines.len()
}

/// HTML or another markup, by its start.
fn markup_kind(text: &str) -> Option<Kind> {
    if !text.starts_with('<') || !text.contains('>') {
        return None;
    }
    let head: String = text.chars().take(400).collect::<String>().to_ascii_lowercase();
    if head.starts_with("<?xml") && !head.contains("<html") {
        return Some(Kind::Xml);
    }
    const HTML: [&str; 16] = [
        "<!doctype html", "<html", "<head", "<body", "<meta", "<div", "<span", "<p>", "<p ", "<a ", "<table", "<ul", "<br", "<style",
        "<script", "<!--[if",
    ];
    if HTML.iter().any(|t| head.contains(t)) {
        return Some(Kind::Html);
    }
    // Any other element: `<name …>`.
    let name_start = text[1..].chars().next().is_some_and(|c| c.is_alphabetic() || c == '!' || c == '?');
    name_start.then_some(Kind::Xml)
}

/// The text of an HTML `<title>`.
fn title(markup: &str) -> Option<String> {
    let lower = markup.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let open_end = start + lower[start..].find('>')? + 1;
    let end = open_end + lower[open_end..].find("</title")?;
    let title = decode(markup[open_end..end].trim());
    (!title.is_empty()).then_some(title)
}

/// The name of the first element.
fn root_name(markup: &str) -> Option<String> {
    tokens(markup).into_iter().find_map(|t| match t {
        Token::Open { name, .. } => Some(name),
        _ => None,
    })
}

/// What a person reads in the markup: its text, without tags, comments, scripts and styles.
fn markup_text(markup: &str) -> String {
    let mut out = String::new();
    let mut hidden = 0usize;
    for token in tokens(markup) {
        match token {
            Token::Open { name, closed, .. } if !closed && HIDDEN.contains(&name.to_ascii_lowercase().as_str()) => hidden += 1,
            Token::Close(name) if HIDDEN.contains(&name.to_ascii_lowercase().as_str()) => hidden = hidden.saturating_sub(1),
            Token::Text(text) if hidden == 0 => {
                out.push(' ');
                out.push_str(&decode(&text));
            }
            _ => {}
        }
    }
    one_line(&out, LOOK)
}

/// Elements whose content isn't read (or is noise in a peek).
const HIDDEN: [&str; 5] = ["script", "style", "head", "xml", "template"];
/// HTML elements that never have content.
const VOID: [&str; 14] = ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

#[derive(Debug, PartialEq)]
enum Token {
    /// `<name …>` (`closed`: `<name … />`, or a void element), as written.
    Open { name: String, raw: String, closed: bool },
    Close(String),
    Text(String),
    /// A comment, a declaration, a processing instruction, as written.
    Other(String),
}

/// The markup as tags and the text between them.
fn tokens(markup: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut rest = markup;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            out.push(Token::Text(rest.to_string()));
            break;
        };
        if lt > 0 {
            out.push(Token::Text(rest[..lt].to_string()));
        }
        rest = &rest[lt..];
        if rest.starts_with("<!--") {
            let end = rest.find("-->").map_or(rest.len(), |i| i + 3);
            out.push(Token::Other(rest[..end].to_string()));
            rest = &rest[end..];
            continue;
        }
        let Some(gt) = rest.find('>') else {
            out.push(Token::Text(rest.to_string()));
            break;
        };
        let raw = &rest[..=gt];
        rest = &rest[gt + 1..];
        let inner = raw[1..raw.len() - 1].trim();
        if let Some(name) = inner.strip_prefix('/') {
            out.push(Token::Close(name.trim().to_string()));
        } else if inner.starts_with('!') || inner.starts_with('?') {
            out.push(Token::Other(raw.to_string()));
        } else {
            let name: String = inner.chars().take_while(|c| !c.is_whitespace() && *c != '/').collect();
            let closed = inner.ends_with('/') || VOID.contains(&name.to_ascii_lowercase().as_str());
            out.push(Token::Open { name, raw: raw.to_string(), closed });
        }
    }
    out
}

/// The markup one tag or text per line, indented by depth, scripts and styles folded.
fn pretty_markup(markup: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut depth = 0usize;
    let mut folded: Option<String> = None;
    let push = |out: &mut Vec<String>, depth: usize, line: &str| out.push(shorten(&format!("{}{}", "  ".repeat(depth.min(12)), line)));
    for token in tokens(markup) {
        if out.len() > PEEK_LINES {
            break;
        }
        if let Some(name) = &folded {
            if matches!(&token, Token::Close(close) if close.eq_ignore_ascii_case(name)) {
                folded = None;
            }
            continue;
        }
        match token {
            Token::Open { name, raw, closed } => {
                let raw = one_line(&raw, PEEK_WIDTH);
                if !closed && matches!(name.to_ascii_lowercase().as_str(), "script" | "style") {
                    push(&mut out, depth, &format!("{raw}…</{name}>"));
                    folded = Some(name);
                } else {
                    push(&mut out, depth, &raw);
                    if !closed {
                        depth += 1;
                    }
                }
            }
            Token::Close(name) => {
                depth = depth.saturating_sub(1);
                push(&mut out, depth, &format!("</{name}>"));
            }
            Token::Text(text) => {
                let text = one_line(&text, PEEK_WIDTH);
                if !text.is_empty() {
                    push(&mut out, depth, &text);
                }
            }
            Token::Other(raw) => push(&mut out, depth, &one_line(&raw, PEEK_WIDTH)),
        }
    }
    if out.len() > PEEK_LINES {
        out.truncate(PEEK_LINES - 1);
        out.push("…".into());
    }
    out
}

/// Character references decoded: the named ones that matter, and numeric ones.
fn decode(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest[..rest.len().min(12)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..semi];
        let ch = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_and_tokens_are_hidden() {
        for secret in ["hunter2Ab!", "Tr0ub4dor&3", "q8Fz2LmN0pRt", "ghp_abcdefghijklmnopqrstuvwxyz0123456789", "sk-proj-abc123DEF", "eyJhbGciOi.eyJzdWIiOiIx.SflKxwRJSM"] {
            assert!(is_secret(secret), "{secret}");
            let shown = describe(secret, 80);
            assert_eq!(shown.kind, Kind::Secret);
            assert!(!shown.summary.contains(&secret[..4]) && shown.peek.iter().all(|l| !l.contains(&secret[..4])));
        }
        for plain in [
            "hello",
            "hello world, how are you",
            "https://example.com/a?b=1",
            "someone@example.com",
            "/home/t44k/code",
            "3f2a9c0d1e4b5a6978",
            "550e8400-e29b-41d4-a716-446655440000",
            "snake_case_name",
            "Cargo.toml",
            "123456789",
            "2026-11-30",
            "v1.2.3-beta4",
            "aarch64-linux-gnu",
            "Base64Encoder",
            "MyClass2",
        ] {
            assert!(!is_secret(plain), "{plain}");
        }
    }

    #[test]
    fn assignments_keep_the_key_and_hide_the_value() {
        let shown = describe("export API_KEY=abc123", 80);
        assert_eq!(shown.kind, Kind::Secret);
        assert_eq!(shown.summary, "export API_KEY= ••••••••");
        assert_eq!(describe("password: correct horse battery staple", 80).summary, "password: ••••••••••••••••");
        assert_eq!(describe("the token is in the drawer", 80).kind, Kind::Text);
    }

    #[test]
    fn html_reads_as_its_text_and_peeks_indented() {
        let html = "<!DOCTYPE html><html><head><title>Jamail &amp; friends</title><style>p{color:red}</style></head>\
                    <body><div class=\"x\"><p>Hello <b>there</b></p><br></div></body></html>";
        let shown = describe(html, 80);
        assert_eq!(shown.kind, Kind::Html);
        assert_eq!(shown.summary, "Jamail & friends");
        assert!(shown.mono);
        assert_eq!(shown.peek[0], "<!DOCTYPE html>");
        assert_eq!(shown.peek[1], "<html>");
        assert_eq!(shown.peek[2], "  <head>");
        assert!(shown.peek.iter().any(|l| l == "    <style>…</style>"), "{:?}", shown.peek);
        assert!(shown.peek.iter().all(|l| !l.contains("color:red")));
        // Without a title: the text.
        let shown = describe("<div><p>Hello &lt;world&gt;</p></div>", 80);
        assert_eq!(shown.summary, "Hello <world>");
        assert_eq!(shown.peek, vec!["<div>", "  <p>", "    Hello &lt;world&gt;", "  </p>", "</div>"]);
    }

    #[test]
    fn xml_and_json_are_recognised() {
        let xml = "<?xml version=\"1.0\"?><o:OfficeDocumentSettings><o:AllowPNG/><o:PixelsPerInch>96</o:PixelsPerInch></o:OfficeDocumentSettings>";
        let shown = describe(xml, 80);
        assert_eq!(shown.kind, Kind::Xml);
        assert_eq!(shown.summary, "<o:OfficeDocumentSettings> 96");
        assert!(shown.peek.iter().any(|l| l == "  </o:PixelsPerInch>"), "{:?}", shown.peek);
        assert_eq!(shown.peek[1], "<o:OfficeDocumentSettings>");
        assert_eq!(shown.peek[2], "  <o:AllowPNG/>");
        let shown = describe(r#"{"name":"lebedia","tags":["wm","rust"],"v":3}"#, 80);
        assert_eq!(shown.kind, Kind::Json);
        assert_eq!(shown.peek[0], "{");
        assert_eq!(shown.peek[1], "  \"name\": \"lebedia\",");
        assert_eq!(describe("[not json", 80).kind, Kind::Text);
    }

    #[test]
    fn links_code_and_text() {
        assert_eq!(describe("https://example.com/x", 80).kind, Kind::Link);
        let code = "fn main() {\n    println!(\"hi\");\n}\n";
        let shown = describe(code, 80);
        assert_eq!(shown.kind, Kind::Code);
        assert_eq!(shown.peek, vec!["fn main() {", "    println!(\"hi\");", "}"]);
        let prose = describe("Dear all,\nthe meeting moved to Friday.\nThanks", 80);
        assert_eq!(prose.kind, Kind::Text);
        assert_eq!(prose.summary, "Dear all, the meeting moved to Friday. Thanks");
        let long: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        let shown = describe(&long, 80);
        assert_eq!(shown.peek.len(), PEEK_LINES);
        assert_eq!(shown.peek.last().unwrap(), "…");
    }

    #[test]
    fn entities_decode() {
        assert_eq!(decode("a &amp; b &#65;&#x42; &unknown; & c"), "a & b AB &unknown; & c");
    }
}
