//! Docs: Markdown notes in the card dialect (see [`crate::markdown`]) that
//! link to each other with `[[Title]]` and carry a set of tags.
//!
//! - A link names a doc by its title: `[[Title]]`, `[[Title|shown text]]`,
//!   `[[Title#Heading]]`, or `[[#Heading]]` within the same doc. Titles are
//!   looked up in the doc's own deck first; `[[Deck/Title]]` names another
//!   deck (nested decks as `[[Languages/Spanish/Title]]`); a title that only
//!   one doc in any deck has is found from everywhere.
//! - Tags belong to the doc as a whole, kept beside its text, never in it
//!   (a place in a doc is a heading). A tag is compared in lower case and
//!   may hold letters, digits, `_`, `-` and `/`, but not only digits.
//! - A question is a callout, `> [!question] Why are leaves green?`, with
//!   its answer on the quoted lines under it. One without an answer is an
//!   open question. Each is a card (or an open question) of its own, kept
//!   in step with the doc.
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

/// The card dialect plus `[[links]]`.
#[must_use]
pub fn options() -> Options {
    let mut opts = markdown::options();
    opts.insert(Options::ENABLE_WIKILINKS);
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

/// The most tags a doc can carry.
pub const TAGS_MAX: usize = 32;

/// A tag as stored and compared: lower case, without `#`, or `None` when
/// the word isn't a tag.
#[must_use]
pub fn tag(word: &str) -> Option<String> {
    let t = word.trim().trim_start_matches('#').trim_end_matches('/');
    let ok = !t.is_empty()
        && t.chars().all(|c| c.is_alphanumeric() || "_-/".contains(c))
        && !t.chars().all(|c| c.is_ascii_digit());
    ok.then(|| t.to_lowercase())
}

/// A doc's tags from what was typed (words split by spaces or commas, a
/// leading `#` allowed), sorted and without repeats; or the first word
/// that isn't a tag.
///
/// # Errors
///
/// The word that isn't a tag, or a note that there are too many.
pub fn tag_set(input: &str) -> Result<Vec<String>, String> {
    let mut tags = input
        .split([' ', ',', '\n', '\t', '\r'])
        .filter(|w| !w.trim().is_empty())
        .map(|w| {
            tag(w).ok_or_else(|| {
                format!(
                    "“{}” isn't a tag: use letters, digits, _, - and /",
                    w.trim()
                )
            })
        })
        .collect::<Result<Vec<String>, String>>()?;
    tags.sort();
    tags.dedup();
    if tags.len() > TAGS_MAX {
        return Err(format!("a doc can have at most {TAGS_MAX} tags"));
    }
    Ok(tags)
}

/// A question in a doc: what it asks, its answer (empty while it is
/// open), and where its block is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub front: String,
    pub back: String,
    pub range: Range<usize>,
}

impl Question {
    /// No answer yet.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.back.is_empty()
    }
}

/// The marker that makes a quote a question, in any case.
const QUESTION: &str = "[!question]";

/// A block's question and answer, if it is a question: a quote whose
/// first line starts with `[!question]` (Obsidian's callout, `+` or `-`
/// after it allowed). The question is the rest of that line, or the first
/// line under it when that is empty.
fn as_question(block: &str) -> Option<(String, String)> {
    let mut lines = block.lines().map(|l| {
        let l = l.trim_start();
        let l = l.strip_prefix('>').unwrap_or(l);
        l.strip_prefix(' ').unwrap_or(l)
    });
    let first = lines.next()?.trim_start();
    let head = first.get(..QUESTION.len())?;
    if !head.eq_ignore_ascii_case(QUESTION)
        || !block.trim_start().starts_with('>')
    {
        return None;
    }
    let mut rest: Vec<&str> = lines.collect();
    let title = first[QUESTION.len()..].trim_start_matches(['+', '-']).trim();
    let front = if title.is_empty() {
        let at = rest.iter().position(|l| !l.trim().is_empty())?;
        rest.drain(..=at).next_back()?.trim().to_string()
    } else {
        title.to_string()
    };
    let back = rest.join("\n").trim_matches('\n').trim_end().to_string();
    Some((front, back))
}

/// The questions of a doc, in order.
#[must_use]
pub fn questions(src: &str) -> Vec<Question> {
    blocks(src)
        .into_iter()
        .filter_map(|r| {
            let (front, back) = as_question(src.get(r.clone())?)?;
            Some(Question { front, back, range: r })
        })
        .collect()
}

/// A question written as its block. The question stays on one line.
#[must_use]
pub fn question_block(front: &str, back: &str) -> String {
    let front = front.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = format!("> {QUESTION} {front}");
    for line in back.trim().lines() {
        out.push_str("\n>");
        if !line.is_empty() {
            out.push(' ');
            out.push_str(line);
        }
    }
    out
}

/// The passage a question comes from: the heading of its section, if it
/// has one, and the text near it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    pub heading: Option<String>,
    pub text: String,
}

/// How many blocks of text a passage holds at most.
const PASSAGE_BLOCKS: usize = 3;

/// A heading block's level and text.
fn as_heading(block: &str) -> Option<(usize, &str)> {
    let level = block.bytes().take_while(|&b| b == b'#').count();
    let rest = block.get(level..)?;
    ((1..=6).contains(&level) && (rest.is_empty() || rest.starts_with(' ')))
        .then(|| (level, rest.trim().trim_end_matches('#').trim_end()))
}

/// The passage of the question whose block starts at `at`.
///
/// It is the text of the question's section (from the heading above it to
/// the next heading as high) without the questions: the blocks just before
/// the question, else just after it. `None` when the section holds no text
/// besides questions.
#[must_use]
pub fn passage(src: &str, at: usize) -> Option<Passage> {
    let all = blocks(src);
    let text = |r: &Range<usize>| src.get(r.clone()).unwrap_or_default();
    let me = all.iter().position(|r| r.start == at)?;
    let (before, after) = all.split_at(me);
    let head = before
        .iter()
        .rposition(|r| as_heading(text(r)).is_some())
        .and_then(|i| before.get(i).map(|r| (i, r)));
    let (from, level, heading) = match head {
        Some((i, r)) => {
            let (level, t) = as_heading(text(r))?;
            (i + 1, level, Some(t.to_string()))
        }
        None => (0, 0, None),
    };
    let prose = |r: &&Range<usize>| {
        let t = text(r);
        as_question(t).is_none() && as_heading(t).is_none()
    };
    let near: Vec<&Range<usize>> =
        before.get(from..).unwrap_or_default().iter().filter(prose).collect();
    let chosen: Vec<&Range<usize>> = if near.is_empty() {
        after
            .iter()
            .skip(1)
            .take_while(|r| {
                as_heading(text(r)).is_none_or(|(l, _)| level != 0 && l > level)
            })
            .filter(prose)
            .take(PASSAGE_BLOCKS)
            .collect()
    } else {
        near.into_iter().rev().take(PASSAGE_BLOCKS).rev().collect()
    };
    if chosen.is_empty() {
        return None;
    }
    let text = chosen.iter().map(|r| text(r)).collect::<Vec<_>>().join("\n\n");
    Some(Passage { heading, text })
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

/// One block of a doc (or any run of blocks) as HTML; a question as its
/// question and its answer (or a note that it has none yet).
///
/// A question with an answer folds: it is a `<details>` whose summary is
/// the question (and `.doc-q-fold`, the place to click to fold it in the
/// editor), open unless written `[!question]-` (as in Obsidian).
///
/// Safe as it is: raw HTML in the text is shown as text, links go only
/// where [`safe_url`] allows, and pictures are left out. (The server
/// sanitizes it once more.)
#[must_use]
pub fn render_block(src: &str, cx: Context<'_>) -> String {
    let Some((front, back)) = as_question(src) else {
        return render_plain(src, cx);
    };
    let front = render_plain(&front, cx);
    if back.is_empty() {
        return format!(
            "<div class=\"doc-q open\"><div class=\"doc-q-front\">{front}</div><p class=\"doc-q-none\">No answer yet.</p></div>\n"
        );
    }
    let open = if folded(src) { "" } else { " open" };
    format!(
        "<details class=\"doc-q\"{open}><summary class=\"doc-q-front\"><span class=\"doc-q-fold\"></span>{front}</summary><div class=\"doc-q-back\">{}</div></details>\n",
        render_plain(&back, cx)
    )
}

/// Whether a question's block is written folded: `[!question]-`.
fn folded(block: &str) -> bool {
    let first = block.trim_start().trim_start_matches('>').trim_start();
    first.get(QUESTION.len()..).is_some_and(|rest| rest.starts_with('-'))
}

/// A block as HTML, as Markdown and nothing more.
fn render_plain(src: &str, cx: Context<'_>) -> String {
    let src = markdown::rules(src);
    let mut events: Vec<Event<'_>> =
        TextMergeStream::new(Parser::new_ext(&src, options())).collect();
    heading_ids(&mut events);
    let mut out: Vec<Event<'_>> = Vec::with_capacity(events.len());
    let mut image = 0_usize;
    for e in events {
        match e {
            Event::Html(s) | Event::InlineHtml(s) => out.push(Event::Text(s)),
            // Single newlines become line breaks, as on cards.
            Event::SoftBreak => out.push(Event::HardBreak),
            Event::Start(Tag::Link { link_type, dest_url, title, .. }) => {
                let a = link_start(cx, link_type, &dest_url, &title);
                out.push(Event::Html(a.into()));
            }
            Event::End(TagEnd::Link) => out.push(Event::Html("</a>".into())),
            // Pictures come with cards, not as links to elsewhere.
            Event::Start(Tag::Image { .. }) => image += 1,
            Event::End(TagEnd::Image) => image = image.saturating_sub(1),
            _ if image > 0 => {}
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
