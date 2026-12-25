//! Sharing by tag. Sharing offers what carries a tag (or a tag nested
//! under it) to another user: the docs with it, whole with their
//! questions, and the questions and open questions with it that are in
//! none of those docs. When they accept, they get their own independent
//! copy (fresh progress, no link back to the original), with the tags each
//! piece carries.

use std::collections::HashMap;

use ainki_core::doc as core_doc;
use serde::Serialize;
use sqlx::types::Json;

use crate::{
    App,
    auth::Access,
    error::{AppError, Result},
    now,
    service::{NewCard, Tagged, card_in, doc_in, open_in, write_tags},
};

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct IncomingShare {
    pub id: i64,
    pub tag: String,
    /// Questions it holds, those in its docs included.
    pub questions: i64,
    pub docs: i64,
    pub from: String,
    #[serde(skip)]
    pub from_user: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct OutgoingShare {
    pub id: i64,
    pub tag: String,
    pub to: String,
    pub created_at: i64,
}

/// SQL over a share's sender (`?1`) and tag (`?2`, a JSON array of it):
/// the ids of the docs it holds.
macro_rules! shared_docs {
    () => {
        concat!(
            "SELECT id FROM docs d WHERE user_id = ?1 AND ",
            doc_in!("d.id", "2")
        )
    };
}

/// The same for its questions, those in its docs included.
macro_rules! shared_cards {
    () => {
        concat!(
            "SELECT id FROM cards c WHERE user_id = ?1 AND (",
            card_in!("c.id", "2"),
            " OR doc_id IN (",
            shared_docs!(),
            "))"
        )
    };
}

impl App {
    /// Offer a copy of what carries `tag` to another user (by `name#1234`,
    /// or a unique name).
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only or limited to some tags.
    /// - `BadRequest` if the tag isn't one, nothing carries it, no user has
    ///   the recipient's name or it is the sender.
    /// - `Internal` if the database fails.
    pub async fn share_tag(
        &self,
        access: &Access,
        tag: &str,
        recipient: &str,
    ) -> Result<OutgoingShare> {
        access.require_write()?;
        // Sending data to another account is an account-wide decision: a
        // token limited to some tags may not do it.
        access.require_all_tags()?;
        let tag = ainki_core::tag::tag(tag).ok_or_else(|| {
            AppError::bad(format!("“{}” isn't a tag", tag.trim()))
        })?;
        let (questions, docs) =
            self.shared_counts(access.user_id(), &tag).await?;
        if questions == 0 && docs == 0 {
            return Err(AppError::bad(format!("nothing carries “{tag}”")));
        }
        let to = match self.find_user(recipient).await {
            Ok(u) => u,
            Err(AppError::NotFound) => {
                return Err(AppError::bad(format!(
                    "no user called '{}'",
                    recipient.trim()
                )));
            }
            Err(e) => return Err(e),
        };
        if to.id == access.user_id() {
            return Err(AppError::bad("you can't share with yourself"));
        }
        sqlx::query(
            "INSERT INTO tag_shares (tag, from_user, to_user, created_at) VALUES (?, ?, ?, ?)
             ON CONFLICT (from_user, tag, to_user) DO UPDATE SET created_at = excluded.created_at",
        )
        .bind(&tag)
        .bind(access.user_id())
        .bind(to.id)
        .bind(now())
        .execute(&self.db)
        .await?;
        let mut shares = self.outgoing_shares(access, &tag).await?;
        shares.retain(|s| s.to == to.handle());
        shares.pop().ok_or(AppError::NotFound)
    }

    /// The questions (those in its docs included) and docs a share of
    /// `tag` by `user_id` holds.
    async fn shared_counts(
        &self,
        user_id: i64,
        tag: &str,
    ) -> Result<(i64, i64)> {
        let tags = Json([tag]);
        Ok(sqlx::query_as(concat!(
            "SELECT (SELECT COUNT(*) FROM (",
            shared_cards!(),
            ")), (SELECT COUNT(*) FROM (",
            shared_docs!(),
            "))"
        ))
        .bind(user_id)
        .bind(tags)
        .fetch_one(&self.db)
        .await?)
    }

    /// The pending offers of `tag`.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn outgoing_shares(
        &self,
        access: &Access,
        tag: &str,
    ) -> Result<Vec<OutgoingShare>> {
        Ok(sqlx::query_as(
            "SELECT s.id, s.tag, u.username || '#' || printf('%04d', u.discriminator) AS \"to\", s.created_at
             FROM tag_shares s JOIN users u ON u.id = s.to_user
             WHERE s.tag = ? AND s.from_user = ? ORDER BY s.created_at",
        )
        .bind(tag)
        .bind(access.user_id())
        .fetch_all(&self.db)
        .await?)
    }

    /// Withdraw a pending offer. Returns the tag it was for.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the share isn't one of the user's.
    /// - `Internal` if the database fails.
    pub async fn cancel_share(
        &self,
        access: &Access,
        share_id: i64,
    ) -> Result<String> {
        access.require_write()?;
        sqlx::query_scalar(
            "DELETE FROM tag_shares WHERE id = ? AND from_user = ? RETURNING tag",
        )
        .bind(share_id)
        .bind(access.user_id())
        .fetch_optional(&self.db)
        .await?
        .ok_or(AppError::NotFound)
    }

    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn incoming_shares(
        &self,
        access: &Access,
    ) -> Result<Vec<IncomingShare>> {
        let mut shares: Vec<IncomingShare> = sqlx::query_as(
            "SELECT s.id, s.tag, 0 AS questions, 0 AS docs,
                u.username || '#' || printf('%04d', u.discriminator) AS \"from\", s.from_user, s.created_at
             FROM tag_shares s JOIN users u ON u.id = s.from_user
             WHERE s.to_user = ? ORDER BY s.created_at DESC",
        )
        .bind(access.user_id())
        .fetch_all(&self.db)
        .await?;
        for s in &mut shares {
            (s.questions, s.docs) =
                self.shared_counts(s.from_user, &s.tag).await?;
        }
        Ok(shares)
    }

    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the share isn't open for this user.
    /// - `Internal` if the database fails.
    pub async fn decline_share(
        &self,
        access: &Access,
        share_id: i64,
    ) -> Result<()> {
        access.require_write()?;
        let n =
            sqlx::query("DELETE FROM tag_shares WHERE id = ? AND to_user = ?")
                .bind(share_id)
                .bind(access.user_id())
                .execute(&self.db)
                .await?
                .rows_affected();
        if n == 0 { Err(AppError::NotFound) } else { Ok(()) }
    }

    /// Copy what is shared into the recipient's account. Returns its tag.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only or limited to some tags.
    /// - `NotFound` if the share isn't open for this user.
    /// - `Internal` if the database fails.
    pub async fn accept_share(
        &self,
        access: &Access,
        share_id: i64,
    ) -> Result<String> {
        access.require_write()?;
        access.require_all_tags()?;
        let share = self
            .incoming_shares(access)
            .await?
            .into_iter()
            .find(|s| s.id == share_id)
            .ok_or(AppError::NotFound)?;
        // Claim the offer first, so a second press (a double click, a slow
        // phone) finds nothing instead of making a second copy.
        let claimed =
            sqlx::query("DELETE FROM tag_shares WHERE id = ? AND to_user = ?")
                .bind(share_id)
                .bind(access.user_id())
                .execute(&self.db)
                .await?
                .rows_affected();
        if claimed == 0 {
            return Err(AppError::NotFound);
        }
        let copied = self.copy_shared(access, &share).await;
        if copied.is_err() {
            // Offer it again, so it can be tried once more.
            let offered_again = sqlx::query(
                "INSERT OR IGNORE INTO tag_shares (id, tag, from_user, to_user, created_at)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(share_id)
            .bind(&share.tag)
            .bind(share.from_user)
            .bind(access.user_id())
            .bind(share.created_at)
            .execute(&self.db)
            .await;
            if let Err(e) = offered_again {
                tracing::warn!(
                    "share {share_id} failed to copy and could not be offered again: {e}"
                );
            }
        }
        copied.map(|()| share.tag)
    }

    /// Copies a share's docs, each under a title free in the recipient's
    /// account, with links among them following a title that had to
    /// change. The copies' ids, by the originals'.
    async fn copy_shared_docs(
        &self,
        access: &Access,
        share: &IncomingShare,
        docs: &[(i64, String, String, Json<Vec<String>>)],
    ) -> Result<HashMap<i64, i64>> {
        let mine = self.doc_index(access).await?;
        let mut taken: Vec<String> =
            mine.iter().map(|e| core_doc::title_key(&e.title)).collect();
        let mut renamed: HashMap<String, String> = HashMap::new();
        for (_, title, ..) in docs {
            let mut new = title.clone();
            let mut n = 2;
            while taken.contains(&core_doc::title_key(&new)) {
                new = if n == 2 {
                    format!("{title} (from {})", share.from)
                } else {
                    format!("{title} (from {}) {n}", share.from)
                };
                n += 1;
            }
            taken.push(core_doc::title_key(&new));
            renamed.insert(core_doc::title_key(title), new);
        }
        let mut new_doc: HashMap<i64, i64> = HashMap::new();
        for (id, title, body, Json(doc_tags)) in docs {
            let body = core_doc::rewrite_links(body, |link| {
                renamed
                    .get(&core_doc::title_key(&link.target))
                    .filter(|t| **t != link.target)
                    .cloned()
            });
            let title = renamed
                .get(&core_doc::title_key(title))
                .cloned()
                .unwrap_or_else(|| title.clone());
            let copy = self.create_doc(access, &title, &body, doc_tags).await?;
            new_doc.insert(*id, copy.id);
        }
        Ok(new_doc)
    }

    async fn copy_shared(
        &self,
        access: &Access,
        share: &IncomingShare,
    ) -> Result<()> {
        #[derive(sqlx::FromRow)]
        struct Src {
            front: String,
            back: String,
            front_image: Option<String>,
            back_image: Option<String>,
            cloze: bool,
            doc_id: Option<i64>,
            doc_pos: Option<i64>,
            tags: Json<Vec<String>>,
        }
        let from = share.from_user;
        let tags = Json([share.tag.as_str()]);
        let docs: Vec<(i64, String, String, Json<Vec<String>>)> =
            sqlx::query_as(concat!(
                "SELECT id, title, body, (SELECT json_group_array(tag) FROM
                     (SELECT tag FROM doc_tags WHERE doc_id = d.id ORDER BY tag))
                 FROM docs d WHERE id IN (",
                shared_docs!(),
                ") ORDER BY id"
            ))
            .bind(from)
            .bind(tags)
            .fetch_all(&self.db)
            .await?;
        let cards: Vec<Src> = sqlx::query_as(concat!(
            "SELECT front, back, front_image, back_image, cloze, doc_id, doc_pos,
                (SELECT json_group_array(tag) FROM
                    (SELECT tag FROM card_tags WHERE card_id = c.id ORDER BY tag)) AS tags
             FROM cards c WHERE id IN (",
            shared_cards!(),
            ") ORDER BY position, id"
        ))
        .bind(from)
        .bind(tags)
        .fetch_all(&self.db)
        .await?;
        let opens: Vec<(String, Json<Vec<String>>)> = sqlx::query_as(concat!(
            "SELECT front, (SELECT json_group_array(tag) FROM
                 (SELECT tag FROM open_question_tags WHERE open_question_id = o.id ORDER BY tag))
             FROM open_questions o WHERE user_id = ?1 AND doc_id IS NULL AND ",
            open_in!("o.id", "2"),
            " ORDER BY id"
        ))
        .bind(from)
        .bind(tags)
        .fetch_all(&self.db)
        .await?;

        let new_doc = self.copy_shared_docs(access, share, &docs).await?;

        let mut images = HashMap::new();
        for c in cards {
            let Json(card_tags) = c.tags;
            if let Some(doc) = c.doc_id.and_then(|d| new_doc.get(&d)) {
                // Made by the copied doc: give it its tags, by its place.
                let copy: Option<i64> = sqlx::query_scalar(
                    "SELECT id FROM cards WHERE doc_id = ? AND doc_pos IS ?",
                )
                .bind(doc)
                .bind(c.doc_pos)
                .fetch_optional(&self.db)
                .await?;
                if let Some(copy) = copy {
                    let mut tx = self.db.begin().await?;
                    write_tags(&mut tx, Tagged::Card, copy, &card_tags).await?;
                    tx.commit().await?;
                }
                continue;
            }
            let front_image = self
                .copy_image(access.user_id(), c.front_image, &mut images)
                .await?;
            let back_image = self
                .copy_image(access.user_id(), c.back_image, &mut images)
                .await?;
            let id = self
                .insert_card(
                    access.user_id(),
                    &NewCard {
                        front_image,
                        back_image,
                        tags: card_tags,
                        ..NewCard::new(&c.front, &c.back)
                    },
                    "shared",
                )
                .await?;
            if c.cloze {
                let copy = self.card(access, id).await?;
                self.sync_items(&copy).await?;
            }
        }
        for (front, Json(open_tags)) in opens {
            self.add_open_question(access, &front, &open_tags).await?;
        }
        self.copy_shared_descriptions(access, share).await
    }

    /// The descriptions of the shared tag and those under it, where the
    /// recipient has none of their own.
    async fn copy_shared_descriptions(
        &self,
        access: &Access,
        share: &IncomingShare,
    ) -> Result<()> {
        sqlx::query(concat!(
            "INSERT OR IGNORE INTO tag_notes (user_id, tag, description)
             SELECT ?1, tag, description FROM tag_notes WHERE user_id = ?2 AND ",
            crate::service::under!("tag", "3")
        ))
        .bind(access.user_id())
        .bind(share.from_user)
        .bind(&share.tag)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Give `user_id` their own copy of an image (images are per-user).
    async fn copy_image(
        &self,
        user_id: i64,
        id: Option<String>,
        done: &mut HashMap<String, String>,
    ) -> Result<Option<String>> {
        let Some(id) = id else { return Ok(None) };
        if let Some(new) = done.get(&id) {
            return Ok(Some(new.clone()));
        }
        let new_id = uuid::Uuid::new_v4().simple().to_string();
        if tokio::fs::copy(self.media_path(&id), self.media_path(&new_id))
            .await
            .is_err()
        {
            return Ok(None);
        }
        sqlx::query(
            "INSERT INTO media (id, user_id, mime, width, height, bytes, created_at)
             SELECT ?, ?, mime, width, height, bytes, ? FROM media WHERE id = ?",
        )
        .bind(&new_id)
        .bind(user_id)
        .bind(now())
        .bind(&id)
        .execute(&self.db)
        .await?;
        done.insert(id, new_id.clone());
        Ok(Some(new_id))
    }
}
