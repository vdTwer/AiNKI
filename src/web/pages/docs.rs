//! Docs: making one, and the doc itself (Library lists them),
//! which is its own editor. Without JavaScript a doc shows as rendered
//! text with its source in a plain box below; with it, editor.js turns the
//! page into one editor that renders every block but the one being
//! written, with the same code as here (ainki-core, as WebAssembly).

use ainki_core::doc::{self as core_doc, Context, Entry};

use crate::service::{Doc, DocEdit, DocSummary, Memory, Offer, Readiness};
#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;

/// A doc as HTML: rendered by ainki-core, then sanitized once more like
/// card text (with the classes and ids docs use).
pub(crate) fn doc_html(body: &str, cx: Context<'_>) -> String {
    ammonia::Builder::default()
        .rm_tags(&["img"])
        .link_rel(Some("noopener noreferrer nofollow"))
        .add_tag_attributes("a", &["class"])
        .add_tag_attributes("p", &["class"])
        .add_tag_attributes("h1", &["id"])
        .add_tag_attributes("h2", &["id"])
        .add_tag_attributes("h3", &["id"])
        .add_tag_attributes("h4", &["id"])
        .add_tag_attributes("h5", &["id"])
        .add_tag_attributes("h6", &["id"])
        .clean(&core_doc::render(body, cx))
        .to_string()
}

/// The docs links can point to, as editor.js reads them.
fn index_json(index: &[Entry]) -> String {
    let docs: Vec<serde_json::Value> = index
        .iter()
        .map(|e| {
            serde_json::json!({
                "id": e.id, "deck_id": e.deck_id, "deck": e.deck, "title": e.title,
            })
        })
        .collect();
    // In a <script> element "</" would end it early.
    serde_json::Value::Array(docs).to_string().replace("</", "<\\/")
}

#[derive(Deserialize)]
pub(crate) struct NewDocQuery {
    deck: Option<i64>,
    title: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct NewDocForm {
    namespace: String,
    title: String,
}

fn new_doc_form(
    decks: &[Deck],
    namespace: &str,
    title: &str,
    error: Option<&str>,
) -> Markup {
    html! {
        (add_head("doc", "New doc", html! {}))
        (form_error(error))
        form method="post" action="/docs/new" {
            section.set {
                div.set-about { h2 { "Doc" } p { "Notes that explain a topic, with questions written right into the text." } }
                div.set-rows {
                    label.set-field { "Title"
                        input type="text" name="title" required autofocus placeholder="e.g. Irregular verbs" value=(title) maxlength=(core_doc::TITLE_MAX);
                    }
                    label.set-field { "Namespace"
                        (namespace_field(decks, namespace, None))
                    }
                }
            }
            div.form-foot.set-foot { button.btn.primary type="submit" { "Make the doc" } }
        }
    }
}

pub(crate) async fn doc_new_page(
    State(app): State<AppState>,
    user: WebUser,
    Query(q): Query<NewDocQuery>,
) -> WebResult {
    let access = user.access();
    let decks = open_decks(app.namespaces(&access).await?, q.deck);
    let title = q.title.unwrap_or_default();
    // A link to a doc that exists by now goes there.
    if let Some(deck) = q.deck
        && !title.trim().is_empty()
    {
        let index = app.doc_index(&access).await?;
        if let Some(e) = core_doc::resolve(&index, deck, &title) {
            return Ok(redirect(format!("/docs/{}", e.id)));
        }
    }
    // From a link like [[Spanish/Verbs]]: the title without its deck.
    let shown = title.rsplit('/').next().unwrap_or_default().trim().to_string();
    // The namespace from the link, else the one last added to.
    let last = match q.deck {
        Some(d) => Some(d),
        None => app
            .last_used_deck(&access)
            .await?
            .or_else(|| decks.first().map(|d| d.id)),
    };
    let namespace = path_of(&app, &access, &decks, last).await?;
    Ok(layout_in(
        Nav::Add,
        "New doc",
        Some(&user.0),
        new_doc_form(&decks, &namespace, &shown, None),
    )
    .into_response())
}

pub(crate) async fn doc_create(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<NewDocForm>,
) -> WebResult {
    let access = user.access();
    let made = async {
        // A path not taken yet makes the namespace.
        let (ns, _) = app.namespace(&access, &f.namespace).await?;
        app.create_doc(&access, ns.id, &f.title, "").await
    }
    .await;
    match made {
        Ok(doc) => Ok(redirect(format!("/docs/{}", doc.id))),
        Err(e) => match fixable(&e) {
            Some(msg) => {
                let decks = open_decks(app.namespaces(&access).await?, None);
                Ok(form_again(layout_in(
                    Nav::Add,
                    "New doc",
                    Some(&user.0),
                    new_doc_form(&decks, &f.namespace, &f.title, Some(&msg)),
                )))
            }
            None => Err(e.into()),
        },
    }
}

/// Opening a doc at one of its questions, as "Fix it in the doc" does
/// after a miss: the editor starts there, and Esc goes back to studying.
#[derive(Deserialize, Default)]
pub(crate) struct DocAt {
    card: Option<i64>,
    study: Option<u8>,
    deck: Option<i64>,
}

/// How the doc page opens: a message over it, a problem with what was
/// sent, where the editor starts and where Esc leads.
#[derive(Default)]
struct Opened {
    msg: Option<String>,
    error: Option<String>,
    /// The doc's questions, with how well each is remembered, and its open
    /// questions, for "What you remember" under More.
    memory: Vec<(Card, Memory)>,
    open: Vec<Offer>,
    /// The end of the question's block, counted as the editor counts
    /// (UTF-16 code units).
    at: Option<usize>,
    back: Option<String>,
}

pub(crate) async fn doc_page(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Flash(msg): Flash,
    Query(q): Query<DocAt>,
) -> WebResult {
    let access = user.access();
    let doc = app.doc(&access, id).await?;
    let (index, decks, linked, tags) = tokio::try_join!(
        app.doc_index(&access),
        app.namespaces(&access),
        app.backlinks(&access, id),
        app.doc_tags(&access),
    )?;
    let (memory, offers) =
        tokio::try_join!(app.doc_memory(&access, id), app.offers(&access),)?;
    let open =
        offers.into_iter().filter(|o| o.question.doc_id == Some(id)).collect();
    let mut opened = Opened {
        msg,
        memory,
        open,
        back: (q.study == Some(1)).then(|| study_url(q.deck)),
        ..Opened::default()
    };
    if let Some(card) = q.card
        && let Ok(card) = app.card(&access, card).await
        && card.doc_id == Some(doc.id)
        && let Some(block) = crate::service::card_block(&doc.body, &card)
    {
        opened.at = doc
            .body
            .get(..block.range.end)
            .map(|before| before.encode_utf16().count());
    }
    Ok(layout_in(
        Nav::Library,
        &doc.title,
        Some(&user.0),
        doc_sheet(&doc, &index, &decks, &linked, &tags, &opened),
    )
    .into_response())
}

/// The doc's page: the form that holds its title, deck and text, what
/// links to it, and deleting it.
fn doc_sheet(
    doc: &Doc,
    index: &[Entry],
    decks: &[Deck],
    linked: &[Entry],
    tags: &[(String, i64)],
    opened: &Opened,
) -> Markup {
    let cx = Context { index, deck: doc.deck_id, doc: Some(doc.id) };
    let deck_name = decks
        .iter()
        .find(|d| d.id == doc.deck_id)
        .map_or("", |d| d.name.as_str());
    let tag_names: Vec<&str> = tags.iter().map(|(t, _)| t.as_str()).collect();
    html! {
        (flash(opened.msg.as_deref()))
        @if let Some(back) = &opened.back {
            p.back-study { a href=(back) { "← Back to studying" } " " span.key { "Esc" } }
        }
        // The namespace is the crumb: the deck's path, to the deck.
        p.crumb { a href=(format!("/decks/{}", doc.deck_id)) { (deck_path(deck_name)) } " /" }
        (form_error(opened.error.as_deref()))
        form.doc #doc-form method="post" action=(format!("/docs/{}", doc.id)) data-doc=(doc.id) data-deck=(doc.deck_id) data-at=[opened.at] data-back=[opened.back.as_deref()] {
            input.doc-title type="text" name="title" value=(doc.title) required maxlength=(core_doc::TITLE_MAX) aria-label="Title";
            // The doc's tags, under its title; the editor makes them chips.
            div.doc-tagset {
                input.doc-tags type="text" name="tags" value=(doc.tags.join(" ")) placeholder="Tags, split by spaces" list="doc-tag-list" aria-label="Tags" autocomplete="off" autocapitalize="none" spellcheck="false";
                datalist #doc-tag-list { @for t in &tag_names { option value=(t) {} } }
            }
            div.doc-view.doc-text { (PreEscaped(doc_html(&doc.body, cx))) }
            details.doc-source open[doc.body.is_empty()] {
                summary { "Edit the text" }
                textarea name="body" rows="18" spellcheck="true" aria-label="Text" { (doc.body) }
            }
            div.doc-foot {
                span.doc-status.muted.small role="status" {}
                button.btn.doc-save type="submit" { "Save" }
            }
            script #doc-index type="application/json" { (PreEscaped(index_json(index))) }
        }
        // Everything but the text waits behind one quiet "More".
        details.doc-more {
            summary { "More" }
            @if !opened.memory.is_empty() || !opened.open.is_empty() {
                (remembered(&opened.memory, &opened.open))
            }
            label.doc-deck { span.muted { "In " }
                (namespace_field(decks, deck_name, Some("doc-form")))
            }
            @if !linked.is_empty() {
                section.doc-linked {
                    h2.label { "Linked from" }
                    ul.list {
                        @for e in linked {
                            li { a.row href=(format!("/docs/{}", e.id)) {
                                span.grow { (e.title) }
                                @if e.deck_id != doc.deck_id { span.muted.small { (deck_plain(&e.deck)) } }
                            } }
                        }
                    }
                }
            }
            details.danger {
                summary { "Delete this doc" }
                form method="post" action=(format!("/docs/{}/delete", doc.id)) {
                    p { "The doc goes for good. Links to it stay in other docs and offer to make it again." }
                    button.btn.danger type="submit" { "Delete " (doc.title) }
                }
            }
        }
        script type="module" src=(format!("/editor.js?v={}", asset_version())) {}
    }
}

/// "What you remember": how solid each question of the doc is, and its
/// open questions, with a line that sums it up.
fn remembered(memory: &[(Card, Memory)], open: &[Offer]) -> Markup {
    let solid = memory
        .iter()
        .filter(|(_, m)| matches!(m, Memory::Solid { .. }))
        .count();
    let fading = memory
        .iter()
        .filter(|(_, m)| matches!(m, Memory::Fading { .. }))
        .count();
    let n = num::usize_i64(memory.len());
    let mut sum = String::new();
    if n == 1 {
        sum = if solid == 1 {
            "The question is solid.".into()
        } else {
            "The question is not solid yet.".into()
        };
    } else if n > 1 && solid == 0 {
        sum = format!(
            "None of the {} is solid yet.",
            format::count_words(n, "question")
        );
    } else if n > 1 {
        let s = num::usize_i64(solid);
        sum = format!(
            "{} of {} {} solid.",
            capitalized(&format::spelled(s)),
            format::count_words(n, "question"),
            format::agree(s, "is", "are")
        );
    }
    if fading > 0 && n > 1 {
        let verb = format::agree(num::usize_i64(fading), "is", "are");
        sum.push_str(&format!(
            " {} {verb} fading.",
            capitalized(&format::spelled(num::usize_i64(fading)))
        ));
    }
    html! {
        section.doc-memory {
            h2 { "What you remember" }
            @if !sum.is_empty() { p { (sum) } }
            ul.list {
                @for (c, m) in memory {
                    li { a.row href=(format!("/cards/{}", c.id)) {
                        span.mark.q aria-hidden="true" {}
                        span.grow { (markdown::plain(&c.front)) }
                        span.muted.small { (memory_words(*m)) }
                        progress.recall max="1" value=(format!("{:.2}", recall_of(*m))) title=(format!("Recall now: {}", format::percent(Some(recall_of(*m))))) {}
                    } }
                }
                @for o in open {
                    li { a.row href=(format!("/library/open#q{}", o.question.id)) {
                        span.mark.open aria-hidden="true" {}
                        span.grow { (markdown::plain(&o.question.front)) }
                        span.muted.small { (match o.readiness {
                            Readiness::Waiting { .. } | Readiness::Ready { .. } => "open, ready",
                            _ => "open",
                        }) }
                        span.recall-none aria-hidden="true" {}
                    } }
                }
            }
        }
    }
}

/// "Two" from "two".
fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// How a question is remembered, in a few words.
fn memory_words(m: Memory) -> String {
    match m {
        Memory::New => "not tested yet".into(),
        Memory::Solid { days, .. } => {
            format!("solid, {}", format::count(days, "day"))
        }
        Memory::Fading { missed_today: true, .. } => {
            "fading, missed today".into()
        }
        Memory::Fading { recall, .. } => {
            format!("fading, {} recall", format::percent(Some(recall)))
        }
        Memory::Growing { days, .. } => {
            format!("growing, {}", format::count(days, "day"))
        }
    }
}

const fn recall_of(m: Memory) -> f64 {
    match m {
        Memory::New => 0.0,
        Memory::Solid { recall, .. }
        | Memory::Fading { recall, .. }
        | Memory::Growing { recall, .. } => recall,
    }
}

#[derive(Deserialize)]
pub(crate) struct DocForm {
    title: String,
    /// The namespace's path; a new one is made.
    namespace: String,
    body: String,
    /// Left out, the tags stay as they are.
    tags: Option<String>,
}

/// A deck's path for a crumb: "Languages / Spanish".
fn deck_path(name: &str) -> String {
    let parts: Vec<&str> =
        name.split("::").map(str::trim).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() { name.to_string() } else { parts.join(" / ") }
}

/// Saves a doc. The editor saves as you write (header
/// `x-ainki-autosave`): it gets 204, or the problem as text with its
/// status. The form without JavaScript gets the page.
pub(crate) async fn doc_save(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(f): Form<DocForm>,
) -> WebResult {
    let access = user.access();
    let autosave = headers.contains_key("x-ainki-autosave");
    let tags = f.tags.as_deref().map(core_doc::tag_set).transpose();
    let saved = async {
        let tags = tags.map_err(AppError::bad)?;
        // Someone else's doc is not found before any namespace is made.
        app.doc(&access, id).await?;
        let (ns, _) = app.namespace(&access, &f.namespace).await?;
        let edit = DocEdit {
            title: Patch::Set(f.title.clone()),
            deck_id: Patch::Set(ns.id),
            // Text areas send Windows line breaks.
            body: Patch::Set(f.body.replace("\r\n", "\n")),
            tags: tags.map_or(Patch::Keep, Patch::Set),
        };
        app.update_doc(&access, id, edit).await
    }
    .await;
    match saved {
        Ok(_) if autosave => Ok(StatusCode::NO_CONTENT.into_response()),
        Ok(_) => Ok(redirect_msg(format!("/docs/{id}"), "Saved.")),
        Err(e) => match fixable(&e) {
            Some(msg) if autosave => Ok((status_of(&e), msg).into_response()),
            Some(msg) => {
                let mut doc = app.doc(&access, id).await?;
                doc.title = f.title;
                doc.body = f.body;
                if let Some(tags) = &f.tags {
                    doc.tags =
                        tags.split_whitespace().map(str::to_string).collect();
                }
                let (index, decks, linked, tags) = tokio::try_join!(
                    app.doc_index(&access),
                    app.namespaces(&access),
                    app.backlinks(&access, id),
                    app.doc_tags(&access),
                )?;
                Ok(form_again(layout_in(
                    Nav::Library,
                    &doc.title,
                    Some(&user.0),
                    doc_sheet(
                        &doc,
                        &index,
                        &decks,
                        &linked,
                        &tags,
                        &Opened { error: Some(msg), ..Opened::default() },
                    ),
                )))
            }
            None => Err(e.into()),
        },
    }
}

const fn status_of(e: &AppError) -> StatusCode {
    match e {
        AppError::Conflict(_) => StatusCode::CONFLICT,
        AppError::Forbidden(_) => StatusCode::FORBIDDEN,
        _ => StatusCode::BAD_REQUEST,
    }
}

pub(crate) async fn doc_delete(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
) -> WebResult {
    let access = user.access();
    let doc = app.doc(&access, id).await?;
    app.delete_doc(&access, id).await?;
    Ok(redirect_msg(
        format!("/library?deck={}", doc.deck_id),
        &format!("Deleted {}.", doc.title),
    ))
}

/// The docs of one deck, on the deck's page, under its cards.
pub(crate) fn deck_docs(deck_id: i64, docs: &[DocSummary]) -> Markup {
    html! {
        section.deck-docs {
            h2.label { a href=(format!("/library?deck={deck_id}")) { "Docs" } }
            ul.list.doc-list {
                @for d in docs {
                    li { a.row href=(format!("/docs/{}", d.id)) {
                        span.grow { (d.title) }
                        @for t in &d.tags { span.tag-name.small { (t) } }
                    } }
                }
            }
        }
    }
}
