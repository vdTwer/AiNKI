//! The step from namespaces to tags, between the migration that makes the
//! tag tables (0035) and the one that drops namespaces (0036). It needs
//! Rust: a namespace's name becomes a tag by the tag rules, and links
//! between docs are rewritten by the doc parser.
//!
//! - Every question, open question and doc gets its namespace's tag (none
//!   for the top level), so studying a tag asks what studying the
//!   namespace asked.
//! - Paused and archived namespaces pause their tag; a token limited to
//!   namespaces is limited to their tags (and revoked when none is left);
//!   an offer to share a namespace offers its tag; a namespace's
//!   description becomes its tag's.
//! - A doc title is unique among a person's docs from now on: where two
//!   namespaces held the same title, the oldest doc keeps it and the others
//!   are named after their tag, `Cells (chemistry)`. Every link that named
//!   a doc by its namespace (`[[Chemistry/Cells]]`) or found it in its own
//!   namespace is written with the title that finds it now.

use std::collections::HashMap;

use ainki_core::{doc as core_doc, tag};
use sqlx::types::Json;

use crate::{error::Result, now};

/// The table of tags' descriptions, as migration 0037 makes it.
const TAG_NOTES: &str = "CREATE TABLE IF NOT EXISTS tag_notes (
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    tag         TEXT    NOT NULL,
    description TEXT    NOT NULL,
    PRIMARY KEY (user_id, tag)
) WITHOUT ROWID";

/// A namespace's tag: its path in lower case with `/` between the parts,
/// each part's characters that a tag can't hold made `-`. `None` for the
/// top level (no name), or a name with nothing left.
#[must_use]
pub fn of_namespace(name: &str) -> Option<String> {
    let parts: Vec<String> = name
        .split("::")
        .map(|part| {
            let mapped: String = part
                .trim()
                .to_lowercase()
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == '_' || c == '-' {
                        c
                    } else {
                        '-'
                    }
                })
                .collect();
            let mut squeezed = String::with_capacity(mapped.len());
            for c in mapped.chars() {
                if !(c == '-' && squeezed.ends_with('-')) {
                    squeezed.push(c);
                }
            }
            squeezed.trim_matches('-').to_string()
        })
        .filter(|p| !p.is_empty())
        .collect();
    let joined = parts.join("/");
    if joined.is_empty() {
        return None;
    }
    tag::tag(&joined).or_else(|| tag::tag(&format!("ns-{joined}")))
}

/// A doc as links saw it in its namespace.
#[derive(sqlx::FromRow)]
struct OldDoc {
    id: i64,
    user_id: i64,
    deck_id: i64,
    deck: String,
    title: String,
    body: String,
}

fn key(s: &str) -> String {
    s.trim().to_lowercase()
}

fn deck_key(name: &str) -> String {
    name.split("::").map(key).collect::<Vec<_>>().join("/")
}

/// The doc a link named while docs lived in namespaces: a title in the
/// same namespace, else `Namespace/Title`, else the only doc with that
/// title.
fn old_resolve<'a>(
    index: &[&'a OldDoc],
    from: i64,
    target: &str,
) -> Option<&'a OldDoc> {
    let k = key(target);
    if k.is_empty() {
        return None;
    }
    if let Some(d) =
        index.iter().find(|d| d.deck_id == from && key(&d.title) == k)
    {
        return Some(d);
    }
    if let Some((deck, title)) = k.rsplit_once('/') {
        let (deck, title) = (deck_key(deck), key(title));
        if let Some(d) = index
            .iter()
            .find(|d| key(&d.title) == title && deck_key(&d.deck) == deck)
        {
            return Some(d);
        }
    }
    let mut same = index.iter().filter(|d| key(&d.title) == k);
    let first = same.next()?;
    same.next().is_none().then_some(*first)
}

/// Runs once: does nothing when namespaces are gone already.
///
/// # Errors
///
/// `Internal` if the database fails.
pub async fn from_namespaces(db: &sqlx::SqlitePool) -> Result<()> {
    let has_decks: bool = sqlx::query_scalar(
        "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'decks'",
    )
    .fetch_one(db)
    .await?;
    if !has_decks {
        return Ok(());
    }
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    // Migration 0037 makes this table too; it is made here first so the
    // namespaces' descriptions survive the step (v3.3.0 dropped them).
    sqlx::query(TAG_NOTES).execute(&mut *tx).await?;
    let decks: Vec<(i64, i64, String, String, String)> = sqlx::query_as(
        "SELECT id, user_id, name, status, description FROM decks ORDER BY id",
    )
    .fetch_all(&mut *tx)
    .await?;
    let tag_of: HashMap<i64, Option<String>> = decks
        .iter()
        .map(|(id, _, name, ..)| (*id, of_namespace(name)))
        .collect();
    for (id, user_id, _, status, description) in &decks {
        let Some(Some(t)) = tag_of.get(id) else { continue };
        for sql in [
            "INSERT OR IGNORE INTO card_tags (card_id, tag) SELECT id, ?1 FROM cards WHERE deck_id = ?2",
            "INSERT OR IGNORE INTO open_question_tags (open_question_id, tag) SELECT id, ?1 FROM open_questions WHERE deck_id = ?2",
            "INSERT OR IGNORE INTO doc_tags (doc_id, tag) SELECT id, ?1 FROM docs WHERE deck_id = ?2",
            "INSERT OR IGNORE INTO api_token_tags (token_id, tag) SELECT token_id, ?1 FROM api_token_decks WHERE deck_id = ?2",
        ] {
            sqlx::query(sql).bind(t).bind(id).execute(&mut *tx).await?;
        }
        if !description.trim().is_empty() {
            // Two namespaces that make one tag: the older one's stays.
            sqlx::query(
                "INSERT OR IGNORE INTO tag_notes (user_id, tag, description) VALUES (?, ?, ?)",
            )
            .bind(user_id)
            .bind(t)
            .bind(description.trim())
            .execute(&mut *tx)
            .await?;
        }
        if status != "active" {
            sqlx::query("INSERT OR IGNORE INTO paused_tags (user_id, tag) VALUES (?, ?)")
                .bind(user_id)
                .bind(t)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query(
            "INSERT OR IGNORE INTO tag_shares (tag, from_user, to_user, created_at)
             SELECT ?, from_user, to_user, created_at FROM deck_shares WHERE deck_id = ?",
        )
        .bind(t)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    // A token limited to namespaces none of which became a tag would see
    // nothing at all: it goes, rather than silently seeing everything.
    sqlx::query(
        "UPDATE api_tokens SET revoked_at = ? WHERE revoked_at IS NULL AND all_decks = 0
           AND id NOT IN (SELECT token_id FROM api_token_tags)",
    )
    .bind(now())
    .execute(&mut *tx)
    .await?;
    docs_to_unique_titles(&mut tx, &tag_of).await?;
    tx.commit().await?;
    Ok(())
}

/// Each doc's title from now on, by its id: the oldest doc with a title
/// keeps it, the others are named after their tag (`Cells (chemistry)`).
fn unique_titles(
    docs: &[OldDoc],
    tag_of: &HashMap<i64, Option<String>>,
) -> HashMap<i64, String> {
    let mut title: HashMap<i64, String> = HashMap::new();
    let mut taken: HashMap<(i64, String), i64> = HashMap::new();
    for d in docs {
        let mut t = d.title.trim().to_string();
        if taken.contains_key(&(d.user_id, key(&t))) {
            let base = match tag_of.get(&d.deck_id) {
                Some(Some(tag)) => format!("{t} ({tag})"),
                _ => format!("{t} (2)"),
            };
            t.clone_from(&base);
            let mut n = 2;
            while taken.contains_key(&(d.user_id, key(&t))) {
                n += 1;
                t = format!("{base} {n}");
            }
        }
        taken.insert((d.user_id, key(&t)), d.id);
        title.insert(d.id, t);
    }
    title
}

/// Gives every doc a title of its own and points every link at the doc it
/// meant, by that title.
async fn docs_to_unique_titles(
    tx: &mut sqlx::SqliteConnection,
    tag_of: &HashMap<i64, Option<String>>,
) -> Result<()> {
    let docs: Vec<OldDoc> = sqlx::query_as(
        "SELECT docs.id, docs.user_id, docs.deck_id, decks.name AS deck, docs.title, docs.body
         FROM docs JOIN decks ON decks.id = docs.deck_id ORDER BY docs.user_id, docs.id",
    )
    .fetch_all(&mut *tx)
    .await?;
    let title = unique_titles(&docs, tag_of);
    let t = now();
    for user_docs in docs.chunk_by(|a, b| a.user_id == b.user_id) {
        let index: Vec<&OldDoc> = user_docs.iter().collect();
        for d in user_docs {
            let new_title =
                title.get(&d.id).cloned().unwrap_or_else(|| d.title.clone());
            let relink = |src: &str| {
                core_doc::rewrite_links(src, |link| {
                    let meant = old_resolve(&index, d.deck_id, &link.target)?;
                    let now_title = title.get(&meant.id)?;
                    (key(now_title) != key(&link.target)
                        || link.target.contains('/'))
                    .then(|| now_title.clone())
                })
            };
            let body = relink(&d.body);
            if body != d.body || new_title != d.title {
                sqlx::query("UPDATE docs SET title = ?, title_key = ?, body = ?, updated_at = ? WHERE id = ?")
                    .bind(&new_title)
                    .bind(core_doc::title_key(&new_title))
                    .bind(&body)
                    .bind(t)
                    .bind(d.id)
                    .execute(&mut *tx)
                    .await?;
            }
            if body != d.body {
                let mut targets: Vec<String> = core_doc::links(&body)
                    .into_iter()
                    .map(|l| l.target)
                    .filter(|t| !t.is_empty())
                    .collect();
                targets.sort();
                targets.dedup();
                sqlx::query("DELETE FROM doc_links WHERE doc_id = ?")
                    .bind(d.id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("INSERT OR IGNORE INTO doc_links (doc_id, target) SELECT ?, value FROM json_each(?)")
                    .bind(d.id)
                    .bind(Json(&targets))
                    .execute(&mut *tx)
                    .await?;
                // Its questions keep the text they have in the doc, links
                // included, so the next save still knows them.
                let cards: Vec<(i64, String, String)> = sqlx::query_as(
                    "SELECT id, front, back FROM cards WHERE doc_id = ?",
                )
                .bind(d.id)
                .fetch_all(&mut *tx)
                .await?;
                for (id, front, back) in cards {
                    let (f, b) = (relink(&front), relink(&back));
                    if f != front || b != back {
                        sqlx::query(
                            "UPDATE cards SET front = ?, back = ? WHERE id = ?",
                        )
                        .bind(f)
                        .bind(b)
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                    }
                }
                let open: Vec<(i64, String)> = sqlx::query_as(
                    "SELECT id, front FROM open_questions WHERE doc_id = ?",
                )
                .bind(d.id)
                .fetch_all(&mut *tx)
                .await?;
                for (id, front) in open {
                    let f = relink(&front);
                    if f != front {
                        sqlx::query(
                            "UPDATE open_questions SET front = ? WHERE id = ?",
                        )
                        .bind(f)
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::of_namespace;

    #[test]
    fn a_namespace_path_becomes_a_nested_tag() {
        assert_eq!(
            of_namespace("Science::Biology").as_deref(),
            Some("science/biology")
        );
        assert_eq!(
            of_namespace("Spanish verbs").as_deref(),
            Some("spanish-verbs")
        );
        assert_eq!(of_namespace(" A & B :: C!").as_deref(), Some("a-b/c"));
        assert_eq!(of_namespace("Ünïcode").as_deref(), Some("ünïcode"));
        assert_eq!(of_namespace("2024").as_deref(), Some("ns-2024"));
        assert_eq!(of_namespace(""), None);
        assert_eq!(of_namespace("!!"), None);
    }
}

/// What [`restore_descriptions`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Restored {
    /// Descriptions written to a tag that had none.
    pub written: usize,
    /// Tags that have a description already, which stays.
    pub kept: usize,
    /// Rows with no description, of the top level, or of an unknown user.
    pub skipped: usize,
    /// A user's tag found with different descriptions, each listed; none
    /// is written, since nothing says which is the latest.
    pub conflicts: Vec<(i64, String, Vec<String>)>,
}

/// Gives tags back the descriptions of the namespaces they came from, as
/// found in an old database by `recover_descriptions.py`: one JSON object
/// per line with `user_id`, `name` and `description`. A tag that has a
/// description keeps it.
///
/// # Errors
///
/// - `BadRequest` naming the line that isn't such an object.
/// - `Internal` if the database fails.
pub async fn restore_descriptions(
    db: &sqlx::SqlitePool,
    lines: &str,
) -> Result<Restored> {
    #[derive(serde::Deserialize)]
    struct Line {
        user_id: i64,
        name: String,
        description: String,
    }
    let mut done = Restored::default();
    let mut found: std::collections::BTreeMap<(i64, String), Vec<String>> =
        std::collections::BTreeMap::new();
    for (n, line) in
        lines.lines().enumerate().filter(|(_, l)| !l.trim().is_empty())
    {
        let l: Line = serde_json::from_str(line).map_err(|e| {
            crate::error::AppError::bad(format!("line {}: {e}", n + 1))
        })?;
        let description = l.description.trim();
        match of_namespace(&l.name) {
            Some(t) if !description.is_empty() => {
                let seen = found.entry((l.user_id, t)).or_default();
                if !seen.iter().any(|d| d == description) {
                    seen.push(description.to_string());
                }
            }
            _ => done.skipped += 1,
        }
    }
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    for ((user_id, t), descriptions) in found {
        if let [description] = descriptions.as_slice() {
            let user: bool = sqlx::query_scalar(
                "SELECT COUNT(*) > 0 FROM users WHERE id = ?",
            )
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?;
            if !user {
                done.skipped += 1;
                continue;
            }
            let wrote = sqlx::query(
                "INSERT OR IGNORE INTO tag_notes (user_id, tag, description) VALUES (?, ?, ?)",
            )
            .bind(user_id)
            .bind(&t)
            .bind(description)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if wrote == 1 {
                done.written += 1;
            } else {
                done.kept += 1;
            }
        } else {
            done.conflicts.push((user_id, t, descriptions));
        }
    }
    tx.commit().await?;
    Ok(done)
}
