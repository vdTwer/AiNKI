//! Docs: Markdown notes that link to each other by title (unique per
//! account) and carry a set of tags (the rules are in `ainki_core::doc`). Their links are kept
//! in a table beside them, rebuilt whenever a doc's text changes, so lists
//! and backlinks need no parsing; their tags are kept in another, and are
//! the doc's own, never part of its text.

use ainki_core::doc::{self as core_doc, Entry};

#[allow(
    clippy::wildcard_imports,
    reason = "an area of the service sees the service's shared imports and types"
)]
use super::*;

/// The longest doc, in characters.
pub const MAX_DOC_TEXT: usize = 200_000;

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct Doc {
    pub id: i64,
    #[serde(skip)]
    pub user_id: i64,
    pub title: String,
    #[serde(skip)]
    pub title_key: String,
    pub body: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// Sorted, filled in by [`App::doc`].
    #[sqlx(skip)]
    pub tags: Vec<String>,
}

/// A doc in a list: no text, but its tags.
#[derive(Debug, Clone, Serialize)]
pub struct DocSummary {
    pub id: i64,
    pub title: String,
    pub updated_at: i64,
    pub tags: Vec<String>,
}

/// Which docs a list shows.
#[derive(Debug, Clone, Default)]
pub struct DocFilter {
    /// Those carrying this tag or one nested under it.
    pub tag: Option<String>,
    /// Only those without tags.
    pub untagged: bool,
    /// At most this many.
    pub limit: Option<i64>,
}

/// A change to a doc; every field is optional.
#[derive(Debug, Clone, Default)]
pub struct DocEdit {
    pub title: Patch<String>,
    pub body: Patch<String>,
    /// The whole new set, as `ainki_core::tag::set` makes it.
    pub tags: Patch<Vec<String>>,
}

/// A trimmed, valid title, or why not.
fn title_of(title: &str) -> Result<String> {
    core_doc::check_title(title).map_err(AppError::bad)?;
    Ok(title.trim().to_string())
}

/// Rebuilds a doc's rows in `doc_links` from its text.
async fn reindex(
    tx: &mut sqlx::SqliteConnection,
    id: i64,
    body: &str,
) -> Result<()> {
    sqlx::query("DELETE FROM doc_links WHERE doc_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let mut targets: Vec<String> = core_doc::links(body)
        .into_iter()
        .map(|l| l.target)
        .filter(|t| !t.is_empty())
        .collect();
    targets.sort();
    targets.dedup();
    sqlx::query(
        "INSERT OR IGNORE INTO doc_links (doc_id, target)
         SELECT ?, value FROM json_each(?)",
    )
    .bind(id)
    .bind(Json(&targets))
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Every doc of a user, as links see them.
pub(super) async fn index_of(
    db: &mut sqlx::SqliteConnection,
    user_id: i64,
) -> Result<Vec<Entry>> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, title FROM docs WHERE user_id = ? ORDER BY id",
    )
    .bind(user_id)
    .fetch_all(&mut *db)
    .await?;
    Ok(rows.into_iter().map(|(id, title)| Entry { id, title }).collect())
}

/// The links of other docs that pointed to `renamed` before its new title,
/// made to name it as it is called now. Returns the docs that changed.
async fn follow(
    tx: &mut sqlx::SqliteConnection,
    user_id: i64,
    before: &[Entry],
    renamed: i64,
) -> Result<Vec<i64>> {
    let after = index_of(&mut *tx, user_id).await?;
    let Some(now_entry) = after.iter().find(|e| e.id == renamed) else {
        return Ok(Vec::new());
    };
    let sources: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, body FROM docs WHERE user_id = ? AND id IN (
             SELECT doc_id FROM doc_links)",
    )
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await?;
    let t = now();
    let mut changed = Vec::new();
    for (id, body) in sources {
        let new_body = core_doc::rewrite_links(&body, |link| {
            let was = core_doc::resolve(before, &link.target)?;
            (was.id == renamed && link.target != now_entry.title)
                .then(|| now_entry.title.clone())
        });
        if new_body != body {
            sqlx::query(
                "UPDATE docs SET body = ?, updated_at = ? WHERE id = ?",
            )
            .bind(&new_body)
            .bind(t)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            reindex(&mut *tx, id, &new_body).await?;
            changed.push(id);
        }
    }
    Ok(changed)
}

impl App {
    /// # Errors
    ///
    /// - `NotFound` if the doc isn't the user's or is out of the token's
    ///   reach.
    /// - `Internal` if the database fails.
    pub async fn doc(&self, access: &Access, id: i64) -> Result<Doc> {
        let mut doc: Doc =
            sqlx::query_as("SELECT * FROM docs WHERE id = ? AND user_id = ?")
                .bind(id)
                .bind(access.user_id())
                .fetch_optional(&self.db)
                .await?
                .ok_or(AppError::NotFound)?;
        let mut db = self.db.acquire().await?;
        doc.tags = tags_of(&mut db, Tagged::Doc, id).await?;
        access.require_sees(&doc.tags)?;
        Ok(doc)
    }

    /// The docs in reach, newest change first.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn docs(
        &self,
        access: &Access,
        filter: &DocFilter,
    ) -> Result<Vec<DocSummary>> {
        #[derive(sqlx::FromRow)]
        struct Row {
            id: i64,
            title: String,
            updated_at: i64,
            tags: Json<Vec<String>>,
        }
        let rows: Vec<Row> = sqlx::query_as(concat!(
            "SELECT docs.id, docs.title, docs.updated_at,
                    (SELECT json_group_array(tag) FROM
                        (SELECT tag FROM doc_tags WHERE doc_id = docs.id
                         ORDER BY tag)) AS tags
             FROM docs
             WHERE docs.user_id = ?1 AND ",
            doc_in!("docs.id", "2"),
            " AND ",
            doc_in!("docs.id", "3"),
            " AND (?4 = 0 OR NOT EXISTS (SELECT 1 FROM doc_tags WHERE doc_id = docs.id))
             ORDER BY docs.updated_at DESC, docs.id DESC
             LIMIT ?5",
        ))
        .bind(access.user_id())
        .bind(access.scope_json())
        .bind(filter.tag.as_deref().map(tag_json))
        .bind(filter.untagged)
        .bind(filter.limit.unwrap_or(-1))
        .fetch_all(&self.db)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| DocSummary {
                id: r.id,
                title: r.title,
                updated_at: r.updated_at,
                tags: r.tags.0,
            })
            .collect())
    }

    /// Every doc a link can point to, for resolving links: every doc of
    /// the account, or for a token limited to some tags, those in reach.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn doc_index(&self, access: &Access) -> Result<Vec<Entry>> {
        let all = {
            let mut db = self.db.acquire().await?;
            index_of(&mut db, access.user_id()).await?
        };
        if access.scope().is_none() {
            return Ok(all);
        }
        let seen: Vec<i64> = self
            .docs(access, &DocFilter::default())
            .await?
            .into_iter()
            .map(|d| d.id)
            .collect();
        Ok(all.into_iter().filter(|e| seen.contains(&e.id)).collect())
    }

    /// The docs whose links point to this one, by title.
    ///
    /// # Errors
    ///
    /// - `NotFound` if the doc isn't the user's.
    /// - `Internal` if the database fails.
    pub async fn backlinks(
        &self,
        access: &Access,
        id: i64,
    ) -> Result<Vec<Entry>> {
        self.doc(access, id).await?;
        let index = self.doc_index(access).await?;
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT docs.id, doc_links.target
             FROM doc_links JOIN docs ON docs.id = doc_links.doc_id
             WHERE docs.user_id = ? AND docs.id != ?",
        )
        .bind(access.user_id())
        .bind(id)
        .fetch_all(&self.db)
        .await?;
        let mut from: Vec<i64> = rows
            .into_iter()
            .filter(|(_, target)| {
                core_doc::resolve(&index, target).is_some_and(|e| e.id == id)
            })
            .map(|(doc, _)| doc)
            .collect();
        from.sort_unstable();
        from.dedup();
        let mut found: Vec<Entry> =
            index.into_iter().filter(|e| from.contains(&e.id)).collect();
        found.sort_by_key(|e| e.title.to_lowercase());
        Ok(found)
    }

    /// A new doc with these tags (a token limited to some tags adds its
    /// first when none of them is in its reach).
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `BadRequest` if the title isn't one (see `check_title`), the text
    ///   is too long or a tag isn't one.
    /// - `Conflict` if another doc already has the title.
    /// - `Internal` if the database fails.
    pub async fn create_doc(
        &self,
        access: &Access,
        title: &str,
        body: &str,
        tags: &[String],
    ) -> Result<Doc> {
        access.require_write()?;
        let title = title_of(title)?;
        check_len("a doc", body, MAX_DOC_TEXT)?;
        let tags = access.tags_to_write(checked_tags(tags)?);
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        title_free(&mut tx, access.user_id(), &title, None).await?;
        let t = now();
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO docs (user_id, title, title_key, body, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(access.user_id())
        .bind(&title)
        .bind(core_doc::title_key(&title))
        .bind(body)
        .bind(t)
        .bind(t)
        .fetch_one(&mut *tx)
        .await?;
        reindex(&mut tx, id, body).await?;
        write_tags(&mut tx, Tagged::Doc, id, &tags).await?;
        tx.commit().await?;
        self.sync_questions(access, id).await?;
        self.doc(access, id).await
    }

    /// Changes a doc. A new title keeps the links to it working: other
    /// docs' links are rewritten to name it as it is now.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the doc isn't the user's or is out of reach.
    /// - `BadRequest` if the title isn't one, the text is too long or a
    ///   tag isn't one.
    /// - `Conflict` if another doc already has the title.
    /// - `Internal` if the database fails.
    pub async fn update_doc(
        &self,
        access: &Access,
        id: i64,
        edit: DocEdit,
    ) -> Result<Doc> {
        access.require_write()?;
        let old = self.doc(access, id).await?;
        let title = match edit.title {
            Patch::Set(t) => title_of(&t)?,
            Patch::Keep => old.title.clone(),
        };
        let body = edit.body.or(old.body.clone());
        check_len("a doc", &body, MAX_DOC_TEXT)?;
        let tags = match edit.tags {
            Patch::Set(t) => Some(access.tags_to_write(checked_tags(&t)?)),
            Patch::Keep => None,
        };
        let renamed = title != old.title;
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        if renamed {
            title_free(&mut tx, access.user_id(), &title, Some(id)).await?;
        }
        let before = if renamed {
            index_of(&mut tx, access.user_id()).await?
        } else {
            Vec::new()
        };
        sqlx::query(
            "UPDATE docs SET title = ?, title_key = ?, body = ?, updated_at = ?
             WHERE id = ? AND user_id = ?",
        )
        .bind(&title)
        .bind(core_doc::title_key(&title))
        .bind(&body)
        .bind(now())
        .bind(id)
        .bind(access.user_id())
        .execute(&mut *tx)
        .await?;
        if body != old.body {
            reindex(&mut tx, id, &body).await?;
        }
        if let Some(tags) = tags.filter(|t| *t != old.tags) {
            write_tags(&mut tx, Tagged::Doc, id, &tags).await?;
        }
        let followed = if renamed {
            follow(&mut tx, access.user_id(), &before, id).await?
        } else {
            Vec::new()
        };
        tx.commit().await?;
        // Questions follow the text; a link rewritten elsewhere may be in
        // a question there.
        if body != old.body {
            self.sync_questions(access, id).await?;
        }
        self.sync_docs(access, &followed).await?;
        self.doc(access, id).await
    }

    /// Brings the questions of these docs in step (see `sync_questions`).
    pub(crate) async fn sync_docs(
        &self,
        access: &Access,
        ids: &[i64],
    ) -> Result<()> {
        for &id in ids {
            self.sync_questions(access, id).await?;
        }
        Ok(())
    }

    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the doc isn't the user's.
    /// - `Internal` if the database fails.
    pub async fn delete_doc(&self, access: &Access, id: i64) -> Result<()> {
        access.require_write()?;
        self.doc(access, id).await?;
        sqlx::query("DELETE FROM docs WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(access.user_id())
            .execute(&self.db)
            .await?;
        Ok(())
    }
}

/// `Conflict` unless no other doc of the user has the title (titles are
/// unique per account, ignoring case, so a link names one doc).
async fn title_free(
    tx: &mut sqlx::SqliteConnection,
    user_id: i64,
    title: &str,
    except: Option<i64>,
) -> Result<()> {
    let holder = |title: String| {
        sqlx::query_scalar::<_, String>(
            "SELECT title FROM docs WHERE user_id = ? AND title_key = ? AND id IS NOT ?",
        )
        .bind(user_id)
        .bind(core_doc::title_key(&title))
        .bind(except)
    };
    let Some(theirs) =
        holder(title.to_string()).fetch_optional(&mut *tx).await?
    else {
        return Ok(());
    };
    // The first numbered title that is free, after the one that holds it.
    let mut free = format!("{theirs} 2");
    for n in 2..=100 {
        free = format!("{theirs} {n}");
        if holder(free.clone()).fetch_optional(&mut *tx).await?.is_none() {
            break;
        }
    }
    Err(AppError::Conflict(format!(
        "you already have a doc called “{theirs}”; try “{free}”"
    )))
}
