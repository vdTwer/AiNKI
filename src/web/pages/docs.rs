//! Docs: making one, and the doc itself (Library lists them),
//! which is its own editor. Without JavaScript a doc shows as rendered
//! text with its source in a plain box below; with it, editor.js turns the
//! page into one editor that renders every block but the one being
//! written, with the same code as here (ainki-core, as WebAssembly).

use ainki_core::doc::{self as core_doc, Context, Entry};

use crate::service::{Doc, DocEdit, Memory, Offer, Readiness};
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
        .add_tags(&["details", "summary"])
        .add_tag_attributes("details", &["class", "open"])
        .add_tag_attributes("summary", &["class"])
        .add_tag_attributes("span", &["class"])
        .add_tag_attributes("div", &["class"])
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
                "id": e.id, "title": e.title,
            })
        })
        .collect();
    // In a <script> element "</" would end it early.
    serde_json::Value::Array(docs).to_string().replace("</", "<\\/")
}

#[derive(Deserialize)]
pub(crate) struct NewDocQuery {
    title: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct NewDocForm {
    title: String,
}

/// Makes a doc. No title is "Untitled"; a title you already have gets a
/// number ("Untitled 2"), since titles are unique.
async fn make_doc(
    app: &App,
    access: &Access,
    title: &str,
) -> Result<Doc, AppError> {
    let title = title.trim();
    let base = if title.is_empty() { "Untitled" } else { title };
    for n in 1..=100 {
        let title =
            if n == 1 { base.to_string() } else { format!("{base} {n}") };
        match app.create_doc(access, &title, "", &[]).await {
            Err(AppError::Conflict(_)) => {}
            made => return made,
        }
    }
    Err(AppError::Conflict(format!(
        "too many docs called \u{201c}{base}\u{201d}"
    )))
}

/// New doc: no form. The doc is made at once and opens with its title
/// ready to type over. A link to a doc not made yet makes that one, or
/// opens it if it exists by now. Asked from another site, it asks first,
/// so a stranger's page can't make docs for you.
pub(crate) async fn doc_new_page(
    State(app): State<AppState>,
    user: WebUser,
    headers: HeaderMap,
    Query(q): Query<NewDocQuery>,
) -> WebResult {
    let access = user.access();
    let target = q.title.unwrap_or_default();
    let target = target.trim();
    if !target.is_empty() {
        let index = app.doc_index(&access).await?;
        if let Some(e) = core_doc::resolve(&index, target) {
            return Ok(redirect(format!("/docs/{}", e.id)));
        }
    }
    let ours = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == "same-origin" || v == "none");
    if !ours {
        return Ok(layout_in(
            Nav::Add,
            "New doc",
            Some(&user.0),
            html! {
                h1 { "Make this doc?" }
                form method="post" action="/docs/new" {
                    p.lede { @if target.is_empty() { "A new doc." } @else { (target) } }
                    input type="hidden" name="title" value=(target);
                    div.form-foot { button.btn.primary type="submit" autofocus { "Make the doc" } }
                }
            },
        )
        .into_response());
    }
    let doc = make_doc(&app, &access, target).await?;
    Ok(redirect(format!("/docs/{}?new=1", doc.id)))
}

pub(crate) async fn doc_create(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<NewDocForm>,
) -> WebResult {
    let doc = make_doc(&app, &user.access(), &f.title).await?;
    Ok(redirect(format!("/docs/{}?new=1", doc.id)))
}

/// Opening a doc at one of its questions, as "Fix it in the doc" does
/// after a miss: the editor starts there, and Esc goes back to studying.
#[derive(Deserialize, Default)]
pub(crate) struct DocAt {
    card: Option<i64>,
    study: Option<u8>,
    /// The tag the session studies, if any.
    tag: Option<String>,
    /// Just made: the title is selected, ready to type over.
    new: Option<u8>,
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
    new: bool,
    /// The title field as sent, when a save comes back with a problem.
    title: Option<String>,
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
    let (index, linked, tags) = tokio::try_join!(
        app.doc_index(&access),
        app.backlinks(&access, id),
        app.tag_names(&access),
    )?;
    let (memory, offers) =
        tokio::try_join!(app.doc_memory(&access, id), app.offers(&access),)?;
    let open =
        offers.into_iter().filter(|o| o.question.doc_id == Some(id)).collect();
    let mut opened = Opened {
        msg,
        memory,
        open,
        back: (q.study == Some(1)).then(|| study_url(q.tag.as_deref())),
        new: q.new == Some(1),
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
        doc_sheet(&doc, &index, &linked, &tags, &opened),
    )
    .into_response())
}

/// The doc's page: the form that holds its title, tags and text, what
/// links to it, and deleting it.
fn doc_sheet(
    doc: &Doc,
    index: &[Entry],
    linked: &[Entry],
    known: &[String],
    opened: &Opened,
) -> Markup {
    let cx = Context { index, doc: Some(doc.id) };
    html! {
        (flash(opened.msg.as_deref()))
        @if let Some(back) = &opened.back {
            p.back-study { a href=(back) { "← Back to studying" } " " span.key { "Esc" } }
        }
        (form_error(opened.error.as_deref()))
        form.doc #doc-form method="post" action=(format!("/docs/{}", doc.id)) data-doc=(doc.id) data-at=[opened.at] data-back=[opened.back.as_deref()] data-new=[opened.new.then_some("1")] {
            input.doc-title type="text" name="title" value=(opened.title.clone().unwrap_or_else(|| doc.title.clone())) required autofocus[opened.new] spellcheck="false" aria-label="Title";
            // The doc's own tags, under its title. Its questions have theirs.
            div.doc-tagset { (tags_field(&doc.tags, known)) }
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
            @if !opened.memory.is_empty() {
                details.asked #retag {
                    summary { "Tag its questions" }
                    form.fold method="post" action=(format!("/docs/{}/retag", doc.id)) {
                        p.small.muted { "Its questions keep their own tags; the doc's are not passed on. Add tags to all " (count(num::usize_i64(opened.memory.len()), "question")) ", or take them off." }
                        (tags_field(&[], known))
                        div.actions {
                            button.btn type="submit" name="how" value="add" { "Add to all" }
                            button.btn type="submit" name="how" value="remove" { "Take off all" }
                        }
                    }
                }
                details.asked #settings {
                    summary { "How its questions are asked" }
                    form.fold method="post" action=(format!("/docs/{}/settings", doc.id)) {
                        p.small.muted { "For its " (count(num::usize_i64(opened.memory.len()), "question")) ". What you leave as it is stays as each question has it." }
                        div.set-rows { (settings_fields(None)) }
                        button.btn type="submit" { "Set for all " (count(num::usize_i64(opened.memory.len()), "question")) }
                    }
                }
            }
            @if !linked.is_empty() {
                section.doc-linked {
                    h2.label { "Linked from" }
                    ul.list {
                        @for e in linked {
                            li { a.row href=(format!("/docs/{}", e.id)) {
                                span.grow { (e.title) }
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
    body: String,
    /// Left out, the tags stay as they are.
    tags: Option<String>,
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
    let tags = f.tags.as_deref().map(ainki_core::tag::set).transpose();
    let saved = async {
        let tags = tags.map_err(AppError::bad)?;
        let edit = DocEdit {
            title: Patch::Set(f.title.trim().to_string()),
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
                doc.body = f.body;
                if let Some(tags) = &f.tags {
                    doc.tags =
                        tags.split_whitespace().map(str::to_string).collect();
                }
                let (index, linked, tags) = tokio::try_join!(
                    app.doc_index(&access),
                    app.backlinks(&access, id),
                    app.tag_names(&access),
                )?;
                Ok(form_again(layout_in(
                    Nav::Library,
                    &doc.title,
                    Some(&user.0),
                    doc_sheet(
                        &doc,
                        &index,
                        &linked,
                        &tags,
                        &Opened {
                            error: Some(msg),
                            title: Some(f.title),
                            ..Opened::default()
                        },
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
    Ok(redirect_msg("/library", &format!("Deleted {}.", doc.title)))
}

/// Settings for every question written in a doc.
pub(crate) async fn doc_settings(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(f): Form<AskedForm>,
) -> WebResult {
    let back = format!("/docs/{id}");
    or_back(
        back.clone(),
        async {
            let n = app
                .set_question_settings(
                    &user.access(),
                    &Questions::Doc(id),
                    &f.settings(false)?,
                )
                .await?;
            Ok(redirect_msg(back, &settings_saved(n)))
        }
        .await,
    )
}

#[derive(Deserialize)]
pub(crate) struct RetagForm {
    #[serde(default)]
    tags: String,
    how: String,
}

/// Adds tags to every question written in a doc, or takes them off.
pub(crate) async fn doc_retag(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(f): Form<RetagForm>,
) -> WebResult {
    let back = format!("/docs/{id}");
    or_back(
        back.clone(),
        async {
            let tags = ainki_core::tag::set(&f.tags).map_err(AppError::bad)?;
            if tags.is_empty() {
                return Err(AppError::bad("name a tag first"));
            }
            let (add, remove): (&[String], &[String]) = match f.how.as_str() {
                "add" => (&tags, &[]),
                "remove" => (&[], &tags),
                _ => return Err(AppError::bad("unknown action")),
            };
            let n = app
                .retag_questions(
                    &user.access(),
                    &Questions::Doc(id),
                    add,
                    remove,
                )
                .await?;
            let done = if add.is_empty() { "Taken off" } else { "Added to" };
            Ok(redirect_msg(
                back,
                &format!("{done} {}.", count(num::usize_i64(n), "question")),
            ))
        }
        .await,
    )
}
