//! Tasks: the list of them, one task's page (its schedule, its history),
//! the form that sets a schedule, and the run that asks for today's tasks
//! one after another, after the questions.

use chrono::{Datelike, NaiveDate};

#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;
use crate::{
    recur::{self, End, MonthDay, Plan, Schedule, Unit},
    scheduler::Clock,
    service::{NewTask, Outcome, Task, TaskEdit, TaskEntry},
};

/// How many coming days the schedule's preview lists.
const PREVIEW: u16 = 5;
/// How much of a task's history its page shows.
const HISTORY: i64 = 30;

/// The task form, as sent. Every field is text, so an empty or odd one
/// is a message, not a refused request. The live preview sends it too.
#[derive(Debug, Clone, Deserialize, Default)]
pub(crate) struct TaskForm {
    #[serde(default)]
    title: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    tags: String,
    #[serde(default)]
    starts_on: String,
    #[serde(default)]
    repeat: String,
    #[serde(default)]
    every: String,
    #[serde(default)]
    weekdays: Vec<String>,
    #[serde(default)]
    month_by: String,
    #[serde(default)]
    month_day: String,
    #[serde(default)]
    month_nth: String,
    #[serde(default)]
    month_weekday: String,
    #[serde(default)]
    after_days: String,
    #[serde(default)]
    rule: String,
    #[serde(default)]
    ends: String,
    #[serde(default)]
    until: String,
    #[serde(default)]
    times: String,
}

fn number<T: std::str::FromStr>(s: &str, what: &str) -> Result<T, String> {
    s.trim().parse().map_err(|_| format!("write {what} as a number"))
}

fn date(s: &str, what: &str) -> Result<NaiveDate, String> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d")
        .map_err(|_| format!("pick {what}"))
}

impl TaskForm {
    /// The schedule it sets.
    fn schedule(&self) -> Result<Schedule, String> {
        let start = date(&self.starts_on, "the day it starts")?;
        let unit = match self.repeat.as_str() {
            "once" => return Plan::Once.schedule(start),
            "after" => {
                return Plan::AfterDone(number(&self.after_days, "the days")?)
                    .schedule(start);
            }
            "rule" if self.rule.trim().is_empty() => {
                return Err("write the rule".into());
            }
            "rule" => return Plan::Custom(self.rule.clone()).schedule(start),
            "day" => Unit::Day,
            "week" => Unit::Week,
            "month" => Unit::Month,
            "year" => Unit::Year,
            _ => return Err("pick how it repeats".into()),
        };
        let weekdays = self
            .weekdays
            .iter()
            .filter_map(|d| recur::parse_weekday(d))
            .collect();
        let month_day = if unit != Unit::Month {
            MonthDay::Day(i8::try_from(start.day()).unwrap_or(1))
        } else if self.month_by == "weekday" {
            let day = recur::parse_weekday(&self.month_weekday)
                .ok_or("pick a weekday")?;
            MonthDay::Weekday(number(&self.month_nth, "which one")?, day)
        } else {
            MonthDay::Day(number(&self.month_day, "the day of the month")?)
        };
        let end = match self.ends.as_str() {
            "on" => End::On(date(&self.until, "the last day")?),
            "times" => End::Times(number(&self.times, "how many times")?),
            _ => End::Never,
        };
        let n = number(&self.every, "how often")?;
        Plan::Every { unit, n, weekdays, month_day, end }.schedule(start)
    }

    /// The form showing a schedule.
    fn of_schedule(s: &Schedule) -> Self {
        let start = s.starts_on;
        let mut f = Self::fresh(start);
        match Plan::of(s) {
            Plan::Once => f.repeat = "once".into(),
            Plan::AfterDone(n) => {
                f.repeat = "after".into();
                f.after_days = n.to_string();
            }
            Plan::Custom(rule) => {
                f.repeat = "rule".into();
                f.rule = rule;
            }
            Plan::Every { unit, n, weekdays, month_day, end } => {
                f.repeat = match unit {
                    Unit::Day => "day",
                    Unit::Week => "week",
                    Unit::Month => "month",
                    Unit::Year => "year",
                }
                .into();
                f.every = n.to_string();
                if unit == Unit::Week {
                    f.weekdays = weekdays
                        .into_iter()
                        .map(recur::weekday_value)
                        .collect();
                }
                match month_day {
                    MonthDay::Day(d) => f.month_day = d.to_string(),
                    MonthDay::Weekday(k, d) => {
                        f.month_by = "weekday".into();
                        f.month_nth = k.to_string();
                        f.month_weekday = recur::weekday_value(d);
                    }
                }
                match end {
                    End::Never => {}
                    End::On(d) => {
                        f.ends = "on".into();
                        f.until = d.to_string();
                    }
                    End::Times(t) => {
                        f.ends = "times".into();
                        f.times = t.to_string();
                    }
                }
            }
        }
        f
    }

    /// A new task's form: every day, from today.
    fn fresh(today: NaiveDate) -> Self {
        let weekday = recur::weekday_value(today.weekday());
        Self {
            title: String::new(),
            notes: String::new(),
            tags: String::new(),
            starts_on: today.to_string(),
            repeat: "day".into(),
            every: "1".into(),
            weekdays: vec![weekday.clone()],
            month_by: "day".into(),
            month_day: today.day().to_string(),
            month_nth: "1".into(),
            month_weekday: weekday,
            after_days: "7".into(),
            rule: String::new(),
            ends: "never".into(),
            until: String::new(),
            times: "10".into(),
        }
    }
}

impl TaskForm {
    fn of(t: &Task) -> Self {
        Self {
            title: t.title.clone(),
            notes: t.notes.clone(),
            tags: t.tags.join(" "),
            ..Self::of_schedule(&t.schedule())
        }
    }

    fn tags(&self) -> Result<Vec<String>, AppError> {
        ainki_core::tag::set(&self.tags).map_err(AppError::bad)
    }
}

/// "Waiting since Monday, 4 January": how long an open task has waited.
fn waiting(clock: &Clock, due: NaiveDate) -> Option<String> {
    (due < clock.today())
        .then(|| format!("waiting since {}", format::day(clock, due)))
}

/// A schedule in words, and its next days: what the form sets, as it is
/// set. Also the live preview's answer.
fn preview(clock: &Clock, schedule: &Result<Schedule, String>) -> Markup {
    html! {
        div #schedule-preview .schedule-preview aria-live="polite" {
            @match schedule {
                Ok(s) => {
                    p.words { (capitalize(&s.describe())) "." }
                    @let days = s.upcoming(clock.today(), PREVIEW);
                    @if days.is_empty() {
                        p.muted { "It doesn't come up again." }
                    } @else {
                        ol.next-days { @for d in days { li { (capitalize(&format::day(clock, d))) } } }
                        @if matches!(s.repeat, recur::Repeat::AfterDone(_)) {
                            p.muted.small { "If it is done on each of these days." }
                        }
                    }
                }
                Err(e) => { p.notice role="alert" { (capitalize(e)) "." } }
            }
        }
    }
}

fn option(value: &str, label: &str, current: &str) -> Markup {
    html! { option value=(value) selected[value == current] { (label) } }
}

/// How it repeats: the common cases by name, any calendar rule by hand.
#[allow(clippy::too_many_lines, reason = "one form, read top to bottom")]
fn schedule_fields(clock: &Clock, f: &TaskForm) -> Markup {
    let nths = [
        ("1", "first"),
        ("2", "second"),
        ("3", "third"),
        ("4", "fourth"),
        ("-1", "last"),
    ];
    html! {
        ainki-schedule.set-rows {
            label.set-row {
                span { "Starts on" }
                input type="date" name="starts_on" value=(f.starts_on) required;
            }
            label.set-row {
                span { "Repeats" }
                select name="repeat" {
                    (option("once", "Once", &f.repeat))
                    (option("day", "By days", &f.repeat))
                    (option("week", "By weeks", &f.repeat))
                    (option("month", "By months", &f.repeat))
                    (option("year", "By years", &f.repeat))
                    (option("after", "Some days after it is done", &f.repeat))
                    (option("rule", "By a calendar rule", &f.repeat))
                }
            }
            label.set-row.if-every {
                span { "Every" }
                span.pair { input.short type="number" name="every" min="1" max="999" value=(f.every); span.unit {} }
            }
            fieldset.set-row.if-week {
                legend.sr-only { "On these days" }
                span { "On" }
                span.weekdays {
                    @for d in recur::week() {
                        @let v = recur::weekday_value(d);
                        label.day title=(recur::weekday_name(d)) {
                            input type="checkbox" name="weekdays" value=(v) checked[f.weekdays.contains(&v)];
                            span { (recur::weekday_name(d).get(..2).unwrap_or_default()) }
                        }
                    }
                }
            }
            fieldset.set-row.if-month {
                legend.sr-only { "On which day of the month" }
                span { "On" }
                span.pair.month-by {
                    select name="month_by" aria-label="By date or by weekday" {
                        (option("day", "day", &f.month_by))
                        (option("weekday", "the", &f.month_by))
                    }
                    select.by-day name="month_day" aria-label="Day of the month" {
                        @for d in 1..=31 { (option(&d.to_string(), &d.to_string(), &f.month_day)) }
                        (option("-1", "last", &f.month_day))
                    }
                    select.by-weekday name="month_nth" aria-label="Which one" {
                        @for (v, l) in nths { (option(v, l, &f.month_nth)) }
                    }
                    select.by-weekday name="month_weekday" aria-label="Weekday" {
                        @for d in recur::week() { (option(&recur::weekday_value(d), recur::weekday_name(d), &f.month_weekday)) }
                    }
                }
            }
            p.set-note.if-year { "On the day it starts, every year." }
            label.set-row.if-after {
                span { "Days after it is done" }
                input.short type="number" name="after_days" min="1" max=(recur::MAX_AFTER_DAYS) value=(f.after_days);
            }
            label.set-field.if-rule {
                span { "Rule" }
                input.mono type="text" name="rule" value=(f.rule) placeholder="FREQ=YEARLY;BYMONTH=5;BYDAY=2SU"
                    maxlength=(recur::MAX_RULE) autocapitalize="characters" spellcheck="false";
                span.set-note {
                    "An iCalendar RRULE (RFC 5545), counted from the day it starts. By days, not hours."
                }
            }
            label.set-row.if-every {
                span { "Ends" }
                span.pair {
                    select name="ends" {
                        (option("never", "never", &f.ends))
                        (option("on", "on", &f.ends))
                        (option("times", "after", &f.ends))
                    }
                    input.if-until type="date" name="until" value=(f.until) aria-label="Last day";
                    input.short.if-times type="number" name="times" min="1" max="9999" value=(f.times) aria-label="How many times";
                    span.if-times { "times" }
                }
            }
            (preview(clock, &f.schedule()))
        }
    }
}

/// The form for a new task or a changed one.
fn task_form(
    clock: &Clock,
    action: &str,
    f: &TaskForm,
    known: &[String],
    submit: &str,
) -> Markup {
    let tags: Vec<String> =
        f.tags.split_whitespace().map(str::to_string).collect();
    html! {
        form.task-form method="post" action=(action) {
            section.set {
                div.set-about { h2 { "Task" } p { "What to do, and anything to remember while doing it." } }
                div.set-rows {
                    label.set-field { span { "Title" } input type="text" name="title" value=(f.title) required maxlength="200" autofocus[f.title.is_empty()]; }
                    label.set-field { span { "Notes" } textarea name="notes" rows="3" maxlength="5000" { (f.notes) } }
                    div.set-field { span { "Tags" } (tags_field(&tags, known)) }
                }
            }
            section.set {
                div.set-about { h2 { "Schedule" } p { "When it comes up. A missed day waits as one task, and the schedule stays as it is." } }
                (schedule_fields(clock, f))
            }
            div.set-foot { button.btn.primary type="submit" { (submit) } }
        }
    }
}

/// A task in a list: its title, how it repeats, and its next day.
fn task_row(clock: &Clock, t: &Task) -> Markup {
    let when = match t.due() {
        Some(d) if t.resting() => format!("resting, {}", format::day(clock, d)),
        Some(d) if d == clock.today() => String::new(),
        Some(d) => waiting(clock, d).unwrap_or_else(|| format::day(clock, d)),
        None => "over".into(),
    };
    html! {
        li { a.row href=(format!("/tasks/{}", t.id)) {
            span.mark.task aria-hidden="true" {}
            span.grow { (t.title) span.sub { (capitalize(&t.schedule().describe())) } }
            @if !when.is_empty() { span.when { (capitalize(&when)) } }
        } }
    }
}

fn task_list(clock: &Clock, id: &str, title: &str, tasks: &[&Task]) -> Markup {
    html! {
        @if !tasks.is_empty() {
            section.home-list.tasks aria-labelledby=(id) {
                div.list-head { h2 id=(id) { (title) " · " (format::number(num::usize_i64(tasks.len()))) } }
                ul.list { @for t in tasks { (task_row(clock, t)) } }
            }
        }
    }
}

pub(crate) async fn tasks_page(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
) -> WebResult {
    let access = user.access();
    let tasks = app.tasks(&access).await?;
    let clock = user.0.clock();
    let today = clock.today();
    let open: Vec<&Task> = tasks.iter().filter(|t| t.open_on(today)).collect();
    let coming: Vec<&Task> = tasks
        .iter()
        .filter(|t| !t.resting() && t.due().is_some_and(|d| d > today))
        .collect();
    let resting: Vec<&Task> =
        tasks.iter().filter(|t| t.resting() && t.due().is_some()).collect();
    let over: Vec<&Task> = tasks.iter().filter(|t| t.due().is_none()).collect();
    let body = html! {
        (flash(msg.as_deref()))
        div.page-head {
            h1 { "Tasks" }
            a.btn.primary href="/tasks/new" { "New task" }
        }
        @if tasks.is_empty() {
            p.muted { "Things to do on a schedule: every day, every other Wednesday, every year on a birthday. They come up after your questions, one after another." }
        }
        @if !open.is_empty() {
            p.go-row { a.go href="/tasks/run" { "Go through today's tasks" } }
        }
        (task_list(&clock, "tasks-today", "Today", &open))
        (task_list(&clock, "tasks-coming", "Coming", &coming))
        (task_list(&clock, "tasks-resting", "Resting", &resting))
        (task_list(&clock, "tasks-over", "Over", &over))
    };
    Ok(layout_in(Nav::Tasks, "Tasks", Some(&user.0), body).into_response())
}

fn new_task_page(
    user: &User,
    f: &TaskForm,
    known: &[String],
    error: Option<&str>,
) -> Markup {
    let clock = user.clock();
    layout_in(
        Nav::Tasks,
        "New task",
        Some(user),
        html! {
            (parent("/tasks", "Tasks"))
            h1 { "New task" }
            (form_error(error))
            (task_form(&clock, "/tasks/new", f, known, "Add the task"))
        },
    )
}

pub(crate) async fn task_new_page(
    State(app): State<AppState>,
    user: WebUser,
) -> WebResult {
    let known = app.tag_names(&user.access()).await?;
    let f = TaskForm::fresh(user.0.clock().today());
    Ok(new_task_page(&user.0, &f, &known, None).into_response())
}

pub(crate) async fn task_create(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<TaskForm>,
) -> WebResult {
    let access = user.access();
    let made = async {
        let schedule = f.schedule().map_err(AppError::bad)?;
        let new = NewTask {
            title: f.title.clone(),
            notes: f.notes.clone(),
            schedule,
            tags: f.tags()?,
        };
        app.add_task(&access, new).await
    }
    .await;
    match made {
        Ok(t) => Ok(redirect_msg(format!("/tasks/{}", t.id), "Added.")),
        Err(e) => {
            let msg = fixable(&e).ok_or(e)?;
            let known = app.tag_names(&access).await?;
            Ok(form_again(new_task_page(&user.0, &f, &known, Some(&msg))))
        }
    }
}

fn history(clock: &Clock, log: &[TaskEntry]) -> Markup {
    let day = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok();
    html! {
        section.set {
            div.set-about { h2 { "History" } p { "Each time it was done, and why it couldn't be." } }
            @if log.is_empty() {
                p.set-rows.muted { "Not done yet." }
            } @else {
                ul.set-rows.history {
                    @for e in log {
                        li.set-row {
                            span.grow {
                                @if let Some(r) = &e.reason { span.skipped { "Skipped: " } (r) } @else { "Done" }
                            }
                            span.num.muted {
                                (day(&e.on_day).map_or_else(String::new, |d| capitalize(&format::day(clock, d))))
                                @if e.due_on != e.on_day {
                                    @if let Some(d) = day(&e.due_on) { " · due " (format::day(clock, d)) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn task_view(
    user: &User,
    t: &Task,
    log: &[TaskEntry],
    f: &TaskForm,
    known: &[String],
    msg: Option<&str>,
    error: Option<&str>,
) -> Markup {
    let clock = user.clock();
    let today = clock.today();
    let next = match t.due() {
        Some(d) if t.open_on(today) => waiting(&clock, d)
            .map_or_else(|| "Open today.".into(), |w| format!("Open, {w}.")),
        Some(d) if t.resting() => {
            format!("Resting. Due {} when it wakes.", format::day(&clock, d))
        }
        Some(d) => format!("Next {}.", format::day(&clock, d)),
        None => "Over: its schedule has no more days.".into(),
    };
    let undo = log.first().is_some_and(|e| e.on_day == today.to_string());
    layout_in(
        Nav::Tasks,
        &t.title,
        Some(user),
        html! {
            (flash(msg))
            (parent("/tasks", "Tasks"))
            h1 { (t.title) }
            p.lede.muted { (capitalize(&t.schedule().describe())) ". " (next) }
            div.set-links.task-actions {
                @if t.open_on(today) {
                    form method="post" action=(format!("/tasks/{}/done", t.id)) {
                        input type="hidden" name="back" value=(format!("/tasks/{}", t.id));
                        button.link type="submit" { "Completed" }
                    }
                }
                @if undo {
                    form method="post" action=(format!("/tasks/{}/undo", t.id)) {
                        input type="hidden" name="back" value=(format!("/tasks/{}", t.id));
                        button.link type="submit" { "Undo today's" }
                    }
                }
                form method="post" action=(format!("/tasks/{}/{}", t.id, if t.paused { "resume" } else { "pause" })) {
                    button.link type="submit" { @if t.paused { "Resume" } @else { "Pause" } }
                }
                details {
                    summary { "Delete" }
                    form method="post" action=(format!("/tasks/{}/delete", t.id)) {
                        button.link.danger type="submit" { "Delete it and its history" }
                    }
                }
            }
            (form_error(error))
            (task_form(&clock, &format!("/tasks/{}", t.id), f, known, "Save"))
            (history(&clock, log))
        },
    )
}

pub(crate) async fn task_page(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Flash(msg): Flash,
) -> WebResult {
    let access = user.access();
    let (t, log, known) = tokio::try_join!(
        app.task(&access, id),
        app.task_log(&access, id, HISTORY),
        app.tag_names(&access)
    )?;
    Ok(task_view(
        &user.0,
        &t,
        &log,
        &TaskForm::of(&t),
        &known,
        msg.as_deref(),
        None,
    )
    .into_response())
}

pub(crate) async fn task_update(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(f): Form<TaskForm>,
) -> WebResult {
    let access = user.access();
    let old = app.task(&access, id).await?;
    let saved = async {
        let schedule = f.schedule().map_err(AppError::bad)?;
        // Only a schedule that changed starts over from today.
        let schedule = if schedule == old.schedule() {
            Patch::Keep
        } else {
            Patch::Set(schedule)
        };
        let edit = TaskEdit {
            title: Patch::Set(f.title.clone()),
            notes: Patch::Set(f.notes.clone()),
            schedule,
            tags: Patch::Set(f.tags()?),
        };
        app.update_task(&access, id, edit).await
    }
    .await;
    match saved {
        Ok(_) => Ok(redirect_msg(format!("/tasks/{id}"), "Saved.")),
        Err(e) => {
            let msg = fixable(&e).ok_or(e)?;
            let (log, known) = tokio::try_join!(
                app.task_log(&access, id, HISTORY),
                app.tag_names(&access)
            )?;
            Ok(form_again(task_view(
                &user.0,
                &old,
                &log,
                &f,
                &known,
                None,
                Some(&msg),
            )))
        }
    }
}

/// The live preview: the schedule the form sets, in words and days.
pub(crate) async fn task_preview(
    user: WebUser,
    Form(f): Form<TaskForm>,
) -> Markup {
    preview(&user.0.clock(), &f.schedule())
}

#[derive(Deserialize)]
pub(crate) struct FinishForm {
    #[serde(default)]
    reason: String,
    back: Option<String>,
}

/// Where to go after a task's button: a page of this site, else the run.
fn back_or_run(back: Option<&str>) -> String {
    safe_next(back).unwrap_or("/tasks/run").to_string()
}

pub(crate) async fn task_finish(
    State(app): State<AppState>,
    user: WebUser,
    Path((id, action)): Path<(i64, String)>,
    Form(f): Form<FinishForm>,
) -> WebResult {
    let access = user.access();
    let to = back_or_run(f.back.as_deref());
    let done = match action.as_str() {
        "done" => app.finish_task(&access, id, Outcome::Done).await,
        "skip" => {
            app.finish_task(&access, id, Outcome::Skipped(f.reason.clone()))
                .await
        }
        "undo" => app.undo_task(&access, id).await,
        "pause" => app.set_task_paused(&access, id, true).await,
        "resume" => app.set_task_paused(&access, id, false).await,
        "delete" => {
            app.delete_task(&access, id).await?;
            return Ok(redirect_msg("/tasks", "Deleted."));
        }
        _ => return Err(AppError::NotFound.into()),
    };
    let msg = match action.as_str() {
        "skip" => "Skipped. The reason is kept with the task.",
        "undo" => "Taken back.",
        "pause" => "Paused. It rests until you resume it.",
        "resume" => "Resumed.",
        _ => "Done.",
    };
    // In a run, the next task (or the end) is answer enough.
    let in_run = to.starts_with("/study") || to == "/tasks/run";
    let msg = if in_run && matches!(action.as_str(), "done" | "skip") {
        ""
    } else {
        msg
    };
    let to = if matches!(action.as_str(), "pause" | "resume") {
        format!("/tasks/{id}")
    } else {
        to
    };
    or_back(
        &to,
        done.map(|_| {
            if msg.is_empty() { redirect(&to) } else { redirect_msg(&to, msg) }
        }),
    )
}

/// The open tasks a run asks for: those carrying `tag` (or a tag under
/// it) when the session studies one.
pub(crate) async fn run_tasks(
    app: &App,
    access: &Access,
    tag: Option<&str>,
) -> Result<Vec<Task>, AppError> {
    let open = app.open_tasks(access).await?;
    Ok(match tag.and_then(ainki_core::tag::tag) {
        Some(tag) => open
            .into_iter()
            .filter(|t| t.tags.iter().any(|x| ainki_core::tag::covers(&tag, x)))
            .collect(),
        None => open,
    })
}

/// The first of today's open tasks (`open`), asked like a question: done,
/// or why not. `done_today` counts the ones finished, for the bar; `msg`
/// is what the last button said.
pub(crate) fn task_run(
    open: &[Task],
    done_today: usize,
    back: &str,
    clock: &Clock,
    msg: Option<&str>,
) -> Markup {
    let Some(t) = open.first() else { return html! {} };
    let done = num::usize_i64(done_today);
    let total = done + num::usize_i64(open.len());
    html! {
        section.task-run {
            div.study-top {
                div.progress.full role="img" aria-label=(format!("Task {} of {}", done + 1, total)) { (progress_bar(done * 2, total)) }
                div.study-meta {
                    a.home href="/" title="Back home" { (logo(14)) "AiNKI" }
                    span.num { (done + 1) " / " (total) }
                }
            }
            div.task-face {
                (flash(msg))
                p.kicker { span.mark.task aria-hidden="true" {} " Task" @if let Some(w) = t.due().and_then(|d| waiting(clock, d)) { " · " (w) } }
                h1 { (t.title) }
                @if !t.notes.is_empty() { div.md.muted { (PreEscaped(markdown::render(&t.notes))) } }
                form.task-done method="post" action=(format!("/tasks/{}/done", t.id)) {
                    input type="hidden" name="back" value=(back);
                    button.btn.primary type="submit" autofocus { "Completed" }
                }
                details.cant {
                    summary { "I can't do this because …" }
                    form method="post" action=(format!("/tasks/{}/skip", t.id)) {
                        input type="hidden" name="back" value=(back);
                        textarea name="reason" rows="2" required maxlength="2000" aria-label="Why you can't do it" {}
                        button type="submit" { "Skip it" }
                    }
                }
            }
        }
    }
}

/// Today's tasks, one after another; home once none is left.
pub(crate) async fn tasks_run(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
) -> WebResult {
    let access = user.access();
    let (open, finished) = tokio::try_join!(
        run_tasks(&app, &access, None),
        app.tasks_finished_today(&access)
    )?;
    if open.is_empty() {
        return Ok(redirect_msg(
            "/",
            msg.as_deref().unwrap_or("No tasks left today."),
        ));
    }
    let clock = user.0.clock();
    let body =
        task_run(&open, finished.len(), "/tasks/run", &clock, msg.as_deref());
    Ok(page(Some(Nav::Tasks), "Tasks", Some(&user.0), Some("tasks"), body)
        .into_response())
}

/// Today's tasks on Today: the open ones, then the ones done or skipped
/// today, each of which can be taken back.
pub(crate) fn today_tasks(
    clock: &Clock,
    open: &[Task],
    finished: &[(Task, TaskEntry)],
) -> Markup {
    html! {
        @if !open.is_empty() || !finished.is_empty() {
            section.home-list.tasks aria-labelledby="today-tasks" {
                div.list-head {
                    h2 #today-tasks {
                        "Tasks · "
                        @if open.is_empty() { "all done today" } @else { (format::number(num::usize_i64(open.len()))) " open" }
                    }
                    a href="/tasks" { "All tasks" }
                }
                ul.list {
                    @for t in open {
                        li { a.row href=(format!("/tasks/{}", t.id)) {
                            span.mark.task aria-hidden="true" {}
                            span.grow { (t.title) }
                            @if let Some(w) = t.due().and_then(|d| waiting(clock, d)) { span.when { (capitalize(&w)) } }
                        } }
                    }
                    @for (t, e) in finished {
                        li.finished {
                            span.row {
                                @if e.reason.is_some() { span.skip-mark aria-label="Skipped" { "–" } } @else { (done_check(14, "check")) }
                                span.grow { a href=(format!("/tasks/{}", t.id)) { (t.title) } @if let Some(r) = &e.reason { span.sub { "Skipped: " (r) } } }
                                form method="post" action=(format!("/tasks/{}/undo", t.id)) {
                                    input type="hidden" name="back" value="/";
                                    button.link.quiet type="submit" { "Undo" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use chrono::Weekday;

    use super::*;

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn the_form_shows_every_schedule_it_sets() {
        let start = day("2027-01-06");
        let mut forms = vec![TaskForm::fresh(start)];
        for repeat in ["once", "week", "month", "year", "after"] {
            forms.push(TaskForm {
                repeat: repeat.into(),
                ..TaskForm::fresh(start)
            });
        }
        forms.push(TaskForm {
            repeat: "week".into(),
            every: "2".into(),
            weekdays: vec!["we".into()],
            ends: "times".into(),
            ..TaskForm::fresh(start)
        });
        forms.push(TaskForm {
            repeat: "month".into(),
            month_by: "weekday".into(),
            month_nth: "-1".into(),
            month_weekday: "fr".into(),
            ends: "on".into(),
            until: "2028-01-01".into(),
            ..TaskForm::fresh(start)
        });
        forms.push(TaskForm {
            repeat: "rule".into(),
            rule: "FREQ=YEARLY;BYMONTH=5;BYDAY=2SU".into(),
            ..TaskForm::fresh(start)
        });
        for f in forms {
            let s = f.schedule().unwrap();
            assert_eq!(
                TaskForm::of_schedule(&s).schedule().unwrap(),
                s,
                "{f:?}"
            );
        }
    }

    #[test]
    fn odd_form_values_are_messages() {
        let start = day("2027-01-06");
        let f = TaskForm { every: "often".into(), ..TaskForm::fresh(start) };
        assert_eq!(f.schedule().unwrap_err(), "write how often as a number");
        let f = TaskForm { starts_on: String::new(), ..TaskForm::fresh(start) };
        assert_eq!(f.schedule().unwrap_err(), "pick the day it starts");
        let f = TaskForm {
            repeat: "rule".into(),
            rule: "FREQ=MINUTELY".into(),
            ..TaskForm::fresh(start)
        };
        assert!(f.schedule().unwrap_err().contains("days"));
    }

    #[test]
    fn weekdays_keep_their_names() {
        for d in recur::week() {
            assert_eq!(recur::parse_weekday(&recur::weekday_value(d)), Some(d));
        }
        assert_eq!(recur::weekday_value(Weekday::Sun), "su");
    }
}
