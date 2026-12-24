//! Docs: Markdown notes in the card dialect (see [`crate::markdown`]) that
//! link to each other with `[[Title]]` and carry `#tags`.
//!
//! - A link names a doc by its title: `[[Title]]`, `[[Title|shown text]]`,
//!   `[[Title#Heading]]`, or `[[#Heading]]` within the same doc. Titles are
//!   looked up in the doc's own deck first; `[[Deck/Title]]` names another
//!   deck (nested decks as `[[Languages/Spanish/Title]]`); a title that only
//!   one doc in any deck has is found from everywhere.
//! - A tag is `#word` in the text, or a `tags:` line in front matter (a
//!   `---` block at the very top). Tags are compared in lower case and may
//!   hold letters, digits, `_`, `-` and `/`, but not only digits.
//! - A doc is a run of top-level blocks (paragraphs, lists, headings, ...).
//!   It is rendered block by block, so the editor can render the blocks the
//!   cursor is not in with the same code and get the same HTML.

use std::ops::Range;

use pulldown_cmark::{
    CowStr, Event, LinkType, Options, Parser, Tag, TagEnd, TextMergeStream,
    html,
};

use crate::markdown;

/// Characters a title cannot hold: they mean something inside `[[...]]`
/// (or would, in a path or a list of tags).
pub const TITLE_FORBIDDEN: &[char] = &['[', ']', '|', '#', '^', '/', '\\'];

/// The longest title, in characters.
pub const TITLE_MAX: usize = 120;

/// The card dialect plus `[[links]]` and front matter.
#[must_use]
pub fn options() -> Options {
    let mut opts = markdown::options();
    opts.insert(Options::ENABLE_WIKILINKS);
    opts.insert(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    opts
}

/// Why a title can't be used, if it can't. Titles are trimmed first.
///
/// # Errors
///
/// When the title is empty, too long, or holds a character from
/// [`TITLE_FORBIDDEN`] or a control character.
pub fn check_title(title: &str) -> Result<(), String> {
    let t = title.trim();
    if t.is_empty() {
        return Err("a doc needs a title".into());
    }
    if t.chars().count() > TITLE_MAX {
        return Err(format!("a title has at most {TITLE_MAX} characters"));
    }
    if let Some(c) =
        t.chars().find(|c| TITLE_FORBIDDEN.contains(c) || c.is_control())
    {
        return Err(if c.is_control() {
            "a title is one line of text".into()
        } else {
            format!("a title can't hold “{c}”")
        });
    }
    Ok(())
}

/// One `[[...]]` in a doc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The doc it names, as written (maybe `Deck/Title`); empty for a link
    /// to a heading of the same doc.
    pub target: String,
    /// The heading after `#`, if any.
    pub heading: Option<String>,
    /// Where `[[...]]` is in the source, brackets included.
    pub range: Range<usize>,
}

/// `Title#Heading` as its two parts.
fn split_target(dest: &str) -> (String, Option<String>) {
    match dest.split_once('#') {
        Some((t, h)) => (t.trim().to_string(), Some(h.trim().to_string())),
        None => (dest.trim().to_string(), None),
    }
}

/// Every link in a doc, in order.
#[must_use]
pub fn links(src: &str) -> Vec<Link> {
    Parser::new_ext(src, options())
        .into_offset_iter()
        .filter_map(|(e, range)| match e {
            Event::Start(Tag::Link {
                link_type: LinkType::WikiLink { .. },
                dest_url,
                ..
            }) => {
                let (target, heading) = split_target(&dest_url);
                Some(Link { target, heading, range })
            }
            _ => None,
        })
        .collect()
}

/// The same doc with some links pointing elsewhere: `to` gets each link and
/// returns its new target, or `None` to leave it. The shown text after `|`
/// and the heading after `#` stay as they are.
pub fn rewrite_links(
    src: &str,
    mut to: impl FnMut(&Link) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(src.len());
    let mut done = 0;
    for link in links(src) {
        let Some(new) = to(&link) else { continue };
        let start = link.range.start + 2;
        let Some(inner) = src.get(start..link.range.end.saturating_sub(2))
        else {
            continue;
        };
        let end = inner.find(['#', '|']).unwrap_or(inner.len());
        out.push_str(&src[done..start]);
        out.push_str(&new);
        done = start + end;
    }
    out.push_str(&src[done..]);
    out
}

/// A tag as stored and compared: lower case, without `#`, or `None` when
/// the word isn't a tag.
fn tag_of(word: &str) -> Option<String> {
    let t = word.trim().trim_start_matches('#').trim_end_matches('/');
    let ok = !t.is_empty()
        && t.chars().all(|c| c.is_alphanumeric() || "_-/".contains(c))
        && !t.chars().all(|c| c.is_ascii_digit());
    ok.then(|| t.to_lowercase())
}

/// The `#tags` in a run of text, with where each is (the `#` included).
fn scan_tags(text: &str) -> Vec<(Range<usize>, String)> {
    let mut found = Vec::new();
    let mut prev: Option<char> = None;
    for (i, c) in text.char_indices() {
        let starts =
            prev.is_none_or(|p| p.is_whitespace() || "([{,;".contains(p));
        if c == '#' && starts {
            let rest = &text[i + 1..];
            let len = rest
                .find(|c: char| !(c.is_alphanumeric() || "_-/".contains(c)))
                .unwrap_or(rest.len());
            let word = rest[..len].trim_end_matches('/');
            if let Some(tag) = tag_of(word) {
                found.push((i..i + 1 + word.len(), tag));
            }
        }
        prev = Some(c);
    }
    found
}

/// The tags of a `tags:` line in front matter: `tags: [a, b]`,
/// `tags: a, b` or a list of `- a` lines under `tags:`.
fn front_matter_tags(yaml: &str) -> Vec<String> {
    let mut tags = Vec::new();
    let mut lines = yaml.lines().peekable();
    while let Some(line) = lines.next() {
        let Some(value) = line.strip_prefix("tags:") else { continue };
        let value = value.trim();
        let words: Vec<String> = if value.is_empty() {
            let mut words = Vec::new();
            while let Some(item) =
                lines.peek().and_then(|l| l.trim().strip_prefix('-'))
            {
                words.push(item.to_string());
                lines.next();
            }
            words
        } else {
            value
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split([',', ' '])
                .map(str::to_string)
                .collect()
        };
        tags.extend(
            words
                .iter()
                .filter_map(|w| tag_of(w.trim().trim_matches(['"', '\'']))),
        );
    }
    tags
}

/// Every tag of a doc, sorted and without repeats.
#[must_use]
pub fn tags(src: &str) -> Vec<String> {
    let mut tags = Vec::new();
    let mut code = false;
    let mut link = 0_usize;
    let mut meta: Option<String> = None;
    for e in TextMergeStream::new(Parser::new_ext(src, options())) {
        match e {
            Event::Start(Tag::CodeBlock(_)) => code = true,
            Event::End(TagEnd::CodeBlock) => code = false,
            Event::Start(Tag::Link { .. }) => link += 1,
            Event::End(TagEnd::Link) => link = link.saturating_sub(1),
            Event::Start(Tag::MetadataBlock(_)) => meta = Some(String::new()),
            Event::End(TagEnd::MetadataBlock(_)) => {
                tags.extend(front_matter_tags(
                    &meta.take().unwrap_or_default(),
                ));
            }
            Event::Text(t) => match meta.as_mut() {
                Some(m) => m.push_str(&t),
                None if !code && link == 0 => {
                    tags.extend(scan_tags(&t).into_iter().map(|(_, t)| t));
                }
                None => {}
            },
            _ => {}
        }
    }
    tags.sort();
    tags.dedup();
    tags
}

/// Where each top-level block of a doc is, from the start of its first line
/// to the end of its last (without the line break). What lies between two
/// blocks is blank lines.
#[must_use]
pub fn blocks(src: &str) -> Vec<Range<usize>> {
    let mut found: Vec<Range<usize>> = Vec::new();
    let mut depth = 0_usize;
    let mut start = 0;
    for (e, range) in Parser::new_ext(src, options()).into_offset_iter() {
        let whole = match e {
            Event::Start(_) => {
                if depth == 0 {
                    start = range.start;
                }
                depth += 1;
                None
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                (depth == 0).then_some(start..range.end)
            }
            _ if depth == 0 => Some(range),
            _ => None,
        };
        let Some(r) = whole else { continue };
        let first = src[..r.start].rfind('\n').map_or(0, |n| n + 1);
        let from = r.start.max(first);
        let last = from + src[from..r.end].trim_end().len();
        match found.last_mut() {
            Some(prev) if prev.end > first => prev.end = prev.end.max(last),
            _ => found.push(first..last),
        }
    }
    found
}

/// A doc that links can point to: what resolving a link needs to know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: i64,
    pub deck_id: i64,
    /// The deck's stored name; nested decks as `Languages::Spanish`.
    pub deck: String,
    pub title: String,
}

/// Titles and deck names are compared trimmed and in lower case: two docs
/// of a deck can't have titles with the same key.
#[must_use]
pub fn title_key(s: &str) -> String {
    key(s)
}

fn key(s: &str) -> String {
    s.trim().to_lowercase()
}

/// A deck name as written in a link: `Languages::Spanish` is
/// `languages/spanish`.
fn deck_key(name: &str) -> String {
    name.split("::").map(key).collect::<Vec<_>>().join("/")
}

/// How a link from another deck names a doc: `Languages/Spanish/Verbs`.
#[must_use]
pub fn qualified(deck: &str, title: &str) -> String {
    let path: Vec<&str> = deck.split("::").map(str::trim).collect();
    format!("{}/{}", path.join("/"), title.trim())
}

/// The doc a link target names, seen from a doc in deck `from`: a title in
/// the same deck, else `Deck/Title`, else the only doc with that title.
#[must_use]
pub fn resolve<'a>(
    index: &'a [Entry],
    from: i64,
    target: &str,
) -> Option<&'a Entry> {
    let k = key(target);
    if k.is_empty() {
        return None;
    }
    if let Some(e) =
        index.iter().find(|e| e.deck_id == from && key(&e.title) == k)
    {
        return Some(e);
    }
    if let Some((deck, title)) = k.rsplit_once('/') {
        let (deck, title) = (deck_key(deck), key(title));
        if let Some(e) = index
            .iter()
            .find(|e| key(&e.title) == title && deck_key(&e.deck) == deck)
        {
            return Some(e);
        }
    }
    let mut same = index.iter().filter(|e| key(&e.title) == k);
    let first = same.next()?;
    same.next().is_none().then_some(first)
}

/// What rendering a doc needs besides its text: the docs links can point
/// to, the doc's deck, and the doc itself (none while it is being made).
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    pub index: &'a [Entry],
    pub deck: i64,
    pub doc: Option<i64>,
}

/// The id of a heading, for `[[Doc#Heading]]`: `h-` and its words in lower
/// case, joined by dashes.
#[must_use]
pub fn heading_id(text: &str) -> String {
    let mut slug = String::new();
    for c in text.trim().chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            slug.push(c);
        } else if (c.is_whitespace() || c == '-' || c == '_')
            && !slug.ends_with('-')
        {
            slug.push('-');
        }
    }
    format!("h-{}", slug.trim_matches('-'))
}

/// Escapes text for an HTML attribute or element.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Percent-encodes a query value.
#[must_use]
pub fn urlenc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Where a link goes: the doc it names (at its heading), or the page that
/// makes it when no doc has that title yet. Also whether the doc exists.
fn link_href(
    cx: Context<'_>,
    target: &str,
    heading: Option<&str>,
) -> (String, bool) {
    let anchor =
        heading.map_or_else(String::new, |h| format!("#{}", heading_id(h)));
    if target.is_empty() {
        let at = cx.doc.map_or_else(String::new, |d| format!("/docs/{d}"));
        return (format!("{at}{anchor}"), true);
    }
    match resolve(cx.index, cx.deck, target) {
        Some(e) => (format!("/docs/{}{anchor}", e.id), true),
        None => (
            format!("/docs/new?deck={}&title={}", cx.deck, urlenc(target)),
            false,
        ),
    }
}

fn tag_link(tag: &str, shown: &str) -> String {
    format!(
        r#"<a class="tag" href="/docs?tag={}">{}</a>"#,
        urlenc(tag),
        esc(shown)
    )
}

/// Gives each heading its id, from its text.
fn heading_ids(events: &mut [Event<'_>]) {
    let mut at = None;
    let mut text = String::new();
    for i in 0..events.len() {
        match events.get(i) {
            Some(Event::Start(Tag::Heading { .. })) => {
                at = Some(i);
                text.clear();
            }
            Some(Event::Text(t) | Event::Code(t)) if at.is_some() => {
                text.push_str(t);
            }
            Some(Event::End(TagEnd::Heading(_))) => {
                if let Some(Some(Event::Start(Tag::Heading { id, .. }))) =
                    at.take().map(|n| events.get_mut(n))
                {
                    *id = Some(CowStr::from(heading_id(&text)));
                }
            }
            _ => {}
        }
    }
}

/// What every link to elsewhere carries.
const REL: &str = "noopener noreferrer nofollow";

/// A link that is safe to follow: within the site, or on the web, or mail.
/// Anything else with a scheme (`javascript:`, `data:`) is not.
fn safe_url(url: &str) -> bool {
    let url: String =
        url.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect();
    let scheme_end = url.find(':');
    let path_start = url.find(['/', '?', '#']);
    match (scheme_end, path_start) {
        (Some(c), Some(p)) if p < c => true,
        (Some(c), _) => {
            let scheme = url[..c].to_ascii_lowercase();
            matches!(scheme.as_str(), "http" | "https" | "mailto")
        }
        (None, _) => true,
    }
}

/// The front matter's tags as one line of tag links, if it has any.
fn tag_line(yaml: &str) -> Option<String> {
    let tags = front_matter_tags(yaml);
    if tags.is_empty() {
        return None;
    }
    let links: Vec<String> =
        tags.iter().map(|t| tag_link(t, &format!("#{t}"))).collect();
    Some(format!("<p class=\"doc-tags\">{}</p>\n", links.join(" ")))
}

/// The opening `<a>` of a link: a `[[link]]` to the doc it names (or to
/// making it), any other to where it points if that is safe.
fn link_start(
    cx: Context<'_>,
    link_type: LinkType,
    dest: &str,
    title: &str,
) -> String {
    if let LinkType::WikiLink { .. } = link_type {
        let (target, heading) = split_target(dest);
        let (href, found) = link_href(cx, &target, heading.as_deref());
        let class = if found { "doc-link" } else { "doc-link new" };
        return format!(r#"<a class="{class}" href="{}">"#, esc(&href));
    }
    let href = if link_type == LinkType::Email {
        format!("mailto:{dest}")
    } else {
        dest.to_string()
    };
    let href = if safe_url(&href) { href } else { "#".into() };
    let title = if title.is_empty() {
        String::new()
    } else {
        format!(r#" title="{}""#, esc(title))
    };
    format!(r#"<a href="{}"{title} rel="{REL}">"#, esc(&href))
}

/// Text with its `#tags` made into tag links.
fn with_tags<'a>(t: CowStr<'a>, out: &mut Vec<Event<'a>>) {
    let found = scan_tags(&t);
    if found.is_empty() {
        out.push(Event::Text(t));
        return;
    }
    let mut done = 0;
    for (r, tag) in found {
        if r.start > done {
            out.push(Event::Text(t[done..r.start].to_string().into()));
        }
        out.push(Event::Html(tag_link(&tag, &t[r.clone()]).into()));
        done = r.end;
    }
    if done < t.len() {
        out.push(Event::Text(t[done..].to_string().into()));
    }
}

/// One block of a doc (or any run of blocks) as HTML.
///
/// Safe as it is: raw HTML in the text is shown as text, links go only
/// where [`safe_url`] allows, and pictures are left out. (The server
/// sanitizes it once more.)
#[must_use]
pub fn render_block(src: &str, cx: Context<'_>) -> String {
    let src = markdown::rules(src);
    let mut events: Vec<Event<'_>> =
        TextMergeStream::new(Parser::new_ext(&src, options())).collect();
    heading_ids(&mut events);
    let mut out: Vec<Event<'_>> = Vec::with_capacity(events.len());
    // Links open around the current text: tags in them stay text.
    let mut links = 0_usize;
    let mut code = false;
    let mut image = 0_usize;
    let mut meta: Option<String> = None;
    for e in events {
        match e {
            Event::Html(s) | Event::InlineHtml(s) => out.push(Event::Text(s)),
            // Single newlines become line breaks, as on cards.
            Event::SoftBreak => out.push(Event::HardBreak),
            Event::Start(Tag::MetadataBlock(_)) => meta = Some(String::new()),
            Event::End(TagEnd::MetadataBlock(_)) => {
                if let Some(line) = tag_line(&meta.take().unwrap_or_default()) {
                    out.push(Event::Html(line.into()));
                }
            }
            Event::Text(t) if meta.is_some() => {
                if let Some(m) = meta.as_mut() {
                    m.push_str(&t);
                }
            }
            Event::Start(Tag::Link { link_type, dest_url, title, .. }) => {
                links += 1;
                let a = link_start(cx, link_type, &dest_url, &title);
                out.push(Event::Html(a.into()));
            }
            Event::End(TagEnd::Link) => {
                links = links.saturating_sub(1);
                out.push(Event::Html("</a>".into()));
            }
            // Pictures come with cards, not as links to elsewhere.
            Event::Start(Tag::Image { .. }) => image += 1,
            Event::End(TagEnd::Image) => image = image.saturating_sub(1),
            _ if image > 0 => {}
            e @ Event::Start(Tag::CodeBlock(_)) => {
                code = true;
                out.push(e);
            }
            e @ Event::End(TagEnd::CodeBlock) => {
                code = false;
                out.push(e);
            }
            Event::Text(t) if !code && links == 0 => with_tags(t, &mut out),
            e => out.push(e),
        }
    }
    let mut html = String::new();
    html::push_html(&mut html, out.into_iter());
    html
}

/// The doc's HTML: its blocks, each rendered on its own.
#[must_use]
pub fn render(src: &str, cx: Context<'_>) -> String {
    blocks(src)
        .into_iter()
        .filter_map(|r| src.get(r))
        .map(|b| render_block(b, cx))
        .collect()
}

#[cfg(test)]
mod tests;
