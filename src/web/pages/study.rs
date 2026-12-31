//! Studying: the card, the answer buttons, breaks, quiet hours and undo.

#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;

#[derive(Deserialize)]
pub(crate) struct StudyQuery {
    /// The tag studied, if any.
    pub(crate) tag: Option<String>,
    pub(crate) card: Option<i64>,
    pub(crate) show: Option<u8>,
    pub(crate) t: Option<i64>,
    /// From the reveal form: felt sure (1) or not (0), and what was typed.
    pub(crate) sure: Option<u8>,
    pub(crate) typed: Option<String>,
    /// Just missed: the card whose passage shows under its answer.
    pub(crate) missed: Option<i64>,
}

/// How a card is on the page: since when, whether turned over, and what
/// came with turning it (the sure check, a typed answer).
pub(crate) struct Shown {
    pub(crate) at: i64,
    pub(crate) revealed: bool,
    pub(crate) sure: Option<bool>,
    pub(crate) typed: Option<String>,
}

impl Shown {
    pub(crate) const fn front(at: i64) -> Self {
        Self { at, revealed: false, sure: None, typed: None }
    }
}

/// What a card's study page adds around the card itself.
pub(crate) struct StudyExtras {
    /// The plain "Show answer" link, inside a cloze's form; empty when
    /// the reveal is a form of its own (typed answers, the sure check).
    pub(crate) reveal_inside: Markup,
    pub(crate) sure_field: Markup,
    pub(crate) echo: Markup,
    pub(crate) timed_out: bool,
}

pub(crate) fn study_url(tag: Option<&str>) -> String {
    match tag {
        Some(t) => format!("/study?tag={}", urlenc(t)),
        None => "/study".into(),
    }
}

/// `&tag=…` for a link that keeps the session's tag.
fn tag_param(tag: Option<&str>) -> String {
    tag.map_or_else(String::new, |t| format!("&tag={}", urlenc(t)))
}

/// Today's bar across the column, and under it the way home and "14 / 32".
/// `done` is in half cards (see `App::session_progress`), so a first look
/// moves the bar half as far as an answer.
pub(crate) fn study_foot(
    done: i64,
    total: i64,
    q_tag: Option<&str>,
    card_id: Option<i64>,
    leech: bool,
) -> Markup {
    let total = total.max(1);
    let position = (done / 2 + 1).min(total);
    html! {
        div.study-foot {
            div.study-top {
                div.progress role="progressbar" aria-label=(match q_tag { Some(t) => format!("Today's progress, tagged {t}"), None => "Today's progress".into() }) aria-valuemin="0" aria-valuemax=(total) aria-valuenow=(done / 2) {
                    (progress_bar(done, total))
                }
                div.study-meta {
                    a.home href="/" title="Back home" { (logo(14)) "AiNKI" }
                    // Click to see what is left instead (app.js remembers it).
                    button.link.count type="button" title=[q_tag.map(|t| format!("Tagged {t}"))] {
                        span.of { (position) " / " (total) }
                        span.left { (format::count(total - position + 1, "question")) " left" }
                    }
                }
            }
            div.study-tools {
                form method="post" action="/study/undo" {
                    @if let Some(t) = q_tag { input type="hidden" name="tag" value=(t); }
                    button.link type="submit" title="Undo the last answer" { span { "Undo" } }
                }
                @if let Some(id) = card_id { a href=(format!("/cards/{id}{}", CardFrom::study(q_tag).query())) title="Edit this question" { "Question" } }
                // Desktop only: a break of your own. The card is covered and
                // its clock stops (app.js).
                @if card_id.is_some() {
                    button.link.pause-study type="button" { span { "Pause" } }
                    button.link.scratch-toggle type="button" popovertarget="scratchpad" { span { "Scratchpad" } }
                }
            }
            // Notes while answering, kept by nobody: in no form, never
            // stored, gone with the next card. A popover, so it opens and
            // closes without JavaScript and Esc closes it.
            @if card_id.is_some() {
                div #scratchpad.scratch-sheet popover {
                    textarea aria-label="Scratchpad" placeholder="Notes for this question, never saved" autocomplete="off" autofocus rows="4" {}
                }
            }
            @if card_id.is_some() {
                div.pause-cover hidden data-stay {
                    p.kicker { "Paused" }
                    button.btn.primary type="button" data-resume { "Resume" }
                }
            }
            @if let (true, Some(id)) = (leech, card_id) {
                p.leech-note.small { "This question keeps slipping. " a href=(format!("/cards/{id}{}", CardFrom::study(q_tag).query())) { "Have a look after this answer" } }
            }
        }
    }
}

/// The filled part of today's bar: exactly the share of cards answered,
/// so every answer moves it by the same step.
pub(crate) fn progress_bar(done_halves: i64, total: i64) -> Markup {
    let pct = (num::i64_f64(done_halves) * 50.0 / num::i64_f64(total.max(1)))
        .clamp(0.0, 100.0);
    html! { div.bar data-progress=(format!("{pct:.2}")) style=(format!("width:{pct:.2}%")) {} }
}

/// What people see for a card's state. Relearning counts as learning,
/// as in the filter and the stats.
pub(crate) const fn state_label(state: CardState) -> &'static str {
    match state {
        CardState::New => "New",
        CardState::Learning | CardState::Relearning => "Learning",
        CardState::Review => "Review",
    }
}

/// Stored rating names as button words.
pub(crate) fn rating_label(stored: &str) -> &str {
    match stored {
        "again" => "Again",
        "hard" => "Hard",
        "good" => "Good",
        "easy" => "Easy",
        "reset" => "Progress forgotten",
        other => other,
    }
}

/// Where a card or answer came from, in words.
pub(crate) fn source_label(stored: &str) -> &str {
    match stored {
        "agent" => "By an agent",
        "import" => "Imported",
        "shared" => "From a shared namespace",
        "web" | "manual" => "On the website",
        other => other,
    }
}

/// One card. The answer side and the rating buttons are always on the page;
/// before the reveal they are hidden, and app.js shows them without a round
/// trip. Without JavaScript "Show answer" loads the revealed page instead.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn study_card(
    app: &App,
    access: &Access,
    user: &User,
    msg: Option<&str>,
    card: &Card,
    q_tag: Option<&str>,
    shown: &Shown,
) -> Result<Markup, AppError> {
    if card.first_look() {
        return first_look(app, access, user, msg, card, q_tag, shown.at).await;
    }
    let revealed = shown.revealed;
    let previews = App::previews(access, card)?;
    // Time limits, typing and the sure check are for cards seen before;
    // a new card can't be known yet.
    let seen = card.card_state() != CardState::New;
    let limit = if seen { card.time_limit } else { 0 };
    let typed = seen && card.typed_answers;
    let ask_sure = seen && user.confidence_check;
    // Without JavaScript the time counts until the answer is shown.
    let timed_out = revealed && limit > 0 && now() - shown.at > limit + 1;
    let (done, total) = app.session_progress(access, q_tag).await?;
    let leech = app.leech_note(card).await?.is_some();
    let with_tag = tag_param(q_tag);
    let show_href = format!(
        "/study?card={}&show=1&t={}{}#answer",
        card.id, shown.at, with_tag
    );
    let reveal_form = typed || ask_sure;
    let reveal = if reveal_form {
        reveal_controls(card.id, shown.at, q_tag, revealed, typed, ask_sure)
    } else {
        reveal_button(&show_href, revealed)
    };
    let sure_value = match shown.sure {
        Some(true) => "1",
        Some(false) => "0",
        None => "",
    };
    let sure_field = html! { input.sure-field type="hidden" name="sure" value=(sure_value); };
    let echo = typed_echo(typed, shown.typed.as_deref());
    let timer = timer_box(limit, revealed);
    let timeout = timeout_form(card, shown, q_tag, timed_out, &sure_field);
    let foot = study_foot(done, total, q_tag, Some(card.id), leech);
    // A cloze asks its parts in its own body, with the reveal and the
    // answers inside; a plain card shows its faces and the buttons below.
    let body = if card.cloze {
        let extras = StudyExtras {
            reveal_inside: if reveal_form {
                html! {}
            } else {
                reveal.clone()
            },
            sure_field,
            echo,
            timed_out,
        };
        let cloze = cloze_study(
            card,
            &app.card_items(card).await?,
            q_tag,
            shown,
            &extras,
        );
        html! { (cloze) (timer) @if reveal_form { (reveal) } (timeout) (foot) }
    } else {
        let answers = answer_form(
            card,
            shown,
            q_tag,
            user.four_buttons,
            revealed && !timed_out,
            &previews,
            &sure_field,
        );
        html! { (card_faces(card, revealed, &echo)) (timer) (reveal) (timeout) (answers) (foot) }
    };
    let body = html! { (flash(msg)) section.study.revealed[revealed].timed-out[timed_out] { (body) } };
    Ok(page(Some(Nav::Study), "Study", Some(user), Some("study"), body))
}

/// A new card's first look: front and answer at once, and "Got it", which
/// rates nothing (see `App::look_card`). Space and Enter both press it.
#[allow(clippy::too_many_arguments)]
async fn first_look(
    app: &App,
    access: &Access,
    user: &User,
    msg: Option<&str>,
    card: &Card,
    q_tag: Option<&str>,
    at: i64,
) -> Result<Markup, AppError> {
    let (done, total) = app.session_progress(access, q_tag).await?;
    let foot = study_foot(done, total, q_tag, Some(card.id), false);
    let back = if card.cloze {
        let items = app.card_items(card).await?;
        let asked = vec![true; items.len()];
        html! {
            section.face.back.list id="answer" {
                @if let Some(img) = &card.back_image { img src=(format!("/media/{img}")) alt=""; }
                (cloze_answer(card, &items, &asked, false))
            }
        }
    } else {
        html! { section.face.back id="answer" { (face(&card.back, card.back_image.as_deref())) } }
    };
    let body = html! {
        (flash(msg))
        section.study.revealed.first-look {
            div.card-area {
                section.face.front { (face(&card.front, card.front_image.as_deref())) }
                hr.divider;
                (back)
            }
            form.answers.cols-1 method="post" action="/study/answer" {
                input type="hidden" name="card" value=(card.id);
                input type="hidden" name="reps" value=(card.reps);
                input type="hidden" name="t" value=(at);
                input type="hidden" name="look" value="1";
                @if let Some(t) = q_tag { input type="hidden" name="tag" value=(t); }
                button.btn.primary type="submit" data-key=" " {
                    span.label { "Got it" " " span.key { "space" } }
                }
            }
            (foot)
        }
    };
    Ok(page(Some(Nav::Study), "Study", Some(user), Some("study"), body))
}

/// Right after a miss on a question from a doc: its answer, and under it
/// the passage it comes from, the cheapest moment to repair. Space goes
/// on; E opens the doc at the question. `None` when the doc no longer has
/// the question, or nothing but questions around it.
async fn missed_page(
    app: &App,
    access: &Access,
    user: &User,
    card_id: i64,
    q_tag: Option<&str>,
) -> Result<Option<Markup>, AppError> {
    let card = match app.card(access, card_id).await {
        Ok(card) => card,
        Err(AppError::NotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    let Some((doc, q)) = app.card_doc(access, &card).await? else {
        return Ok(None);
    };
    let Some(passage) = ainki_core::doc::passage(&doc.body, q.range.start)
    else {
        return Ok(None);
    };
    let index = app.doc_index(access).await?;
    let cx = ainki_core::doc::Context { index: &index, doc: Some(doc.id) };
    let (done, total) = app.session_progress(access, q_tag).await?;
    let foot = study_foot(done, total, q_tag, None, false);
    let back = if card.cloze {
        let items = app.card_items(&card).await?;
        let asked = vec![true; items.len()];
        html! { section.face.back.list id="answer" { (cloze_answer(&card, &items, &asked, false)) } }
    } else {
        html! { section.face.back id="answer" { (face(&card.back, card.back_image.as_deref())) } }
    };
    let with_tag = tag_param(q_tag);
    let fix = format!("/docs/{}?card={}&study=1{with_tag}", doc.id, card.id);
    let wait = card.due - now();
    let back_in = if wait < 3600 {
        format!("Back in {}", count((wait + 59) / 60, "minute"))
    } else {
        format!("Back {}", format::when(&access.user.clock(), card.due))
    };
    let body = html! {
        section.study.revealed.missed {
            div.card-area {
                section.face.front { (face(&card.front, card.front_image.as_deref())) }
                hr.divider;
                (back)
            }
            section.passage {
                p.kicker { span.mark.doc aria-hidden="true" {} "From " (doc.title) @if let Some(h) = &passage.heading { " / " (h) } }
                div.doc-text { (PreEscaped(doc_html(&passage.text, cx))) }
            }
            div.miss-foot {
                a.btn.primary data-key=" " data-swap href=(study_url(q_tag)) {
                    span.label { "Continue" " " span.key { "space" } }
                }
                a.fix data-key="e" href=(fix) { "Fix it in the doc" " " span.key { "E" } }
                span.grow {}
                span.muted.small { (back_in) }
            }
            (foot)
        }
    };
    Ok(Some(page(Some(Nav::Study), "Study", Some(user), Some("study"), body)))
}

/// A plain card's front, and its back once turned over.
fn card_faces(card: &Card, revealed: bool, echo: &Markup) -> Markup {
    html! {
        div.card-area {
            section.face.front { (face(&card.front, card.front_image.as_deref())) }
            hr.divider hidden[!revealed];
            section.face.back id="answer" hidden[!revealed] {
                (echo)
                (face(&card.back, card.back_image.as_deref()))
            }
        }
    }
}

/// Shown when a timed card runs out: the answer counts as forgotten.
fn timeout_form(
    card: &Card,
    shown: &Shown,
    q_tag: Option<&str>,
    timed_out: bool,
    sure_field: &Markup,
) -> Markup {
    html! {
    form.timeout-form method="post" action="/study/answer" hidden[!timed_out] data-stay {
        input type="hidden" name="card" value=(card.id);
        input type="hidden" name="reps" value=(card.reps);
        input type="hidden" name="t" value=(shown.at);
        input type="hidden" name="timeout" value="1";
        @if let Some(t) = q_tag { input type="hidden" name="tag" value=(t); }
        (sure_field)
        p.timeout-note { "Time's up. This one counts as forgotten." }
        div.answers.cols-1 {
            button.btn.again type="submit" data-key=" " { span.label { "Continue" " " span.key { "space" } } }
        }
    }
    }
}

/// The rating buttons, each with the interval it would give.
fn answer_form(
    card: &Card,
    shown: &Shown,
    q_tag: Option<&str>,
    four: bool,
    visible: bool,
    previews: &[(Rating, String)],
    sure_field: &Markup,
) -> Markup {
    let buttons: &[(Rating, &str, &str)] = if four {
        &[
            (Rating::Again, "Again", "1"),
            (Rating::Hard, "Hard", "2"),
            (Rating::Good, "Good", "3"),
            (Rating::Easy, "Easy", "4"),
        ]
    } else {
        &[(Rating::Again, "Again", "1"), (Rating::Good, "Good", "3")]
    };
    html! {
        form.answers.cols-2[!four].cols-4[four] method="post" action="/study/answer" hidden[!visible] {
            input type="hidden" name="card" value=(card.id);
            input type="hidden" name="reps" value=(card.reps);
            input type="hidden" name="t" value=(shown.at);
            @if let Some(t) = q_tag { input type="hidden" name="tag" value=(t); }
            (sure_field)
            @for (rating, label, key) in buttons {
                @let preview = previews.iter().find(|(r, _)| r == rating).map_or("", |(_, p)| p.as_str());
                button.btn.primary[*rating == Rating::Good].again[*rating == Rating::Again] type="submit" name="rating" value=(*rating as i64) data-key=(key) {
                    span.label { (label) " " span.key { (key) } }
                    span.ivl { (preview) }
                }
            }
        }
    }
}

/// The countdown for a timed card. Without JavaScript it only names the
/// limit, and the time counts until the answer is shown.
pub(crate) fn timer_box(limit: i64, revealed: bool) -> Markup {
    if limit <= 0 {
        return html! {};
    }
    html! {
        div.timer data-limit=(limit) hidden[revealed] data-stay {
            div.timer-line aria-hidden="true" { div.timer-fill {} }
            div.timer-meta {
                span.timer-secs role="timer" { (limit) " s" }
                button.link.extend type="button" data-key="+" hidden { "+10 s" }
            }
        }
    }
}

/// "Show answer" as a form: with a box for the typed answer, or as the
/// sure check's two buttons. Without JavaScript it loads the answer side.
pub(crate) fn reveal_controls(
    card_id: i64,
    at: i64,
    q_tag: Option<&str>,
    revealed: bool,
    typed: bool,
    ask_sure: bool,
) -> Markup {
    html! {
        form.reveal.reveal-form method="get" action="/study#answer" hidden[revealed] {
            input type="hidden" name="card" value=(card_id);
            input type="hidden" name="show" value="1";
            input type="hidden" name="t" value=(at);
            @if let Some(t) = q_tag { input type="hidden" name="tag" value=(t); }
            @if typed {
                label.typed-answer {
                    span.face-label { "Your answer" }
                    input type="text" name="typed" autocomplete="off" autocapitalize="off" spellcheck="false" maxlength="500" placeholder="Type it, then Enter";
                }
            }
            @if ask_sure {
                p.sure-ask { "Do you know it?" }
                div.sure-buttons {
                    button.btn.primary type="submit" name="sure" value="1" data-key="s" { span.label { "Sure" " " span.key { "S" } } }
                    button.btn type="submit" name="sure" value="0" data-key="u" { span.label { "Not sure" " " span.key { "U" } } }
                }
            } @else {
                button.btn.primary.show type="submit" data-key=" " { "Show answer" span.key { "space" } }
            }
        }
    }
}

/// What was typed, shown above the answer to compare. Filled in by app.js
/// when it reveals the card.
pub(crate) fn typed_echo(typed: bool, text: Option<&str>) -> Markup {
    if !typed {
        return html! {};
    }
    let text = text.map(str::trim).filter(|t| !t.is_empty());
    html! {
        div.typed-echo hidden[text.is_none()] data-stay {
            span.face-label { "You wrote" }
            p.typed-text { (text.unwrap_or("")) }
        }
    }
}

pub(crate) fn reveal_button(href: &str, revealed: bool) -> Markup {
    html! {
        p.reveal hidden[revealed] {
            a.btn.primary.show data-key=" " href=(href) { "Show answer" span.key { "space" } }
        }
    }
}

/// One item's Markdown, without the paragraph around it when it is a
/// single line, so it sits inside a row.
pub(crate) fn item_md(text: &str) -> Markup {
    let html = markdown::render(text);
    let t = html.trim();
    let inner = t
        .strip_prefix("<p>")
        .and_then(|x| x.strip_suffix("</p>"))
        .filter(|x| !x.contains("<p>"));
    PreEscaped(inner.unwrap_or(t).to_string())
}

/// A cloze's parts as rows, for a back that no longer marks its stored
/// items: everything in order, every item a row. Asked items are rows to tap when you remembered them (when
/// `tap`; the editor's preview only shows them), the others show as known.
pub(crate) fn parts_as_rows(
    pieces: &[Piece],
    asked: &[bool],
    tap: bool,
) -> Markup {
    // Items next to each other share one list: a block is text, or items
    // with their numbers.
    type Block<'a> = (Option<&'a str>, Vec<(usize, &'a str)>);
    let mut blocks: Vec<Block> = Vec::new();
    let mut n = 0;
    for p in pieces {
        match p {
            Piece::Text(t) => blocks.push((Some(t), vec![])),
            Piece::Item(t) => {
                match blocks.last_mut() {
                    Some((None, items)) => items.push((n, t)),
                    _ => blocks.push((None, vec![(n, t)])),
                }
                n += 1;
            }
        }
    }
    html! {
        @for (text, items) in &blocks {
            @if let Some(t) = text {
                div.md { (PreEscaped(markdown::render(t))) }
            } @else {
                ol.list-items {
                    @for (n, text) in items {
                        @let n = *n;
                        @if asked.get(n).copied().unwrap_or(true) && tap {
                            li {
                                input type="hidden" name="asked" value=(n);
                                label.row.item data-key=[(n < 9).then(|| (n + 1).to_string())] {
                                    input type="checkbox" name="recalled" value=(n);
                                    span.num { (n + 1) }
                                    span.text { (item_md(text)) }
                                    span.mark { "Remembered" }
                                }
                            }
                        } @else {
                            li.known[tap].shown[!tap] {
                                span.num { (n + 1) }
                                span.text { (item_md(text)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A back with marked segments, rendered as it is written with every
/// segment drawn by `segment` (its number, words, and whether it stands as
/// a block of its own). The marks become placeholders before the Markdown
/// is rendered, so segments sit where they were written, inside sentences,
/// list items and as whole paragraphs or sections alike.
fn marked_with(
    back: &str,
    segment: impl Fn(usize, &str, bool) -> Markup,
) -> Markup {
    let src = markdown::tidy(back);
    let marks = cloze::marks(&src);
    let hole = |n: usize| format!("\u{E000}{n}\u{E001}");
    let mut text = String::with_capacity(src.len());
    let mut at = 0;
    for (n, (range, _)) in marks.iter().enumerate() {
        text.push_str(src.get(at..range.start).unwrap_or(""));
        text.push_str(&hole(n));
        at = range.end;
    }
    text.push_str(src.get(at..).unwrap_or(""));
    let mut html = markdown::render(&text);
    for (n, (_, words)) in marks.iter().enumerate() {
        // A mark alone in its paragraph is a block: drawn in the
        // paragraph's place, so its own paragraphs don't nest in one.
        let alone = format!("<p>{}</p>", hole(n));
        html = if html.contains(&alone) {
            html.replace(&alone, &segment(n, words, true).into_string())
        } else {
            html.replace(&hole(n), &segment(n, words, false).into_string())
        };
    }
    html! { div.md.marked { (PreEscaped(html)) } }
}

/// A marked back as it is studied: every asked segment a word to tap when
/// you remembered it (when `tap`; the editor's preview only shows them),
/// the others plain, as known.
pub(crate) fn marked_back(back: &str, asked: &[bool], tap: bool) -> Markup {
    marked_with(back, |n, words, block| {
        let md = if block {
            PreEscaped(markdown::render(words))
        } else {
            item_md(words)
        };
        if !tap && block {
            html! { div.seg.shown.block { (md) } }
        } else if !tap {
            html! { span.seg.shown { (md) } }
        } else if asked.get(n).copied().unwrap_or(true) {
            html! {
                label.seg.block[block] data-key=[(n < 9).then(|| (n + 1).to_string())] {
                    input type="hidden" name="asked" value=(n);
                    input type="checkbox" name="recalled" value=(n);
                    (md)
                }
            }
        } else if block {
            html! { div.seg.known.block { (md) } }
        } else {
            html! { span.seg.known { (md) } }
        }
    })
}

/// While relearning, the front shows the back's skeleton: what you already
/// know in place, and a gap for each segment you are asked again. Every
/// gap is as wide as the others, so none hints at its answer's length.
pub(crate) fn marked_skeleton(back: &str, asked: &[bool]) -> Markup {
    marked_with(back, |n, words, block| {
        if asked.get(n).copied().unwrap_or(true) {
            html! { span.seg.gap aria-label="a part to recall" {} }
        } else if block {
            html! { div.seg.known.block { (PreEscaped(markdown::render(words))) } }
        } else {
            html! { span.seg.known { (item_md(words)) } }
        }
    })
}

/// The back still marks exactly the stored items (it always does after a
/// save).
fn marked_fits(card: &Card, items: &[cloze::CardItem]) -> bool {
    cloze::items(&card.back, Split::Marked)
        .is_some_and(|i| i.len() == items.len())
}

/// A cloze's back for its stored items: marked parts in place when the
/// back still marks exactly those, else the items alone as rows (see
/// [`parts_as_rows`]).
pub(crate) fn cloze_answer(
    card: &Card,
    items: &[cloze::CardItem],
    asked: &[bool],
    tap: bool,
) -> Markup {
    if marked_fits(card, items) {
        return marked_back(&card.back, asked, tap);
    }
    let pieces: Vec<Piece> =
        items.iter().map(|i| Piece::Item(i.text.clone())).collect();
    parts_as_rows(&pieces, asked, tap)
}

/// How many parts a cloze asks, as a hint kept closed until asked for (H):
/// a short gap for each part, as the relearning skeleton draws them, and
/// the count in words. A plain `<details>`, so it opens without
/// JavaScript too.
pub(crate) fn blanks_hint(n: usize) -> Markup {
    html! {
        details.hint {
            summary data-key="h" { "Hint" }
            p.hint-text {
                span.hint-gaps aria-hidden="true" {
                    @for _ in 0..n.min(12) { i {} }
                }
                (format::count_words(num::usize_i64(n), "part"))
            }
        }
    }
}

/// A cloze: the front (with the items you already know while
/// relearning), then the whole back with every item as a row to tap when
/// you remembered it, and one Done. It is all one form, so it also works
/// without JavaScript.
pub(crate) fn cloze_study(
    card: &Card,
    items: &[cloze::CardItem],
    q_tag: Option<&str>,
    shown: &Shown,
    extras: &StudyExtras,
) -> Markup {
    let revealed = shown.revealed;
    let asked = cloze::asked(card, items, now());
    let n_asked = asked.iter().filter(|a| **a).count();
    let known: Vec<&cloze::CardItem> = items
        .iter()
        .zip(&asked)
        .filter(|(_, a)| !**a)
        .map(|(i, _)| i)
        .collect();
    html! {
        form.list-answer method="post" action="/study/answer" {
            input type="hidden" name="card" value=(card.id);
            input type="hidden" name="reps" value=(card.reps);
            input type="hidden" name="t" value=(shown.at);
            @if let Some(t) = q_tag { input type="hidden" name="tag" value=(t); }
            (extras.sure_field)
            div.card-area {
                section.face.front { (face(&card.front, card.front_image.as_deref())) }
                @if known.is_empty() && !revealed {
                    (blanks_hint(n_asked))
                }
                @if !known.is_empty() && marked_fits(card, items) {
                    @if !revealed {
                        div.skeleton { (marked_skeleton(&card.back, &asked)) }
                    }
                } @else if !known.is_empty() {
                    div.list-known {
                        p.known-label { "You know" }
                        ul { @for i in &known { li { (item_md(cloze::title(&i.text))) } } }
                        p.more { "and " (n_asked) " more?" }
                    }
                }
                hr.divider hidden[!revealed];
                section.face.back.list id="answer" hidden[!revealed] {
                    (extras.echo)
                    @if let Some(img) = &card.back_image { img src=(format!("/media/{img}")) alt=""; }
                    (cloze_answer(card, items, &asked, true))
                    p.list-how { "Tap what you remembered." }
                }
            }
            (extras.reveal_inside)
            div.answers.cols-1 hidden[!revealed || extras.timed_out] {
                button.btn.primary type="submit" data-key=" " {
                    span.label { "Done" " " span.key { "space" } }
                    span.ivl data-remembered=(n_asked) { "0 of " (n_asked) " remembered" }
                }
            }
        }
    }
}

pub(crate) async fn study(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
    Query(q): Query<StudyQuery>,
) -> WebResult {
    let access = user.access();

    // Answer side of a specific card.
    if let (Some(card_id), Some(1)) = (q.card, q.show) {
        let card = app.card(&access, card_id).await?;
        let shown = Shown {
            at: q.t.unwrap_or_else(now),
            revealed: true,
            sure: q.sure.map(|s| s == 1),
            typed: q.typed.clone(),
        };
        return Ok(study_card(
            &app,
            &access,
            &user.0,
            msg.as_deref(),
            &card,
            q.tag.as_deref(),
            &shown,
        )
        .await?
        .into_response());
    }

    if let Some(id) = q.missed
        && let Some(page) =
            missed_page(&app, &access, &user.0, id, q.tag.as_deref()).await?
    {
        return Ok(page.into_response());
    }

    if let Some(until) = study::quiet_until(&user.0, now()) {
        return Ok(rest_page(&user.0, msg.as_deref(), q.tag.as_deref(), until)
            .into_response());
    }
    if let Some(due) = app.break_due(&access).await? {
        app.break_shown(user.0.id).await?;
        return Ok(break_page(&user.0, msg.as_deref(), q.tag.as_deref(), due)
            .into_response());
    }

    let Some(sc) = app.next_card(&access, q.tag.as_deref()).await? else {
        // After recall, today's tasks, one after another.
        let tasks = run_tasks(&app, &access, q.tag.as_deref()).await?;
        if !tasks.is_empty() {
            let finished = app.tasks_finished_today(&access).await?.len();
            let back = study_url(q.tag.as_deref());
            let body = task_run(
                &tasks,
                finished,
                &back,
                &user.0.clock(),
                msg.as_deref(),
            );
            return Ok(page(
                Some(Nav::Study),
                "Tasks",
                Some(&user.0),
                Some("tasks"),
                body,
            )
            .into_response());
        }
        let end = session_end(&app, &access, q.tag.as_deref()).await?;
        let body = html! { (flash(msg.as_deref())) (end) };
        return Ok(page(
            Some(Nav::Study),
            "Study",
            Some(&user.0),
            Some("study-done"),
            body,
        )
        .into_response());
    };
    Ok(study_card(
        &app,
        &access,
        &user.0,
        msg.as_deref(),
        &sc.card,
        q.tag.as_deref(),
        &Shown::front(now()),
    )
    .await?
    .into_response())
}

/// When nothing is left: what today held and when cards come next, or how
/// to get started when there are no cards at all.
async fn session_end(
    app: &App,
    access: &Access,
    tag: Option<&str>,
) -> Result<Markup, AppError> {
    let any_cards = app.summary(access, None).await?.total > 0;
    let stats = app.stats(access, tag).await?;
    let next = app.next_review_at(access, tag).await?;
    let finished = app.tasks_finished_today(access).await?;
    let skipped = finished.iter().filter(|(_, e)| e.reason.is_some()).count();
    let (done, skipped) =
        (num::usize_i64(finished.len() - skipped), num::usize_i64(skipped));
    let clock = access.user.clock();
    let per_card = (stats.cards_today > 0)
        .then(|| stats.minutes_today * 60.0 / num::i64_f64(stats.cards_today));
    // Grow: three open questions ready to answer now.
    let offers = if any_cards {
        app.offer_open_questions(access, tag, 3).await?
    } else {
        Vec::new()
    };
    let all_docs = crate::service::DocFilter::default();
    let docs = if offers.iter().any(|o| o.question.doc_id.is_some()) {
        app.docs(access, &all_docs).await?
    } else {
        Vec::new()
    };
    let titles: HashMap<i64, &str> =
        docs.iter().map(|d| (d.id, d.title.as_str())).collect();
    let here = study_url(tag);
    Ok(html! {
    section.session-end {
        @if any_cards || done + skipped > 0 {
            div.study-top.end-head {
                div.progress.full role="img" aria-label="Everything done" { div.bar data-progress="100.00" {} }
                div.study-meta {
                    a.home href="/" title="Back home" { (logo(14)) "AiNKI" }
                    @if stats.cards_today > 0 { span.num { (stats.cards_today) " / " (stats.cards_today) } }
                }
            }
            div.end-mark aria-hidden="true" { (done_check(40, "check")) }
            h1 { "All done." }
            p.summary {
                @if stats.cards_today > 0 {
                    (count(stats.cards_today, "question"))
                    @if stats.minutes_today >= 0.5 { " in " (format::minutes(stats.minutes_today).trim_start_matches("about ")) }
                    ", " (stats.cards_right_today) " right the first time"
                    ". "
                }
                @if let Some(t) = next {
                    "Next questions come " (format::when(&clock, t)) "."
                } @else if any_cards {
                    "Nothing else is scheduled yet."
                }
            }
            @if done + skipped > 0 {
                p.summary.tasks-done {
                    (capitalize(&format::count_words(done, "task"))) " done"
                    @if skipped > 0 { ", " (format::spelled(skipped)) " skipped" }
                    ". " a.quiet href="/" { "See them on Today" }
                }
            }
            @if stats.cards_today > 0 {
                dl.end-facts {
                    div { dd { (format::percent(stats.right_today)) } dt { "right first time" } }
                    @if let Some(s) = per_card { div { dd { (format!("{s:.1} s")) } dt { "per question" } } }
                    @if let Some(r) = stats.average_retrievability { div { dd { (format::percent(Some(r))) } dt { "recall now" } } }
                }
            }
            @if !offers.is_empty() {
                section.shelf.ready-offers {
                    h2 { "Ready to answer" }
                    @for o in &offers { (open_row(o, &titles, clock.now, &here)) }
                    p.small { a.quiet href="/library/open" { "All open questions" } }
                }
            }
        } @else {
            h1 { "No questions yet" }
            p.summary { "Add a few questions, or import them from Anki, and they'll show up here." }
            p { a.btn.primary href="/cards/new" { "Add questions" } }
        }
        div.end-links {
            a href="/" { "Back home" }
            a.quiet href="/cards/new" { "Add questions" }
            a.quiet href="/stats" { "Stats" }
            // The ← key still undoes the last answer (app.js).
            form hidden method="post" action="/study/undo" {
                @if let Some(t) = tag { input type="hidden" name="tag" value=(t); }
                button.link type="submit" { span { "Undo last answer" } }
            }
        }
    }
    })
}

/// "7:00": the time of day of a moment, in the user's zone.
pub(crate) fn clock_time(clock: &crate::scheduler::Clock, ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0).map_or_else(Default::default, |t| {
        t.with_timezone(&clock.tz).format("%-H:%M").to_string()
    })
}

/// Quiet hours: a rest screen instead of cards.
pub(crate) fn rest_page(
    user: &User,
    msg: Option<&str>,
    tag: Option<&str>,
    until: i64,
) -> Markup {
    page(
        Some(Nav::Study),
        "Quiet hours",
        Some(user),
        Some("study-done"),
        html! {
            (flash(msg))
            section.session-end.rest {
                h1 { "Rest until " (clock_time(&user.clock(), until)) }
                p.summary { "You asked for rest until " (format::when(&user.clock(), until)) ". Sleep helps the day's learning settle." }
                p.summary { "Agents won't quiz you now either." }
                div.end-links {
                    a href="/" { "Back home" }
                    form method="post" action="/study/anyway" {
                        @if let Some(t) = tag { input type="hidden" name="tag" value=(t); }
                        button.link type="submit" { "Study anyway" }
                    }
                }
            }
        },
    )
}

/// The session has reached the length set in settings, or with smart
/// breaks the answers show tiredness.
pub(crate) fn break_page(
    user: &User,
    msg: Option<&str>,
    tag: Option<&str>,
    due: study::BreakDue,
) -> Markup {
    // "a 6-minute break"
    let length = format!("{}-minute", due.length);
    page(
        Some(Nav::Study),
        "Time for a break",
        Some(user),
        Some("study-done"),
        html! {
            (flash(msg))
            section.session-end.rest.break {
                h1.break-title { "Time for a break" }
                // With JavaScript the break runs here: parts.js counts it
                // down and sends the Keep going form when it is over.
                ainki-break seconds=(due.length * 60) {
                    p.break-clock role="timer" aria-live="off" { (due.length) ":00" }
                    div.break-line aria-hidden="true" { div.break-fill {} }
                }
                p.summary {
                    @if due.smart && due.slowing {
                        "You have studied for " (format::count(due.studied, "minute")) ", and your answers are slowing down. A " (length) " break should bring you back."
                    } @else if due.long {
                        "You have studied for " (format::count(due.studied, "minute")) " since your last break. Time for a longer one: " (format::count(due.length, "minute")) ". Get up and move about."
                    } @else if due.smart {
                        "You have studied for " (format::count(due.studied, "minute")) " since your last break. A " (length) " break keeps you fresh for the next stretch."
                    } @else {
                        "You have studied for " (format::count(due.studied, "minute")) ". Stand up, look out of the window, then carry on if you like."
                    }
                    span.auto { " The next question comes by itself when the time is up." }
                }
                div.end-links {
                    form id="keep-going" method="post" action="/study/keep-going" {
                        @if let Some(t) = tag { input type="hidden" name="tag" value=(t); }
                        button.link type="submit" { "Keep going" }
                    }
                    a.quiet href="/" { "Stop for today" }
                }
            }
        },
    )
}

pub(crate) async fn study_anyway(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<StudyTagForm>,
) -> WebResult {
    app.lift_quiet(&user.0).await?;
    Ok(redirect(study_url(f.tag.as_deref())))
}

pub(crate) async fn study_keep_going(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<StudyTagForm>,
) -> WebResult {
    app.skip_break(&user.0).await?;
    Ok(redirect(study_url(f.tag.as_deref())))
}

#[derive(Deserialize)]
pub(crate) struct AnswerForm {
    pub(crate) card: i64,
    /// Plain cards: the button pressed.
    pub(crate) rating: Option<i64>,
    /// List cards: positions of the items asked, and of those tapped as
    /// remembered; the rest of the asked ones were missed.
    #[serde(default)]
    pub(crate) asked: Vec<usize>,
    #[serde(default)]
    pub(crate) recalled: Vec<usize>,
    pub(crate) reps: i64,
    pub(crate) t: Option<i64>,
    /// The tag studied, if any.
    pub(crate) tag: Option<String>,
    /// The sure check: "1" sure, "0" not, empty when not asked.
    pub(crate) sure: Option<String>,
    /// Time ran out on a timed card: it counts as Again.
    pub(crate) timeout: Option<u8>,
    /// Measured in the browser, see `study::Timing`.
    pub(crate) think_ms: Option<i64>,
    pub(crate) answer_ms: Option<i64>,
    pub(crate) away_ms: Option<i64>,
    pub(crate) paused_ms: Option<i64>,
    pub(crate) input: Option<String>,
    /// A new card's first look: "Got it" was pressed, nothing is rated.
    pub(crate) look: Option<u8>,
}

pub(crate) async fn study_answer(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<AnswerForm>,
) -> WebResult {
    // Like Anki, cap the counted thinking time at 60 seconds.
    let duration = f.t.map(|t| ((now() - t).clamp(0, 60)) * 1000);
    let access = user.access();
    let timed_out = f.timeout == Some(1);
    let sure = match f.sure.as_deref() {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    };
    let timing = study::Timing::checked(
        f.think_ms,
        f.answer_ms,
        f.away_ms,
        f.paused_ms,
        f.input.as_deref(),
    );
    if f.look == Some(1) {
        return match app.look_card(&access, f.card, Some(f.reps)).await {
            Ok(_) => {
                app.note_look(&access, f.card, &timing).await?;
                Ok(redirect(study_url(f.tag.as_deref())))
            }
            Err(AppError::Conflict(_)) => {
                Ok(redirect(study_url(f.tag.as_deref())))
            }
            Err(e) => Err(e.into()),
        };
    }
    let missed_parts: Vec<usize> =
        f.asked.iter().copied().filter(|n| !f.recalled.contains(n)).collect();
    let miss = timed_out
        || match f.rating {
            Some(r) => Rating::from_i64(r) == Some(Rating::Again),
            None => !missed_parts.is_empty(),
        };
    let answered = match f.rating {
        // A timeout misses a cloze's asked parts all at once too.
        _ if timed_out => {
            app.answer_card(
                &access,
                f.card,
                Rating::Again,
                duration,
                Some(f.reps),
            )
            .await
        }
        Some(r) => {
            let rating = Rating::from_i64(r)
                .ok_or_else(|| AppError::bad("invalid rating"))?;
            app.answer_card(
                &user.access(),
                f.card,
                rating,
                duration,
                Some(f.reps),
            )
            .await
        }
        None => {
            app.answer_list(
                &user.access(),
                f.card,
                missed_parts,
                duration,
                Some(f.reps),
            )
            .await
        }
    };
    if answered.is_ok() {
        app.note_answer(&access, f.card, sure, timed_out, &timing).await?;
        app.note_rest(&access).await?;
    }
    match answered {
        // A miss on a question from a doc: its passage next.
        Ok(done) if miss && done.card.doc_id.is_some() => {
            let tag = tag_param(f.tag.as_deref());
            Ok(redirect(format!("/study?missed={}{tag}", done.card.id)))
        }
        Ok(_) | Err(AppError::Conflict(_)) => {
            Ok(redirect(study_url(f.tag.as_deref())))
        }
        Err(e) => Err(e.into()),
    }
}

#[derive(Deserialize)]
pub(crate) struct StudyTagForm {
    /// The tag studied, if any.
    pub(crate) tag: Option<String>,
}

pub(crate) async fn study_undo(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<StudyTagForm>,
) -> WebResult {
    let restored = app.undo_last(&user.access()).await?;
    let base = study_url(f.tag.as_deref());
    let sep = if base.contains('?') { '&' } else { '?' };
    Ok(match restored {
        Some(card) => {
            redirect(format!("{base}{sep}card={}&show=1&t={}", card.id, now()))
        }
        None => redirect_msg(base, "Nothing to undo."),
    })
}

/// After time away: offer catch-up mode, or say what it does while on.
pub(crate) fn catch_up_note(user: &User, overdue: i64) -> Markup {
    html! {
        @if user.catch_up {
            form.catch-up method="post" action="/settings/catch-up" {
                p.small.muted {
                    @if overdue < 20 {
                        "You have caught up. "
                        button.link type="submit" { "Turn catch-up mode off" }
                    } @else {
                        "Catch-up mode: no new questions, at most " (user.catch_up_reviews) " reviews a day, the ones you most likely still know first. "
                        button.link type="submit" { "Turn off catch-up mode" }
                    }
                }
            }
        } @else if overdue >= study::BACKLOG_HINT {
            form.catch-up method="post" action="/settings/catch-up" {
                input type="hidden" name="on" value="1";
                p.small.muted {
                    (format::number(overdue)) " questions piled up while you were away. "
                    button.link type="submit" { "Catch up over a few days" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_alone_in_a_paragraph_are_blocks() {
        let html = marked_back("{{## One\n\nfirst}}\n\nBoth {{x}}.", &[], true)
            .into_string();
        // The block takes the paragraph's place: no <p> around it.
        assert!(!html.contains("<p><label"), "{html}");
        assert!(html.contains(r#"<label class="seg block""#), "{html}");
        assert!(html.contains("<h2>One</h2>"), "{html}");
        // An inline mark stays in its sentence.
        assert!(html.contains(r#"<p>Both <label class="seg""#), "{html}");
    }

    #[test]
    fn the_hint_counts_the_parts_in_words() {
        let html = blanks_hint(3).into_string();
        assert!(html.starts_with(r#"<details class="hint">"#), "{html}");
        assert!(html.contains(r#"<summary data-key="h">Hint</summary>"#));
        assert_eq!(html.matches("<i></i>").count(), 3);
        assert!(html.contains("three parts"));
        assert!(blanks_hint(1).into_string().contains("one part<"));
    }
}
