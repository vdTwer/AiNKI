//! Decks: creating, editing, merging, pausing, archiving and exporting them.

#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;

pub(crate) fn preset_select(
    presets: &[crate::service::Preset],
    selected: Option<i64>,
) -> Markup {
    html! {
        select name="preset_id" {
            @for p in presets {
                option value=(p.id) selected[Some(p.id) == selected] {
                    (p.name) " · " (format!("{:.0}%", p.desired_retention * 100.0))
                }
            }
        }
    }
}

/// What a built-in preset is for, as a goal: "Pass an exam on a date".
pub(crate) fn goal_words(template: Option<&str>) -> Option<&'static str> {
    Some(match template? {
        "standard" => "Learn it for the long run",
        "exam" => "Pass an exam on a date",
        "language" => "Many small questions, like vocabulary",
        "relaxed" => "Learn on a small time budget",
        "maintenance" => "Keep what I already know",
        _ => return None,
    })
}

/// A new deck picks a preset by what it is for. Presets made by hand are
/// offered by name after the goals.
pub(crate) fn goal_picker(
    presets: &[crate::service::Preset],
    selected: Option<i64>,
) -> Markup {
    let order = ["standard", "exam", "language", "relaxed", "maintenance"];
    let mut sorted: Vec<&crate::service::Preset> = presets.iter().collect();
    sorted.sort_by_key(|p| {
        p.template
            .as_deref()
            .and_then(|t| order.iter().position(|o| *o == t))
            .unwrap_or(order.len())
    });
    html! {
        section.set.goals {
            div.set-about {
                h2 { "What is this namespace for?" }
                p { "Sets how much you keep and how many new questions come a day. You can change it later. " a href="/presets" { "About presets" } }
            }
            fieldset.set-rows {
                legend.sr-only { "What is this namespace for?" }
                @for p in sorted {
                    label.choice {
                        input type="radio" name="preset_id" value=(p.id) checked[Some(p.id) == selected];
                        span.name { (goal_words(p.template.as_deref()).unwrap_or(&p.name)) }
                        span.meta {
                            (format!("{:.0}%", p.desired_retention * 100.0)) " remembered · "
                            @if p.new_per_day == 0 { "no new questions" } @else { (count(p.new_per_day, "new question")) " a day" }
                            @if goal_words(p.template.as_deref()).is_some() { " · " (p.name) }
                        }
                    }
                }
            }
        }
    }
}

/// A deck's fields as sections: its name and description, then its
/// schedule. The same sections create and edit; a new deck picks its
/// preset by goal.
pub(crate) fn deck_sheet(
    deck: Option<&crate::service::Deck>,
    presets: &[crate::service::Preset],
    selected: Option<i64>,
) -> Markup {
    let exam = deck
        .and_then(|d| d.exam_date)
        .map_or_else(String::new, |d| d.to_string());
    html! {
        section.set {
            div.set-about { h2 { "Namespace" } p { "Its name, and what it is for if you like." } }
            div.set-rows {
                label.set-field { "Name"
                    input type="text" name="name" required autofocus[deck.is_none()] placeholder="e.g. Spanish verbs" value=[deck.map(|d| &d.name)];
                }
                label.set-field { "Description " span.muted { "(optional)" }
                    textarea.one-line name="description" rows="1" placeholder="What it's for" { @if let Some(d) = deck { (d.description) } }
                }
            }
        }
        @if deck.is_none() {
            (goal_picker(presets, selected))
        }
        section.set {
            div.set-about { h2 { "Schedule" } p { "With an exam date, reviews bunch up so you peak on the day." } }
            div.set-rows.set-pair {
                @if deck.is_some() {
                    label.set-field { "Preset" (preset_select(presets, selected)) }
                }
                label.set-field { "Exam date"
                    input type="date" name="exam_date" value=(exam);
                }
            }
        }
    }
}

/// The new-deck page; `draft` and `error` when a sent form comes back.
pub(crate) fn deck_new_view(
    user: &User,
    presets: &[crate::service::Preset],
    draft: Option<&Deck>,
    error: Option<&str>,
) -> Markup {
    let selected = draft
        .map(|d| d.preset_id)
        .filter(|id| *id > 0)
        .or_else(|| {
            presets
                .iter()
                .find(|p| p.template.as_deref() == Some("standard"))
                .map(|p| p.id)
        })
        .or_else(|| presets.first().map(|p| p.id));
    layout_in(
        Nav::Add,
        "New namespace",
        Some(user),
        html! {
            (add_head("deck", "New namespace", html! {}))
            (form_error(error))
            form method="post" action="/decks/new" {
                (deck_sheet(draft, presets, selected))
                div.form-foot.set-foot {
                    button.btn.primary type="submit" { "Create namespace" }
                    span.muted.small.merge-link { "Or " a href="/decks/merge" { "merge namespaces you have" } " into a new one." }
                }
            }
        },
    )
}

pub(crate) async fn deck_new_page(
    State(app): State<AppState>,
    user: WebUser,
) -> WebResult {
    let presets = app.list_presets(&user.access()).await?;
    Ok(deck_new_view(&user.0, &presets, None, None).into_response())
}

#[derive(Deserialize)]
pub(crate) struct DeckCreateForm {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    pub(crate) preset_id: Option<i64>,
    pub(crate) exam_date: Option<String>,
}

impl DeckCreateForm {
    /// What was typed, to show the form again.
    pub(crate) fn draft(&self, id: i64, user_id: i64) -> Deck {
        Deck {
            id,
            user_id,
            name: self.name.clone(),
            description: self.description.clone(),
            preset_id: self.preset_id.unwrap_or(0),
            exam_date: self.exam_date.as_deref().and_then(|e| {
                chrono::NaiveDate::parse_from_str(e.trim(), "%Y-%m-%d").ok()
            }),
            created_at: 0,
            status: crate::service::DeckStatus::Active,
        }
    }
}

pub(crate) async fn deck_create(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<DeckCreateForm>,
) -> WebResult {
    let access = user.access();
    let result = async {
        let deck = app
            .create_deck(&access, &f.name, &f.description, f.preset_id)
            .await?;
        if let Some(exam) =
            f.exam_date.as_deref().filter(|e| !e.trim().is_empty())
        {
            app.update_deck(&access, deck.id, None, None, None, Some(exam))
                .await?;
        }
        Ok::<_, AppError>(deck)
    }
    .await;
    match result {
        // Straight on to filling it.
        Ok(deck) => Ok(redirect_msg(
            format!("/cards/new?deck={}", deck.id),
            "Namespace created. Add its first question.",
        )),
        Err(e) => {
            let msg = fixable(&e).ok_or(e)?;
            let presets = app.list_presets(&access).await?;
            Ok(form_again(deck_new_view(
                &user.0,
                &presets,
                Some(&f.draft(0, user.0.id)),
                Some(&msg),
            )))
        }
    }
}

/// The merge page: pick decks, name the new one. `draft` and `error` when
/// a sent form comes back.
pub(crate) fn deck_merge_view(
    user: &User,
    decks: &[crate::service::DeckSummary],
    presets: &[crate::service::Preset],
    draft: &DeckMergeForm,
    error: Option<&str>,
) -> Markup {
    let selected = draft
        .preset_id
        .or_else(|| {
            draft
                .decks
                .first()
                .and_then(|id| decks.iter().find(|d| d.deck.id == *id))
                .map(|d| d.deck.preset_id)
        })
        .or_else(|| {
            presets
                .iter()
                .find(|p| p.template.as_deref() == Some("standard"))
                .map(|p| p.id)
        })
        .or_else(|| presets.first().map(|p| p.id));
    layout_in(
        Nav::Add,
        "Merge namespaces",
        Some(user),
        html! {
            (add_head("merge", "Merge namespaces", html! {}))
            (form_error(error))
            @if decks.len() < 2 {
                p.empty.muted { "Merging needs at least two namespaces. " a href="/decks/new" { "Create a namespace." } }
            } @else {
                form method="post" action="/decks/merge" {
                    section.set {
                        div.set-about { h2 { "Namespaces to merge" } p { "Pick two or more." } }
                        fieldset.set-rows.merge-decks {
                            legend.sr-only { "Namespaces to merge" }
                            @for d in decks {
                                label.set-row {
                                    span { (deck_plain(&d.deck.name)) " " span.muted.small { (count(d.total, "question")) } }
                                    input.switch type="checkbox" role="switch" name="decks" value=(d.deck.id) checked[draft.decks.contains(&d.deck.id)];
                                }
                            }
                        }
                    }
                    section.set {
                        div.set-about { h2 { "The new namespace" } }
                        div.set-rows {
                            label.set-field { "Name of the new namespace"
                                input type="text" name="name" required placeholder="e.g. All languages" value=(draft.name);
                            }
                            label.set-field { "Description " span.muted { "(optional)" }
                                textarea name="description" rows="2" placeholder="What it's for" { (draft.description) }
                            }
                        }
                    }
                    (goal_picker(presets, selected))
                    section.set {
                        div.set-about { h2 { "Progress" } p { "What happens to the questions and the old namespaces." } }
                        div.set-rows {
                            label.set-row { span { "Keep review progress" } input.switch type="checkbox" role="switch" name="keep_progress" value="1" checked[draft.keep_progress.is_some()]; }
                            p.set-note { "On: questions you know stay known. Off: they start as new." }
                            label.set-row { span { "Delete the old namespaces" } input.switch type="checkbox" role="switch" name="delete_sources" value="1" checked[draft.delete_sources.is_some()]; }
                            p.set-note { "On: their questions move into the new namespace with their history, and the old namespaces are gone for good. Off: the new namespace gets copies, and the old namespaces stay as they are." }
                        }
                    }
                    div.form-foot.set-foot { button.btn.primary type="submit" { "Merge namespaces" } }
                }
            }
        },
    )
}

#[derive(Deserialize, Default)]
pub(crate) struct DeckMergeForm {
    #[serde(default)]
    pub(crate) decks: Vec<i64>,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    pub(crate) preset_id: Option<i64>,
    pub(crate) keep_progress: Option<String>,
    pub(crate) delete_sources: Option<String>,
}

#[derive(Deserialize, Default)]
pub(crate) struct DeckMergeQuery {
    /// A deck to have picked already (from its deck page).
    pub(crate) with: Option<i64>,
}

pub(crate) async fn deck_merge_page(
    State(app): State<AppState>,
    user: WebUser,
    Query(q): Query<DeckMergeQuery>,
) -> WebResult {
    let access = user.access();
    let decks = app.deck_summaries(&access).await?;
    let presets = app.list_presets(&access).await?;
    let draft = DeckMergeForm {
        decks: q.with.into_iter().collect(),
        ..Default::default()
    };
    Ok(deck_merge_view(&user.0, &decks, &presets, &draft, None).into_response())
}

pub(crate) async fn deck_merge(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<DeckMergeForm>,
) -> WebResult {
    let access = user.access();
    let input = crate::merge::MergeInput {
        sources: f.decks.clone(),
        name: f.name.clone(),
        description: f.description.clone(),
        preset_id: f.preset_id,
        keep_progress: f.keep_progress.is_some(),
        delete_sources: f.delete_sources.is_some(),
    };
    match app.merge_decks(&access, input).await {
        Ok(m) => {
            let verb = if m.deleted_decks > 0 { "moved" } else { "copied" };
            let mut msg = format!(
                "Namespaces merged: {} {verb}.",
                count(m.cards, "question")
            );
            if m.duplicates > 0 {
                msg.push_str(&format!(
                    " {} left out, already in it once.",
                    count(m.duplicates, "identical question")
                ));
            }
            if m.deleted_decks > 0 {
                msg.push_str(&format!(
                    " {} deleted.",
                    count(m.deleted_decks, "old namespace")
                ));
            }
            Ok(redirect_msg(format!("/decks/{}", m.deck.id), &msg))
        }
        Err(e) => {
            let msg = fixable(&e).ok_or(e)?;
            let decks = app.deck_summaries(&access).await?;
            let presets = app.list_presets(&access).await?;
            Ok(form_again(deck_merge_view(
                &user.0,
                &decks,
                &presets,
                &f,
                Some(&msg),
            )))
        }
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct DeckQuery {
    pub(crate) q: Option<String>,
    pub(crate) state: Option<String>,
    pub(crate) page: Option<i64>,
}

/// Cards listed on one page of a deck.
const DECK_PAGE_SIZE: i64 = 50;

pub(crate) async fn deck_page(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Flash(msg): Flash,
    Query(q): Query<DeckQuery>,
) -> WebResult {
    let access = user.access();
    let summary = app
        .deck_summaries(&access)
        .await?
        .into_iter()
        .find(|d| d.deck.id == id)
        .ok_or(AppError::NotFound)?;
    let page = q.page.unwrap_or(0).max(0);
    let per_page = DECK_PAGE_SIZE;
    let (cards, total) = app
        .list_cards(
            &access,
            &CardFilter {
                deck_id: Some(id),
                query: q.q.clone(),
                state: q.state.clone(),
                limit: Some(per_page),
                offset: Some(page * per_page),
            },
        )
        .await?;
    let d = &summary.deck;
    let docs_filter =
        crate::service::DocFilter { deck_id: Some(id), tag: None };
    let (flagged, stats, params, preset, mut docs) = tokio::try_join!(
        app.attention(&access, Some(id)),
        app.stats(&access, Some(id)),
        app.deck_params(&access, id),
        app.preset(&access, d.preset_id),
        app.docs(&access, &docs_filter),
    )?;
    docs.sort_by_key(|d| d.title.to_lowercase());
    let attention = num::usize_i64(flagged.len());
    let decay = scheduler::decay_for(&params).map_err(AppError::from)?;
    let recall = stats.average_retrievability;
    let base = format!(
        "/decks/{id}?q={}&state={}",
        urlenc(q.q.as_deref().unwrap_or("")),
        urlenc(q.state.as_deref().unwrap_or(""))
    );
    Ok(layout_in(
        Nav::Decks,
        &deck_plain(&d.name),
        Some(&user.0),
        html! {
            (flash(msg.as_deref()))
            // On desktops: the deck and its one action on the left, its
            // settings beside it, the rest in a menu.
            (deck_hero(&user.0, &summary, attention, recall, preset.new_per_day))
            (deck_cards(&user.0, id, &q, &cards, decay, preset.desired_retention, total, page, &base))
            @if !docs.is_empty() { (deck_docs(id, &docs)) }
        },
    )
    .into_response())
}

/// The deck's head: its path, name and actions on one line, then four
/// numbers in a row.
fn deck_hero(
    user: &User,
    summary: &DeckSummary,
    attention: i64,
    recall: Option<f64>,
    new_a_day: i64,
) -> Markup {
    let (d, id) = (&summary.deck, summary.deck.id);
    let parts = deck_parts(&d.name);
    let (leaf, parents) =
        parts.split_last().map_or((d.name.as_str(), &[][..]), |(l, p)| (*l, p));
    let due = summary.due_total();
    html! {
        div.deck-hero {
            @if !parents.is_empty() {
                p.crumb { @for p in parents { (p) " / " } }
            }
            div.deck-title {
                h1 { (leaf) }
                div.deck-menu id="deck-menu" {
                    a.quiet href=(format!("/decks/{id}/edit")) { "Edit" }
                    a.quiet href=(format!("/decks/{id}/edit#share")) { "Share" }
                    a.quiet href=(format!("/docs/new?deck={id}")) { "New doc" }
                    @if d.status.is_active() {
                        form.inline method="post" action=(format!("/decks/{id}/pause")) {
                            button.link type="submit" { "Pause" }
                        }
                    }
                    @if !d.status.is_active() {
                        form.inline method="post" action=(format!("/decks/{id}/resume")) {
                            button.btn.primary type="submit" { (if d.status == DeckStatus::Archived { "Restore namespace" } else { "Resume namespace" }) }
                        }
                    } @else if due > 0 {
                        a.btn.primary href=(format!("/study?deck={id}")) { "Study " span.num { (format::number(due)) } }
                    }
                }
            }
            @if !d.description.is_empty() || d.exam_date.is_some() {
                p.muted.deck-about {
                    (d.description)
                    @if let Some(exam) = &d.exam_date { " Exam " (exam_words(user, *exam)) "." }
                }
            }
            @if !d.status.is_active() { p.rest-note.muted { (rest_words(d.status)) } }
            dl.deck-facts {
                div { dt { "Questions" } dd { (format::number(summary.total)) } }
                div.recall { dt { "Recall" } dd { a href=(format!("/stats?deck={id}")) title="This namespace's stats" { (format::percent(recall)) } } }
                div { dt { "Due today" } dd { (format::number(summary.learning_due + summary.review_due)) } }
                div { dt { "New a day" } dd { a href=(format!("/presets/{}", d.preset_id)) title=(format!("Set by the preset {}", summary.preset_name)) { (format::number(new_a_day)) } } }
            }
            @if attention > 0 {
                p.deck-look.small { a.go href=(format!("/attention?deck={id}")) { (count(attention, "card")) " " (format::agree(attention, "needs", "need")) " a look" } }
            }
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "one page's parts, passed once")]
fn deck_cards(
    user: &User,
    id: i64,
    q: &DeckQuery,
    cards: &[Card],
    decay: f32,
    aim: f64,
    total: i64,
    page: i64,
    base: &str,
) -> Markup {
    let per_page = DECK_PAGE_SIZE;
    let clock = user.clock();
    let state = q.state.as_deref().unwrap_or("");
    let query = q.q.clone().unwrap_or_default();
    html! {
        div.cards-head {
            form.search method="get" action=(format!("/decks/{id}")) {
                input type="search" name="q" value=(query) placeholder=(format!("Search {}", count(total, "question"))) aria-label="Search questions";
                @if !state.is_empty() { input type="hidden" name="state" value=(state); }
            }
            nav.filters aria-label="Filter" {
                @for (v, l) in [("", "All"), ("due", "Due"), ("slipping", "Slipping"), ("new", "New"), ("suspended", "Suspended")] {
                    a href=(format!("/decks/{id}?q={}&state={v}", urlenc(&query))) aria-current=[(state == v).then_some("page")] { (l) }
                }
            }
        }
        @let filtered = !query.trim().is_empty() || !state.is_empty();
        @if total == 0 && !filtered {
            p.empty.muted { "No questions yet. " a href=(format!("/cards/new?deck={id}")) { "Add the first question." } }
        } @else if total == 0 {
            p.empty.muted {
                @if !query.trim().is_empty() { "No questions match “" (query) "”. " } @else { "No questions match this filter. " }
                a href=(format!("/decks/{id}")) { "Show all questions." }
            }
        }
        ul.list.cards hidden[cards.is_empty()] {
            @for c in cards {
                @let r = scheduler::retrievability(&c.sched(), decay, &clock);
                li {
                    a.row href=(format!("/cards/{}", c.id)) {
                        span.front { @if c.front.is_empty() { "[image]" } @else { (truncate(&c.front, 60)) } }
                        span.back { (truncate(&c.back, 60)) }
                        @let pct = r.map_or(0.0, |r| f64::from(r) * 100.0);
                        span.recall-bar.low[r.is_some_and(|r| f64::from(r) < aim)] role="img" aria-label=(r.map_or_else(|| "New".to_string(), |r| format!("Recall {}", format::percent(Some(f64::from(r)))))) title=(r.map_or_else(|| "New".to_string(), |r| format!("Recall now {}", format::percent(Some(f64::from(r)))))) {
                            span style=(format!("width: {pct:.0}%")) {}
                        }
                        @let due_today = !c.suspended && c.card_state() != CardState::New && clock.date_of(c.due) <= clock.today();
                        span.num.next.today[due_today] {
                            @if c.suspended { "paused" } @else if c.card_state() == CardState::New { "new" } @else { (due_short(&clock, c.due)) }
                        }
                    }
                }
            }
        }
        @if page > 0 || (page + 1) * per_page < total {
            nav.actions.quiet-links aria-label="Pages" {
                @if page > 0 { a.btn href=(format!("{base}&page={}", page - 1)) { "‹ Previous" } }
                @if (page + 1) * per_page < total { a.btn href=(format!("{base}&page={}", page + 1)) { "Next ›" } }
            }
        }
        p.deck-export.small {
            a href=(format!("/decks/merge?with={id}")) { "Merge" }
            a href=(&format!("/decks/{id}/export.csv")) { "Export as CSV" }
        }
    }
}

/// When a card comes back, in a word: "today", "3d", "2mo".
fn due_short(clock: &scheduler::Clock, due: i64) -> String {
    let days = (clock.date_of(due) - clock.today()).num_days();
    match days {
        ..=0 => "today".into(),
        1..=59 => format!("{days}d"),
        60..=729 => format!("{}mo", days / 30),
        _ => format!("{}y", days / 365),
    }
}

/// One-line plain preview of Markdown text for lists.
pub(crate) fn truncate(s: &str, n: usize) -> String {
    let flat: String = s
        .replace('\n', " ")
        .chars()
        .filter(|c| !matches!(c, '*' | '`' | '#' | '_' | '{' | '}'))
        .collect();
    if flat.chars().count() > n {
        flat.chars().take(n).collect::<String>() + "…"
    } else {
        flat
    }
}

/// The edit-deck page; `draft` and `error` when a sent form comes back.
pub(crate) async fn deck_edit_view(
    app: &App,
    user: &User,
    id: i64,
    msg: Option<&str>,
    draft: Option<&Deck>,
    error: Option<&str>,
) -> Result<Markup, AppError> {
    let access = Access::web(user.clone());
    let deck = app.deck(&access, id).await?;
    let presets = app.list_presets(&access).await?;
    let shares = app.outgoing_shares(&access, id).await?;
    let shown = draft.unwrap_or(&deck);
    Ok(layout_in(
        Nav::Decks,
        "Edit namespace",
        Some(user),
        html! {
            (flash(msg))
            p.crumb { a href=(format!("/decks/{id}")) { (deck_plain(&deck.name)) } " / Edit" }
            h1.page-title { "Edit namespace" }
            (form_error(error))
            form.deck-form method="post" action=(format!("/decks/{id}/edit")) {
                (deck_sheet(Some(shown), &presets, Some(shown.preset_id)))
                div.form-foot.set-foot { button.btn.primary type="submit" { "Save" } a href=(format!("/decks/{id}")) { "Cancel" } }
            }
            (deck_more(&deck, &shares))
        },
    ))
}

/// Everything else about a deck, as one more section: rest it, merge,
/// export, share, and delete at the far end.
fn deck_more(deck: &Deck, shares: &[crate::share::OutgoingShare]) -> Markup {
    let id = deck.id;
    html! {
      section.set.more {
        div.set-about { h2 { "More" } p { (rest_words(deck.status)) } }
        div.deck-more {
            form.inline method="post" action=(format!("/decks/{id}/pause")) {
                @match deck.status {
                    DeckStatus::Active => {
                        button.link type="submit" title="Its questions wait until you resume it; the namespace stays on your list." { "Pause namespace" }
                        button.link type="submit" formaction=(format!("/decks/{id}/archive")) title="Puts it away. Progress is kept." { "Archive" }
                    }
                    DeckStatus::Paused => {
                        button.link type="submit" formaction=(format!("/decks/{id}/resume")) { "Resume namespace" }
                        button.link type="submit" formaction=(format!("/decks/{id}/archive")) { "Archive" }
                    }
                    DeckStatus::Archived => {
                        button.link type="submit" formaction=(format!("/decks/{id}/resume")) { "Restore namespace" }
                    }
                }
            }
            a href=(format!("/decks/merge?with={id}")) { "Merge…" }
            a href=(format!("/decks/{id}/export.csv")) { "Export CSV" }
            details #share open[!shares.is_empty()] {
                summary { "Share…" }
                div.fold {
                    p.small.muted { "Send a copy to someone. They get the questions with fresh progress; your namespace stays as it is." }
                    form method="post" action=(format!("/decks/{id}/share")) {
                        label { "Their username"
                            input type="text" name="user" required autocapitalize="none" autocorrect="off" placeholder="name#1234";
                        }
                        button.btn type="submit" { "Share" }
                    }
                    @if !shares.is_empty() {
                        p.small { "Waiting for them to accept:" }
                        ul.list {
                            @for sh in shares {
                                li.item {
                                    span.grow { (sh.to) }
                                    form method="post" action=(format!("/shares/{}/cancel", sh.id)) {
                                        button.link type="submit" { "Cancel" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            span.grow {}
            details.danger {
                summary { "Delete this namespace…" }
                form.fold method="post" action=(format!("/decks/{id}/delete")) {
                    label.check { input type="checkbox" name="confirm" value="1" required; " Yes, delete it and all its questions" }
                    button.btn.danger type="submit" { "Delete namespace" }
                }
            }
        }
      }
    }
}

pub(crate) async fn deck_edit_page(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Flash(msg): Flash,
) -> WebResult {
    Ok(deck_edit_view(&app, &user.0, id, msg.as_deref(), None, None)
        .await?
        .into_response())
}

pub(crate) async fn deck_update(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(f): Form<DeckCreateForm>,
) -> WebResult {
    let result = app
        .update_deck(
            &user.access(),
            id,
            Some(&f.name),
            Some(&f.description),
            f.preset_id,
            Some(f.exam_date.as_deref().unwrap_or("")),
        )
        .await;
    match result {
        Ok(_) => {
            Ok(redirect_msg(format!("/decks/{id}/edit"), "Namespace saved."))
        }
        Err(e) => {
            let msg = fixable(&e).ok_or(e)?;
            let page = deck_edit_view(
                &app,
                &user.0,
                id,
                None,
                Some(&f.draft(id, user.0.id)),
                Some(&msg),
            )
            .await?;
            Ok(form_again(page))
        }
    }
}

pub(crate) async fn deck_delete(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
) -> WebResult {
    or_back(
        format!("/decks/{id}/edit"),
        async {
            let n = app.delete_deck(&user.access(), id).await?;
            Ok(redirect_msg(
                "/",
                &format!(
                    "Namespace deleted, with its {}.",
                    count(n, "question")
                ),
            ))
        }
        .await,
    )
}

/// The decks to pick from for a card: archived ones are put away, except
/// `keep`, the one the card is in or was asked for.
pub(crate) fn open_decks(decks: Vec<Deck>, keep: Option<i64>) -> Vec<Deck> {
    decks
        .into_iter()
        .filter(|d| d.status != DeckStatus::Archived || Some(d.id) == keep)
        .collect()
}

/// What resting means for a deck, said on its pages.
pub(crate) const fn rest_words(status: DeckStatus) -> &'static str {
    match status {
        DeckStatus::Active => {
            "Pausing stops a namespace's questions until you resume it; the namespace stays on your list. Archiving also puts it away. Progress is kept either way."
        }
        DeckStatus::Paused => {
            "Paused. Its questions wait, with their progress, until you resume the namespace."
        }
        DeckStatus::Archived => {
            "Archived. The namespace is put away and its questions wait, with their progress, until you restore it."
        }
    }
}

pub(crate) async fn deck_action(
    State(app): State<AppState>,
    user: WebUser,
    Path((id, action)): Path<(i64, String)>,
) -> WebResult {
    or_back(
        format!("/decks/{id}"),
        async {
            let (status, msg) = match action.as_str() {
                "pause" => (DeckStatus::Paused, "Namespace paused."),
                "archive" => (
                    DeckStatus::Archived,
                    "Namespace archived. Find it under archived namespaces below.",
                ),
                "resume" => (DeckStatus::Active, "Namespace back in study."),
                _ => return Err(AppError::bad("unknown action")),
            };
            app.set_deck_status(&user.access(), id, status).await?;
            // An archived deck leaves the list: home is where it went from.
            let to = if status == DeckStatus::Archived {
                "/".to_string()
            } else {
                format!("/decks/{id}")
            };
            Ok(redirect_msg(to, msg))
        }
        .await,
    )
}

pub(crate) async fn archived_page(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
) -> WebResult {
    let access = user.access();
    let decks: Vec<_> = app
        .deck_summaries(&access)
        .await?
        .into_iter()
        .filter(|d| d.deck.status == DeckStatus::Archived)
        .collect();
    Ok(layout_in(
        Nav::Decks,
        "Archived namespaces",
        Some(&user.0),
        html! {
            (flash(msg.as_deref()))
            (parent("/", "Namespaces"))
            h1 { "Archived namespaces" }
            @if decks.is_empty() {
                p.empty.muted { "Nothing archived. Archive a namespace from its settings to put it away." }
            } @else {
                p.muted { "Put away, with their progress. Open one to restore it." }
                ul.list.decks.archived {
                    @for d in &decks {
                        li {
                            a.row href=(format!("/decks/{}", d.deck.id)) {
                                span.grow { span.deck-name { (deck_title(&d.deck.name)) } }
                                span.num.small.muted { (count(d.total, "question")) }
                                span.chev aria-hidden="true" { "›" }
                            }
                        }
                    }
                }
            }
        },
    )
    .into_response())
}

pub(crate) async fn deck_export(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
) -> WebResult {
    let access = user.access();
    let deck = app.deck(&access, id).await?;
    let csv = app.export_csv(&access, id).await?;
    let name = deck_plain(&deck.name);
    // Plain ASCII for old browsers, the real name (UTF-8) for the rest.
    let ascii: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{ascii}.csv\"; filename*=UTF-8''{}.csv", urlenc(&name)),
            ),
        ],
        csv,
    )
        .into_response())
}
