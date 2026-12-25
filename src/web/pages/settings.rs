//! The settings page and each of its forms.

#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;

pub(crate) async fn settings_page(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
) -> WebResult {
    let access = user.access();
    let u = &user.0;
    let reviews = app.optimizable_reviews(&access).await?;
    let custom = !u.params().is_empty();
    Ok(layout_in(
        Nav::Settings,
        "Settings",
        Some(u),
        html! {
            (flash(msg.as_deref()))
            div.settings-head { h1 { "Settings" } span.faint { "Saved as you change them." } }
            // Two forms, filled from the rows below by their form="" ids;
            // each saves on any change (app.js).
            form #prefs method="post" action="/settings" data-autosubmit {}
            form #study method="post" action="/settings/study" data-autosubmit {}
            form #learning method="post" action="/settings/learning" data-autosubmit {}
            (studying_section(u))
            (remembering_section(u))
            (day_section(u))
            (fsrs_section(u, reviews, custom))
            (account_section(u))
        },
    )
    .into_response())
}

/// One row: what it is on the left, its control on the right.
fn switch(form: &str, name: &str, on: bool, label: &str) -> Markup {
    html! {
        label.set-row {
            span { (label) }
            input.switch type="checkbox" role="switch" form=(form) name=(name) value="1" checked[on];
        }
    }
}

fn hour_select(name: &str, label: &str, value: Option<i64>) -> Markup {
    html! {
        select form="study" name=(name) aria-label=(label) {
            option value="" selected[value.is_none()] { "Off" }
            @for h in 0..24 { option value=(h) selected[value == Some(h)] { (format!("{h:02}:00")) } }
        }
    }
}

fn studying_section(u: &User) -> Markup {
    html! {
        section.set id="studying" {
            div.set-about { h2 { "Studying" } p { "How a session runs." } }
            div.set-rows {
                label.set-row title="In all namespaces together. New questions come in the order you wrote them; reviews have no limit." {
                    span { "New questions a day" }
                    input.short type="number" form="study" name="new_per_day" min="0" max=(study::MAX_NEW_PER_DAY) required value=(u.new_per_day);
                }
                (switch("prefs", "four_buttons", u.four_buttons, "Show Hard and Easy buttons"))
                (switch("study", "confidence_check", u.confidence_check, "Ask whether I'm sure before the answer"))
                label.set-row {
                    span { "Suggest breaks" }
                    select form="study" name="session_minutes" {
                        @for m in study::SESSION_LENGTHS {
                            option value=(m) selected[*m == u.session_minutes] { (if *m == 0 { "Never".to_string() } else { format!("After {}", format::count(*m, "minute")) }) }
                        }
                        // Smart breaks: when the answers show tiredness (breaks.rs).
                        option value=(study::SMART_BREAKS) selected[u.session_minutes == study::SMART_BREAKS] { "When I need one" }
                        @if !study::SESSION_LENGTHS.contains(&u.session_minutes) && u.session_minutes != study::SMART_BREAKS {
                            option value=(u.session_minutes) selected { "After " (format::count(u.session_minutes, "minute")) }
                        }
                    }
                }
                label.set-row title="For after time away: no new questions, and the ones you most likely still know come first, so less is lost." {
                    span { "Catch-up mode" }
                    input.switch type="checkbox" role="switch" form="study" name="catch_up" value="1" checked[u.catch_up];
                }
                label.set-row hidden[!u.catch_up] {
                    span { "Reviews a day while catching up" }
                    input.short type="number" form="study" name="catch_up_reviews" min="1" max="9999" value=(u.catch_up_reviews);
                }
                div.set-row title="No questions then, on the website or through agents. You can still study anyway." {
                    span { "Quiet hours" }
                    span.pair { (hour_select("quiet_from", "Quiet from", u.quiet_from)) " – " (hour_select("quiet_to", "Quiet until", u.quiet_to)) }
                }
            }
        }
    }
}

fn remembering_section(u: &User) -> Markup {
    let aim = num::f64_i64((u.desired_retention * 100.0).round());
    html! {
        section.set id="remembering" {
            div.set-about {
                h2 { "Remembering" }
                p { "What new questions start with. Each question keeps its own aim, exam date, time limit and typed answer; change them on the question, or for a namespace or doc at once." }
            }
            div.set-rows {
                label.set-row title="The chance you still remember a question when it comes up. 90% suits most; 95% costs about twice the reviews of 90%; below 80% you relearn too much." {
                    span { "Recall aim for new questions" }
                    select form="learning" name="aim" {
                        @for a in AIMS { option value=(a) selected[*a == aim] { (a) "%" } }
                        @if !AIMS.contains(&aim) { option value=(aim) selected { (aim) "%" } }
                    }
                }
                p.set-note { a href="/settings/costs" { "What each aim costs" } ", simulated with your own memory and speed." }
                label.set-row title="Short waits for a new question before it is asked again, such as 10m or 1m 10m. Keep them under a day: spacing across days is FSRS's job." {
                    span { "Learning steps" }
                    input.mid type="text" form="learning" name="learning_steps" value=(u.learning_steps);
                }
                label.set-row title="The same for a question you missed." {
                    span { "Relearning steps" }
                    input.mid type="text" form="learning" name="relearning_steps" value=(u.relearning_steps);
                }
            }
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct CostsQuery {
    days: Option<usize>,
}

/// What each aim would cost over the next 30, 90 or 365 days. A page of
/// its own: the simulation takes a moment, which Settings shouldn't.
pub(crate) async fn costs_page(
    State(app): State<AppState>,
    user: WebUser,
    Query(q): Query<CostsQuery>,
) -> WebResult {
    let days = q.days.filter(|d| [30, 90, 365].contains(d)).unwrap_or(30);
    let workload = app.workload(&user.access(), days).await?;
    Ok(layout_in(
        Nav::Settings,
        "What each aim costs",
        Some(&user.0),
        html! {
            p.crumb { a href="/settings#remembering" { "Settings" } " /" }
            h1 { "What each aim costs" }
            p.lede { "All your questions at each recall aim, simulated with your memory model and your own answer times. Higher aims mean more reviews a day; the one new questions start with is marked." }
            p.pills {
                @for d in [30, 90, 365] {
                    @if d == days { span.pill aria-current="true" { (d) " days" } }
                    @else { a.pill href=(format!("/settings/costs?days={d}")) { (d) " days" } }
                }
            }
            @if workload.is_empty() { p.muted { "Nothing to simulate yet." } }
            @else { (aim_cost(&workload, days)) }
        },
    )
    .into_response())
}

/// What each aim would cost, in reviews a day, the one new questions
/// start with marked.
fn aim_cost(workload: &[crate::tuning::Workload], days: usize) -> Markup {
    let pace = workload.first().map_or(0.0, |w| w.new_per_day);
    let new = if pace < 0.05 {
        "no new questions".to_string()
    } else if pace < 10.0 {
        format!("about {pace:.1} new questions")
    } else {
        format!("about {pace:.0} new questions")
    };
    html! {
        div.cost role="table" aria-label="What each aim costs" title=(format!("All your questions at each aim: a simulation of the next {days} days with your memory model, your own answer times, and {new} a day, the new questions you have and more at your pace of the last four weeks.")) {
            @for w in workload {
                div.current[w.current] role="row" {
                    span role="cell" { (format!("{:.0}%", w.retention * 100.0)) }
                    br;
                    span role="cell" { (format::number(num::f64_i64(w.reviews_per_day.round()))) " / day" }
                }
            }
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct LearningForm {
    #[serde(default)]
    pub(crate) aim: String,
    #[serde(default)]
    pub(crate) learning_steps: String,
    #[serde(default)]
    pub(crate) relearning_steps: String,
}

pub(crate) async fn learning_update(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<LearningForm>,
) -> WebResult {
    let u = &user.0;
    or_back(
        "/settings#remembering",
        async {
            let aim = f.aim.trim().parse::<i64>().map_err(|_| {
                AppError::bad("the recall aim must be a number")
            })?;
            app.set_learning(
                u.id,
                num::i64_f64(aim) / 100.0,
                &f.learning_steps,
                &f.relearning_steps,
            )
            .await?;
            Ok(redirect_msg("/settings#remembering", "Settings saved."))
        }
        .await,
    )
}

fn day_section(u: &User) -> Markup {
    html! {
        section.set id="day" {
            div.set-about { h2 { "Day and text" } p { "When a new day starts, and how large the text is." } }
            div.set-rows {
                label.set-row {
                    span { "Timezone" }
                    input type="text" form="prefs" name="timezone" value=(u.timezone) list="tzs" required autocapitalize="none";
                    datalist id="tzs" { @for tz in chrono_tz::TZ_VARIANTS.iter() { option value=(tz.name()); } }
                }
                label.set-row {
                    span { "New day starts at" }
                    span.pair { input.short type="number" form="prefs" name="rollover_hour" min="0" max="23" value=(u.rollover_hour); ":00" }
                }
                label.set-row {
                    span { "Text size" }
                    span.pair { input.short type="number" form="prefs" name="font_scale" min="80" max="200" step="10" value=(u.font_scale); "%" }
                }
            }
        }
    }
}

fn fsrs_section(u: &User, reviews: i64, custom: bool) -> Markup {
    html! {
        section.set id="fsrs" {
            div.set-about { h2 { "FSRS" } p { "The model that schedules your questions." } }
            div.set-rows {
                div.set-row {
                    @if custom {
                        span { "Fitted to your " (count(reviews, "review")) }
                        @if let Some(t) = u.fsrs_params_updated_at { span.num.muted { (u.clock().date_of(t).format("%-d %b")) } }
                    } @else {
                        span { "FSRS-6 defaults" }
                        span.num.muted { (count(reviews, "review")) " so far" }
                    }
                }
                @if let Some(note) = &u.optimize_note { p.set-note { (note) } }
                form method="post" action="/settings/auto-optimize" data-autosubmit {
                    label.set-row title="Optimizing fits FSRS to your own memory. It helps once you have a few hundred reviews. New parameters are only kept when they predict your reviews better." {
                        span { "Optimize every month by itself" }
                        input.switch type="checkbox" role="switch" name="on" value="1" checked[u.auto_optimize];
                    }
                    noscript { button.btn type="submit" { "Save" } }
                }
                (switch("prefs", "optimize_include_agent", u.optimize_include_agent, "Count reviews done through agents"))
                div.set-links {
                    form.inline method="post" action="/settings/optimize" { button.link type="submit" { "Optimize now" } }
                    (params_pills(u, custom))
                    @if custom {
                        details.danger {
                            summary { "Back to defaults…" }
                            form method="post" action="/settings/reset-params" {
                                p.small { "Your fitted parameters are dropped. You can optimize again any time." }
                                button.btn.danger type="submit" { "Use defaults" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The 21 weights, each a pill. Copy gives them comma-separated, the way
/// Anki's FSRS parameters field takes them.
fn params_pills(u: &User, custom: bool) -> Markup {
    let raw =
        if custom { u.params() } else { fsrs::DEFAULT_PARAMETERS.to_vec() };
    // Older fits have fewer weights; FSRS fills them in the same way.
    let w = fsrs::check_and_fill_parameters(&raw).unwrap_or(raw);
    let vals: Vec<String> = w.iter().map(|x| format!("{x:.4}")).collect();
    html! {
        details.params {
            summary { "Show the parameters" }
            div.pills id="fsrs-weights" {
                @for (i, v) in vals.iter().enumerate() {
                    span.pill { (v) }
                    @if i + 1 < vals.len() { span.sep { ", " } }
                }
            }
            button.link type="button" data-copy="fsrs-weights" hidden { "Copy" }
        }
    }
}

fn account_section(u: &User) -> Markup {
    html! {
        section.set id="account" {
            div.set-about { h2 { "Account" } p { "Logged in as " (u.handle()) "." } }
            div.set-rows {
                div.set-links {
                    a.go href="/access" { "Connected apps" }
                    a.go href="/invites" { "Invite someone" }
                    details.password {
                        summary { "Change password" }
                        form method="post" action="/settings/password" {
                            label.line { "Current password" input type="password" name="current" required autocomplete="current-password"; }
                            label.line { span { "New password " span.muted { "(8 or more characters)" } } input type="password" name="new" required minlength="8" autocomplete="new-password"; }
                            button.btn type="submit" { "Change password" }
                        }
                    }
                    form.inline.logout method="post" action="/logout" { button.link type="submit" { "Log out" } }
                }
                p.build { "Version " (env!("AINKI_BUILD")) }
            }
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct SettingsForm {
    pub(crate) timezone: String,
    /// Numbers as typed: a cleared field keeps the current value instead of
    /// failing the whole form.
    #[serde(default)]
    pub(crate) rollover_hour: String,
    #[serde(default)]
    pub(crate) font_scale: String,
    pub(crate) four_buttons: Option<String>,
    pub(crate) optimize_include_agent: Option<String>,
}

pub(crate) async fn settings_update(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<SettingsForm>,
) -> WebResult {
    or_back(
        "/settings",
        async {
            let settings = Settings {
                timezone: f.timezone.trim(),
                rollover_hour: f
                    .rollover_hour
                    .trim()
                    .parse()
                    .unwrap_or(user.0.rollover_hour),
                four_buttons: f.four_buttons.is_some(),
                font_scale: f
                    .font_scale
                    .trim()
                    .parse()
                    .unwrap_or(user.0.font_scale),
                optimize_include_agent: f.optimize_include_agent.is_some(),
            };
            app.update_settings(user.0.id, &settings).await?;
            Ok(redirect_msg("/settings", "Settings saved."))
        }
        .await,
    )
}

#[derive(Deserialize)]
pub(crate) struct PasswordForm {
    pub(crate) current: String,
    pub(crate) new: String,
}

pub(crate) async fn password_update(
    State(app): State<AppState>,
    user: WebUser,
    jar: CookieJar,
    Form(f): Form<PasswordForm>,
) -> WebResult {
    // Passwords are never written back into a form; the problem shows
    // as a message above it.
    if let Err(e) = app.change_password(&user.0, &f.current, &f.new).await {
        return or_back("/settings#password", Err(e));
    }
    let token = app.create_session(user.0.id).await?;
    Ok((
        jar.add(session_cookie(&app, token))
            .add(flash_cookie("Password changed.")),
        Redirect::to("/settings"),
    )
        .into_response())
}

#[derive(Deserialize)]
pub(crate) struct StudySettingsForm {
    #[serde(default)]
    pub(crate) quiet_from: String,
    #[serde(default)]
    pub(crate) quiet_to: String,
    #[serde(default)]
    pub(crate) session_minutes: String,
    pub(crate) confidence_check: Option<String>,
    pub(crate) catch_up: Option<String>,
    #[serde(default)]
    pub(crate) catch_up_reviews: String,
    #[serde(default)]
    pub(crate) new_per_day: String,
}

pub(crate) async fn study_settings_update(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<StudySettingsForm>,
) -> WebResult {
    let u = &user.0;
    let quiet = match (
        f.quiet_from.trim().parse::<i64>(),
        f.quiet_to.trim().parse::<i64>(),
    ) {
        (Ok(a), Ok(b)) => Some((a, b)),
        _ => None,
    };
    or_back(
        "/settings#studying",
        async {
            app.update_study_settings(
                u.id,
                quiet,
                f.session_minutes.trim().parse().unwrap_or(u.session_minutes),
                f.catch_up.is_some(),
                f.catch_up_reviews.trim().parse().unwrap_or(u.catch_up_reviews),
                f.confidence_check.is_some(),
            )
            .await?;
            app.set_new_per_day(
                u.id,
                f.new_per_day.trim().parse().unwrap_or(u.new_per_day),
            )
            .await?;
            Ok(redirect_msg("/settings#studying", "Settings saved."))
        }
        .await,
    )
}

#[derive(Deserialize)]
pub(crate) struct CatchUpForm {
    pub(crate) on: Option<String>,
}

pub(crate) async fn catch_up_update(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<CatchUpForm>,
) -> WebResult {
    app.set_catch_up(user.0.id, f.on.is_some()).await?;
    Ok(redirect_msg(
        "/",
        if f.on.is_some() {
            "Catch-up mode is on. No new questions until you have caught up."
        } else {
            "Catch-up mode is off."
        },
    ))
}

#[derive(Deserialize)]
pub(crate) struct AutoOptimizeForm {
    pub(crate) on: Option<String>,
}

pub(crate) async fn auto_optimize(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<AutoOptimizeForm>,
) -> WebResult {
    app.set_auto_optimize(user.0.id, f.on.is_some()).await?;
    Ok(redirect_msg(
        "/settings#fsrs",
        if f.on.is_some() {
            "FSRS will be optimized every month."
        } else {
            "Automatic optimization is off."
        },
    ))
}

pub(crate) async fn optimize(
    State(app): State<AppState>,
    user: WebUser,
) -> WebResult {
    let result = app.optimize_parameters(&user.access()).await;
    let msg = match result {
        Ok(v) => v
            .get("note")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Done.")
            .to_string(),
        Err(AppError::BadRequest(m)) => capitalize(&m),
        Err(e) => return Err(e.into()),
    };
    Ok(redirect_msg("/settings#fsrs", &msg))
}

pub(crate) async fn reset_params(
    State(app): State<AppState>,
    user: WebUser,
) -> WebResult {
    or_back(
        "/settings#fsrs",
        async {
            app.reset_parameters(&user.access()).await?;
            Ok(redirect_msg(
                "/settings#fsrs",
                "FSRS parameters reset to the defaults.",
            ))
        }
        .await,
    )
}
