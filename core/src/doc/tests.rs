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
fn a_tag_set_is_typed_words_sorted_once() {
    assert_eq!(
        tag_set("Biology, #cell/parts  biology\nproteins/").unwrap(),
        ["biology", "cell/parts", "proteins"]
    );
    assert_eq!(tag_set(" , ").unwrap(), [] as [String; 0]);
    assert!(tag_set("bio a#b").unwrap_err().contains("“a#b”"));
    assert!(tag_set("1066").is_err());
    let many: Vec<String> = (0..=TAGS_MAX).map(|i| format!("t{i}")).collect();
    assert!(tag_set(&many.join(" ")).unwrap_err().contains("at most"));
    assert_eq!(tag("#Zellen"), Some("zellen".into()));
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
}

#[test]
fn indented_code_and_tables_start_at_their_line() {
    let src = "Text\n\n    code\n\n| a |\n|---|\n| b |";
    let got: Vec<&str> = blocks(src).into_iter().map(|r| &src[r]).collect();
    assert_eq!(got, ["Text", "    code", "| a |\n|---|\n| b |"]);
}

#[test]
fn renders_links_and_heading_ids() {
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
    // Tags belong to the doc, not its text: a #word is a word.
    assert!(html.contains("</a>. #bio</p>"), "{html}");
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
fn front_matter_is_plain_markdown() {
    let ix = index();
    let html = render("---\ntags: a\n---\nText", cx(&ix));
    assert!(html.starts_with("<hr />"), "{html}");
    assert!(html.contains("tags: a"), "{html}");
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

#[test]
fn questions_are_callouts_with_their_answers() {
    let src = "Text.\n\n> [!question] Why are leaves green?\n> Chlorophyll reflects green.\n>\n> - red and blue go in\n\n> [!QUESTION]- Open one?\n\n> [!question]\n> Title below?\n> Answer.\n\n> A plain quote.\n\n> [!note] Not a question";
    let qs = questions(src);
    assert_eq!(
        qs.iter()
            .map(|q| (q.front.as_str(), q.back.as_str()))
            .collect::<Vec<_>>(),
        [
            (
                "Why are leaves green?",
                "Chlorophyll reflects green.\n\n- red and blue go in"
            ),
            ("Open one?", ""),
            ("Title below?", "Answer."),
        ]
    );
    assert!(qs[1].is_open());
    assert!(src[qs[0].range.clone()].starts_with("> [!question] Why"));
    assert!(src[qs[0].range.clone()].ends_with("go in"));
}

#[test]
fn a_question_written_back_reads_the_same() {
    let block = question_block("Why  green?\nReally?", "Because.\n\n- a\n- b");
    assert_eq!(
        block,
        "> [!question] Why green? Really?\n> Because.\n>\n> - a\n> - b"
    );
    let qs = questions(&block);
    assert_eq!(
        (qs[0].front.as_str(), qs[0].back.as_str()),
        ("Why green? Really?", "Because.\n\n- a\n- b")
    );
    assert_eq!(question_block("Open?", ""), "> [!question] Open?");
}

#[test]
fn questions_render_with_their_answer_or_none() {
    let ix = index();
    let html = render(
        "> [!question] Why [[Cells]]?\n> Because **so**.\n\n> [!question] Open?",
        cx(&ix),
    );
    assert!(html.contains(r#"<details class="doc-q" open><summary class="doc-q-front"><span class="doc-q-fold"></span><p>Why <a class="doc-link" href="/docs/1">Cells</a>?</p>"#), "{html}");
    assert!(
        html.contains(
            r#"<div class="doc-q-back"><p>Because <strong>so</strong>.</p>"#
        ),
        "{html}"
    );
    // An open question has nothing to fold.
    assert!(
        html.contains(
            r#"<div class="doc-q open"><div class="doc-q-front"><p>Open?</p>"#
        ),
        "{html}"
    );
    assert!(html.contains("No answer yet."), "{html}");
}

#[test]
fn a_question_written_folded_starts_closed() {
    let ix = index();
    let closed = render("> [!question]- Why?\n> Because.", cx(&ix));
    assert!(
        closed.starts_with(r#"<details class="doc-q"><summary"#),
        "{closed}"
    );
    let open = render("> [!QUESTION]+ Why?\n> Because.", cx(&ix));
    assert!(open.starts_with(r#"<details class="doc-q" open>"#), "{open}");
}

#[test]
fn a_question_comes_from_the_text_of_its_section() {
    let src = "# Leaves\n\nIntro.\n\n## Color\n\nOne.\n\nTwo.\n\nThree.\n\nFour.\n\n> [!question] Why green?\n> Chlorophyll.\n\nAfter.\n\n## Fall\n\n> [!question] Why red?\n\nAnthocyanins show.\n\n### Deeper\n\nDeep.\n\n## End\n\n> [!question] Alone?";
    let qs = questions(src);
    let at = |i: usize| qs[i].range.start;
    // The three blocks just before it in its section.
    assert_eq!(
        passage(src, at(0)),
        Some(Passage {
            heading: Some("Color".into()),
            text: "Two.\n\nThree.\n\nFour.".into()
        })
    );
    // Nothing before it: what follows, down to the next heading as high.
    assert_eq!(
        passage(src, at(1)),
        Some(Passage {
            heading: Some("Fall".into()),
            text: "Anthocyanins show.\n\nDeep.".into()
        })
    );
    // A section of questions only has no passage.
    assert_eq!(passage(src, at(2)), None);
    assert_eq!(passage(src, 1), None);
    let plain = "Text.\n\n> [!question] Q?\n> A.";
    assert_eq!(
        passage(plain, questions(plain)[0].range.start),
        Some(Passage { heading: None, text: "Text.".into() })
    );
}
