use super::*;

fn entry(id: i64, deck_id: i64, deck: &str, title: &str) -> Entry {
    Entry { id, deck_id, deck: deck.into(), title: title.into() }
}

fn index() -> Vec<Entry> {
    vec![
        entry(1, 10, "Biology", "Cells"),
        entry(2, 10, "Biology", "ATP"),
        entry(3, 20, "Languages::Spanish", "Verbs"),
        entry(4, 30, "Chemistry", "ATP"),
    ]
}

fn cx(index: &[Entry]) -> Context<'_> {
    Context { index, deck: 10, doc: Some(1) }
}

#[test]
fn titles_are_one_line_without_link_characters() {
    assert!(check_title("Cell biology").is_ok());
    assert!(check_title("  ").is_err());
    assert!(check_title("A|B").is_err());
    assert!(check_title("A/B").is_err());
    assert!(check_title("A#B").is_err());
    assert!(check_title("A\nB").is_err());
    assert!(check_title(&"x".repeat(TITLE_MAX + 1)).is_err());
    assert!(check_title(&"ä".repeat(TITLE_MAX)).is_ok());
}

#[test]
fn finds_links_with_headings_and_shown_text() {
    let src = "See [[Cells]], [[ATP#Making it|how ATP is made]] and [[#Top]].\n\n`[[not a link]]`";
    let found = links(src);
    let got: Vec<(&str, Option<&str>, &str)> = found
        .iter()
        .map(|l| {
            (l.target.as_str(), l.heading.as_deref(), &src[l.range.clone()])
        })
        .collect();
    assert_eq!(
        got,
        [
            ("Cells", None, "[[Cells]]"),
            ("ATP", Some("Making it"), "[[ATP#Making it|how ATP is made]]"),
            ("", Some("Top"), "[[#Top]]"),
        ]
    );
}

#[test]
fn rewriting_links_keeps_headings_and_shown_text() {
    let src = "[[Cells]] and [[cells#Walls|walls]], [[ATP]]";
    let out = rewrite_links(src, |l| {
        (l.target.to_lowercase() == "cells").then(|| "Cell".to_string())
    });
    assert_eq!(out, "[[Cell]] and [[Cell#Walls|walls]], [[ATP]]");
    assert_eq!(rewrite_links(src, |_| None), src);
}

#[test]
fn links_resolve_in_the_same_deck_first() {
    let ix = index();
    // ATP is in Biology and Chemistry: the doc's own deck wins.
    assert_eq!(resolve(&ix, 10, "ATP").map(|e| e.id), Some(2));
    assert_eq!(resolve(&ix, 30, "atp").map(|e| e.id), Some(4));
    // From a third deck it's ambiguous.
    assert_eq!(resolve(&ix, 20, "ATP"), None);
    // Unique titles are found from everywhere.
    assert_eq!(resolve(&ix, 30, "Cells").map(|e| e.id), Some(1));
    // A deck path names the deck, nested ones with slashes.
    assert_eq!(resolve(&ix, 20, "Chemistry/ATP").map(|e| e.id), Some(4));
    assert_eq!(
        resolve(&ix, 10, "languages/spanish/verbs").map(|e| e.id),
        Some(3)
    );
    assert_eq!(resolve(&ix, 10, "Nope"), None);
    assert_eq!(resolve(&ix, 10, " "), None);
}

#[test]
fn tags_come_from_text_and_front_matter() {
    let src = "---\ntags: [Biology, \"cell/parts\"]\n---\n\n# Cells #heading-tag\n\nMade of #Proteins and #lipids, not #1 or a#b.\n\n```\n#code\n```\n\n`#inline` [#link](x)";
    assert_eq!(
        tags(src),
        ["biology", "cell/parts", "heading-tag", "lipids", "proteins"]
    );
    assert_eq!(tags("---\ntags:\n  - a\n  - b\n---\n"), ["a", "b"]);
    assert_eq!(tags("---\ntags: a, b c\n---\n"), ["a", "b", "c"]);
    assert_eq!(tags("No tags here. #"), [] as [std::string::String; 0]);
}

#[test]
fn blocks_cover_whole_lines() {
    let src = "# Title\n\nOne line\nsame paragraph\n\n- a\n- b\n\n> quote\n\n---\n\n```\ncode\n\nmore\n```\n";
    let got: Vec<&str> = blocks(src).into_iter().map(|r| &src[r]).collect();
    assert_eq!(
        got,
        [
            "# Title",
            "One line\nsame paragraph",
            "- a\n- b",
            "> quote",
            "---",
            "```\ncode\n\nmore\n```",
        ]
    );
    assert_eq!(blocks(""), [] as [std::ops::Range<usize>; 0]);
    let front = "---\ntags: a\n---\nText";
    assert_eq!(
        blocks(front).into_iter().map(|r| &front[r]).collect::<Vec<_>>(),
        ["---\ntags: a\n---", "Text"]
    );
}

#[test]
fn indented_code_and_tables_start_at_their_line() {
    let src = "Text\n\n    code\n\n| a |\n|---|\n| b |";
    let got: Vec<&str> = blocks(src).into_iter().map(|r| &src[r]).collect();
    assert_eq!(got, ["Text", "    code", "| a |\n|---|\n| b |"]);
}

#[test]
fn renders_links_tags_and_heading_ids() {
    let ix = index();
    let html = render(
        "# Making ATP\n\nSee [[Cells|the cell]] and [[Nope]] or [[#Making ATP]]. #bio",
        cx(&ix),
    );
    assert!(
        html.contains(r#"<h1 id="h-making-atp">Making ATP</h1>"#),
        "{html}"
    );
    assert!(
        html.contains(r#"<a class="doc-link" href="/docs/1">the cell</a>"#),
        "{html}"
    );
    assert!(html.contains(r#"<a class="doc-link new" href="/docs/new?deck=10&amp;title=Nope">Nope</a>"#), "{html}");
    assert!(html.contains(r#"href="/docs/1#h-making-atp""#), "{html}");
    assert!(
        html.contains(r#"<a class="tag" href="/docs?tag=bio">#bio</a>"#),
        "{html}"
    );
}

#[test]
fn rendering_escapes_html_and_drops_scripts() {
    let ix = index();
    let html = render(
        "<script>alert(1)</script>\n\n[x](javascript:alert(1)) [[A\"><b>]]",
        cx(&ix),
    );
    assert!(!html.contains("<script"), "{html}");
    assert!(!html.contains("javascript:"), "{html}");
    assert!(!html.contains("<b>"), "{html}");
}

#[test]
fn front_matter_renders_as_a_line_of_tags() {
    let ix = index();
    let html = render("---\ntags: [a, b]\n---\nText", cx(&ix));
    assert!(
        html.starts_with(
            r#"<p class="doc-tags"><a class="tag" href="/docs?tag=a""#
        ),
        "{html}"
    );
    assert!(!html.contains("tags:"), "{html}");
    assert!(html.contains("<p>Text</p>"), "{html}");
}

#[test]
fn a_doc_renders_as_its_blocks() {
    let ix = index();
    let src = "# A\n\nB [[Cells]]\n\n- c\n- d";
    let whole = render(src, cx(&ix));
    let parts: String = blocks(src)
        .into_iter()
        .map(|r| render_block(&src[r], cx(&ix)))
        .collect();
    assert_eq!(whole, parts);
}

#[test]
fn heading_ids_are_lower_case_words() {
    assert_eq!(heading_id("Making  ATP: fast!"), "h-making-atp-fast");
    assert_eq!(heading_id("Größe"), "h-größe");
}

#[test]
fn links_to_elsewhere_are_safe_and_marked() {
    let ix = index();
    let html = render(
        "[web](https://example.com \"Ex\") [mail](<me@example.com>) <me@example.com> [rel](/cards/1) [bad](JavaScript:x) [data](data:text/html,x) ![pic](https://example.com/a.png)",
        cx(&ix),
    );
    assert!(html.contains(r#"<a href="https://example.com" title="Ex" rel="noopener noreferrer nofollow">web</a>"#), "{html}");
    assert!(html.contains(r#"href="mailto:me@example.com""#), "{html}");
    assert!(html.contains(r#"<a href="/cards/1" rel"#), "{html}");
    assert!(!html.to_lowercase().contains("javascript"), "{html}");
    assert!(!html.contains("data:"), "{html}");
    assert!(!html.contains("img") && !html.contains("pic"), "{html}");
}
