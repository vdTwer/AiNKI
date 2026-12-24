//! Docs: Markdown notes that live in a deck, link to each other and carry
//! a set of tags (the rules are in `ainki_core::doc`). Their links are kept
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
    pub deck_id: i64,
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

/// A doc in a list: no text, but its deck's name and its tags.
#[derive(Debug, Clone, Serialize)]
pub struct DocSummary {
    pub id: i64,
    pub deck_id: i64,
    pub deck: String,
    pub title: String,
    pub updated_at: i64,
    pub tags: Vec<String>,
}

/// Which docs a list shows.
#[derive(Debug, Clone, Default)]
pub struct DocFilter {
    pub deck_id: Option<i64>,
    pub tag: Option<String>,
}

/// A change to a doc; every field is optional.
#[derive(Debug, Clone, Default)]
pub struct DocEdit {
    pub title: Patch<String>,
    pub deck_id: Patch<i64>,
    pub body: Patch<String>,
    /// The whole new set, as `ainki_core::doc::tag_set` makes it.
    pub tags: Patch<Vec<String>>,
}

#[derive(sqlx::FromRow)]
struct IndexRow {
    id: i64,
    deck_id: i64,
    deck: String,
    title: String,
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

/// A tag set as given, checked once more (it may come from anywhere).
fn checked_tags(tags: &[String]) -> Result<Vec<String>> {
    core_doc::tag_set(&tags.join(" ")).map_err(AppError::bad)
}

/// Replaces a doc's tags.
async fn set_tags(
    tx: &mut sqlx::SqliteConnection,
    id: i64,
    tags: &[String],
) -> Result<()> {
    sqlx::query("DELETE FROM doc_tags WHERE doc_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT OR IGNORE INTO doc_tags (doc_id, tag)
         SELECT ?, value FROM json_each(?)",
    )
    .bind(id)
    .bind(Json(tags))
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Every doc of a user, as links see them.
pub(super) async fn index_of(
    db: &mut sqlx::SqliteConnection,
    user_id: i64,
) -> Result<Vec<Entry>> {
    let rows: Vec<IndexRow> = sqlx::query_as(
        "SELECT docs.id, docs.deck_id, decks.name AS deck, docs.title
         FROM docs JOIN decks ON decks.id = docs.deck_id
         WHERE docs.user_id = ? ORDER BY docs.id",
    )
    .bind(user_id)
    .fetch_all(&mut *db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Entry {
            id: r.id,
            deck_id: r.deck_id,
            deck: r.deck,
            title: r.title,
        })
        .collect())
}

/// The links of other docs that pointed to `moved` before it changed, made
/// to point to it again: by its new title when that finds it, else by deck
/// and title. Returns the docs that changed.
async fn follow(
    tx: &mut sqlx::SqliteConnection,
    user_id: i64,
    before: &[Entry],
    moved: i64,
) -> Result<Vec<i64>> {
    let after = index_of(&mut *tx, user_id).await?;
    let Some(now_entry) = after.iter().find(|e| e.id == moved) else {
        return Ok(Vec::new());
    };
    let sources: Vec<(i64, i64, String)> = sqlx::query_as(
        "SELECT id, deck_id, body FROM docs WHERE user_id = ? AND id IN (
             SELECT doc_id FROM doc_links)",
    )
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await?;
    let t = now();
    let mut changed = Vec::new();
    for (id, deck_id, body) in sources {
        let new_body = core_doc::rewrite_links(&body, |link| {
            let was = core_doc::resolve(before, deck_id, &link.target)?;
            if was.id != moved {
                return None;
            }
            let plain = now_entry.title.clone();
            let found = core_doc::resolve(&after, deck_id, &plain)
                .is_some_and(|e| e.id == moved);
            let target = if found {
                plain
            } else {
                core_doc::qualified(&now_entry.deck, &now_entry.title)
            };
            (target != link.target).then_some(target)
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
    /// - `NotFound` if the doc isn't the user's or its deck lies outside
    ///   the token's decks.
    /// - `Internal` if the database fails.
    pub async fn doc(&self, access: &Access, id: i64) -> Result<Doc> {
        let mut doc: Doc =
            sqlx::query_as("SELECT * FROM docs WHERE id = ? AND user_id = ?")
                .bind(id)
                .bind(access.user_id())
                .fetch_optional(&self.db)
                .await?
                .ok_or(AppError::NotFound)?;
        access.require_deck(doc.deck_id)?;
        doc.tags = sqlx::query_scalar(
            "SELECT tag FROM doc_tags WHERE doc_id = ? ORDER BY tag",
        )
        .bind(id)
        .fetch_all(&self.db)
        .await?;
        Ok(doc)
    }

    /// The user's docs, newest change first.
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
            deck_id: i64,
            deck: String,
            title: String,
            updated_at: i64,
            tags: Json<Vec<String>>,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT docs.id, docs.deck_id, decks.name AS deck, docs.title,
                    docs.updated_at,
                    (SELECT json_group_array(tag) FROM
                        (SELECT tag FROM doc_tags WHERE doc_id = docs.id
                         ORDER BY tag)) AS tags
             FROM docs JOIN decks ON decks.id = docs.deck_id
             WHERE docs.user_id = ?
               AND (?2 IS NULL OR docs.deck_id = ?2)
               AND (?3 IS NULL OR EXISTS (SELECT 1 FROM doc_tags
                    WHERE doc_id = docs.id AND tag = ?3))
             ORDER BY docs.updated_at DESC, docs.id DESC",
        )
        .bind(access.user_id())
        .bind(filter.deck_id)
        .bind(filter.tag.as_deref().map(str::to_lowercase))
        .fetch_all(&self.db)
        .await?;
        Ok(rows
            .into_iter()
            .filter(|r| access.can_see_deck(r.deck_id))
            .map(|r| DocSummary {
                id: r.id,
                deck_id: r.deck_id,
                deck: r.deck,
                title: r.title,
                updated_at: r.updated_at,
                tags: r.tags.0,
            })
            .collect())
    }

    /// Every doc a link can point to, for resolving links.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn doc_index(&self, access: &Access) -> Result<Vec<Entry>> {
        let mut db = self.db.acquire().await?;
        let all = index_of(&mut db, access.user_id()).await?;
        Ok(all.into_iter().filter(|e| access.can_see_deck(e.deck_id)).collect())
    }

    /// Every tag of the user's docs, with how many docs have it, by name.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn doc_tags(
        &self,
        access: &Access,
    ) -> Result<Vec<(String, i64)>> {
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT tag, docs.deck_id
             FROM doc_tags JOIN docs ON docs.id = doc_tags.doc_id
             WHERE docs.user_id = ? ORDER BY tag",
        )
        .bind(access.user_id())
        .fetch_all(&self.db)
        .await?;
        let mut counted: Vec<(String, i64)> = Vec::new();
        for (tag, deck) in rows {
            if !access.can_see_deck(deck) {
                continue;
            }
            match counted.last_mut() {
                Some((last, n)) if *last == tag => *n += 1,
                _ => counted.push((tag, 1)),
            }
        }
        Ok(counted)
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
        let rows: Vec<(i64, i64, String)> = sqlx::query_as(
            "SELECT docs.id, docs.deck_id, doc_links.target
             FROM doc_links JOIN docs ON docs.id = doc_links.doc_id
             WHERE docs.user_id = ? AND docs.id != ?",
        )
        .bind(access.user_id())
        .bind(id)
        .fetch_all(&self.db)
        .await?;
        let mut from: Vec<i64> = rows
            .into_iter()
            .filter(|(_, deck, target)| {
                core_doc::resolve(&index, *deck, target)
                    .is_some_and(|e| e.id == id)
            })
            .map(|(doc, ..)| doc)
            .collect();
        from.sort_unstable();
        from.dedup();
        let mut found: Vec<Entry> =
            index.into_iter().filter(|e| from.contains(&e.id)).collect();
        found.sort_by_key(|e| e.title.to_lowercase());
        Ok(found)
    }

    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the deck isn't the user's or lies outside the
    ///   token's decks.
    /// - `BadRequest` if the title isn't one (see `check_title`) or the
    ///   text is too long.
    /// - `Conflict` if a doc in the deck already has the title.
    /// - `Internal` if the database fails.
    pub async fn create_doc(
        &self,
        access: &Access,
        deck_id: i64,
        title: &str,
        body: &str,
    ) -> Result<Doc> {
        access.require_write()?;
        self.deck(access, deck_id).await?;
        let title = title_of(title)?;
        check_len("a doc", body, MAX_DOC_TEXT)?;
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        self.title_free(&mut tx, deck_id, &title, None).await?;
        let t = now();
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO docs (user_id, deck_id, title, title_key, body, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(access.user_id())
        .bind(deck_id)
        .bind(&title)
        .bind(core_doc::title_key(&title))
        .bind(body)
        .bind(t)
        .bind(t)
        .fetch_one(&mut *tx)
        .await?;
        reindex(&mut tx, id, body).await?;
        tx.commit().await?;
        self.sync_questions(access, id).await?;
        self.doc(access, id).await
    }

    /// `Conflict` unless no other doc of the deck has the title.
    async fn title_free(
        &self,
        tx: &mut sqlx::SqliteConnection,
        deck_id: i64,
        title: &str,
        except: Option<i64>,
    ) -> Result<()> {
        let taken: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM docs WHERE deck_id = ? AND title_key = ? AND id IS NOT ?",
        )
        .bind(deck_id)
        .bind(core_doc::title_key(title))
        .bind(except)
        .fetch_optional(&mut *tx)
        .await?;
        match taken {
            Some(_) => Err(AppError::Conflict(format!(
                "this deck already has a doc called “{title}”"
            ))),
            None => Ok(()),
        }
    }

    /// Changes a doc. A new title or deck keeps the links to it working:
    /// other docs' links are rewritten to name it as it is now.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the doc or the new deck isn't the user's.
    /// - `BadRequest` if the title isn't one, the text is too long or a
    ///   tag isn't one.
    /// - `Conflict` if a doc in the deck already has the title.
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
        let deck_id = edit.deck_id.or(old.deck_id);
        if deck_id != old.deck_id {
            self.deck(access, deck_id).await?;
        }
        let body = edit.body.or(old.body.clone());
        check_len("a doc", &body, MAX_DOC_TEXT)?;
        let tags = match edit.tags {
            Patch::Set(t) => Some(checked_tags(&t)?),
            Patch::Keep => None,
        };
        let renamed = title != old.title || deck_id != old.deck_id;
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        if renamed {
            self.title_free(&mut tx, deck_id, &title, Some(id)).await?;
        }
        let before = if renamed {
            index_of(&mut tx, access.user_id()).await?
        } else {
            Vec::new()
        };
        sqlx::query(
            "UPDATE docs SET title = ?, title_key = ?, deck_id = ?, body = ?, updated_at = ?
             WHERE id = ? AND user_id = ?",
        )
        .bind(&title)
        .bind(core_doc::title_key(&title))
        .bind(deck_id)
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
            set_tags(&mut tx, id, &tags).await?;
        }
        let followed = if renamed {
            follow(&mut tx, access.user_id(), &before, id).await?
        } else {
            Vec::new()
        };
        tx.commit().await?;
        if deck_id != old.deck_id {
            // Its questions go with it.
            for card in self.doc_cards(access, id).await? {
                self.move_card_only(access, card.id, deck_id).await?;
            }
        }
        // Questions follow the text; a link rewritten elsewhere may be in
        // a question there.
        if body != old.body || deck_id != old.deck_id {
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

    /// After a deck got a new name: links that named it (`[[Old/Title]]`)
    /// name it as it is called now. Call within the rename's transaction,
    /// with the index from before.
    pub(crate) async fn follow_deck_rename(
        tx: &mut sqlx::SqliteConnection,
        user_id: i64,
        before: &[Entry],
        deck_id: i64,
    ) -> Result<Vec<i64>> {
        let moved: Vec<i64> = before
            .iter()
            .filter(|e| e.deck_id == deck_id)
            .map(|e| e.id)
            .collect();
        let mut changed = Vec::new();
        for id in moved {
            changed.extend(follow(&mut *tx, user_id, before, id).await?);
        }
        changed.sort_unstable();
        changed.dedup();
        Ok(changed)
    }

    /// Moves the docs of deck `from` into deck `to` (merging decks), with
    /// its open questions. A title the target deck already has gets a
    /// number: "Cells (2)". Returns the docs whose text changed, to bring
    /// their questions in step once committed.
    pub(crate) async fn move_docs(
        tx: &mut sqlx::SqliteConnection,
        user_id: i64,
        from: i64,
        to: i64,
    ) -> Result<Vec<i64>> {
        sqlx::query(
            "UPDATE open_questions SET deck_id = ? WHERE deck_id = ? AND user_id = ?",
        )
        .bind(to)
        .bind(from)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
        let before = index_of(&mut *tx, user_id).await?;
        let moving: Vec<&Entry> =
            before.iter().filter(|e| e.deck_id == from).collect();
        for doc in &moving {
            let mut title = doc.title.clone();
            let mut n = 2;
            loop {
                let taken: Option<i64> = sqlx::query_scalar(
                    "SELECT id FROM docs WHERE deck_id = ? AND title_key = ?",
                )
                .bind(to)
                .bind(core_doc::title_key(&title))
                .fetch_optional(&mut *tx)
                .await?;
                if taken.is_none() {
                    break;
                }
                title = format!("{} ({n})", doc.title);
                n += 1;
            }
            sqlx::query(
                "UPDATE docs SET deck_id = ?, title = ?, title_key = ? WHERE id = ?",
            )
            .bind(to)
            .bind(&title)
            .bind(core_doc::title_key(&title))
            .bind(doc.id)
            .execute(&mut *tx)
            .await?;
        }
        let mut changed = Vec::new();
        for doc in moving {
            changed.extend(follow(&mut *tx, user_id, &before, doc.id).await?);
        }
        changed.sort_unstable();
        changed.dedup();
        Ok(changed)
    }
}
