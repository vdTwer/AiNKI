//! Tasks: things to do on a schedule, never recalled. One comes up on its
//! day (see `recur.rs`) and asks only to be done; it can be skipped, but
//! only with a reason ("I can't do this because ..."), and every reason is
//! kept. A missed day doesn't pile up: the task waits as one until it is
//! done or skipped, then comes back on its next day after today.
//!
//! Tasks carry tags of their own. A paused task, or one carrying a paused
//! tag, doesn't come up; when it wakes, a day it missed while resting no
//! longer counts.

use chrono::NaiveDate;

use super::tag::{Tagged, checked_tags, write_tags};
#[allow(
    clippy::wildcard_imports,
    reason = "an area of the service sees the service's shared imports and types"
)]
use super::*;
use crate::recur::{Repeat, Schedule};

/// The longest title, notes and reason, in characters.
pub const MAX_TASK_TITLE: usize = 200;
pub const MAX_TASK_NOTES: usize = 5_000;
pub const MAX_TASK_REASON: usize = 2_000;

/// SQL: whether the task in `tasks` carries a paused tag, or a tag nested
/// under one.
macro_rules! paused_task {
    () => {
        "EXISTS (SELECT 1 FROM task_tags t JOIN paused_tags p ON p.user_id = tasks.user_id
            AND (t.tag = p.tag OR substr(t.tag, 1, length(p.tag) + 1) = p.tag || '/')
          WHERE t.task_id = tasks.id)"
    };
}

/// [`in_tags`] for a task.
macro_rules! task_in {
    ($id:literal, $n:literal) => {
        $crate::service::in_tags!("task_tags", "task_id", $id, $n)
    };
}
pub(crate) use task_in;

/// A task.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow, Serialize)]
pub struct Task {
    pub id: i64,
    #[serde(skip)]
    pub user_id: i64,
    pub title: String,
    pub notes: String,
    /// The calendar rule (RFC 5545 RRULE), when it repeats by one.
    pub rule: Option<String>,
    /// The days after done, when it repeats so.
    pub after_days: Option<i64>,
    pub starts_on: String,
    /// The day it waits on; none once its schedule is over.
    pub due_on: Option<String>,
    pub paused: bool,
    /// Whether one of its tags is paused, so it rests too.
    #[sqlx(default)]
    pub tag_paused: bool,
    pub created_at: i64,
    pub updated_at: i64,
    /// Sorted, filled in by [`App::with_task_tags`].
    #[sqlx(skip)]
    #[serde(default)]
    pub tags: Vec<String>,
}

/// A day as stored, `YYYY-MM-DD`.
fn day(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

impl Task {
    /// Its schedule. A stored one was checked when it was set.
    #[must_use]
    pub fn schedule(&self) -> Schedule {
        let repeat = match (&self.rule, self.after_days) {
            (Some(rule), _) => Repeat::Rule(rule.clone()),
            (None, n) => Repeat::AfterDone(
                n.and_then(|n| u32::try_from(n).ok()).unwrap_or(1),
            ),
        };
        Schedule { repeat, starts_on: self.starts_on() }
    }

    #[must_use]
    pub fn starts_on(&self) -> NaiveDate {
        day(&self.starts_on).unwrap_or_default()
    }

    /// The day it waits on, if any.
    #[must_use]
    pub fn due(&self) -> Option<NaiveDate> {
        self.due_on.as_deref().and_then(day)
    }

    /// Resting, by itself or by a tag.
    #[must_use]
    pub const fn resting(&self) -> bool {
        self.paused || self.tag_paused
    }

    /// Open on `today`: due by then and not resting.
    #[must_use]
    pub fn open_on(&self, today: NaiveDate) -> bool {
        !self.resting() && self.due().is_some_and(|d| d <= today)
    }
}

/// One time a task was done or skipped.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow, Serialize)]
pub struct TaskEntry {
    pub id: i64,
    pub task_id: i64,
    /// The day it was due, and the day it was done or skipped.
    pub due_on: String,
    pub on_day: String,
    pub at: i64,
    /// Why it was skipped; none when it was done.
    pub reason: Option<String>,
}

/// What a new task is.
#[derive(Debug, Clone)]
pub struct NewTask {
    pub title: String,
    pub notes: String,
    pub schedule: Schedule,
    pub tags: Vec<String>,
}

/// A change to a task: each field kept or replaced.
#[derive(Debug, Clone, Default)]
pub struct TaskEdit {
    pub title: Patch<String>,
    pub notes: Patch<String>,
    pub schedule: Patch<Schedule>,
    pub tags: Patch<Vec<String>>,
}

/// How a task leaves today.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// Skipped, and why.
    Skipped(String),
}

/// A title and notes as stored, checked.
fn tidy_text(title: &str, notes: &str) -> Result<(String, String)> {
    let title = title.trim().to_string();
    if title.is_empty() {
        return Err(AppError::bad("give the task a title"));
    }
    check_len("title", &title, MAX_TASK_TITLE)?;
    let notes = markdown::tidy(notes.trim());
    check_len("notes", &notes, MAX_TASK_NOTES)?;
    Ok((title, notes))
}

/// The columns a schedule is stored in: rule, days after done, start.
fn columns(s: &Schedule) -> (Option<String>, Option<i64>, String) {
    match &s.repeat {
        Repeat::Rule(rule) => {
            (Some(rule.clone()), None, s.starts_on.to_string())
        }
        Repeat::AfterDone(n) => {
            (None, Some(i64::from(*n)), s.starts_on.to_string())
        }
    }
}

impl App {
    /// Tasks with their tags filled in.
    async fn with_task_tags(&self, mut tasks: Vec<Task>) -> Result<Vec<Task>> {
        let ids: Vec<i64> = tasks.iter().map(|t| t.id).collect();
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT task_id, tag FROM task_tags
             WHERE task_id IN (SELECT value FROM json_each(?)) ORDER BY tag",
        )
        .bind(id_list(&ids))
        .fetch_all(&self.db)
        .await?;
        let mut by_id: HashMap<i64, Vec<String>> = HashMap::new();
        for (id, tag) in rows {
            by_id.entry(id).or_default().push(tag);
        }
        for t in &mut tasks {
            t.tags = by_id.remove(&t.id).unwrap_or_default();
        }
        Ok(tasks)
    }

    /// Every task in reach: the ones waiting first, by day, then those
    /// that are over.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn tasks(&self, access: &Access) -> Result<Vec<Task>> {
        let rows: Vec<Task> = sqlx::query_as(concat!(
            "SELECT tasks.*, ",
            paused_task!(),
            " AS tag_paused FROM tasks WHERE user_id = ?1 AND ",
            task_in!("tasks.id", "2"),
            " ORDER BY due_on IS NULL, due_on, lower(title), id"
        ))
        .bind(access.user_id())
        .bind(access.scope_json())
        .fetch_all(&self.db)
        .await?;
        self.with_task_tags(rows).await
    }

    /// The tasks open today, the longest waiting first.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn open_tasks(&self, access: &Access) -> Result<Vec<Task>> {
        let today = access.user.clock().today();
        Ok(self
            .tasks(access)
            .await?
            .into_iter()
            .filter(|t| t.open_on(today))
            .collect())
    }

    /// One task.
    ///
    /// # Errors
    ///
    /// `NotFound` if it isn't the user's or is out of the token's reach;
    /// `Internal` if the database fails.
    pub async fn task(&self, access: &Access, id: i64) -> Result<Task> {
        let t: Option<Task> = sqlx::query_as(concat!(
            "SELECT tasks.*, ",
            paused_task!(),
            " AS tag_paused FROM tasks WHERE id = ? AND user_id = ?"
        ))
        .bind(id)
        .bind(access.user_id())
        .fetch_optional(&self.db)
        .await?;
        let t = self.with_task_tags(vec![t.ok_or(AppError::NotFound)?]).await?;
        let t = t.into_iter().next().ok_or(AppError::NotFound)?;
        access.require_sees(&t.tags)?;
        Ok(t)
    }

    /// Adds a task. It is first due on its first day from today on.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `BadRequest` if the title is empty, a text is too long, a tag
    ///   isn't one, or the schedule never comes up from today on.
    /// - `Internal` if the database fails.
    pub async fn add_task(
        &self,
        access: &Access,
        new: NewTask,
    ) -> Result<Task> {
        access.require_write()?;
        let (title, notes) = tidy_text(&new.title, &new.notes)?;
        let tags = access.tags_to_write(checked_tags(&new.tags)?);
        let today = access.user.clock().today();
        let due = new.schedule.due_from(None, today).ok_or_else(|| {
            AppError::bad("this schedule never comes up from today on")
        })?;
        let (rule, after, starts) = columns(&new.schedule);
        let t = now();
        let mut tx = self.db.begin().await?;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO tasks (user_id, title, notes, rule, after_days, starts_on, due_on, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(access.user_id())
        .bind(&title)
        .bind(&notes)
        .bind(rule)
        .bind(after)
        .bind(starts)
        .bind(due.to_string())
        .bind(t)
        .bind(t)
        .fetch_one(&mut *tx)
        .await?;
        write_tags(&mut tx, Tagged::Task, id, &tags).await?;
        tx.commit().await?;
        self.task(access, id).await
    }

    /// The last day a task was done or skipped.
    async fn last_day(&self, id: i64) -> Result<Option<NaiveDate>> {
        let last: Option<String> = sqlx::query_scalar(
            "SELECT max(on_day) FROM task_log WHERE task_id = ?",
        )
        .bind(id)
        .fetch_one(&self.db)
        .await?;
        Ok(last.as_deref().and_then(day))
    }

    /// Changes a task. A new schedule starts from today: a day it missed
    /// under the old one no longer counts.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if it isn't the user's or out of reach.
    /// - As [`App::add_task`] otherwise.
    pub async fn update_task(
        &self,
        access: &Access,
        id: i64,
        edit: TaskEdit,
    ) -> Result<Task> {
        access.require_write()?;
        let old = self.task(access, id).await?;
        let (title, notes) = tidy_text(
            &edit.title.or(old.title.clone()),
            &edit.notes.or(old.notes.clone()),
        )?;
        let (schedule, due) = match edit.schedule {
            Patch::Keep => (old.schedule(), old.due()),
            Patch::Set(s) => {
                let today = access.user.clock().today();
                let due = s.due_from(self.last_day(id).await?, today);
                (s, due)
            }
        };
        let tags = match edit.tags {
            Patch::Keep => None,
            Patch::Set(tags) => {
                Some(access.tags_to_write(checked_tags(&tags)?))
            }
        };
        let (rule, after, starts) = columns(&schedule);
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "UPDATE tasks SET title = ?, notes = ?, rule = ?, after_days = ?, starts_on = ?,
                    due_on = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&title)
        .bind(&notes)
        .bind(rule)
        .bind(after)
        .bind(starts)
        .bind(due.map(|d| d.to_string()))
        .bind(now())
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if let Some(tags) = tags {
            write_tags(&mut tx, Tagged::Task, id, &tags).await?;
        }
        tx.commit().await?;
        self.task(access, id).await
    }

    /// Marks an open task done, or skips it with a reason, and moves it to
    /// its next day after today.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if it isn't the user's or out of reach.
    /// - `BadRequest` if it isn't open today, or a skip has no reason or
    ///   too long a one.
    /// - `Internal` if the database fails.
    pub async fn finish_task(
        &self,
        access: &Access,
        id: i64,
        outcome: Outcome,
    ) -> Result<Task> {
        access.require_write()?;
        let task = self.task(access, id).await?;
        let today = access.user.clock().today();
        let reason = match outcome {
            Outcome::Done => None,
            Outcome::Skipped(why) => {
                let why = why.trim().to_string();
                if why.is_empty() {
                    return Err(AppError::bad("say why you can't do it"));
                }
                check_len("reason", &why, MAX_TASK_REASON)?;
                Some(why)
            }
        };
        let Some(due) = task.due().filter(|_| task.open_on(today)) else {
            return Err(AppError::bad("this task isn't open today"));
        };
        let next = task.schedule().after_resolving(due, today);
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        // Only the day it waited on: a second click finds it moved on.
        let moved = sqlx::query(
            "UPDATE tasks SET due_on = ? WHERE id = ? AND due_on = ?",
        )
        .bind(next.map(|d| d.to_string()))
        .bind(id)
        .bind(due.to_string())
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if moved == 0 {
            return Err(AppError::bad("this task isn't open today"));
        }
        sqlx::query("INSERT INTO task_log (task_id, due_on, on_day, at, reason) VALUES (?, ?, ?, ?, ?)")
            .bind(id)
            .bind(due.to_string())
            .bind(today.to_string())
            .bind(now())
            .bind(reason)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.task(access, id).await
    }

    /// Takes back the last time a task was done or skipped, if that was
    /// today: it waits on the day it waited on before.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if it isn't the user's or out of reach.
    /// - `BadRequest` if nothing was done or skipped today.
    /// - `Internal` if the database fails.
    pub async fn undo_task(&self, access: &Access, id: i64) -> Result<Task> {
        access.require_write()?;
        self.task(access, id).await?;
        let today = access.user.clock().today().to_string();
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        let last: Option<(i64, String, String)> = sqlx::query_as(
            "SELECT id, due_on, on_day FROM task_log WHERE task_id = ? ORDER BY id DESC LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((entry, due, _)) = last.filter(|(_, _, on)| *on == today)
        else {
            return Err(AppError::bad(
                "nothing was done or skipped today to take back",
            ));
        };
        sqlx::query("DELETE FROM task_log WHERE id = ?")
            .bind(entry)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE tasks SET due_on = ? WHERE id = ?")
            .bind(due)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.task(access, id).await
    }

    /// The times a task was done or skipped, newest first.
    ///
    /// # Errors
    ///
    /// `NotFound` if it isn't the user's or out of reach; `Internal` if
    /// the database fails.
    pub async fn task_log(
        &self,
        access: &Access,
        id: i64,
        limit: i64,
    ) -> Result<Vec<TaskEntry>> {
        self.task(access, id).await?;
        Ok(sqlx::query_as(
            "SELECT * FROM task_log WHERE task_id = ? ORDER BY id DESC LIMIT ?",
        )
        .bind(id)
        .bind(limit)
        .fetch_all(&self.db)
        .await?)
    }

    /// The tasks done or skipped today, newest first, with what happened.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn tasks_finished_today(
        &self,
        access: &Access,
    ) -> Result<Vec<(Task, TaskEntry)>> {
        let today = access.user.clock().today().to_string();
        let entries: Vec<TaskEntry> = sqlx::query_as(
            "SELECT l.* FROM task_log l JOIN tasks t ON t.id = l.task_id
             WHERE t.user_id = ? AND l.on_day = ? ORDER BY l.id DESC",
        )
        .bind(access.user_id())
        .bind(&today)
        .fetch_all(&self.db)
        .await?;
        let tasks = self.tasks(access).await?;
        let mut seen = std::collections::HashSet::new();
        Ok(entries
            .into_iter()
            // The last time per task: only that one can be taken back.
            .filter(|e| seen.insert(e.task_id))
            .filter_map(|e| {
                tasks.iter().find(|t| t.id == e.task_id).map(|t| (t.clone(), e))
            })
            .collect())
    }

    /// Pauses a task, or wakes it: a day it missed while paused no longer
    /// counts.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if it isn't the user's or out of reach.
    /// - `Internal` if the database fails.
    pub async fn set_task_paused(
        &self,
        access: &Access,
        id: i64,
        paused: bool,
    ) -> Result<Task> {
        access.require_write()?;
        self.task(access, id).await?;
        sqlx::query("UPDATE tasks SET paused = ?, updated_at = ? WHERE id = ?")
            .bind(paused)
            .bind(now())
            .bind(id)
            .execute(&self.db)
            .await?;
        if !paused {
            self.wake_tasks(access, &[id]).await?;
        }
        self.task(access, id).await
    }

    /// Tasks that were resting and no longer are: one waiting on a day
    /// before today moves to its first day from today on.
    pub(crate) async fn wake_tasks(
        &self,
        access: &Access,
        ids: &[i64],
    ) -> Result<()> {
        let today = access.user.clock().today();
        for id in ids {
            let task = self.task(access, *id).await?;
            if task.resting() || task.due().is_none_or(|d| d >= today) {
                continue;
            }
            let due =
                task.schedule().due_from(self.last_day(*id).await?, today);
            sqlx::query("UPDATE tasks SET due_on = ? WHERE id = ?")
                .bind(due.map(|d| d.to_string()))
                .bind(id)
                .execute(&self.db)
                .await?;
        }
        Ok(())
    }

    /// The tasks carrying `tag` or a tag nested under it.
    pub(crate) async fn task_ids_under(
        &self,
        access: &Access,
        tag: &str,
    ) -> Result<Vec<i64>> {
        Ok(sqlx::query_scalar(concat!(
            "SELECT id FROM tasks WHERE user_id = ?1 AND ",
            task_in!("tasks.id", "2"),
            " AND ",
            task_in!("tasks.id", "3")
        ))
        .bind(access.user_id())
        .bind(Some(tag_json(tag)))
        .bind(access.scope_json())
        .fetch_all(&self.db)
        .await?)
    }

    /// Deletes a task and its history.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if it isn't the user's or out of reach.
    /// - `Internal` if the database fails.
    pub async fn delete_task(&self, access: &Access, id: i64) -> Result<()> {
        access.require_write()?;
        self.task(access, id).await?;
        sqlx::query("DELETE FROM tasks WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(access.user_id())
            .execute(&self.db)
            .await?;
        Ok(())
    }
}
