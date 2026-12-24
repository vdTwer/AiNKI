//! Docs: the list (by deck, or by tag), making one, and the doc itself,
//! which is its own editor. Without JavaScript a doc shows as rendered
//! text with its source in a plain box below; with it, editor.js turns the
//! page into one editor that renders every block but the one being
//! written, with the same code as here (ainki-core, as WebAssembly).

use ainki_core::doc::{self as core_doc, Context, Entry};

use crate::service::{Doc, DocEdit, DocFilter, DocSummary};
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
pub(crate) struct DocsQuery {
    tag: Option<String>,
    deck: Option<i64>,
}

pub(crate) async fn docs_page(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
    Query(q): Query<DocsQuery>,
) -> WebResult {
    let access = user.access();
    let tag =
        q.tag.filter(|t| !t.trim().is_empty()).map(|t| t.trim().to_lowercase());
    let filter = DocFilter { deck_id: q.deck, tag: tag.clone() };
    let (docs, tags, decks) = tokio::try_join!(
        app.docs(&access, &filter),
        app.doc_tags(&access),
        app.decks(&access),
    )?;
    let mut by_deck: Vec<(&str, i64, Vec<&DocSummary>)> = Vec::new();
    let mut sorted: Vec<&DocSummary> = docs.iter().collect();
    sorted.sort_by(|a, b| {
        deck_plain(&a.deck)
            .to_lowercase()
            .cmp(&deck_plain(&b.deck).to_lowercase())
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    for d in sorted {
        match by_deck.last_mut() {
            Some((_, deck, list)) if *deck == d.deck_id => list.push(d),
            _ => by_deck.push((&d.deck, d.deck_id, vec![d])),
        }
    }
    let new_href = q.deck.map_or_else(
        || "/docs/new".to_string(),
        |d| format!("/docs/new?deck={d}"),
    );
    Ok(layout_in(
        Nav::Docs,
        "Docs",
        Some(&user.0),
        html! {
            (flash(msg.as_deref()))
            div.page-head {
                h1 { "Docs" }
                @if !decks.is_empty() { a.btn.primary href=(new_href) { "New doc" } }
            }
            @if let Some(t) = &tag {
                p.lede { "Tagged " span.tag-name { "#" (t) } ". " a href="/docs" { "All docs" } }
            } @else {
                p.lede { "Notes in your decks, linked with " code { "[[Title]]" } " and tagged with " code { "#tag" } "." }
            }
            @if !tags.is_empty() {
                nav.doc-tags aria-label="Tags" {
                    @for (t, n) in &tags {
                        a.tag href=(format!("/docs?tag={}", urlenc(t))) aria-current=[(tag.as_deref() == Some(t.as_str())).then_some("page")] title=(count(*n, "doc")) { "#" (t) }
                    }
                }
            }
            @if decks.is_empty() {
                p.muted { "Docs live in decks. " a href="/decks/new" { "Make a deck" } " first." }
            } @else if docs.is_empty() {
                p.muted { @if tag.is_some() { "No doc has this tag." } @else { "No docs yet." } }
            }
            @for (deck, deck_id, list) in &by_deck {
                section.doc-group {
                    h2.label { a href=(format!("/decks/{deck_id}")) { (deck_plain(deck)) } }
                    ul.list.doc-list {
                        @for d in list {
                            li {
                                a.row href=(format!("/docs/{}", d.id)) {
                                    span.grow { (d.title) }
                                    @if !d.tags.is_empty() {
                                        span.muted.small { @for t in &d.tags { "#" (t) " " } }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
    )
    .into_response())
}

#[derive(Deserialize)]
pub(crate) struct NewDocQuery {
    deck: Option<i64>,
    title: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct NewDocForm {
    deck_id: i64,
    title: String,
}

fn new_doc_form(
    decks: &[Deck],
    deck: Option<i64>,
    title: &str,
    error: Option<&str>,
) -> Markup {
    html! {
        (parent("/docs", "Docs"))
        h1 { "New doc" }
        (form_error(error))
        form.set-rows method="post" action="/docs/new" {
            label.set-row { span { "Title" } input.wide type="text" name="title" required autofocus value=(title) maxlength=(core_doc::TITLE_MAX); }
            label.set-row { span { "Deck" }
                select name="deck_id" {
                    @for d in decks { option value=(d.id) selected[Some(d.id) == deck] { (deck_plain(&d.name)) } }
                }
            }
            div.form-foot { button.btn.primary type="submit" { "Make the doc" } }
        }
    }
}

pub(crate) async fn doc_new_page(
    State(app): State<AppState>,
    user: WebUser,
    Query(q): Query<NewDocQuery>,
) -> WebResult {
    let access = user.access();
    let decks = app.decks(&access).await?;
    if decks.is_empty() {
        return Ok(redirect_msg(
            "/decks/new",
            "Docs live in decks: make one first.",
        ));
    }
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
    Ok(layout_in(
        Nav::Docs,
        "New doc",
        Some(&user.0),
        new_doc_form(&decks, q.deck, &shown, None),
    )
    .into_response())
}

pub(crate) async fn doc_create(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<NewDocForm>,
) -> WebResult {
    let access = user.access();
    match app.create_doc(&access, f.deck_id, &f.title, "").await {
        Ok(doc) => Ok(redirect(format!("/docs/{}", doc.id))),
        Err(e) => match fixable(&e) {
            Some(msg) => {
                let decks = app.decks(&access).await?;
                Ok(form_again(layout_in(
                    Nav::Docs,
                    "New doc",
                    Some(&user.0),
                    new_doc_form(&decks, Some(f.deck_id), &f.title, Some(&msg)),
                )))
            }
            None => Err(e.into()),
        },
    }
}

pub(crate) async fn doc_page(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Flash(msg): Flash,
) -> WebResult {
    let access = user.access();
    let doc = app.doc(&access, id).await?;
    let (index, decks, linked, tags) = tokio::try_join!(
        app.doc_index(&access),
        app.decks(&access),
        app.backlinks(&access, id),
        app.doc_tags(&access),
    )?;
    Ok(layout_in(
        Nav::Docs,
        &doc.title,
        Some(&user.0),
        doc_sheet(&doc, &index, &decks, &linked, &tags, msg.as_deref(), None),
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
    msg: Option<&str>,
    error: Option<&str>,
) -> Markup {
    let cx = Context { index, deck: doc.deck_id, doc: Some(doc.id) };
    let deck_name = decks
        .iter()
        .find(|d| d.id == doc.deck_id)
        .map_or("", |d| d.name.as_str());
    let tag_names: Vec<&str> = tags.iter().map(|(t, _)| t.as_str()).collect();
    html! {
        (flash(msg))
        // The namespace is the crumb: the deck's path, to the deck.
        p.crumb { a href=(format!("/decks/{}", doc.deck_id)) { (deck_path(deck_name)) } " /" }
        (form_error(error))
        form.doc #doc-form method="post" action=(format!("/docs/{}", doc.id)) data-doc=(doc.id) data-deck=(doc.deck_id) {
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
            label.doc-deck { span.muted { "In " }
                select name="deck_id" form="doc-form" aria-label="Deck" {
                    @for d in decks { option value=(d.id) selected[d.id == doc.deck_id] { (deck_plain(&d.name)) } }
                }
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

#[derive(Deserialize)]
pub(crate) struct DocForm {
    title: String,
    deck_id: i64,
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
    let saved = match tags {
        Ok(tags) => {
            let edit = DocEdit {
                title: Patch::Set(f.title.clone()),
                deck_id: Patch::Set(f.deck_id),
                // Text areas send Windows line breaks.
                body: Patch::Set(f.body.replace("\r\n", "\n")),
                tags: tags.map_or(Patch::Keep, Patch::Set),
            };
            app.update_doc(&access, id, edit).await
        }
        Err(msg) => Err(AppError::bad(msg)),
    };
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
                    app.decks(&access),
                    app.backlinks(&access, id),
                    app.doc_tags(&access),
                )?;
                Ok(form_again(layout_in(
                    Nav::Docs,
                    &doc.title,
                    Some(&user.0),
                    doc_sheet(
                        &doc,
                        &index,
                        &decks,
                        &linked,
                        &tags,
                        None,
                        Some(&msg),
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
        format!("/docs?deck={}", doc.deck_id),
        &format!("Deleted {}.", doc.title),
    ))
}

/// The docs of one deck, on the deck's page, under its cards.
pub(crate) fn deck_docs(deck_id: i64, docs: &[DocSummary]) -> Markup {
    html! {
        section.deck-docs {
            h2.label { a href=(format!("/docs?deck={deck_id}")) { "Docs" } }
            ul.list.doc-list {
                @for d in docs {
                    li { a.row href=(format!("/docs/{}", d.id)) {
                        span.grow { (d.title) }
                        @if !d.tags.is_empty() { span.muted.small { @for t in &d.tags { "#" (t) " " } } }
                    } }
                }
            }
        }
    }
}
