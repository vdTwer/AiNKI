//! The card coach's pages: cards that need a look, and splitting a card.

#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;

/// Whether the back offers a split into cards: at least two items, marked
/// or listed.
pub(crate) fn splittable(card: &Card) -> bool {
    cloze::splits(&card.back)
        .into_iter()
        .any(|how| cloze::items(&card.back, how).is_some_and(|i| i.len() >= 2))
}

/// What the coach noticed about a card, each with what can be done. The
/// card is never changed until the user picks something.
pub(crate) fn coach_box(card: &Card, flags: &[coach::Flag]) -> Markup {
    let id = card.id;
    html! {
        @if !flags.is_empty() {
            section.coach aria-label="The coach noticed" {
                @for f in flags {
                    div.coach-flag {
                        p.coach-label { (f.kind.label()) }
                        p { (f.reason) }
                        @if f.kind == coach::Kind::Leech {
                            p.muted.small { "Each lapse sends it back to short gaps, so it costs more time than many easy questions. Rewrite it so it asks one clear thing, add an image or a memory hook, or split it. Suspending takes it out of your reviews." }
                        }
                        form.actions method="post" action=(format!("/cards/{id}/keep-{}", f.kind.as_str())) {
                            @if f.kind != coach::Kind::Duplicate && !card.cloze && coach::list_items(&card.back) >= 2 {
                                button.btn type="submit" formaction=(format!("/cards/{id}/learn-items")) { "Make it a cloze" }
                            }
                            @if f.kind != coach::Kind::Duplicate && splittable(card) {
                                a.btn href=(format!("/cards/{id}/split")) { "Split into questions…" }
                            }
                            @if let Some(other) = f.other_card {
                                a.btn href=(format!("/cards/{other}")) { "Open the other question" }
                            }
                            @if f.kind == coach::Kind::Leech && !card.suspended {
                                button.btn type="submit" formaction=(format!("/cards/{id}/suspend")) { "Suspend" }
                            }
                            button.btn type="submit" { "Keep as is" }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct AttentionQuery {
    pub(crate) deck: Option<i64>,
}

/// Every card the coach flagged, in one deck or all of them.
pub(crate) async fn attention_page(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
    Query(q): Query<AttentionQuery>,
) -> WebResult {
    let access = user.access();
    let found = app.attention(&access, q.deck).await?;
    let deck = match q.deck {
        Some(id) => Some(app.deck(&access, id).await?),
        None => None,
    };
    let names: HashMap<i64, String> = app
        .decks(&access)
        .await?
        .into_iter()
        .map(|d| {
            (d.id, d.name.rsplit("::").next().unwrap_or_default().to_string())
        })
        .collect();
    let n = num::usize_i64(found.len());
    Ok(layout_in(
        Nav::Stats,
        "Needs a look",
        Some(&user.0),
        html! {
            (flash(msg.as_deref()))
            @if let Some(d) = &deck { (parent(&format!("/decks/{}", d.id), &deck_plain(&d.name))) }
            h1.page-title { "Needs a look" }
            @if found.is_empty() {
                p.lede { "Nothing right now. AiNKI looks for questions you keep forgetting, questions that ask for several things at once, and questions that look alike." }
            } @else {
                p.lede {
                    (capitalize(&super::cards::count_word(n))) " " (if n == 1 { "question costs" } else { "questions cost" })
                    " you more than " (if n == 1 { "it should" } else { "they should" }) ". AiNKI flags them by simple rules; you decide."
                }
                ul.looks {
                    @for a in &found {
                        @for f in &a.flags {
                            (look_row(a, f, names.get(&a.card.deck_id).map_or("", String::as_str)))
                        }
                    }
                }
            }
            p.faint.small.looks-note { "Connected apps see this list too and can suggest rewrites." }
        },
    )
    .into_response())
}

/// One flagged card: its front and deck, what was noticed, and what to do.
fn look_row(a: &coach::Attention, f: &coach::Flag, deck: &str) -> Markup {
    let card = &a.card;
    let id = card.id;
    html! {
        li {
            div.what {
                a.row.face href=(format!("/cards/{id}")) {
                    @if card.front.is_empty() { "[image]" } @else { (truncate(&card.front, 60)) }
                }
                span.deck { (deck) }
            }
            div.why {
                span.kind { (f.kind.label()) }
                span { (f.reason) }
            }
            form.look-acts method="post" action=(format!("/cards/{id}/keep-{}", f.kind.as_str())) {
                @if let Some(other) = f.other_card {
                    a.go href=(format!("/cards/{other}")) { "Compare" }
                } @else if f.kind != coach::Kind::Duplicate && !card.cloze && coach::list_items(&card.back) >= 2 {
                    button.link.go type="submit" formaction=(format!("/cards/{id}/learn-items")) { "Make it a cloze" }
                } @else if splittable(card) {
                    a.go href=(format!("/cards/{id}/split")) { "Split into questions" }
                }
                a.quiet href=(format!("/cards/{id}?edit=1")) { "Edit" }
                button.link.keep type="submit" { "Keep" }
            }
        }
    }
}

/// The cards a split starts from: one per item of the back, each with the
/// original front. Without items, the card itself and an empty one.
pub(crate) fn split_drafts(
    card: &Card,
    items: &[cloze::CardItem],
) -> Vec<(String, String)> {
    let texts: Vec<String> = if items.is_empty() {
        cloze::splits(&card.back)
            .into_iter()
            .filter_map(|how| cloze::items(&card.back, how))
            .find(|i| i.len() >= 2)
            .unwrap_or_default()
    } else {
        items.iter().map(|i| i.text.clone()).collect()
    };
    if texts.len() >= 2 {
        texts.into_iter().map(|t| (card.front.clone(), t)).collect()
    } else {
        vec![
            (card.front.clone(), card.back.clone()),
            (String::new(), String::new()),
        ]
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct SplitQuery {
    /// How many cards to show, when more than the back gives.
    pub(crate) n: Option<usize>,
}

pub(crate) fn split_view(
    user: &User,
    card: &Card,
    drafts: &[(String, String)],
    keep: bool,
    error: Option<&str>,
) -> Markup {
    let id = card.id;
    layout_in(
        Nav::Decks,
        "Split question",
        Some(user),
        html! {
            (parent(&format!("/cards/{id}"), "Back to the question"))
            h1 { "Split into questions" }
            p.muted.lede { "One thing per question is easier to remember. Each new question starts fresh. Reword each so it asks for exactly its answer." }
            (form_error(error))
            form.split-form method="post" action=(format!("/cards/{id}/split")) {
                @for (n, (front, back)) in drafts.iter().enumerate() {
                    section.set {
                        div.set-about { h2 { "Question " (n + 1) } @if n == 0 { p { "Leave one empty to skip it." } } }
                        div.set-rows {
                            label.set-field { "Front"
                                textarea id=(format!("front_{n}")) name=(format!("front_{n}")) rows="2" { (front) }
                            }
                            label.set-field { "Back"
                                textarea id=(format!("back_{n}")) name=(format!("back_{n}")) rows="2" { (back) }
                            }
                        }
                    }
                }
                section.set {
                    div.set-about { h2 { "The original" } }
                    div.set-rows {
                        label.set-row { span { "Keep the original, suspended" } input.switch type="checkbox" role="switch" name="keep" value="1" checked[keep]; }
                        p.set-links { a.go href=(format!("/cards/{id}/split?n={}", drafts.len() + 1)) { "One more question" } }
                    }
                }
                div.form-foot.set-foot { button.btn.primary type="submit" { "Make " (drafts.len()) " questions" } }
            }
        },
    )
}

pub(crate) async fn split_page(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Query(q): Query<SplitQuery>,
) -> WebResult {
    let access = user.access();
    let card = app.card(&access, id).await?;
    let items = app.card_items(&card).await?;
    let mut drafts = split_drafts(&card, &items);
    if let Some(n) = q.n.filter(|n| *n > drafts.len()) {
        drafts.resize(n.min(50), (String::new(), String::new()));
    }
    Ok(split_view(&user.0, &card, &drafts, false, None).into_response())
}

pub(crate) async fn split_submit(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(f): Form<HashMap<String, String>>,
) -> WebResult {
    let access = user.access();
    let card = app.card(&access, id).await?;
    let mut drafts = Vec::new();
    for n in 0..50 {
        match (f.get(&format!("front_{n}")), f.get(&format!("back_{n}"))) {
            (None, None) => break,
            (front, back) => drafts.push((
                front.cloned().unwrap_or_default(),
                back.cloned().unwrap_or_default(),
            )),
        }
    }
    let keep = f.contains_key("keep");
    match app.split_card(&access, id, drafts.clone(), keep).await {
        Ok(cards) => Ok(redirect_msg(
            format!("/decks/{}", card.deck_id),
            &format!(
                "Split into {}.",
                count(num::usize_i64(cards.len()), "question")
            ),
        )),
        Err(e) => {
            let msg = fixable(&e).ok_or(e)?;
            Ok(form_again(split_view(
                &user.0,
                &card,
                &drafts,
                keep,
                Some(&msg),
            )))
        }
    }
}
