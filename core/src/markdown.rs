//! Card text is Markdown. Raw HTML is not allowed: it is escaped before
//! rendering and the output is sanitized again. Docs (see [`crate::doc`])
//! use the same dialect plus links between docs and tags.

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd, html};

/// The Markdown dialect of cards: `CommonMark` plus tables, strikethrough and
/// task lists. Finding a cloze's parts parses with the same options.
#[must_use]
pub fn options() -> Options {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts
}

/// Card text as read: a `[[link]]` to a doc (a card can come from a
/// question in a doc) is shown as its text.
fn read(src: &str) -> impl Iterator<Item = Event<'_>> {
    let mut opts = options();
    opts.insert(Options::ENABLE_WIKILINKS);
    let mut links: Vec<bool> = Vec::new();
    Parser::new_ext(src, opts).filter(move |e| match e {
        Event::Start(Tag::Link { link_type, .. }) => {
            let wiki = matches!(link_type, LinkType::WikiLink { .. });
            links.push(wiki);
            !wiki
        }
        Event::End(TagEnd::Link) => !links.pop().unwrap_or(false),
        _ => true,
    })
}

#[must_use]
pub fn render(src: &str) -> String {
    let src = rules(&tidy(src));
    let parser = read(&src).map(|e| match e {
        Event::Html(s) | Event::InlineHtml(s) => Event::Text(s),
        // Single newlines become line breaks: what people expect on a card.
        Event::SoftBreak => Event::HardBreak,
        e => e,
    });
    let mut out = String::new();
    html::push_html(&mut out, parser);
    ammonia::Builder::default()
        .rm_tags(&["img"])
        .link_rel(Some("noopener noreferrer nofollow"))
        .clean(&out)
        .to_string()
}

/// The words of card text without its Markdown, on one line: for lists
/// that show a card in a few words (the quick find).
#[must_use]
pub fn plain(src: &str) -> String {
    let mut out = String::new();
    for e in read(src) {
        match e {
            Event::Text(t) | Event::Code(t) => out.push_str(&t),
            Event::SoftBreak | Event::HardBreak | Event::End(_) => {
                out.push(' ');
            }
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Turns indented list items under a line of text into the list they were
/// meant to be.
///
/// Lines that look like list items but are indented four spaces or more
/// right under a line of text are, in Markdown, more of that text: the
/// dashes would show. Text pasted from elsewhere often looks like that, so
/// such a run of lines loses its indent and becomes the list it was meant
/// to be. Nothing else is changed.
#[must_use]
pub fn tidy(src: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut fence: Option<&str> = None;
    let mut n = 0;
    while let Some(&line) = lines.get(n) {
        let t = line.trim_start();
        if let Some(f) = fence {
            if t.starts_with(f) {
                fence = None;
            }
        } else if t.starts_with("```") || t.starts_with("~~~") {
            fence = t.get(..3);
        } else if indent(line) < 4 && !t.is_empty() && !is_item(t) {
            // A run of indented items (and their own deeper lines) under it.
            let after = lines.get(n + 1..).unwrap_or_default();
            let run = after
                .iter()
                .take_while(|l| indent(l) >= 4 && !l.trim().is_empty())
                .count();
            let block = after.get(..run).unwrap_or_default();
            if block.first().is_some_and(|l| is_item(l.trim_start())) {
                let cut = block.iter().map(|l| indent(l)).min().unwrap_or(0);
                out.push(line.to_string());
                out.extend(block.iter().map(|l| dedent(l, cut)));
                n += 1 + run;
                continue;
            }
        }
        out.push(line.to_string());
        n += 1;
    }
    let mut s = out.join("\n");
    if src.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// A line of three or more dashes is a rule: it starts the part of a card
/// shown smaller and muted. Right under a line of text, Markdown would make
/// that text a heading instead, so the rule gets a blank line before it.
pub(crate) fn rules(src: &str) -> String {
    let mut out = String::with_capacity(src.len() + 8);
    let mut fence: Option<&str> = None;
    let mut prev_text = false;
    for line in src.split_inclusive('\n') {
        let t = line.trim();
        if let Some(f) = fence {
            if t.starts_with(f) {
                fence = None;
            }
        } else if t.starts_with("```") || t.starts_with("~~~") {
            fence = t.get(..3);
        } else if prev_text
            && indent(line) < 4
            && t.len() >= 3
            && t.bytes().all(|b| b == b'-')
        {
            out.push('\n');
        }
        prev_text = fence.is_none() && !t.is_empty();
        out.push_str(line);
    }
    out
}

/// Leading spaces, with a tab as four.
fn indent(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

fn dedent(line: &str, cut: usize) -> String {
    let mut width = 0;
    let mut bytes = 0;
    for c in line.chars() {
        if width >= cut || !(c == ' ' || c == '\t') {
            break;
        }
        width += if c == '\t' { 4 } else { 1 };
        bytes += c.len_utf8();
    }
    format!("{}{}", " ".repeat(width.saturating_sub(cut)), &line[bytes..])
}

/// Starts like a list item: "-", "*" or "+", or a number with "." or ")",
/// then a space.
fn is_item(t: &str) -> bool {
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    let rest = if digits > 0 {
        match t[digits..].strip_prefix(['.', ')']) {
            Some(r) if digits <= 9 => r,
            _ => return false,
        }
    } else {
        match t.strip_prefix(['-', '*', '+']) {
            Some(r) => r,
            None => return false,
        }
    };
    rest.starts_with([' ', '\t'])
}

#[cfg(test)]
mod tests {
    use super::{plain, render, tidy};

    #[test]
    fn doc_links_on_cards_are_their_text() {
        assert_eq!(
            render(
                "Made in [[Cells|cells]] and [[ATP]], see [x](https://e.org)."
            ),
            "<p>Made in cells and ATP, see <a href=\"https://e.org\" rel=\"noopener noreferrer nofollow\">x</a>.</p>\n"
        );
        assert_eq!(plain("In [[Cells]]."), "In Cells.");
    }

    #[test]
    fn dashes_under_text_are_a_rule_not_a_heading() {
        let html = render("The answer\n---\nMore about it");
        assert!(!html.contains("<h2>"), "{html}");
        assert!(
            html.contains("<p>The answer</p>\n<hr>\n<p>More about it</p>"),
            "{html}"
        );
        // Longer runs and a blank line before work the same.
        assert!(render("a\n-----\nb").contains("<hr>"));
        assert!(render("a\n\n---\n\nb").contains("<p>a</p>\n<hr>\n<p>b</p>"));
        // Other headings and dashes in code stay what they are.
        assert!(render("Title\n===").contains("<h1>Title</h1>"));
        assert!(render("```\nx\n---\n```").contains("x\n---\n"));
        assert!(render("    x\n    ---").contains("x\n---"));
        // A table's divider row is not a rule.
        assert!(render("| a |\n|---|\n| b |").contains("<table>"));
    }

    #[test]
    fn renders_markdown_and_strips_html() {
        let html = render("**bold**\n<script>alert(1)</script>");
        assert!(html.contains("<strong>bold</strong>"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
    }

    #[test]
    fn newline_is_break() {
        assert!(render("a\nb").contains("<br>"));
    }

    #[test]
    fn indented_items_under_text_become_a_list() {
        let src = "will\n    - now: I'll help.\n      more\n    - later\n\nkeep\n\n    code block";
        assert_eq!(
            tidy(src),
            "will\n- now: I'll help.\n  more\n- later\n\nkeep\n\n    code block"
        );
        assert!(render(src).contains("<li>now: I'll help.<br>"));
        // A nested list stays nested.
        let nested = "- a\n    - b";
        assert_eq!(tidy(nested), nested);
        let fenced = "```\nx\n    - y\n```";
        assert_eq!(tidy(fenced), fenced);
    }
}
