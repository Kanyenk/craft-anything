//! Visible text of an HTML page, used by the web replay to compare the text a person sees.
//!
//! A tolerant scanner for browser-serialized HTML, not a full HTML5 parser: comments, scripts,
//! styles, titles, hidden elements and tags are left out, block tags break lines, named and
//! numeric entities are decoded once, and whitespace is collapsed. `aria-hidden` text stays
//! because it is still on screen.

/// Collapse runs of whitespace into one space and trim the line.
fn normalize_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "br"
            | "button"
            | "canvas"
            | "caption"
            | "dd"
            | "details"
            | "dialog"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "label"
            | "legend"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "option"
            | "p"
            | "plaintext"
            | "pre"
            | "section"
            | "select"
            | "summary"
            | "table"
            | "td"
            | "textarea"
            | "th"
            | "tr"
            | "ul"
            | "xmp"
    )
}

fn void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Elements whose text a browser never renders.
fn hidden_raw_tag(tag: &str) -> bool {
    matches!(tag, "script" | "style" | "title" | "noscript" | "iframe" | "noembed" | "noframes")
}

/// Elements whose text is rendered but not parsed as tags.
fn visible_raw_tag(tag: &str) -> bool {
    matches!(tag, "textarea" | "xmp")
}

/// Container elements whose content a browser does not render.
fn hidden_container_tag(tag: &str) -> bool {
    matches!(tag, "head" | "template" | "datalist" | "canvas")
}

/// Elements allowed inside `<head>`, where a browser keeps hiding text.
fn head_content_tag(tag: &str) -> bool {
    matches!(tag, "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "noscript" | "script" | "style" | "template" | "title")
}

fn strip_css_comments(style: &str) -> String {
    let mut out = String::with_capacity(style.len());
    let mut rest = style;
    while let Some(at) = rest.find("/*") {
        out.push_str(&rest[..at]);
        rest = &rest[at + 2..];
        match rest.find("*/") {
            Some(end) => rest = &rest[end + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

#[derive(Default)]
struct StyleInfo {
    hides: bool,
    /// A valid non-`none` display declaration overrides the closed-`<dialog>` default.
    display_override: bool,
}

fn display_keyword(value: &str) -> Option<bool> {
    match value {
        "none" => Some(true),
        "block"
        | "inline"
        | "inline-block"
        | "flex"
        | "inline-flex"
        | "grid"
        | "inline-grid"
        | "contents"
        | "flow-root"
        | "list-item"
        | "table"
        | "inline-table"
        | "table-row"
        | "table-cell"
        | "table-row-group"
        | "table-header-group"
        | "table-footer-group"
        | "table-column"
        | "table-column-group"
        | "table-caption"
        | "ruby"
        | "ruby-base"
        | "ruby-text"
        | "ruby-base-container"
        | "ruby-text-container" => Some(false),
        _ => None,
    }
}

/// Whether an inline `style` hides the element: `display: none`, `visibility: hidden|collapse`
/// or `content-visibility: hidden`. A later valid declaration of the same property wins; an
/// invalid value is ignored, so `display: none; display: bogus` stays hidden.
fn style_hides(style: &str) -> StyleInfo {
    let cleaned = strip_css_comments(style);
    let mut info = StyleInfo::default();
    let mut display_none = false;
    let mut visibility_hidden = false;
    let mut content_hidden = false;
    for declaration in cleaned.split(';') {
        let Some((property, value)) = declaration.split_once(':') else { continue };
        let property = property.trim().to_ascii_lowercase();
        let value = value.split('!').next().unwrap_or_default().trim().to_ascii_lowercase();
        match property.as_str() {
            "display" => {
                if let Some(is_none) = display_keyword(&value) {
                    display_none = is_none;
                    info.display_override = !is_none;
                }
            }
            "visibility" => match value.as_str() {
                "hidden" | "collapse" => visibility_hidden = true,
                "visible" => visibility_hidden = false,
                _ => {}
            },
            "content-visibility" => match value.as_str() {
                "hidden" => content_hidden = true,
                "visible" | "auto" => content_hidden = false,
                _ => {}
            },
            _ => {}
        }
    }
    info.hides = display_none || visibility_hidden || content_hidden;
    info
}

/// One open element on the visibility stack.
struct Frame {
    name: String,
    /// This element hides its text (hidden attribute, hidden style, or a hidden element kind).
    hidden: bool,
    /// Hidden by an explicit `hidden` attribute or style, regardless of its element kind.
    markup_hidden: bool,
    /// A `<details>` without `open`: its direct first `<summary>` stays visible.
    closed_details: bool,
    summary_used: bool,
    /// Index of the closed `<details>` frame a `<summary>` makes visible.
    exempts_details: Option<usize>,
}

/// True when the text at this point is hidden by an open element.
fn is_hidden(stack: &[Frame]) -> bool {
    stack.iter().enumerate().any(|(i, f)| f.hidden && !stack[i + 1..].iter().any(|g| g.exempts_details == Some(i)))
}

#[derive(Default)]
struct TagFlags {
    hidden: bool,
    style_hidden: bool,
    display_override: bool,
    open: bool,
}

/// Parse a start or end tag at `start` (the first byte of its name). Returns the lower-case name,
/// its flags (start tags only), and the offset after `>`. An incomplete tag at the end of the
/// input returns `None`.
fn scan_tag(html: &str, start: usize, collect: bool) -> Option<(String, TagFlags, usize)> {
    let bytes = html.as_bytes();
    let mut i = start;
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'/' | b'>') {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let name = html.get(start..i)?.to_ascii_lowercase();
    let mut flags = TagFlags::default();
    let mut seen_style = false;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        match bytes[i] {
            b'>' => return Some((name, flags, i + 1)),
            b'/' => {
                if bytes.get(i + 1) == Some(&b'>') {
                    return Some((name, flags, i + 2));
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let attr_name = &html[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let mut value = None;
        if bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            match bytes[i] {
                quote @ (b'"' | b'\'') => {
                    i += 1;
                    let value_start = i;
                    while i < bytes.len() && bytes[i] != quote {
                        i += 1;
                    }
                    if i >= bytes.len() {
                        return None;
                    }
                    value = Some(&html[value_start..i]);
                    i += 1;
                }
                b'>' => value = Some(""),
                _ => {
                    let value_start = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    if i >= bytes.len() {
                        return None;
                    }
                    value = Some(&html[value_start..i]);
                }
            }
        }
        if collect {
            if attr_name.eq_ignore_ascii_case("hidden") {
                flags.hidden = true;
            } else if attr_name.eq_ignore_ascii_case("open") {
                flags.open = true;
            } else if attr_name.eq_ignore_ascii_case("style") && !seen_style {
                seen_style = true;
                let info = value.map(|v| style_hides(&decode_entities(v))).unwrap_or_default();
                flags.style_hidden = info.hides;
                flags.display_override = info.display_override;
            }
        }
    }
}

/// Find the matching end tag of a raw-text element. Lookalike names such as `</titles>` do not
/// match. Returns the content end and the offset after the end tag, or `None` at the input's end.
fn find_closing_tag(html: &str, from: usize, name: &str) -> Option<(usize, usize)> {
    let mut search = from;
    while search < html.len() {
        let at = search + html[search..].find("</")?;
        let after_slash = at + 2;
        let name_matches = html.get(after_slash..).and_then(|rest| rest.as_bytes().get(..name.len())).is_some_and(|b| b.eq_ignore_ascii_case(name.as_bytes()));
        let boundary = html.as_bytes().get(after_slash + name.len()).copied();
        if name_matches && boundary.is_some_and(|c| c.is_ascii_whitespace() || matches!(c, b'/' | b'>')) {
            if let Some((_, _, end)) = scan_tag(html, after_slash, false) {
                return Some((at, end));
            }
            return None;
        }
        search = after_slash;
    }
    None
}

/// Close elements whose end tag HTML lets the next sibling start tag leave out.
fn close_optional(stack: &mut Vec<Frame>, tag: &str) {
    let closes_p = matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "details"
            | "dialog"
            | "div"
            | "dl"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hgroup"
            | "hr"
            | "main"
            | "menu"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "ul"
    );
    let target = if closes_p {
        stack.iter().rposition(|f| f.name == "p")
    } else if tag == "li" {
        stack.iter().rposition(|f| f.name == "li")
    } else if matches!(tag, "dt" | "dd") {
        stack.iter().rposition(|f| matches!(f.name.as_str(), "dt" | "dd"))
    } else if tag == "option" {
        stack.iter().rposition(|f| f.name == "option")
    } else if tag == "optgroup" {
        stack.iter().rposition(|f| matches!(f.name.as_str(), "option" | "optgroup"))
    } else if tag == "tr" {
        stack.iter().rposition(|f| f.name == "tr")
    } else if matches!(tag, "tbody" | "tfoot" | "thead") {
        stack.iter().rposition(|f| matches!(f.name.as_str(), "td" | "th" | "tr" | "tbody" | "tfoot" | "thead"))
    } else if matches!(tag, "td" | "th") {
        stack.iter().rposition(|f| matches!(f.name.as_str(), "td" | "th"))
    } else {
        None
    };
    let Some(idx) = target else { return };
    // Do not close an outer element of the same kind across a nested container.
    let nested = match tag {
        "li" => stack[idx + 1..].iter().any(|f| matches!(f.name.as_str(), "ul" | "ol")),
        "dt" | "dd" => stack[idx + 1..].iter().any(|f| f.name == "dl"),
        _ => false,
    };
    if !nested {
        stack.truncate(idx);
    }
}

/// The end of a comment, measured from just after `<!--`.
fn comment_end(rest: &str) -> usize {
    if rest.starts_with('>') {
        return 1;
    }
    if rest.starts_with("->") {
        return 2;
    }
    rest.match_indices('>')
        .find_map(|(i, _)| {
            let before = &rest[..i];
            (before.ends_with("--") || before.ends_with("--!")).then_some(i + 1)
        })
        .unwrap_or(rest.len())
}

/// Skip a bogus comment or declaration, through its first `>`.
fn skip_bogus(html: &str, from: usize) -> usize {
    html[from..].find('>').map_or(html.len(), |i| from + i + 1)
}

struct HtmlText<'a> {
    html: &'a str,
    raw: String,
    stack: Vec<Frame>,
}

impl<'a> HtmlText<'a> {
    fn hidden(&self) -> bool {
        is_hidden(&self.stack)
    }

    /// Append raw text whose character references must stay literal: the final decode step
    /// must not touch `<xmp>` and `<plaintext>` content.
    fn push_literal(&mut self, text: &str) {
        for (i, part) in text.split('&').enumerate() {
            if i > 0 {
                self.raw.push_str("&amp;");
            }
            self.raw.push_str(part);
        }
    }

    fn push_text(&mut self, text: &str) {
        // Text directly inside <head> closes the head, as a browser does.
        if self.stack.last().is_some_and(|f| f.name == "head")
            && text.chars().any(|c| !c.is_whitespace())
            && let Some(idx) = self.stack.iter().rposition(|f| f.name == "head")
        {
            self.stack.truncate(idx);
        }
        if !self.hidden() {
            self.raw.push_str(text);
        }
    }

    fn start_tag(&mut self, name: &str, flags: &TagFlags, end: usize) -> usize {
        let html = self.html;
        if !head_content_tag(name)
            && let Some(idx) = self.stack.iter().rposition(|f| f.name == "head")
        {
            self.stack.truncate(idx);
        }
        if self.stack.last().is_some_and(|f| f.name == "summary") && block_tag(name) && !matches!(name, "button" | "label" | "option" | "select" | "textarea") {
            self.stack.pop();
        }
        close_optional(&mut self.stack, name);
        if hidden_raw_tag(name) {
            return find_closing_tag(html, end, name).map_or(html.len(), |(_, after)| after);
        }
        let own_hidden = flags.hidden
            || flags.style_hidden
            || hidden_container_tag(name)
            || (name == "dialog" && !flags.open && !flags.display_override)
            || (name == "details" && !flags.open);
        let markup_hidden = flags.hidden || flags.style_hidden;
        if name == "plaintext" {
            if !self.hidden() && !own_hidden {
                if block_tag(name) {
                    self.raw.push('\n');
                }
                self.push_literal(&html[end..]);
            }
            return html.len();
        }
        if visible_raw_tag(name) {
            let (content_end, next) = match find_closing_tag(html, end, name) {
                Some((start, after)) => (start, after),
                None => (html.len(), html.len()),
            };
            if !self.hidden() && !own_hidden {
                if block_tag(name) {
                    self.raw.push('\n');
                }
                if name == "xmp" {
                    self.push_literal(&html[end..content_end]);
                } else {
                    self.raw.push_str(&html[end..content_end]);
                }
                if block_tag(name) {
                    self.raw.push('\n');
                }
            }
            return next;
        }
        let closed_details = name == "details" && !flags.open;
        let mut exempts = None;
        if name == "summary"
            && let Some(idx) = self.stack.len().checked_sub(1)
            && self.stack[idx].closed_details
            && !self.stack[idx].markup_hidden
            && !self.stack[idx].summary_used
        {
            self.stack[idx].summary_used = true;
            exempts = Some(idx);
        }
        if !void_tag(name) {
            self.stack.push(Frame { name: name.to_string(), hidden: own_hidden, markup_hidden, closed_details, summary_used: false, exempts_details: exempts });
        }
        if block_tag(name) && !own_hidden && !self.hidden() {
            self.raw.push('\n');
        }
        end
    }

    fn end_tag(&mut self, name: &str) {
        let was_hidden = self.hidden();
        let Some(idx) = self.stack.iter().rposition(|f| f.name == name) else { return };
        if !was_hidden && block_tag(name) {
            self.raw.push('\n');
        }
        self.stack.truncate(idx);
    }

    fn parse(mut self) -> String {
        let html = self.html;
        let mut pos = 0;
        while pos < html.len() {
            let Some(rel) = html[pos..].find('<') else {
                self.push_text(&html[pos..]);
                break;
            };
            let at = pos + rel;
            if at > pos {
                self.push_text(&html[pos..at]);
            }
            let rest = &html[at + 1..];
            let Some(&first) = rest.as_bytes().first() else { break };
            match first {
                b'!' => {
                    let markup = &html[at + 2..];
                    if let Some(comment) = markup.strip_prefix("--") {
                        pos = at + 4 + comment_end(comment);
                    } else {
                        pos = skip_bogus(html, at + 1);
                    }
                }
                b'?' => pos = skip_bogus(html, at + 1),
                b'/' => match rest.as_bytes().get(1).copied() {
                    Some(c) if c.is_ascii_alphabetic() => match scan_tag(html, at + 2, false) {
                        Some((name, _, end)) => {
                            self.end_tag(&name);
                            pos = end;
                        }
                        None => break,
                    },
                    None => break,
                    Some(_) => pos = skip_bogus(html, at + 1),
                },
                c if c.is_ascii_alphabetic() => match scan_tag(html, at + 1, true) {
                    Some((name, flags, end)) => pos = self.start_tag(&name, &flags, end),
                    None => break,
                },
                _ => {
                    self.push_text("<");
                    pos = at + 1;
                }
            }
        }
        self.raw
    }
}

/// HTML 4 named character references plus `apos` and the upper-case legacy aliases.
const NAMED_ENTITIES: &[(&str, char)] = &[
    ("AElig", '\u{c6}'),
    ("AMP", '\u{26}'),
    ("Aacute", '\u{c1}'),
    ("Acirc", '\u{c2}'),
    ("Agrave", '\u{c0}'),
    ("Alpha", '\u{391}'),
    ("Aring", '\u{c5}'),
    ("Atilde", '\u{c3}'),
    ("Auml", '\u{c4}'),
    ("Beta", '\u{392}'),
    ("COPY", '\u{a9}'),
    ("Ccedil", '\u{c7}'),
    ("Chi", '\u{3a7}'),
    ("Dagger", '\u{2021}'),
    ("Delta", '\u{394}'),
    ("ETH", '\u{d0}'),
    ("Eacute", '\u{c9}'),
    ("Ecirc", '\u{ca}'),
    ("Egrave", '\u{c8}'),
    ("Epsilon", '\u{395}'),
    ("Eta", '\u{397}'),
    ("Euml", '\u{cb}'),
    ("GT", '\u{3e}'),
    ("Gamma", '\u{393}'),
    ("Iacute", '\u{cd}'),
    ("Icirc", '\u{ce}'),
    ("Igrave", '\u{cc}'),
    ("Iota", '\u{399}'),
    ("Iuml", '\u{cf}'),
    ("Kappa", '\u{39a}'),
    ("LT", '\u{3c}'),
    ("Lambda", '\u{39b}'),
    ("Mu", '\u{39c}'),
    ("Ntilde", '\u{d1}'),
    ("Nu", '\u{39d}'),
    ("OElig", '\u{152}'),
    ("Oacute", '\u{d3}'),
    ("Ocirc", '\u{d4}'),
    ("Ograve", '\u{d2}'),
    ("Omega", '\u{3a9}'),
    ("Omicron", '\u{39f}'),
    ("Oslash", '\u{d8}'),
    ("Otilde", '\u{d5}'),
    ("Ouml", '\u{d6}'),
    ("Phi", '\u{3a6}'),
    ("Pi", '\u{3a0}'),
    ("Prime", '\u{2033}'),
    ("Psi", '\u{3a8}'),
    ("QUOT", '\u{22}'),
    ("REG", '\u{ae}'),
    ("Rho", '\u{3a1}'),
    ("Scaron", '\u{160}'),
    ("Sigma", '\u{3a3}'),
    ("THORN", '\u{de}'),
    ("Tau", '\u{3a4}'),
    ("Theta", '\u{398}'),
    ("Uacute", '\u{da}'),
    ("Ucirc", '\u{db}'),
    ("Ugrave", '\u{d9}'),
    ("Upsilon", '\u{3a5}'),
    ("Uuml", '\u{dc}'),
    ("Xi", '\u{39e}'),
    ("Yacute", '\u{dd}'),
    ("Yuml", '\u{178}'),
    ("Zeta", '\u{396}'),
    ("aacute", '\u{e1}'),
    ("acirc", '\u{e2}'),
    ("acute", '\u{b4}'),
    ("aelig", '\u{e6}'),
    ("agrave", '\u{e0}'),
    ("alefsym", '\u{2135}'),
    ("alpha", '\u{3b1}'),
    ("amp", '\u{26}'),
    ("and", '\u{2227}'),
    ("ang", '\u{2220}'),
    ("apos", '\u{27}'),
    ("aring", '\u{e5}'),
    ("asymp", '\u{2248}'),
    ("atilde", '\u{e3}'),
    ("auml", '\u{e4}'),
    ("bdquo", '\u{201e}'),
    ("beta", '\u{3b2}'),
    ("brvbar", '\u{a6}'),
    ("bull", '\u{2022}'),
    ("cap", '\u{2229}'),
    ("ccedil", '\u{e7}'),
    ("cedil", '\u{b8}'),
    ("cent", '\u{a2}'),
    ("chi", '\u{3c7}'),
    ("circ", '\u{2c6}'),
    ("clubs", '\u{2663}'),
    ("cong", '\u{2245}'),
    ("copy", '\u{a9}'),
    ("crarr", '\u{21b5}'),
    ("cup", '\u{222a}'),
    ("curren", '\u{a4}'),
    ("dArr", '\u{21d3}'),
    ("dagger", '\u{2020}'),
    ("darr", '\u{2193}'),
    ("deg", '\u{b0}'),
    ("delta", '\u{3b4}'),
    ("diams", '\u{2666}'),
    ("divide", '\u{f7}'),
    ("eacute", '\u{e9}'),
    ("ecirc", '\u{ea}'),
    ("egrave", '\u{e8}'),
    ("empty", '\u{2205}'),
    ("emsp", '\u{2003}'),
    ("ensp", '\u{2002}'),
    ("epsilon", '\u{3b5}'),
    ("equiv", '\u{2261}'),
    ("eta", '\u{3b7}'),
    ("eth", '\u{f0}'),
    ("euml", '\u{eb}'),
    ("euro", '\u{20ac}'),
    ("exist", '\u{2203}'),
    ("fnof", '\u{192}'),
    ("forall", '\u{2200}'),
    ("frac12", '\u{bd}'),
    ("frac14", '\u{bc}'),
    ("frac34", '\u{be}'),
    ("frasl", '\u{2044}'),
    ("gamma", '\u{3b3}'),
    ("ge", '\u{2265}'),
    ("gt", '\u{3e}'),
    ("hArr", '\u{21d4}'),
    ("harr", '\u{2194}'),
    ("hearts", '\u{2665}'),
    ("hellip", '\u{2026}'),
    ("iacute", '\u{ed}'),
    ("icirc", '\u{ee}'),
    ("iexcl", '\u{a1}'),
    ("igrave", '\u{ec}'),
    ("image", '\u{2111}'),
    ("infin", '\u{221e}'),
    ("int", '\u{222b}'),
    ("iota", '\u{3b9}'),
    ("iquest", '\u{bf}'),
    ("isin", '\u{2208}'),
    ("iuml", '\u{ef}'),
    ("kappa", '\u{3ba}'),
    ("lArr", '\u{21d0}'),
    ("lambda", '\u{3bb}'),
    ("lang", '\u{2329}'),
    ("laquo", '\u{ab}'),
    ("larr", '\u{2190}'),
    ("lceil", '\u{2308}'),
    ("ldquo", '\u{201c}'),
    ("le", '\u{2264}'),
    ("lfloor", '\u{230a}'),
    ("lowast", '\u{2217}'),
    ("loz", '\u{25ca}'),
    ("lrm", '\u{200e}'),
    ("lsaquo", '\u{2039}'),
    ("lsquo", '\u{2018}'),
    ("lt", '\u{3c}'),
    ("macr", '\u{af}'),
    ("mdash", '\u{2014}'),
    ("micro", '\u{b5}'),
    ("middot", '\u{b7}'),
    ("minus", '\u{2212}'),
    ("mu", '\u{3bc}'),
    ("nabla", '\u{2207}'),
    ("nbsp", '\u{a0}'),
    ("ndash", '\u{2013}'),
    ("ne", '\u{2260}'),
    ("ni", '\u{220b}'),
    ("not", '\u{ac}'),
    ("notin", '\u{2209}'),
    ("nsub", '\u{2284}'),
    ("ntilde", '\u{f1}'),
    ("nu", '\u{3bd}'),
    ("oacute", '\u{f3}'),
    ("ocirc", '\u{f4}'),
    ("oelig", '\u{153}'),
    ("ograve", '\u{f2}'),
    ("oline", '\u{203e}'),
    ("omega", '\u{3c9}'),
    ("omicron", '\u{3bf}'),
    ("oplus", '\u{2295}'),
    ("or", '\u{2228}'),
    ("ordf", '\u{aa}'),
    ("ordm", '\u{ba}'),
    ("oslash", '\u{f8}'),
    ("otilde", '\u{f5}'),
    ("otimes", '\u{2297}'),
    ("ouml", '\u{f6}'),
    ("para", '\u{b6}'),
    ("part", '\u{2202}'),
    ("permil", '\u{2030}'),
    ("perp", '\u{22a5}'),
    ("phi", '\u{3c6}'),
    ("pi", '\u{3c0}'),
    ("piv", '\u{3d6}'),
    ("plusmn", '\u{b1}'),
    ("pound", '\u{a3}'),
    ("prime", '\u{2032}'),
    ("prod", '\u{220f}'),
    ("prop", '\u{221d}'),
    ("psi", '\u{3c8}'),
    ("quot", '\u{22}'),
    ("rArr", '\u{21d2}'),
    ("radic", '\u{221a}'),
    ("rang", '\u{232a}'),
    ("raquo", '\u{bb}'),
    ("rarr", '\u{2192}'),
    ("rceil", '\u{2309}'),
    ("rdquo", '\u{201d}'),
    ("real", '\u{211c}'),
    ("reg", '\u{ae}'),
    ("rfloor", '\u{230b}'),
    ("rho", '\u{3c1}'),
    ("rlm", '\u{200f}'),
    ("rsaquo", '\u{203a}'),
    ("rsquo", '\u{2019}'),
    ("sbquo", '\u{201a}'),
    ("scaron", '\u{161}'),
    ("sdot", '\u{22c5}'),
    ("sect", '\u{a7}'),
    ("shy", '\u{ad}'),
    ("sigma", '\u{3c3}'),
    ("sigmaf", '\u{3c2}'),
    ("sim", '\u{223c}'),
    ("spades", '\u{2660}'),
    ("sub", '\u{2282}'),
    ("sube", '\u{2286}'),
    ("sum", '\u{2211}'),
    ("sup", '\u{2283}'),
    ("sup1", '\u{b9}'),
    ("sup2", '\u{b2}'),
    ("sup3", '\u{b3}'),
    ("supe", '\u{2287}'),
    ("szlig", '\u{df}'),
    ("tau", '\u{3c4}'),
    ("there4", '\u{2234}'),
    ("theta", '\u{3b8}'),
    ("thetasym", '\u{3d1}'),
    ("thinsp", '\u{2009}'),
    ("thorn", '\u{fe}'),
    ("tilde", '\u{2dc}'),
    ("times", '\u{d7}'),
    ("trade", '\u{2122}'),
    ("uArr", '\u{21d1}'),
    ("uacute", '\u{fa}'),
    ("uarr", '\u{2191}'),
    ("ucirc", '\u{fb}'),
    ("ugrave", '\u{f9}'),
    ("uml", '\u{a8}'),
    ("upsih", '\u{3d2}'),
    ("upsilon", '\u{3c5}'),
    ("uuml", '\u{fc}'),
    ("weierp", '\u{2118}'),
    ("xi", '\u{3be}'),
    ("yacute", '\u{fd}'),
    ("yen", '\u{a5}'),
    ("yuml", '\u{ff}'),
    ("zeta", '\u{3b6}'),
    ("zwj", '\u{200d}'),
    ("zwnj", '\u{200c}'),
];

fn named_entity(name: &str) -> Option<char> {
    NAMED_ENTITIES.binary_search_by(|(n, _)| (*n).cmp(name)).ok().map(|i| NAMED_ENTITIES[i].1)
}

/// Named references HTML also accepts without a trailing semicolon (the legacy set).
const LEGACY_ENTITIES: &[(&str, char)] = &[
    ("AElig", '\u{c6}'),
    ("AMP", '\u{26}'),
    ("Aacute", '\u{c1}'),
    ("Acirc", '\u{c2}'),
    ("Agrave", '\u{c0}'),
    ("Aring", '\u{c5}'),
    ("Atilde", '\u{c3}'),
    ("Auml", '\u{c4}'),
    ("COPY", '\u{a9}'),
    ("Ccedil", '\u{c7}'),
    ("ETH", '\u{d0}'),
    ("Eacute", '\u{c9}'),
    ("Ecirc", '\u{ca}'),
    ("Egrave", '\u{c8}'),
    ("Euml", '\u{cb}'),
    ("GT", '\u{3e}'),
    ("Iacute", '\u{cd}'),
    ("Icirc", '\u{ce}'),
    ("Igrave", '\u{cc}'),
    ("Iuml", '\u{cf}'),
    ("LT", '\u{3c}'),
    ("Ntilde", '\u{d1}'),
    ("Oacute", '\u{d3}'),
    ("Ocirc", '\u{d4}'),
    ("Ograve", '\u{d2}'),
    ("Oslash", '\u{d8}'),
    ("Otilde", '\u{d5}'),
    ("Ouml", '\u{d6}'),
    ("QUOT", '\u{22}'),
    ("REG", '\u{ae}'),
    ("THORN", '\u{de}'),
    ("Uacute", '\u{da}'),
    ("Ucirc", '\u{db}'),
    ("Ugrave", '\u{d9}'),
    ("Uuml", '\u{dc}'),
    ("Yacute", '\u{dd}'),
    ("aacute", '\u{e1}'),
    ("acirc", '\u{e2}'),
    ("acute", '\u{b4}'),
    ("aelig", '\u{e6}'),
    ("agrave", '\u{e0}'),
    ("amp", '\u{26}'),
    ("aring", '\u{e5}'),
    ("atilde", '\u{e3}'),
    ("auml", '\u{e4}'),
    ("brvbar", '\u{a6}'),
    ("ccedil", '\u{e7}'),
    ("cedil", '\u{b8}'),
    ("cent", '\u{a2}'),
    ("copy", '\u{a9}'),
    ("curren", '\u{a4}'),
    ("deg", '\u{b0}'),
    ("divide", '\u{f7}'),
    ("eacute", '\u{e9}'),
    ("ecirc", '\u{ea}'),
    ("egrave", '\u{e8}'),
    ("eth", '\u{f0}'),
    ("euml", '\u{eb}'),
    ("frac12", '\u{bd}'),
    ("frac14", '\u{bc}'),
    ("frac34", '\u{be}'),
    ("gt", '\u{3e}'),
    ("iacute", '\u{ed}'),
    ("icirc", '\u{ee}'),
    ("iexcl", '\u{a1}'),
    ("igrave", '\u{ec}'),
    ("iquest", '\u{bf}'),
    ("iuml", '\u{ef}'),
    ("laquo", '\u{ab}'),
    ("lt", '\u{3c}'),
    ("macr", '\u{af}'),
    ("micro", '\u{b5}'),
    ("middot", '\u{b7}'),
    ("nbsp", '\u{a0}'),
    ("not", '\u{ac}'),
    ("ntilde", '\u{f1}'),
    ("oacute", '\u{f3}'),
    ("ocirc", '\u{f4}'),
    ("ograve", '\u{f2}'),
    ("ordf", '\u{aa}'),
    ("ordm", '\u{ba}'),
    ("oslash", '\u{f8}'),
    ("otilde", '\u{f5}'),
    ("ouml", '\u{f6}'),
    ("para", '\u{b6}'),
    ("plusmn", '\u{b1}'),
    ("pound", '\u{a3}'),
    ("quot", '\u{22}'),
    ("raquo", '\u{bb}'),
    ("reg", '\u{ae}'),
    ("sect", '\u{a7}'),
    ("shy", '\u{ad}'),
    ("sup1", '\u{b9}'),
    ("sup2", '\u{b2}'),
    ("sup3", '\u{b3}'),
    ("szlig", '\u{df}'),
    ("thorn", '\u{fe}'),
    ("times", '\u{d7}'),
    ("uacute", '\u{fa}'),
    ("ucirc", '\u{fb}'),
    ("ugrave", '\u{f9}'),
    ("uml", '\u{a8}'),
    ("uuml", '\u{fc}'),
    ("yacute", '\u{fd}'),
    ("yen", '\u{a5}'),
    ("yuml", '\u{ff}'),
];

fn legacy_entity(name: &str) -> Option<char> {
    LEGACY_ENTITIES.binary_search_by(|(n, _)| (*n).cmp(name)).ok().map(|i| LEGACY_ENTITIES[i].1)
}

fn numeric_char(value: u64) -> char {
    // HTML maps the numeric C1 references through the Windows-1252 table.
    const C1: [u32; 32] = [
        0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039, 0x152, 0x8d, 0x17d, 0x8f, 0x90, 0x2018, 0x2019, 0x201c,
        0x201d, 0x2022, 0x2013, 0x2014, 0x2dc, 0x2122, 0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
    ];
    if value == 0 || value > 0x10FFFF || (0xD800..=0xDFFF).contains(&value) {
        return '\u{fffd}';
    }
    let value = value as u32;
    let mapped = if (0x80..=0x9F).contains(&value) { C1[(value - 0x80) as usize] } else { value };
    char::from_u32(mapped).unwrap_or('\u{fffd}')
}

/// Decode one character reference at `rest` (just after `&`); returns the character and how many
/// bytes it used.
fn decode_reference(rest: &str) -> Option<(char, usize)> {
    if rest.starts_with('#') {
        let radix: u32 = if matches!(rest.as_bytes().get(1), Some(b'x' | b'X')) { 16 } else { 10 };
        let prefix = if radix == 16 { 2 } else { 1 };
        let digits = rest.get(prefix..)?;
        let count = digits.bytes().take_while(|b| if radix == 16 { b.is_ascii_hexdigit() } else { b.is_ascii_digit() }).count();
        if count == 0 {
            return None;
        }
        let value = u64::from_str_radix(&digits[..count], radix).unwrap_or(u64::MAX);
        let semicolon = usize::from(rest.as_bytes().get(prefix + count) == Some(&b';'));
        return Some((numeric_char(value), prefix + count + semicolon));
    }
    let count = rest.bytes().take_while(u8::is_ascii_alphanumeric).count();
    if count == 0 {
        return None;
    }
    let name = &rest[..count];
    if rest.as_bytes().get(count) == Some(&b';')
        && let Some(ch) = named_entity(name)
    {
        return Some((ch, count + 1));
    }
    // Without a semicolon, or after an unknown full name, the longest legacy prefix wins:
    // `&notit;` becomes `¬it;`, as in a browser.
    (1..=count).rev().find_map(|len| legacy_entity(&rest[..len]).map(|ch| (ch, len)))
}

/// Decode named and numeric character references once. Unknown references stay as written.
fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        match decode_reference(rest) {
            Some((ch, consumed)) => {
                out.push(ch);
                rest = &rest[consumed..];
            }
            None => out.push('&'),
        }
    }
    out.push_str(rest);
    out
}

/// Visible text lines of an HTML document: comments, scripts, styles, titles, hidden elements and
/// tags are left out, block tags break lines, named and numeric entities are decoded once, and
/// whitespace is collapsed. It is a tolerant scanner for browser-serialized HTML, not a full
/// HTML5 parser; `aria-hidden` text stays because it is still on screen.
pub fn html_visible_text(html: &str) -> Vec<String> {
    let raw = HtmlText { html, raw: String::new(), stack: Vec::new() }.parse();
    let decoded = decode_entities(&raw);
    decoded.lines().map(normalize_line).filter(|l| !l.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_text_drops_scripts_and_tags_and_keeps_block_lines() {
        let html = "<html><head><style>p{color:red}</style><script>alert('x')</script></head><body><h1>Hello &amp; welcome</h1><p>One <b>bold</b> line</p><div>Second&nbsp;line</div></body></html>";
        assert_eq!(html_visible_text(html), vec!["Hello & welcome", "One bold line", "Second line"]);
    }

    #[test]
    fn visible_text_skips_hidden_elements_and_closed_details_bodies() {
        let html = concat!(
            "<body><p>Shown <span hidden>secret</span>text</p>",
            "<div hidden><p>Hidden block</p></div>",
            "<p style=\"color:red; display: none !important\">Hidden style</p>",
            "<p style=\"visibility: hidden\">Hidden visibility</p>",
            "<p style=\"display:block\">Shown style</p>",
            "<template><p>Hidden template</p></template>",
            "<noscript><p>Enable JavaScript</p></noscript>",
            "<iframe src=\"x\">fallback</iframe><noembed>noembed</noembed><noframes>noframes</noframes>",
            "<dialog>Closed dialog</dialog><dialog open>Open dialog</dialog>",
            "<datalist><option>Hidden option</option></datalist>",
            "<canvas><p>Canvas fallback</p></canvas>",
            "<details><summary>More</summary><p>Closed details</p></details>",
            "<details open><summary>Open</summary><p>Shown details</p></details>",
            "<p hidden>Unclosed hidden<p>Shown after hidden",
            "</body>",
        );
        assert_eq!(html_visible_text(html), ["Shown text", "Shown style", "Open dialog", "More", "Open", "Shown details", "Shown after hidden"]);
    }

    #[test]
    fn style_hidden_reads_declarations_and_lets_the_last_one_win() {
        let html = concat!(
            "<div style=\"DISPLAY : NONE\">a</div>",
            "<div style=\"display:none; display:block\">Shown block</div>",
            "<div style=\"color:red;/*x*/display:&#110;one\">b</div>",
            "<div style=\"visibility: collapse\">c</div>",
            "<div style=\"content-visibility:hidden\">d</div>",
            "Tail",
        );
        assert_eq!(html_visible_text(html), ["Shown block", "Tail"]);
    }

    #[test]
    fn visible_text_skips_comments_and_bogus_declarations() {
        let html = concat!(
            "<!DOCTYPE html><?xml version=\"1.0\"?><!bogus><![CDATA[hidden]]>",
            "<!-- whole <p>hidden</p> --><p>A<!-- gap -->B</p>",
            "<!-->After empty<!--->After dash",
            "<!-- hidden --!>After bang",
            "<!-- hidden -!> still hidden -->After spurious",
            "</?bad>After end<?pi hidden?>After pi",
        );
        assert_eq!(html_visible_text(html), ["AB", "After emptyAfter dashAfter bangAfter spuriousAfter endAfter pi"]);
    }

    #[test]
    fn unclosed_comments_and_titles_hide_the_rest() {
        assert_eq!(html_visible_text("<p>Shown</p><!-- hidden <p>never</p>"), ["Shown"]);
        assert!(html_visible_text("<!-- hidden <p>never</p>").is_empty());
        assert!(html_visible_text("<title>Unclosed <p>hidden</p>").is_empty());
        assert!(html_visible_text("<p hidden>a<!-- unclosed").is_empty());
    }

    #[test]
    fn visible_text_decodes_named_and_numeric_entities_once() {
        assert!(NAMED_ENTITIES.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(LEGACY_ENTITIES.windows(2).all(|w| w[0].0 < w[1].0));
        let html = concat!(
            "<p>&amp; &lt; &gt; &quot; &apos; &nbsp; &copy; &mdash; &hellip; &eacute; &Agrave; &alpha; &rarr; &euro;</p>",
            "<p>&amp;lt;|&amp;amp;|&unknown;|&Amp;|&amp|&nbsp|&#65;&#x42;&#X43;|&#0;|&#xD800;|&#x110000;|&#x80;|&#128;|&#65abc|&#;|&#x;</p>",
        );
        assert_eq!(html_visible_text(html), ["& < > \" ' © — … é À α → €", "&lt;|&amp;|&unknown;|&Amp;|&| |ABC|\u{fffd}|\u{fffd}|\u{fffd}|€|€|Aabc|&#;|&#x;",]);
        let long = format!("<p>&#{}47; &#{}9;</p>", "0".repeat(80), "9".repeat(30));
        assert_eq!(html_visible_text(&long), ["/ \u{fffd}"]);
        assert_eq!(html_visible_text("<p>&notit; &copycat &ampx &unknown &eacute</p>"), ["¬it; ©cat &x &unknown é"]);
    }

    #[test]
    fn quoted_attributes_custom_tags_and_headings_keep_the_right_text() {
        let html = concat!(
            "<div title=\"a > b\" data-markup=\"<span hidden>secret</span>\">Shown</div>",
            "<div title='x < y' hidden>Hidden</div>",
            "<br/><img src=\"x > y\">Line break",
            "<p>One <b>bold</b>line</p>",
            "<p>Hel<b>lo</b></p>",
            "<script:widget>Custom</script:widget><title:widget>Kept</title:widget>",
            "<h1>Main <small>Title</small></h1><h2>Sub</h2>",
            "<helper-box title=\"x>y\">Box</helper-box>",
        );
        assert_eq!(html_visible_text(html), ["Shown", "Line break", "One boldline", "Hello", "CustomKept", "Main Title", "Sub", "Box"]);
    }

    #[test]
    fn titles_are_hidden_with_lookalike_and_missing_end_tags() {
        let html = concat!(
            "<html><head><title>Page &amp; title</title><meta charset=utf-8></head>",
            "<body><h1>Main</h1><title>a</titleish>b</title>Visible</body></html>",
        );
        assert_eq!(html_visible_text(html), ["Main", "Visible"]);
        assert_eq!(html_visible_text("<head><title>T</title><meta charset=utf-8><p>Shown</p>"), ["Shown"]);
        assert_eq!(html_visible_text("<head><title>T</title>Direct text"), ["Direct text"]);
        assert!(html_visible_text("<head><title>T</title><style>p{}</style>").is_empty());
        assert_eq!(html_visible_text("<svg><title>Chart</title><text>Label</text></svg>"), ["Label"]);
    }

    #[test]
    fn visible_text_handles_literal_less_than_signs_and_truncated_tags() {
        assert_eq!(html_visible_text("<p>1 < 2 and 3 > 2</p>"), ["1 < 2 and 3 > 2"]);
        assert_eq!(html_visible_text("<p>a <3</p>"), ["a <3"]);
        assert_eq!(html_visible_text("<p>a <<b>bold</b></p>"), ["a <bold"]);
        assert!(html_visible_text("<div title=\"unclosed>hidden text").is_empty());
        assert_eq!(html_visible_text("<p>Shown</p><div title=\""), ["Shown"]);
    }

    #[test]
    fn closed_details_show_only_their_first_summary() {
        let html = concat!(
            "<details><summary>First</summary><p>Hidden body</p><details open><summary>Inner</summary>Inner body</details></details>",
            "<details><summary>Outer</summary>Hidden<details open><summary>Inner</summary>Inner body</details></details>",
            "<details><summary>One</summary><p>Two<p>Three</p></details>",
            "<details hidden open><summary>Hidden details</summary>Body</details>Shown",
        );
        assert_eq!(html_visible_text(html), ["First", "Outer", "One", "Shown"]);
    }

    #[test]
    fn hidden_or_nested_summaries_in_closed_details_stay_hidden() {
        assert_eq!(html_visible_text("<details hidden><summary>Secret</summary>Body</details>Shown"), ["Shown"]);
        assert_eq!(html_visible_text("<details style=\"display:none\"><summary>Secret</summary>Body</details>Shown"), ["Shown"]);
        assert_eq!(html_visible_text("<details><div><summary>Wrapped</summary>Body</div></details>Shown"), ["Shown"]);
        assert_eq!(html_visible_text("<details><div><details open><summary>Inner</summary>body</details></div></details>Shown"), ["Shown"]);
        assert_eq!(html_visible_text("<details style=\"display:block\"><summary>Kept</summary>Body</details>Shown"), ["Kept", "Shown"]);
        assert_eq!(html_visible_text("<details><summary>One</summary><summary>Two</summary>Body</details>Shown"), ["One", "Shown"]);
    }

    #[test]
    fn raw_text_self_closing_and_invalid_display_follow_browsers() {
        assert_eq!(html_visible_text("<p style=\"display:none; display:bogus\">Hidden</p>Tail"), ["Tail"]);
        assert_eq!(html_visible_text("<dialog style=\"display:block\">Shown dialog</dialog>"), ["Shown dialog"]);
        assert_eq!(html_visible_text("<dialog style=\"display:flex\">Flex dialog</dialog>"), ["Flex dialog"]);
        assert_eq!(html_visible_text("<dialog>Closed dialog</dialog>Shown"), ["Shown"]);
        assert_eq!(html_visible_text("<div hidden/>Hidden</div>Shown"), ["Shown"]);
        assert_eq!(html_visible_text("<xmp>&amp; <b>plain</b></xmp>"), ["&amp; <b>plain</b>"]);
        assert_eq!(html_visible_text("<p>Before</p><plaintext>&lt;raw&gt; <b>bold</b>"), ["Before", "&lt;raw&gt; <b>bold</b>"]);
    }

    #[test]
    fn visible_text_ignores_the_head_and_survives_truncated_tags() {
        let html = "<html><head><title>Tab</title><style>p{}</style></head><body><p>Hello</p><";
        assert_eq!(html_visible_text(html), vec!["Hello"]);
        assert!(html_visible_text("<div").is_empty());
        assert!(html_visible_text("<").is_empty());
    }
}
