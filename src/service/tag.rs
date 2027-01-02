//! Tags: what questions, open questions, docs and tasks are grouped by. Each
//! carries a set of its own; nothing inherits tags from anything else (a
//! question in a doc has its tags, the doc has its). A tag exists while
//! something carries it. The rules for a tag are in `ainki_core::tag`.
//!
//! A paused tag rests every question and task that carries it (or a tag
//! nested under it): such a question is suspended and held, as namespaces
//! paused them, and wakes when the tag is resumed, unless another paused
//! tag still holds it. Questions suspended by hand stay suspended. A task
//! simply doesn't come up while it rests (see `task.rs`).

use ainki_core::tag as core_tag;

#[allow(
    clippy::wildcard_imports,
    reason = "an area of the service sees the service's shared imports and types"
)]
use super::*;

/// A tag in use, with what carries it.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TagCount {
    pub tag: String,
    pub questions: i64,
    pub open_questions: i64,
    pub docs: i64,
    pub tasks: i64,
    pub paused: bool,
    /// What its questions should teach; empty when none was written.
    pub description: String,
}

/// How long a tag's description may be, in characters.
pub const MAX_TAG_DESCRIPTION: usize = 2_000;

/// What carries tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tagged {
    Card,
    OpenQuestion,
    Doc,
    Task,
}

impl Tagged {
    /// The table of its tags and the column naming its row.
    const fn table(self) -> (&'static str, &'static str) {
        match self {
            Self::Card => ("card_tags", "card_id"),
            Self::OpenQuestion => ("open_question_tags", "open_question_id"),
            Self::Doc => ("doc_tags", "doc_id"),
            Self::Task => ("task_tags", "task_id"),
        }
    }
}

/// A set of tags as given, checked once more (it may come from anywhere).
///
/// # Errors
///
/// `BadRequest` if a word isn't a tag or there are too many.
pub fn checked_tags(tags: &[String]) -> Result<Vec<String>> {
    core_tag::set(&tags.join(" ")).map_err(AppError::bad)
}

/// One tag as given, checked.
fn one_tag(tag: &str) -> Result<String> {
    core_tag::tag(tag)
        .ok_or_else(|| AppError::bad(format!("“{}” isn't a tag", tag.trim())))
}

/// The tags of one row.
pub(crate) async fn tags_of(
    db: &mut sqlx::SqliteConnection,
    what: Tagged,
    id: i64,
) -> Result<Vec<String>> {
    // Safe: the table and column are fixed names.
    let (table, key) = what.table();
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT tag FROM {table} WHERE {key} = ? ORDER BY tag"
    )))
    .bind(id)
    .fetch_all(&mut *db)
    .await?)
}

/// Replaces the tags of one row.
pub(crate) async fn write_tags(
    db: &mut sqlx::SqliteConnection,
    what: Tagged,
    id: i64,
    tags: &[String],
) -> Result<()> {
    // Safe: the table and column are fixed names.
    let (table, key) = what.table();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM {table} WHERE {key} = ?"
    )))
    .bind(id)
    .execute(&mut *db)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT OR IGNORE INTO {table} ({key}, tag) SELECT ?, value FROM json_each(?)"
    )))
    .bind(id)
    .bind(Json(tags))
    .execute(&mut *db)
    .await?;
    if what == Tagged::Card {
        rest_by_tags(db, &[id]).await?;
    }
    Ok(())
}

/// SQL: whether the card in `cards` carries a paused tag, or a tag nested
/// under one.
macro_rules! paused_card {
    () => {
        "EXISTS (SELECT 1 FROM card_tags t JOIN paused_tags p ON p.user_id = cards.user_id
            AND (t.tag = p.tag OR substr(t.tag, 1, length(p.tag) + 1) = p.tag || '/')
          WHERE t.card_id = cards.id)"
    };
}

/// Puts cards to rest or wakes them by their tags: one carrying a paused
/// tag (or a tag nested under one) is suspended and held; one held and no
/// longer carrying any wakes. Suspended by hand stays suspended.
pub(crate) async fn rest_by_tags(
    db: &mut sqlx::SqliteConnection,
    ids: &[i64],
) -> Result<()> {
    // Both right-hand sides read the row as it was.
    sqlx::query(concat!(
        "UPDATE cards SET suspended = CASE WHEN ",
        paused_card!(),
        " THEN 1 WHEN held = 1 THEN 0 ELSE suspended END,
                held = CASE WHEN ",
        paused_card!(),
        " THEN (held = 1 OR suspended = 0) ELSE 0 END
             WHERE id IN (SELECT value FROM json_each(?1))"
    ))
    .bind(id_list(ids))
    .execute(&mut *db)
    .await?;
    Ok(())
}

impl App {
    /// Every tag in reach, by name, with how many questions, open
    /// questions, docs and tasks carry it (exactly it, not the ones nested
    /// under it).
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn tags(&self, access: &Access) -> Result<Vec<TagCount>> {
        self.tag_counts(access, None).await
    }

    /// [`App::tags`] for `tag` and the tags nested under it only.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn tags_under(
        &self,
        access: &Access,
        tag: &str,
    ) -> Result<Vec<TagCount>> {
        self.tag_counts(access, Some(tag)).await
    }

    async fn tag_counts(
        &self,
        access: &Access,
        under: Option<&str>,
    ) -> Result<Vec<TagCount>> {
        // `?3` and the tags under it: they sort from `?3/` up to `?3` + "0"
        // ("0" follows "/"), so the tag index finds them.
        Ok(sqlx::query_as(concat!(
            "SELECT tag, SUM(kind = 0) AS questions, SUM(kind = 1) AS open_questions,
                    SUM(kind = 2) AS docs, SUM(kind = 3) AS tasks,
                    EXISTS (SELECT 1 FROM paused_tags p WHERE p.user_id = ?1 AND p.tag = all_tags.tag) AS paused,
                    COALESCE((SELECT n.description FROM tag_notes n
                              WHERE n.user_id = ?1 AND n.tag = all_tags.tag), '') AS description
             FROM (
               SELECT t.tag, 0 AS kind FROM card_tags t JOIN cards c ON c.id = t.card_id
               WHERE c.user_id = ?1 AND ",
            under!("t.tag", "3"),
            " AND ",
            card_in!("c.id", "2"),
            " UNION ALL
               SELECT t.tag, 1 FROM open_question_tags t JOIN open_questions o ON o.id = t.open_question_id
               WHERE o.user_id = ?1 AND ",
            under!("t.tag", "3"),
            " AND ",
            open_in!("o.id", "2"),
            " UNION ALL
               SELECT t.tag, 2 FROM doc_tags t JOIN docs d ON d.id = t.doc_id
               WHERE d.user_id = ?1 AND ",
            under!("t.tag", "3"),
            " AND ",
            doc_in!("d.id", "2"),
            " UNION ALL
               SELECT t.tag, 3 FROM task_tags t JOIN tasks k ON k.id = t.task_id
               WHERE k.user_id = ?1 AND ",
            under!("t.tag", "3"),
            " AND ",
            super::task_in!("k.id", "2"),
            ") AS all_tags GROUP BY tag ORDER BY tag"
        ))
        .bind(access.user_id())
        .bind(access.scope_json())
        .bind(under)
        .fetch_all(&self.db)
        .await?)
    }

    /// Writes what a tag's questions should teach; an empty description
    /// clears it.
    ///
    /// # Errors
    ///
    /// - `BadRequest` if `tag` isn't a tag or the text is over
    ///   [`MAX_TAG_DESCRIPTION`] characters.
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the tag is out of the token's reach.
    /// - `Internal` if the database fails.
    pub async fn set_tag_description(
        &self,
        access: &Access,
        tag: &str,
        description: &str,
    ) -> Result<()> {
        access.require_write()?;
        let tag = one_tag(tag)?;
        access.require_sees(std::slice::from_ref(&tag))?;
        let description = description.trim();
        check_len("description", description, MAX_TAG_DESCRIPTION)?;
        let user = access.user_id();
        if description.is_empty() {
            sqlx::query("DELETE FROM tag_notes WHERE user_id = ? AND tag = ?")
                .bind(user)
                .bind(&tag)
                .execute(&self.db)
                .await?;
        } else {
            sqlx::query(
                "INSERT INTO tag_notes (user_id, tag, description) VALUES (?, ?, ?)
                 ON CONFLICT (user_id, tag) DO UPDATE SET description = excluded.description",
            )
            .bind(user)
            .bind(&tag)
            .bind(description)
            .execute(&self.db)
            .await?;
        }
        Ok(())
    }

    /// Every tag in reach, by name.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn tag_names(&self, access: &Access) -> Result<Vec<String>> {
        Ok(self.tags(access).await?.into_iter().map(|t| t.tag).collect())
    }

    /// The tags a question carries.
    ///
    /// # Errors
    ///
    /// - `NotFound` if the question isn't the user's or out of reach.
    /// - `Internal` if the database fails.
    pub async fn card_tags(
        &self,
        access: &Access,
        id: i64,
    ) -> Result<Vec<String>> {
        Ok(self.card(access, id).await?.tags)
    }

    /// Gives a question a new set of tags.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the question isn't the user's or out of reach.
    /// - `BadRequest` if a word isn't a tag or there are too many.
    /// - `Internal` if the database fails.
    pub async fn set_card_tags(
        &self,
        access: &Access,
        id: i64,
        tags: &[String],
    ) -> Result<Card> {
        access.require_write()?;
        self.card(access, id).await?;
        let tags = access.tags_to_write(checked_tags(tags)?);
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        write_tags(&mut tx, Tagged::Card, id, &tags).await?;
        sqlx::query("UPDATE cards SET updated_at = ? WHERE id = ?")
            .bind(now())
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.card(access, id).await
    }

    /// Adds tags to questions and takes others off, all at once. Returns
    /// how many questions there were.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if a question isn't the user's or out of reach.
    /// - `BadRequest` if a word isn't a tag, or a question would carry too
    ///   many.
    /// - `Internal` if the database fails.
    pub async fn retag_questions(
        &self,
        access: &Access,
        which: &Questions,
        add: &[String],
        remove: &[String],
    ) -> Result<usize> {
        access.require_write()?;
        let add = checked_tags(add)?;
        let remove = checked_tags(remove)?;
        let ids = self.question_ids(access, which).await?;
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        for id in &ids {
            let mut tags = tags_of(&mut tx, Tagged::Card, *id).await?;
            tags.retain(|t| !remove.contains(t));
            tags.extend(add.iter().cloned());
            let tags = access.tags_to_write(checked_tags(&tags)?);
            write_tags(&mut tx, Tagged::Card, *id, &tags).await?;
        }
        tx.commit().await?;
        Ok(ids.len())
    }

    /// Renames a tag everywhere, the tags nested under it too
    /// (`science/biology` follows `science` to `sciences/biology`).
    /// Renaming onto a tag in use merges the two. Paused tags, tokens and
    /// offers to share follow.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only or limited to some tags.
    /// - `BadRequest` if either isn't a tag.
    /// - `Internal` if the database fails.
    pub async fn rename_tag(
        &self,
        access: &Access,
        from: &str,
        to: &str,
    ) -> Result<()> {
        access.require_write()?;
        access.require_all_tags()?;
        let (from, to) = (one_tag(from)?, one_tag(to)?);
        if from == to {
            return Ok(());
        }
        let user = access.user_id();
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        // Each table: give the tag its new name where that is free, then
        // drop what is left (rows that had the new tag already).
        for (table, key, owner) in [
            ("card_tags", "card_id", "SELECT id FROM cards WHERE user_id = ?3"),
            (
                "open_question_tags",
                "open_question_id",
                "SELECT id FROM open_questions WHERE user_id = ?3",
            ),
            ("doc_tags", "doc_id", "SELECT id FROM docs WHERE user_id = ?3"),
            ("task_tags", "task_id", "SELECT id FROM tasks WHERE user_id = ?3"),
            (
                "api_token_tags",
                "token_id",
                "SELECT id FROM api_tokens WHERE user_id = ?3",
            ),
        ] {
            // Safe: names and subqueries are fixed.
            let under =
                "(tag = ?1 OR substr(tag, 1, length(?1) + 1) = ?1 || '/')";
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE OR IGNORE {table} SET tag = ?2 || substr(tag, length(?1) + 1)
                 WHERE {under} AND {key} IN ({owner})"
            )))
            .bind(&from)
            .bind(&to)
            .bind(user)
            .execute(&mut *tx)
            .await?;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE {under} AND {key} IN ({owner})"
            )))
            .bind(&from)
            .bind(&to)
            .bind(user)
            .execute(&mut *tx)
            .await?;
        }
        for sql in [
            // A description follows its tag; where the new name has one
            // already, that one stays.
            "UPDATE OR IGNORE tag_notes SET tag = ?2 || substr(tag, length(?1) + 1)
             WHERE (tag = ?1 OR substr(tag, 1, length(?1) + 1) = ?1 || '/') AND user_id = ?3",
            "DELETE FROM tag_notes
             WHERE (tag = ?1 OR substr(tag, 1, length(?1) + 1) = ?1 || '/') AND user_id = ?3",
            "UPDATE OR IGNORE paused_tags SET tag = ?2 || substr(tag, length(?1) + 1)
             WHERE (tag = ?1 OR substr(tag, 1, length(?1) + 1) = ?1 || '/') AND user_id = ?3",
            "DELETE FROM paused_tags
             WHERE (tag = ?1 OR substr(tag, 1, length(?1) + 1) = ?1 || '/') AND user_id = ?3",
            "UPDATE OR IGNORE tag_shares SET tag = ?2 || substr(tag, length(?1) + 1)
             WHERE (tag = ?1 OR substr(tag, 1, length(?1) + 1) = ?1 || '/') AND from_user = ?3",
            "DELETE FROM tag_shares
             WHERE (tag = ?1 OR substr(tag, 1, length(?1) + 1) = ?1 || '/') AND from_user = ?3",
        ] {
            sqlx::query(sql).bind(&from).bind(&to).bind(user).execute(&mut *tx).await?;
        }
        // Merged into a paused tag (or out of one), questions rest or wake.
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT c.id FROM cards c JOIN card_tags t ON t.card_id = c.id
             WHERE c.user_id = ?2 AND (t.tag = ?1 OR substr(t.tag, 1, length(?1) + 1) = ?1 || '/')",
        )
        .bind(&to)
        .bind(user)
        .fetch_all(&mut *tx)
        .await?;
        rest_by_tags(&mut tx, &ids).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Takes a tag off everything that carries it. Tags nested under it
    /// stay. Returns how many questions, open questions, docs and tasks lost
    /// it.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only or limited to some tags.
    /// - `BadRequest` if it isn't a tag.
    /// - `Internal` if the database fails.
    pub async fn remove_tag(&self, access: &Access, tag: &str) -> Result<u64> {
        access.require_write()?;
        access.require_all_tags()?;
        let tag = one_tag(tag)?;
        let user = access.user_id();
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT c.id FROM cards c JOIN card_tags t ON t.card_id = c.id
             WHERE c.user_id = ? AND t.tag = ?",
        )
        .bind(user)
        .bind(&tag)
        .fetch_all(&mut *tx)
        .await?;
        let mut gone = 0;
        for sql in [
            "DELETE FROM card_tags WHERE tag = ?1 AND card_id IN (SELECT id FROM cards WHERE user_id = ?2)",
            "DELETE FROM open_question_tags WHERE tag = ?1
               AND open_question_id IN (SELECT id FROM open_questions WHERE user_id = ?2)",
            "DELETE FROM doc_tags WHERE tag = ?1 AND doc_id IN (SELECT id FROM docs WHERE user_id = ?2)",
            "DELETE FROM task_tags WHERE tag = ?1 AND task_id IN (SELECT id FROM tasks WHERE user_id = ?2)",
        ] {
            gone += sqlx::query(sql).bind(&tag).bind(user).execute(&mut *tx).await?.rows_affected();
        }
        for sql in [
            "DELETE FROM paused_tags WHERE tag = ? AND user_id = ?",
            "DELETE FROM tag_notes WHERE tag = ? AND user_id = ?",
        ] {
            sqlx::query(sql).bind(&tag).bind(user).execute(&mut *tx).await?;
        }
        rest_by_tags(&mut tx, &ids).await?;
        tx.commit().await?;
        Ok(gone)
    }

    /// Pauses a tag, or resumes it: its questions rest or wake (see the
    /// module's notes).
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `BadRequest` if it isn't a tag.
    /// - `Internal` if the database fails.
    pub async fn set_tag_paused(
        &self,
        access: &Access,
        tag: &str,
        paused: bool,
    ) -> Result<()> {
        access.require_write()?;
        let tag = one_tag(tag)?;
        let user = access.user_id();
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        let sql = if paused {
            "INSERT OR IGNORE INTO paused_tags (user_id, tag) VALUES (?, ?)"
        } else {
            "DELETE FROM paused_tags WHERE user_id = ? AND tag = ?"
        };
        sqlx::query(sql).bind(user).bind(&tag).execute(&mut *tx).await?;
        let ids: Vec<i64> = sqlx::query_scalar(concat!(
            "SELECT c.id FROM cards c WHERE c.user_id = ?1 AND ",
            card_in!("c.id", "2"),
            " AND ",
            card_in!("c.id", "3"),
        ))
        .bind(user)
        .bind(Some(tag_json(&tag)))
        .bind(access.scope_json())
        .fetch_all(&mut *tx)
        .await?;
        rest_by_tags(&mut tx, &ids).await?;
        tx.commit().await?;
        if !paused {
            let tasks = self.task_ids_under(access, &tag).await?;
            self.wake_tasks(access, &tasks).await?;
        }
        Ok(())
    }

    /// The tags a person paused, by name.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn paused_tags(&self, access: &Access) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT tag FROM paused_tags WHERE user_id = ? ORDER BY tag",
        )
        .bind(access.user_id())
        .fetch_all(&self.db)
        .await?)
    }
}
