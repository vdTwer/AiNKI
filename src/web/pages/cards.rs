//! Adding and editing cards: the card form, image uploads, the live preview.

#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;

#[derive(Default)]
pub(crate) struct CardFormData {
    /// The namespace's path, as typed; a new one is made.
    pub(crate) namespace: String,
    pub(crate) front: String,
    pub(crate) back: String,
    pub(crate) front_upload: Option<Vec<u8>>,
    pub(crate) back_upload: Option<Vec<u8>>,
    pub(crate) remove_front_image: bool,
    pub(crate) remove_back_image: bool,
    /// An image was picked; it can't be refilled if the form comes back.
    pub(crate) had_upload: bool,
}

/// Reads a multipart form into field name → bytes. Card and import forms
/// both come through here, so upload problems read the same.
pub(crate) async fn read_multipart(
    mut mp: Multipart,
) -> Result<HashMap<String, Vec<u8>>, AppError> {
    let failed = |e: axum::extract::multipart::MultipartError| {
        AppError::bad(format!("upload failed: {e}"))
    };
    let mut fields = HashMap::new();
    while let Some(field) = mp.next_field().await.map_err(failed)? {
        let name = field.name().unwrap_or("").to_string();
        let data = field.bytes().await.map_err(failed)?;
        fields.insert(name, data.to_vec());
    }
    Ok(fields)
}

pub(crate) fn field_text(fields: &HashMap<String, Vec<u8>>, k: &str) -> String {
    fields.get(k).map_or_else(Default::default, |v| {
        String::from_utf8_lossy(v).to_string()
    })
}

pub(crate) async fn read_card_form(
    mp: Multipart,
) -> Result<CardFormData, AppError> {
    let mut fields = read_multipart(mp).await?;
    let text = |k: &str| field_text(&fields, k);
    let mut f = CardFormData {
        namespace: text("namespace"),
        front: text("front"),
        back: text("back"),
        remove_front_image: fields.contains_key("remove_front_image"),
        remove_back_image: fields.contains_key("remove_back_image"),
        ..Default::default()
    };
    f.front_upload = fields.remove("front_image").filter(|d| !d.is_empty());
    f.back_upload = fields.remove("back_image").filter(|d| !d.is_empty());
    f.had_upload = f.front_upload.is_some() || f.back_upload.is_some();
    for d in [&f.front_upload, &f.back_upload].into_iter().flatten() {
        media::check_size(d)?;
    }
    Ok(f)
}

/// The "Add" section: one click to a new question, a new doc, or an
/// import. Three tabs over the page's title.
#[expect(
    clippy::needless_pass_by_value,
    reason = "maud renders by reference; callers build the markup inline"
)]
pub(crate) fn add_head(current: &str, title: &str, notice: Markup) -> Markup {
    const PLACES: [(&str, &str, &str); 3] = [
        ("card", "/cards/new", "Question"),
        ("doc", "/docs/new", "Doc"),
        ("import", "/import", "Import"),
    ];
    html! {
        nav.tabs aria-label="Add" {
            @for (key, href, label) in PLACES {
                a href=(href) aria-current=[(key == current).then_some("page")] { (label) }
            }
        }
        (notice)
        h1.sr-only[current == "card"] { (title) }
    }
}

/// The path of namespace `id` for a form to start with: from the list,
/// or looked up when the list leaves it out (an empty one, from a link).
pub(crate) async fn path_of(
    app: &App,
    access: &Access,
    decks: &[Deck],
    id: Option<i64>,
) -> Result<String, AppError> {
    let Some(id) = id else { return Ok(String::new()) };
    if let Some(d) = decks.iter().find(|d| d.id == id) {
        return Ok(d.name.clone());
    }
    match app.deck(access, id).await {
        Ok(d) => Ok(d.name),
        Err(AppError::NotFound) => Ok(String::new()),
        Err(e) => Err(e),
    }
}

/// The namespace a question or doc goes into, as a path
/// (`Science::Biology`); left empty, the top level. It completes the paths
/// there are; a new one is made when the form is sent. `form` ties it to a form it isn't inside.
pub(crate) fn namespace_field(
    decks: &[Deck],
    value: &str,
    form: Option<&str>,
) -> Markup {
    html! {
        input.namespace type="text" name="namespace" list="namespaces"
            autocomplete="off" spellcheck="false" maxlength="200"
            placeholder=(TOP_LEVEL) value=(value) form=[form];
        datalist #namespaces {
            @for d in decks.iter().filter(|d| !d.name.is_empty()) { option value=(d.name) {} }
        }
    }
}

/// One side of the card being written: its text, and an optional image
/// that can be picked, dropped or pasted.
pub(crate) fn face_field(
    side: &str,
    title: &str,
    placeholder: &str,
    text: &str,
    image: Option<&str>,
    autofocus: bool,
) -> Markup {
    html! {
        div.face-edit data-face=(side) {
            label.face-label for=(side) { (title) }
            textarea id=(side) name=(side) rows=(if side == "front" { "1" } else { "3" }) placeholder=(placeholder) autofocus[autofocus] { (text) }
            @if let Some(img) = image {
                div.face-image.current {
                    img.thumb src=(format!("/media/{img}")) alt=(format!("{title} image"));
                    label.check { input type="checkbox" name=(format!("remove_{side}_image")) value="1"; " Remove image" }
                }
            }
            div.face-image.preview hidden {
                img alt="";
                button.link type="button" data-clear-image { "Remove" }
            }
            p.face-tools {
                label.file.attach {
                    span.attach-text { @if image.is_some() { "Replace image" } @else { "Add image" } }
                    input type="file" name=(format!("{side}_image")) accept="image/*";
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
/// What the card form shows: a new card's empty sides, a card being
/// edited, or what was sent when it comes back with a problem.
pub(crate) struct CardDraft<'a> {
    /// The card being edited; none for a new one.
    pub(crate) id: Option<i64>,
    /// The namespace's path.
    pub(crate) namespace: &'a str,
    pub(crate) front: &'a str,
    pub(crate) back: &'a str,
    pub(crate) front_image: &'a Option<String>,
    pub(crate) back_image: &'a Option<String>,
}

/// A hint from the coach while writing, with a link when it points at
/// another card.
#[derive(serde::Serialize)]
pub(crate) struct WriteHint {
    pub(crate) text: String,
    pub(crate) href: Option<String>,
}

/// What the coach says about a card being written: a long list, or a front
/// like one you already have.
pub(crate) async fn write_hints(
    app: &App,
    access: &Access,
    front: &str,
    back: &str,
    except: Option<i64>,
) -> Result<Vec<WriteHint>, AppError> {
    let cloze = cloze::split(back, Split::Marked).is_some();
    let mut out: Vec<WriteHint> = coach::write_hints(back, cloze)
        .into_iter()
        .map(|text| WriteHint { text, href: None })
        .collect();
    if let Some(s) =
        app.similar_cards(access, front, except).await?.into_iter().next()
    {
        out.push(WriteHint {
            text: format!("You have a question like this: “{}”. Questions this alike get mixed up.", truncate(&s.front, 60)),
            href: Some(format!("/cards/{}", s.card_id)),
        });
    }
    Ok(out)
}

pub(crate) fn hint_lines(hints: &[WriteHint]) -> Markup {
    html! {
        @for h in hints {
            p.coach-hint {
                (h.text)
                @if let Some(href) = &h.href { " " a href=(href) { "Open it" } }
            }
        }
    }
}

pub(crate) fn card_form(
    action: &str,
    decks: &[crate::service::Deck],
    c: &CardDraft,
    submit: &str,
    hints: &[WriteHint],
    added_today: Option<i64>,
) -> Markup {
    html! {
        form.card-form method="post" action=(action) enctype="multipart/form-data" data-card=[c.id] {
            div.deck-line {
                label.deck-pick { span.deck-label { "Into" }
                    (namespace_field(decks, c.namespace, None))
                }
            }
            div.sheet {
                (face_field("front", "Question", "What do you want to remember?", c.front, c.front_image.as_deref(), true))
                hr.divider;
                (face_field("back", "Answer", if c.id.is_none() { "The answer, or leave it empty to keep the question open" } else { "The answer" }, c.back, c.back_image.as_deref(), false))
            }
            div.sheet.card-preview hidden {}
            p.face-tools.preview-row {
                button.link.preview-toggle type="button" hidden { "Preview" }
                span.faint { "Markdown works. Paste or drop an image." }
            }
            div.write-hints aria-live="polite" { (hint_lines(hints)) }
            div.form-foot.add-foot {
                @if c.id.is_none() {
                    // Without an answer it is an open question (app.ts says so).
                    button.btn.primary type="submit" data-label=(submit) data-open-label="Add open question" title="Mark parts of the answer {{like this}} (Ctrl M) to make a cloze: each part is asked on its own." { (submit) }
                } @else {
                    button.btn.primary type="submit" title="Mark parts of the answer {{like this}} (Ctrl M) to make a cloze: each part is asked on its own." { (submit) }
                }
                span.submit-key hidden { "Ctrl + Enter" }
                @if c.id.is_none() { span.faint.open-hint hidden { "Not scheduled until it has an answer." } }
                span.grow {}
                @if let Some(n) = added_today { @if n > 0 { span.added { "Added " (n) " today" } } }
            }
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct NewCardQuery {
    pub(crate) deck: Option<i64>,
}

pub(crate) fn card_new_view(
    user: &User,
    decks: &[Deck],
    c: &CardDraft,
    msg: Option<&str>,
    error: Option<&str>,
    added_today: i64,
) -> Markup {
    layout_in(
        Nav::Add,
        "Add question",
        Some(user),
        html! {
            (add_head("card", "Add question", flash(msg)))
            (form_error(error))
            (card_form("/cards/new", decks, c, "Add question", &[], Some(added_today)))
        },
    )
}

pub(crate) async fn card_new_page(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
    Query(q): Query<NewCardQuery>,
) -> WebResult {
    let access = user.access();
    let decks = open_decks(app.namespaces(&access).await?, q.deck);
    // The deck from the link, else the one last added to, else the first.
    let deck = match q.deck {
        Some(id) => Some(id),
        None => app
            .last_used_deck(&access)
            .await?
            .or_else(|| decks.first().map(|d| d.id)),
    };
    let namespace = path_of(&app, &access, &decks, deck).await?;
    let draft = CardDraft {
        id: None,
        namespace: &namespace,
        front: "",
        back: "",
        front_image: &None,
        back_image: &None,
    };
    let added = app.cards_added_today(&access).await?;
    Ok(card_new_view(&user.0, &decks, &draft, msg.as_deref(), None, added)
        .into_response())
}

/// A picked image can't be put back into a form; say so with the problem.
pub(crate) fn with_image_hint(msg: String, f: &CardFormData) -> String {
    if f.had_upload { format!("{msg} Choose the image again.") } else { msg }
}

pub(crate) async fn card_create(
    State(app): State<AppState>,
    user: WebUser,
    mp: Multipart,
) -> WebResult {
    let access = user.access();
    let mut f = read_card_form(mp).await?;
    let result = async {
        // A path not taken yet makes the namespace; the message says so.
        let (ns, made) = app.namespace(&access, &f.namespace).await?;
        let deck = ns.id;
        let msg = if made && !ns.name.is_empty() {
            format!("Question added to the new namespace {}.", deck_plain(&ns.name))
        } else {
            "Question added.".to_string()
        };
        // No answer: an open question, never scheduled until it has one.
        if f.back.trim().is_empty() && f.back_upload.is_none() {
            if f.front_upload.is_some() {
                return Err(AppError::bad(
                    "an open question is text only: write an answer to keep the image",
                ));
            }
            app.add_open_question(&access, deck, &f.front).await?;
            let msg = msg.strip_prefix("Question added").map_or_else(
                || msg.replacen("question added", "open question added", 1),
                |rest| format!("Open question added{rest}"),
            );
            return Ok((
                deck,
                format!("{msg} It waits in Library until it has an answer."),
            ));
        }
        let front_image = match f.front_upload.take() {
            Some(d) => Some(app.store_image(&access, d).await?.id),
            None => None,
        };
        let back_image = match f.back_upload.take() {
            Some(d) => Some(app.store_image(&access, d).await?.id),
            None => None,
        };
        let new = NewCard {
            front_image,
            back_image,
            ..NewCard::new(&f.front, &f.back)
        };
        app.create_card(&access, deck, new).await?;
        Ok((deck, msg))
    }
    .await;
    match result {
        Ok((deck, msg)) => {
            Ok(redirect_msg(format!("/cards/new?deck={deck}"), &msg))
        }
        Err(e) => {
            let msg = with_image_hint(fixable(&e).ok_or(e)?, &f);
            let decks = open_decks(app.namespaces(&access).await?, None);
            let draft = CardDraft {
                id: None,
                namespace: &f.namespace,
                front: &f.front,
                back: &f.back,
                front_image: &None,
                back_image: &None,
            };
            Ok(form_again(card_new_view(
                &user.0,
                &decks,
                &draft,
                None,
                Some(&msg),
                app.cards_added_today(&access).await?,
            )))
        }
    }
}

/// Where the card page was opened from. Opened while studying, it leads
/// back to the session, and saving returns there too.
#[derive(Deserialize, Default)]
pub(crate) struct CardFrom {
    pub(crate) study: Option<u8>,
    pub(crate) deck: Option<i64>,
    /// `?edit=1`: the edit form instead of the card.
    pub(crate) edit: Option<u8>,
}

impl CardFrom {
    pub(crate) const fn study(deck: Option<i64>) -> Self {
        Self { study: Some(1), deck, edit: None }
    }

    /// Opened from studying, or asked for: the page is for editing.
    const fn editing(&self) -> bool {
        matches!(self.study, Some(1)) || matches!(self.edit, Some(1))
    }

    pub(crate) fn query(&self) -> String {
        match (self.study, self.deck) {
            (Some(1), Some(d)) => format!("?study=1&deck={d}"),
            (Some(1), None) => "?study=1".into(),
            _ => String::new(),
        }
    }

    pub(crate) fn study_url(&self) -> Option<String> {
        (self.study == Some(1)).then(|| study_url(self.deck))
    }
}

/// The card page; `sent` and `error` when an edit comes back with a problem.
pub(crate) async fn card_view(
    app: &App,
    user: &User,
    id: i64,
    from: &CardFrom,
    msg: Option<&str>,
    sent: Option<&CardFormData>,
    error: Option<&str>,
) -> Result<Markup, AppError> {
    let access = Access::web(user.clone());
    let card = app.card(&access, id).await?;
    let decks = open_decks(app.namespaces(&access).await?, Some(card.deck_id));
    let history = app.card_history(&access, id).await?;
    let items = app.card_items(&card).await?;
    let flags = app.card_flags(&access, &card).await?;
    // The coach box already names a duplicate; the form only adds the list
    // hint, unless the box says the same.
    let hints: Vec<WriteHint> = coach::write_hints(&card.back, card.cloze)
        .into_iter()
        .filter(|_| !flags.iter().any(|f| f.kind == coach::Kind::Split))
        .map(|text| WriteHint { text, href: None })
        .collect();
    let clock = user.clock();
    let decay = scheduler::decay_for(&user.params())?;
    let namespace = decks
        .iter()
        .find(|d| d.id == card.deck_id)
        .map_or("", |d| d.name.as_str());
    let draft = edit_draft(&card, namespace, sent);
    let editing = from.editing() || error.is_some() || sent.is_some();
    if !editing {
        let deck = decks.iter().find(|d| d.id == card.deck_id);
        let start_day = app.start_day(&access, &card).await?;
        return Ok(card_detail(
            user,
            &card,
            &CardDetail {
                deck,
                items: &items,
                flags: &flags,
                history: &history,
                decay,
                start_day,
            },
            msg,
        ));
    }
    Ok(layout_in(
        Nav::Decks,
        "Edit question",
        Some(user),
        html! {
            (flash(msg))
            @if let Some(url) = from.study_url() {
                (parent(&url, "Back to studying"))
            } @else {
                (parent(&format!("/cards/{id}"), "Back to the question"))
            }
            h1 { "Edit question" }
            (form_error(error))
            (coach_box(&card, &flags))
            (card_form(&format!("/cards/{id}{}", from.query()), &decks, &draft, "Save", &hints, None))
            (card_schedule(&card, &items, decay, &clock))
            (card_actions(&card))
            (card_log(&history, &clock))
        },
    ))
}

/// What the card page shows beside the card itself.
struct CardDetail<'a> {
    deck: Option<&'a Deck>,
    items: &'a [crate::cloze::CardItem],
    flags: &'a [coach::Flag],
    history: &'a [serde_json::Value],
    decay: f32,
    /// When it would first come up, while it waits (see `App::start_day`).
    start_day: Option<i64>,
}

/// The card to read: its two sides in the card's serif, what you can do
/// with it, its history; beside it how well you remember it now, as a
/// number and a forgetting curve. Editing is a page of its own.
fn card_detail(
    user: &User,
    card: &Card,
    d: &CardDetail<'_>,
    msg: Option<&str>,
) -> Markup {
    let clock = user.clock();
    let id = card.id;
    let r = scheduler::retrievability(&card.sched(), d.decay, &clock);
    let aim = Some(card.desired_retention);
    layout_in(
        Nav::Decks,
        &truncate(&card.front, 40),
        Some(user),
        html! {
            (flash(msg))
            p.crumb {
                @if let Some(deck) = d.deck {
                    a href=(format!("/decks/{}", deck.id)) { (deck_plain(&deck.name)) }
                    " / "
                }
                "Question " (id)
            }
            (coach_box(card, d.flags))
            div.card-detail {
                div.detail-main {
                    div.face.front { (face(&card.front, card.front_image.as_deref())) }
                    hr;
                    div.face.back { (face(&card.back, card.back_image.as_deref())) }
                    div.card-links {
                        a.btn.primary href=(format!("/cards/{id}?edit=1")) { "Edit" }
                        form.inline method="post" action=(format!("/cards/{id}/{}", if card.suspended { "unsuspend" } else { "suspend" })) {
                            button.link type="submit" { @if card.suspended { "Unsuspend" } @else { "Suspend" } }
                        }
                        @if card.card_state() != CardState::New {
                            form.inline method="post" action=(format!("/cards/{id}/forget")) {
                                button.link type="submit" title="Make it new again. Its history stays." { "Forget progress" }
                            }
                        }
                        @if waiting(card) && d.start_day != Some(0) {
                            form.inline method="post" action=(format!("/cards/{id}/start")) {
                                button.link type="submit" title="Learn it today, past your daily count of new questions" { "Start learning now" }
                            }
                        }
                        form.inline method="post" action=(format!("/cards/{id}/delete")) {
                            button.link.danger type="submit" title="Remove the question and its history" { "Delete" }
                        }
                    }
                    (card_history_strip(d.history, &clock))
                }
                aside.detail-side {
                    p.kicker { @if card.cloze { "Weakest part now" } @else { "Recall now" } }
                    p.recall-now { @if let Some(r) = r { (format::percent(Some(f64::from(r)))) } @else { "New" } }
                    @if let (Some(r), Some(last)) = (r, card.last_review) {
                        (forgetting_curve(card, last, r, aim, d.decay, &clock))
                    }
                    dl.kv {
                        @if card.suspended {
                            dt { "State" } dd { "Suspended" }
                        } @else if waiting(card) {
                            dt { "Starts" } dd title="An estimate: it moves as you write questions or change the daily count of new ones." { (start_words(user, d.start_day)) }
                        } @else if card.card_state() == CardState::New {
                            dt { "State" } dd { "New" }
                        } @else {
                            dt { "Next review" } dd.num { (due_short(&clock, card.due)) }
                        }
                        @if let Some(s) = card.stability { dt { "Stability" } dd.num { (format!("{s:.1} d")) } }
                        @if let Some(x) = card.difficulty { dt { "Difficulty" } dd.num { (format!("{x:.1} / 10")) } }
                        @if let Some(t) = average_seconds(d.history) { dt { "Avg. time" } dd.num { (format!("{t:.1} s")) } }
                        dt { "Aim" } dd.num { (format::percent(Some(card.desired_retention))) }
                        @if let Some(exam) = card.exam_date { dt { "Exam" } dd.num { (exam.format("%-d %b %Y")) } }
                    }
                    details.asked #settings {
                        summary { "How it's asked" }
                        form.fold method="post" action=(format!("/cards/{id}/settings")) {
                            div.set-rows { (settings_fields(Some(card))) }
                            button.btn type="submit" { "Save" }
                        }
                    }
                    @if !d.items.is_empty() {
                        p.kicker { "Parts" }
                        ol.item-recall {
                            @for i in d.items {
                                li {
                                    span.text { (cloze::title(&i.text)) }
                                    span.chance.num {
                                        @match scheduler::retrievability(&i.sched(), d.decay, &clock) {
                                            Some(r) => (format::percent(Some(f64::from(r)))),
                                            None => "New",
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
    )
}

/// New and not yet looked at: it waits its turn among the new questions.
const fn waiting(card: &Card) -> bool {
    matches!(card.state, CardState::New)
        && card.first_look_at.is_none()
        && !card.suspended
}

/// When a waiting question starts: "today", "tomorrow", "in about 4 days".
fn start_words(user: &User, day: Option<i64>) -> String {
    match day {
        Some(0) => "today".into(),
        Some(1) => "tomorrow".into(),
        Some(n) => format!("in about {}", format::count(n, "day")),
        None if user.catch_up => "after catch-up mode".into(),
        None => "when new questions come again".into(),
    }
}

/// "today", "3d", "2.1mo": when a card comes back, short, as on the deck.
fn due_short(clock: &scheduler::Clock, due: i64) -> String {
    let days = (clock.date_of(due) - clock.today()).num_days();
    if days <= 0 { "today".into() } else { format::days(days) }
}

/// Mean time over the answers the browser timed.
fn average_seconds(history: &[serde_json::Value]) -> Option<f64> {
    let ms: Vec<i64> = history
        .iter()
        .filter(|h| h["duration_measured"] == true)
        .filter_map(|h| h["duration_ms"].as_i64())
        .filter(|&m| m > 0)
        .collect();
    (!ms.is_empty()).then(|| {
        num::i64_f64(ms.iter().sum::<i64>()) / num::usize_f64(ms.len()) / 1000.0
    })
}

/// Every answer as a bar, misses short and blue, with one sentence under
/// it; the full table folded below.
fn card_history_strip(
    history: &[serde_json::Value],
    clock: &scheduler::Clock,
) -> Markup {
    let answers: Vec<&serde_json::Value> =
        history.iter().filter(|h| h["rating"] != "reset").collect();
    let missed = |h: &serde_json::Value| {
        h["rating"] == "again"
            || matches!((h["items_asked"].as_i64(), h["items_recalled"].as_i64()), (Some(a), Some(r)) if r < a)
    };
    let misses: Vec<i64> = answers
        .iter()
        .filter(|h| missed(h))
        .filter_map(|h| h["timestamp"].as_i64())
        .collect();
    let first = answers.first().and_then(|h| h["timestamp"].as_i64());
    let ago = |ts: i64| {
        let days = (clock.today() - clock.date_of(ts)).num_days();
        match days {
            0 => "today".to_string(),
            1 => "yesterday".to_string(),
            2..=13 => format!("{days} days ago"),
            14..=59 => format!("{} weeks ago", count_word(days / 7)),
            _ => format!("{} months ago", count_word(days / 30)),
        }
    };
    html! {
        @if let Some(first) = first {
            p.kicker.history-head { "History" }
            div.history-bars role="img" aria-label=(format!("{} reviews: {} right, {} missed", answers.len(), answers.len() - misses.len(), misses.len())) {
                @for h in answers.iter().rev().take(30).rev() {
                    span.miss[missed(h)] {}
                }
            }
            p.history-words {
                (count(num::usize_i64(answers.len()), "review")) " since " (clock.date_of(first).format("%-d %b")) ". "
                @match misses.as_slice() {
                    [] => "No misses.",
                    [one] => { "One miss, " (ago(*one)) "." },
                    [.., last] => { (capitalize(&count_word(num::usize_i64(misses.len())))) " misses, the last " (ago(*last)) "." },
                }
            }
            details.all-reviews {
                summary { "Every review" }
                (card_log(history, clock))
            }
        }
    }
}

/// Small counts as words, as people say them: "three".
pub(crate) fn count_word(n: i64) -> String {
    const WORDS: [&str; 10] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight",
        "nine",
    ];
    usize::try_from(n)
        .ok()
        .and_then(|i| WORDS.get(i))
        .map_or_else(|| n.to_string(), |w| (*w).to_string())
}

/// Recall falling from 100% at the last review, through now, and on, against
/// the question's aim: 90% sits 14px under the top, 10% a step.
fn forgetting_curve(
    card: &Card,
    last: i64,
    r_now: f32,
    aim: Option<f64>,
    decay: f32,
    clock: &scheduler::Clock,
) -> Markup {
    const W: f64 = 216.0;
    const H: f64 = 96.0;
    const BASE: f64 = 80.0;
    let Some(memory) = card.sched().memory() else {
        return html! {};
    };
    let now_days = num::i64_f64((clock.now - last).max(0)) / 86_400.0;
    // Now sits at about 70% of the width, the curve runs on past it.
    let span = (now_days / 0.7).max(1.0);
    let x = |t: f64| t / span * W;
    let y = |r: f64| (1.0 - r).mul_add(140.0, 6.0).min(BASE);
    let points: Vec<String> = (0..=48)
        .map(|i| {
            let t = span * f64::from(i) / 48.0;
            let r = f64::from(fsrs::current_retrievability(
                memory,
                num::f64_f32(t),
                decay,
            ));
            format!("{:.1},{:.1}", x(t), y(r))
        })
        .collect();
    let (nx, ny) = (x(now_days), y(f64::from(r_now)));
    html! {
        svg.curve viewBox=(format!("0 0 {W} {H}")) width=(W) height=(H) role="img" aria-label=(format!("Forgetting curve: recall fell from 100% at the last review to {} now{}.", format::percent(Some(f64::from(r_now))), aim.map_or_else(String::new, |a| format!(", against the {} aim", format::percent(Some(a)))))) {
            @if let Some(a) = aim {
                line.aim x1="0" x2=(W) y1=(format!("{:.1}", y(a))) y2=(format!("{:.1}", y(a))) {}
                // Over the line, or under it when the curve ends above it.
                @let r_end = f64::from(fsrs::current_retrievability(memory, num::f64_f32(span), decay));
                text.axis x=(W) y=(format!("{:.1}", if r_end > a { y(a) + 12.0 } else { y(a) - 6.0 })) text-anchor="end" { "aim " (format::percent(Some(a))) }
            }
            polyline.line points=(points.join(" ")) {}
            line.base x1="0" x2=(W) y1=(BASE) y2=(BASE) {}
            circle.dot cx=(format!("{nx:.1}")) cy=(format!("{ny:.1}")) r="3.5" {}
            text.axis x="0" y=(H - 2.0) { "last review" }
            text.axis.strong x=(format!("{:.1}", nx.clamp(14.0, W - 14.0))) y=(H - 2.0) text-anchor="middle" { "now" }
        }
    }
}

/// The edit form's content: the card, or what was sent.
fn edit_draft<'a>(
    card: &'a Card,
    namespace: &'a str,
    sent: Option<&'a CardFormData>,
) -> CardDraft<'a> {
    match sent {
        Some(f) => CardDraft {
            id: Some(card.id),
            namespace: &f.namespace,
            front: &f.front,
            back: &f.back,
            front_image: if f.remove_front_image {
                &None
            } else {
                &card.front_image
            },
            back_image: if f.remove_back_image {
                &None
            } else {
                &card.back_image
            },
        },
        None => CardDraft {
            id: Some(card.id),
            namespace,
            front: &card.front,
            back: &card.back,
            front_image: &card.front_image,
            back_image: &card.back_image,
        },
    }
}

fn card_schedule(
    card: &Card,
    items: &[crate::cloze::CardItem],
    decay: f32,
    clock: &scheduler::Clock,
) -> Markup {
    let r = scheduler::retrievability(&card.sched(), decay, clock);
    html! {
        h2 { "Scheduling" }
        dl.kv {
            dt { "State" } dd { (state_label(card.card_state())) @if card.suspended { " (suspended)" } }
            @if card.card_state() != CardState::New {
                dt { "Due" } dd { (capitalize(&format::when(clock, card.due))) }
            }
            @if let Some(r) = r { dt { @if card.cloze { "Weakest part now" } @else { "Recall chance now" } } dd { (format::percent(Some(f64::from(r)))) } }
        }
        @if !items.is_empty() {
            h2 { "Parts" }
            ol.item-recall {
                @for i in items {
                    li {
                        span.text { (cloze::title(&i.text)) }
                        span.chance {
                            @match scheduler::retrievability(&i.sched(), decay, clock) {
                                Some(r) => (format::percent(Some(f64::from(r)))),
                                None => "New",
                            }
                        }
                    }
                }
            }
        }
        details.more {
            summary { "Scheduling details" }
            dl.kv {
                @if let Some(s) = card.stability { dt { "Stability" } dd { (format!("{s:.1} days")) } }
                @if let Some(d) = card.difficulty { dt { "Difficulty" } dd { (format!("{d:.1} / 10")) } }
                dt { "Reviews / lapses" } dd { (card.reps) " / " (card.lapses) }
                dt { "Added" } dd { (source_label(&card.created_by)) }
            }
        }
    }
}

fn card_actions(card: &Card) -> Markup {
    let id = card.id;
    html! {
        form.actions method="post" action=(format!("/cards/{id}/{}", if card.suspended { "unsuspend" } else { "suspend" })) {
            button.btn type="submit" { @if card.suspended { "Unsuspend" } @else { "Suspend" } }
        }
        details.danger {
            summary { "Forget progress or delete this question…" }
            form method="post" action=(format!("/cards/{id}/delete")) {
                p { "Forgetting makes it new again. Deleting removes it and its history." }
                div.actions {
                    button.btn.danger type="submit" formaction=(format!("/cards/{id}/forget")) { "Forget progress" }
                    button.btn.danger type="submit" { "Delete question" }
                }
            }
        }
    }
}

fn card_log(history: &[serde_json::Value], clock: &scheduler::Clock) -> Markup {
    html! {
        @if !history.is_empty() {
            h2 { "History" }
            table.history {
                thead { tr { th { "When" } th { "Answer" } th { "Next" } } }
                tbody {
                    @for h in history.iter().rev() {
                        tr {
                            td { (capitalize(&format::when(clock, h["timestamp"].as_i64().unwrap_or(0)))) }
                            td {
                                @if let (Some(asked), Some(recalled)) = (h["items_asked"].as_i64(), h["items_recalled"].as_i64()) {
                                    (recalled) " of " (asked) " remembered"
                                } @else {
                                    (rating_label(h["rating"].as_str().unwrap_or("")))
                                }
                                @if h["source"] == "agent" { " (by an agent)" }
                            }
                            td { (h["next_interval"].as_str().unwrap_or("")) }
                        }
                    }
                }
            }
        }
    }
}

pub(crate) async fn card_page(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Query(from): Query<CardFrom>,
    Flash(msg): Flash,
) -> WebResult {
    Ok(card_view(&app, &user.0, id, &from, msg.as_deref(), None, None)
        .await?
        .into_response())
}

pub(crate) async fn card_update(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Query(from): Query<CardFrom>,
    mp: Multipart,
) -> WebResult {
    let access = user.access();
    let mut f = read_card_form(mp).await?;
    let result = async {
        // The path first: a new one is made, an empty one stops the save.
        let (ns, _) = app.namespace(&access, &f.namespace).await?;
        let front_image = match f.front_upload.take() {
            Some(d) => Patch::Set(Some(app.store_image(&access, d).await?.id)),
            None if f.remove_front_image => Patch::Set(None),
            None => Patch::Keep,
        };
        let back_image = match f.back_upload.take() {
            Some(d) => Patch::Set(Some(app.store_image(&access, d).await?.id)),
            None if f.remove_back_image => Patch::Set(None),
            None => Patch::Keep,
        };
        app.update_card(
            &access,
            id,
            CardInput {
                front: Some(f.front.clone()),
                back: Some(f.back.clone()),
                front_image,
                back_image,
            },
        )
        .await?;
        // A changed path moves the question.
        if ns.id != app.card(&access, id).await?.deck_id {
            app.move_card(&access, id, ns.id).await?;
        }
        Ok::<_, AppError>(())
    }
    .await;
    match result {
        Ok(()) => Ok(redirect_msg(
            from.study_url().unwrap_or_else(|| format!("/cards/{id}")),
            "Question saved.",
        )),
        Err(e) => {
            let msg = with_image_hint(fixable(&e).ok_or(e)?, &f);
            Ok(form_again(
                card_view(&app, &user.0, id, &from, None, Some(&f), Some(&msg))
                    .await?,
            ))
        }
    }
}

pub(crate) async fn card_action(
    State(app): State<AppState>,
    user: WebUser,
    Path((id, action)): Path<(i64, String)>,
) -> WebResult {
    let access = user.access();
    or_back(
        format!("/cards/{id}"),
        async {
            let msg = match action.as_str() {
                "suspend" => {
                    app.set_suspended(&access, id, true).await?;
                    "Question suspended."
                }
                "unsuspend" => {
                    app.set_suspended(&access, id, false).await?;
                    "Question unsuspended."
                }
                "forget" => {
                    app.reset_card(&access, id).await?;
                    "Progress forgotten; the question is new again."
                }
                "start" => {
                    app.start_now(&access, id).await?;
                    "It starts today, past your daily count."
                }
                "delete" => {
                    let card = app.card(&access, id).await?;
                    app.delete_card(&access, id).await?;
                    return Ok(redirect_msg(format!("/decks/{}", card.deck_id), "Question deleted."));
                }
                "learn-items" => {
                    let card = app.card(&access, id).await?;
                    let back = cloze::as_cloze(&card.back, Split::List)?;
                    app.update_card(&access, id, CardInput { back: Some(back), ..Default::default() }).await?;
                    "Now a cloze: each list item is marked, you mark what you remembered, and each keeps its own schedule."
                }
                keep if keep.starts_with("keep-") => {
                    let kind =
                        coach::Kind::parse(&keep["keep-".len()..]).ok_or_else(|| AppError::bad("unknown action"))?;
                    app.dismiss_flag(&access, id, kind).await?;
                    "Kept as is."
                }
                _ => return Err(AppError::bad("unknown action")),
            };
            Ok(redirect_msg(format!("/cards/{id}"), msg))
        }
        .await,
    )
}

/// The card being written as it will look when studied.
pub(crate) fn card_preview(front: &str, back: &str) -> Markup {
    let cloze = cloze::split(back, Split::Marked).is_some();
    html! {
        section.face.front { (face(front, None)) }
        hr.divider;
        @if cloze {
            section.face.back.list { (marked_back(back, &[], false)) }
        } @else {
            section.face.back { (face(back, None)) }
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct PreviewForm {
    /// The card being edited, so it doesn't count as like itself.
    pub(crate) card: Option<i64>,
    #[serde(default)]
    pub(crate) front: String,
    #[serde(default)]
    pub(crate) back: String,
}

/// For the card form while you write: how the card will look, and which
/// coach's hints.
pub(crate) async fn card_preview_json(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<PreviewForm>,
) -> WebResult {
    let html = card_preview(&f.front, &f.back).into_string();
    let hints =
        write_hints(&app, &user.access(), &f.front, &f.back, f.card).await?;
    Ok((
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::json!({ "html": html, "hints": hint_lines(&hints).into_string() }).to_string(),
    )
        .into_response())
}

/// Time limits on offer, in seconds; 0 is none.
pub(crate) const TIME_LIMITS: &[i64] = &[0, 5, 8, 10, 15, 20, 30, 45, 60];
/// Recall aims on offer, in percent.
pub(crate) const AIMS: &[i64] = &[80, 85, 90, 95];

/// How questions are asked: aim, exam date, time limit, typed answer. For
/// one question its values are set; for many (`None`) each starts at
/// "as each is", which changes nothing.
pub(crate) fn settings_fields(one: Option<&Card>) -> Markup {
    let aim = one.map(|c| num::f64_i64((c.desired_retention * 100.0).round()));
    let limit = one.map(|c| c.time_limit);
    let typed = one.map(|c| c.typed_answers);
    let exam = one
        .and_then(|c| c.exam_date)
        .map_or_else(String::new, |d| d.to_string());
    let keep = one.is_none();
    html! {
        label.set-row title="The chance you still remember it when it comes up. 90% suits most; 95% costs about twice the reviews." {
            span { "Recall aim" }
            select name="aim" {
                @if keep { option value="" selected { "As each is" } }
                @for a in AIMS { option value=(a) selected[aim == Some(*a)] { (a) "%" } }
                @if let Some(a) = aim.filter(|a| !AIMS.contains(a)) { option value=(a) selected { (a) "%" } }
            }
        }
        label.set-row title="Nothing is scheduled past it, so you peak on the day." {
            span { "Exam date" }
            input type="date" name="exam_date" value=(exam);
        }
        @if keep {
            label.set-row { span { "No exam date" } input.switch type="checkbox" role="switch" name="no_exam" value="1"; }
        }
        label.set-row title="Seconds to answer once you have seen it; time running out counts as a miss." {
            span { "Time limit" }
            select name="time_limit" {
                @if keep { option value="" selected { "As each is" } }
                @for t in TIME_LIMITS {
                    option value=(t) selected[limit == Some(*t)] { @if *t == 0 { "None" } @else { (t) " seconds" } }
                }
                @if let Some(t) = limit.filter(|t| !TIME_LIMITS.contains(t)) { option value=(t) selected { (t) " seconds" } }
            }
        }
        label.set-row title="Type the answer before it is shown." {
            span { "Typed answer" }
            select name="typed_answers" {
                @if keep { option value="" selected { "As each is" } }
                option value="0" selected[typed == Some(false)] { "No" }
                option value="1" selected[typed == Some(true)] { "Yes" }
            }
        }
    }
}

/// What `settings_fields` sends: how questions are asked.
#[derive(Deserialize, Default)]
pub(crate) struct AskedForm {
    #[serde(default)]
    pub(crate) aim: String,
    #[serde(default)]
    pub(crate) exam_date: String,
    pub(crate) no_exam: Option<String>,
    #[serde(default)]
    pub(crate) time_limit: String,
    #[serde(default)]
    pub(crate) typed_answers: String,
}

impl AskedForm {
    /// The settings as sent. For one question an empty exam date clears
    /// it; for many it keeps each one's, and "No exam date" clears them.
    pub(crate) fn settings(
        &self,
        one: bool,
    ) -> Result<QuestionSettings, AppError> {
        let number = |s: &str, what: &str| -> Result<Option<i64>, AppError> {
            let s = s.trim();
            if s.is_empty() {
                return Ok(None);
            }
            s.parse()
                .map(Some)
                .map_err(|_| AppError::bad(format!("{what} must be a number")))
        };
        let exam = self.exam_date.trim();
        let exam_date = if self.no_exam.is_some() || (one && exam.is_empty()) {
            Some(ExamChange::Clear)
        } else if exam.is_empty() {
            None
        } else {
            Some(ExamChange::Set(
                chrono::NaiveDate::parse_from_str(exam, "%Y-%m-%d").map_err(
                    |_| {
                        AppError::bad("the exam date must look like 2026-12-31")
                    },
                )?,
            ))
        };
        Ok(QuestionSettings {
            desired_retention: number(&self.aim, "the recall aim")?
                .map(|a| num::i64_f64(a) / 100.0),
            exam_date,
            time_limit: number(&self.time_limit, "the time limit")?,
            typed_answers: match self.typed_answers.trim() {
                "" => None,
                "1" => Some(true),
                "0" => Some(false),
                _ => return Err(AppError::bad("typed answer is yes or no")),
            },
        })
    }
}

/// "Saved for 12 questions."
pub(crate) fn settings_saved(n: u64) -> String {
    match n {
        0 => "Nothing changed.".into(),
        1 => "Saved.".into(),
        n => format!(
            "Saved for {}.",
            count(i64::try_from(n).unwrap_or(i64::MAX), "question")
        ),
    }
}

/// Settings for one question.
pub(crate) async fn card_settings(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(f): Form<AskedForm>,
) -> WebResult {
    let back = format!("/cards/{id}");
    or_back(
        back.clone(),
        async {
            app.set_question_settings(
                &user.access(),
                &Questions::These(vec![id]),
                &f.settings(true)?,
            )
            .await?;
            Ok(redirect_msg(back, "Saved."))
        }
        .await,
    )
}
