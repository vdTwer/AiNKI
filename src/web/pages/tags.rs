//! A tag's page: what carries it, studying it, pausing it, how its
//! questions are asked, and renaming, sharing, exporting or removing it.
//! A tag nests with `/`: `uni/biology` is under `uni`, and what is said
//! of a tag holds for those under it too.

#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;

/// The tag in a path or a form, checked: what the server keeps.
fn tag_of(raw: &str) -> Result<String, AppError> {
    ainki_core::tag::tag(raw)
        .ok_or_else(|| AppError::bad(format!("“{}” isn't a tag", raw.trim())))
}

/// A tag's page address.
pub(crate) fn tag_href(tag: &str) -> String {
    format!("/tags/{tag}")
}

/// The tags above this one as a quiet line, each a link: "uni / biology /".
pub(crate) fn tag_crumb(tag: &str) -> Markup {
    // Each tag above, with its last part: "uni/biology" and "biology".
    let above: Vec<(&str, &str)> = tag
        .match_indices('/')
        .map(|(i, _)| {
            let up = tag.get(..i).unwrap_or_default();
            (up, up.rsplit('/').next().unwrap_or(up))
        })
        .collect();
    html! {
        @if !above.is_empty() {
            p.crumb {
                @for (up, part) in &above {
                    a href=(tag_href(up)) { (part) } " / "
                }
            }
        }
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct TagQuery {
    pub(crate) q: Option<String>,
    pub(crate) state: Option<String>,
    pub(crate) page: Option<i64>,
}

/// Questions listed on one page of a tag.
const TAG_PAGE_SIZE: i64 = 50;

/// The buttons beside a tag's title: Library, More, and Pause or Resume
/// with Study.
fn tag_menu(tag: &str, rest: Option<&str>, due: i64) -> Markup {
    html! {
        div.tag-menu {
            a.quiet href=(format!("/library?tag={}", urlenc(tag))) { "In Library" }
            a.quiet href="#more" { "More" }
            @if let Some(p) = rest {
                form.inline method="post" action="/tag/resume" {
                    input type="hidden" name="tag" value=(p);
                    button.btn.primary type="submit" { "Resume " (p) }
                }
            } @else {
                form.inline method="post" action="/tag/pause" {
                    input type="hidden" name="tag" value=(tag);
                    button.link type="submit" title="Its questions and tasks wait, questions with their progress, until you resume it." { "Pause" }
                }
                @if due > 0 {
                    a.btn.primary href=(format!("/study?tag={}", urlenc(tag))) { "Study " span.num { (format::number(due)) } }
                }
            }
        }
    }
}

/// The four numbers under a tag's name.
fn tag_facts(
    tag: &str,
    summary: &crate::service::Summary,
    recall: Option<f64>,
    new_per_day: i64,
) -> Markup {
    html! {
        dl.tag-facts {
            div { dt { "Questions" } dd { (format::number(summary.total)) } }
            div.recall { dt { "Recall" } dd { a href=(format!("/stats?tag={}", urlenc(tag))) title="Stats for this tag" { (format::percent(recall)) } } }
            div { dt { "Due today" } dd { (format::number(summary.learning_due + summary.review_due)) } }
            div { dt { "New today" } dd { a href="/settings#studying" title=(format!("{} a day in all, set in Settings", count(new_per_day, "new question"))) { (format::number(summary.new_today)) } } }
        }
    }
}

/// The docs that carry a tag, by title.
fn tag_docs(docs: &[crate::service::DocSummary]) -> Markup {
    html! {
        @if !docs.is_empty() {
            section.shelf {
                h2.label { "Docs" }
                ul.list.shelf-list {
                    @for d in docs {
                        li { a.row href=(format!("/docs/{}", d.id)) {
                            span.mark.doc aria-hidden="true" {}
                            span.grow { (d.title) }
                        } }
                    }
                }
            }
        }
    }
}

/// Settings for every question that carries a tag.
fn tag_settings_form(tag: &str, held: i64) -> Markup {
    html! {
        @if held > 0 {
            form.tag-form #settings method="post" action="/tag/settings" {
                input type="hidden" name="tag" value=(tag);
                section.set {
                    div.set-about {
                        h2 { "Its questions" }
                        p { "How the " (count(held, "question")) " with this tag, or one under it, are asked. What you leave as it is stays as each question has it." }
                    }
                    div.set-rows { (settings_fields(None)) }
                }
                div.form-foot.set-foot { button.btn.primary type="submit" { "Set for all " (count(held, "question")) } }
            }
        }
    }
}

pub(crate) async fn tag_page(
    State(app): State<AppState>,
    user: WebUser,
    Path(raw): Path<String>,
    Flash(msg): Flash,
    Query(q): Query<TagQuery>,
) -> WebResult {
    let access = user.access();
    let tag = tag_of(&raw)?;
    if tag != raw {
        return Ok(redirect(tag_href(&tag)));
    }
    let page = q.page.unwrap_or(0).max(0);
    let filter = CardFilter {
        tag: Some(tag.clone()),
        query: q.q.clone(),
        state: q.state.clone(),
        limit: Some(TAG_PAGE_SIZE),
        offset: Some(page * TAG_PAGE_SIZE),
        ..CardFilter::default()
    };
    let docs_filter = crate::service::DocFilter {
        tag: Some(tag.clone()),
        ..Default::default()
    };
    let (
        summary,
        (cards, total),
        flagged,
        recall,
        mut docs,
        under,
        paused,
        shares,
    ) = tokio::try_join!(
        app.summary(&access, Some(&tag)),
        app.list_cards(&access, &filter),
        app.attention(&access, Some(&tag)),
        app.recall(&access, &tag),
        app.docs(&access, &docs_filter),
        app.tags_under(&access, &tag),
        app.paused_tags(&access),
        app.outgoing_shares(&access, &tag),
    )?;
    // `under` holds the tag itself while anything carries it.
    if summary.total == 0 && docs.is_empty() && under.is_empty() {
        return Err(AppError::NotFound.into());
    }
    docs.sort_by_key(|d| d.title.to_lowercase());
    // Paused itself, or under a paused tag.
    let rest =
        paused.iter().find(|p| ainki_core::tag::covers(p, &tag)).cloned();
    let attention = num::usize_i64(flagged.len());
    let decay =
        scheduler::decay_for(&user.0.params()).map_err(AppError::from)?;
    let base = format!(
        "{}?q={}&state={}",
        tag_href(&tag),
        urlenc(q.q.as_deref().unwrap_or("")),
        urlenc(q.state.as_deref().unwrap_or(""))
    );
    let leaf = tag.rsplit('/').next().unwrap_or(&tag);
    let description = under
        .iter()
        .find(|t| t.tag == tag)
        .map_or("", |t| t.description.as_str());
    let held = summary.total;
    Ok(layout_in(
        Nav::Library,
        &tag,
        Some(&user.0),
        html! {
            (flash(msg.as_deref()))
            div.tag-hero {
                (tag_crumb(&tag))
                div.tag-top {
                    h1.tag-title { (leaf) }
                    (tag_menu(&tag, rest.as_deref(), summary.due_total()))
                }
                @if !description.is_empty() {
                    div.md.tag-about { (PreEscaped(markdown::render(description))) }
                }
                @if let Some(p) = &rest {
                    p.rest-note.muted {
                        @if *p == tag { "Paused. Its questions wait, with their progress, until you resume it." }
                        @else { "Its questions rest: " (tag_link(p)) " is paused." }
                    }
                }
                (tag_facts(&tag, &summary, recall, user.0.new_per_day))
                @if attention > 0 {
                    p.tag-look.small { a.go href=(format!("/attention?tag={}", urlenc(&tag))) { (count(attention, "question")) " " (format::agree(attention, "needs", "need")) " a look" } }
                }
            }
            @if under.iter().any(|t| t.tag != tag) {
                nav.doc-tags aria-label="Tags under it" {
                    @for t in under.iter().filter(|t| t.tag != tag) { a.tag href=(tag_href(&t.tag)) { (t.tag) } }
                }
            }
            (tag_cards(&user.0, &tag, &q, &cards, decay, total, page, &base))
            (tag_docs(&docs))
            (tag_settings_form(&tag, held))
            (tag_more(&tag, description, held, &shares))
        },
    )
    .into_response())
}

#[expect(clippy::too_many_arguments, reason = "one page's parts, passed once")]
fn tag_cards(
    user: &User,
    tag: &str,
    q: &TagQuery,
    cards: &[Card],
    decay: f32,
    total: i64,
    page: i64,
    base: &str,
) -> Markup {
    let per_page = TAG_PAGE_SIZE;
    let clock = user.clock();
    let state = q.state.as_deref().unwrap_or("");
    let query = q.q.clone().unwrap_or_default();
    let here = tag_href(tag);
    html! {
        div.cards-head {
            form.search method="get" action=(here) {
                input type="search" name="q" value=(query) placeholder=(format!("Search {}", count(total, "question"))) aria-label="Search questions";
                @if !state.is_empty() { input type="hidden" name="state" value=(state); }
            }
            nav.filters aria-label="Filter" {
                @for (v, l) in [("", "All"), ("due", "Due"), ("slipping", "Slipping"), ("new", "New"), ("suspended", "Suspended")] {
                    a href=(format!("{here}?q={}&state={v}", urlenc(&query))) aria-current=[(state == v).then_some("page")] { (l) }
                }
            }
        }
        @let filtered = !query.trim().is_empty() || !state.is_empty();
        @if total == 0 && !filtered {
            p.empty.muted { "No question carries this tag yet. Add it on a question's page, or " a href="/cards/new" { "write one" } "." }
        } @else if total == 0 {
            p.empty.muted {
                @if !query.trim().is_empty() { "No questions match “" (query) "”. " } @else { "No questions match this filter. " }
                a href=(here) { "Show all questions." }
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
                        span.recall-bar.low[r.is_some_and(|r| f64::from(r) < c.desired_retention)] role="img" aria-label=(r.map_or_else(|| "New".to_string(), |r| format!("Recall {}", format::percent(Some(f64::from(r)))))) title=(r.map_or_else(|| "New".to_string(), |r| format!("Recall now {}", format::percent(Some(f64::from(r)))))) {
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
    }
}

/// Everything else about a tag: rename, export, share, remove it, and
/// delete its questions at the far end.
fn tag_more(
    tag: &str,
    description: &str,
    held: i64,
    shares: &[crate::share::OutgoingShare],
) -> Markup {
    html! {
      section.set.more #more {
        div.set-about { h2 { "More" } p { "A description says what its questions should teach; it shows under the name. A new name renames the tags under it too. Removing the tag leaves what carried it as it is, without it." } }
        div.tag-more {
            form.tag-describe method="post" action="/tag/describe" {
                input type="hidden" name="tag" value=(tag);
                label { span.muted { "Description" }
                    textarea name="description" rows="4" maxlength=(crate::service::MAX_TAG_DESCRIPTION) placeholder="What should its questions teach? Markdown works." { (description) }
                }
                button.btn type="submit" { "Save description" }
            }
            form.tag-rename method="post" action="/tag/rename" {
                input type="hidden" name="tag" value=(tag);
                label { span.muted { "Rename to" }
                    input type="text" name="to" required value=(tag) autocapitalize="none" autocomplete="off" spellcheck="false";
                }
                button.btn type="submit" { "Rename" }
            }
            a href=(format!("/tag/export.csv?tag={}", urlenc(tag))) { "Export CSV" }
            details #share open[!shares.is_empty()] {
                summary { "Share…" }
                div.fold {
                    p.small.muted { "Send a copy to someone: its docs with their questions, and the other questions and open questions with this tag. They get fresh progress; yours stays as it is." }
                    form method="post" action="/tag/share" {
                        input type="hidden" name="tag" value=(tag);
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
            form.inline method="post" action="/tag/remove" {
                input type="hidden" name="tag" value=(tag);
                button.link type="submit" title="Takes this tag (not the ones under it) off everything. Nothing is deleted." { "Remove the tag" }
            }
            span.grow {}
            @if held > 0 {
                details.danger {
                    summary { "Delete its questions…" }
                    form.fold method="post" action="/tag/delete" {
                        input type="hidden" name="tag" value=(tag);
                        label.check { input type="checkbox" name="confirm" value="1" required; " Yes, delete the " (count(held, "question")) " with this tag or one under it, with their progress" }
                        button.btn.danger type="submit" { "Delete " (count(held, "question")) }
                    }
                }
            }
        }
      }
    }
}

/// When a card comes back, in a word: "today", "3d", "2mo".
pub(crate) fn due_short(clock: &scheduler::Clock, due: i64) -> String {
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

#[derive(Deserialize)]
pub(crate) struct TagForm {
    pub(crate) tag: String,
    pub(crate) confirm: Option<String>,
}

/// Pause, resume, remove the tag, or delete its questions.
pub(crate) async fn tag_action(
    State(app): State<AppState>,
    user: WebUser,
    Path(action): Path<String>,
    Form(f): Form<TagForm>,
) -> WebResult {
    let back = tag_href(f.tag.trim());
    or_back(
        back.clone(),
        async {
            let access = user.access();
            let tag = tag_of(&f.tag)?;
            match action.as_str() {
                "pause" => {
                    app.set_tag_paused(&access, &tag, true).await?;
                    Ok(redirect_msg(
                        back,
                        "Paused. Its questions wait until you resume it.",
                    ))
                }
                "resume" => {
                    app.set_tag_paused(&access, &tag, false).await?;
                    Ok(redirect_msg(back, "Back in study."))
                }
                "remove" => {
                    let n = app.remove_tag(&access, &tag).await?;
                    Ok(redirect_msg(
                        "/library",
                        &format!(
                            "Tag removed from {}.",
                            count(i64::try_from(n).unwrap_or(i64::MAX), "item")
                        ),
                    ))
                }
                "delete" => {
                    if f.confirm.is_none() {
                        return Err(AppError::bad(
                            "tick the box to delete them",
                        ));
                    }
                    let n = app
                        .delete_questions(&access, &Questions::Tag(tag))
                        .await?;
                    Ok(redirect_msg(
                        "/library",
                        &format!(
                            "Deleted {}.",
                            count(
                                i64::try_from(n).unwrap_or(i64::MAX),
                                "question"
                            )
                        ),
                    ))
                }
                _ => Err(AppError::bad("unknown action")),
            }
        }
        .await,
    )
}

#[derive(Deserialize)]
pub(crate) struct TagSettingsForm {
    tag: String,
    #[serde(flatten)]
    asked: AskedForm,
}

/// Settings for every question carrying a tag or one under it.
pub(crate) async fn tag_settings(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<TagSettingsForm>,
) -> WebResult {
    let back = format!("{}#settings", tag_href(f.tag.trim()));
    or_back(
        back.clone(),
        async {
            let tag = tag_of(&f.tag)?;
            let n = app
                .set_question_settings(
                    &user.access(),
                    &Questions::Tag(tag),
                    &f.asked.settings(false)?,
                )
                .await?;
            Ok(redirect_msg(back, &settings_saved(n)))
        }
        .await,
    )
}

#[derive(Deserialize)]
pub(crate) struct RenameForm {
    tag: String,
    to: String,
}

pub(crate) async fn tag_rename(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<RenameForm>,
) -> WebResult {
    or_back(
        format!("{}#more", tag_href(f.tag.trim())),
        async {
            let (from, to) = (tag_of(&f.tag)?, tag_of(&f.to)?);
            app.rename_tag(&user.access(), &from, &to).await?;
            Ok(redirect_msg(tag_href(&to), "Renamed."))
        }
        .await,
    )
}

#[derive(Deserialize)]
pub(crate) struct DescribeForm {
    tag: String,
    description: String,
}

pub(crate) async fn tag_describe(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<DescribeForm>,
) -> WebResult {
    or_back(
        format!("{}#more", tag_href(f.tag.trim())),
        async {
            let tag = tag_of(&f.tag)?;
            app.set_tag_description(&user.access(), &tag, &f.description)
                .await?;
            Ok(redirect_msg(tag_href(&tag), "Description saved."))
        }
        .await,
    )
}

#[derive(Deserialize)]
pub(crate) struct ShareForm {
    tag: String,
    user: String,
}

pub(crate) async fn tag_share(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<ShareForm>,
) -> WebResult {
    let back = format!("{}#share", tag_href(f.tag.trim()));
    or_back(
        back.clone(),
        async {
            let s = app.share_tag(&user.access(), &f.tag, &f.user).await?;
            Ok(redirect_msg(
                back,
                &format!(
                    "Offered to {}. They get a copy once they accept.",
                    s.to
                ),
            ))
        }
        .await,
    )
}

#[derive(Deserialize)]
pub(crate) struct ExportQuery {
    tag: String,
}

pub(crate) async fn tag_export(
    State(app): State<AppState>,
    user: WebUser,
    Query(q): Query<ExportQuery>,
) -> WebResult {
    let tag = tag_of(&q.tag)?;
    let csv = app.export_csv(&user.access(), Some(&tag)).await?;
    // Tags are plain ASCII apart from letters of other scripts.
    let name = tag.replace('/', "-");
    let ascii: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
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
