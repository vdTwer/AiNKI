//! Everything a user can do. The website and the MCP server are both thin
//! layers over these functions, so agents can do whatever humans can (within
//! the limits of their token).
//!
//! One file per area, each holding its types and the `App` methods that work
//! on them. This file holds what they share.

use std::collections::HashMap;

use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;

use crate::{
    App,
    auth::{Access, Actor},
    cloze::Missed,
    error::{AppError, Result},
    markdown, now, num,
    scheduler::{self, CardSched, CardState, Clock, Rating, SchedConfig},
};

/// SQL: whether row `id` of `table` (keyed by `key`) carries one of the
/// tags in parameter `?n`, or a tag nested under one. `?n` is a JSON array
/// of tags, or NULL for everything. A literal, so a query using it stays a
/// fixed string; number the query's other parameters (`?1`, `?2`, ...).
///
/// The rows are found once through the `(tag, key)` index, not row by row:
/// a tag nested under `t` sorts from `t/` up to `t0` (`0` follows `/`).
macro_rules! in_tags {
    ($table:literal, $key:literal, $id:literal, $n:literal) => {
        concat!(
            "(?", $n, " IS NULL OR ", $id, " IN (",
            "SELECT it_t.", $key, " FROM json_each(?", $n, ") it_j CROSS JOIN ", $table,
            " it_t ON it_t.tag = it_j.value",
            " UNION ALL SELECT it_t.", $key, " FROM json_each(?", $n, ") it_j CROSS JOIN ", $table,
            " it_t ON it_t.tag >= it_j.value || '/' AND it_t.tag < it_j.value || '0'))"
        )
    };
}

/// SQL: whether column `col` is the tag in parameter `?n` or one nested
/// under it, or `?n` is NULL. A nested tag sorts from `?n/` up to `?n0`
/// (`0` follows `/`), so a tag index finds them.
macro_rules! under {
    ($col:literal, $n:literal) => {
        concat!(
            "(?",
            $n,
            " IS NULL OR ",
            $col,
            " = ?",
            $n,
            " OR (",
            $col,
            " >= ?",
            $n,
            " || '/' AND ",
            $col,
            " < ?",
            $n,
            " || '0'))"
        )
    };
}

/// [`in_tags`] for a card.
macro_rules! card_in {
    ($id:literal, $n:literal) => {
        $crate::service::in_tags!("card_tags", "card_id", $id, $n)
    };
}

/// [`in_tags`] for an open question.
macro_rules! open_in {
    ($id:literal, $n:literal) => {
        $crate::service::in_tags!(
            "open_question_tags",
            "open_question_id",
            $id,
            $n
        )
    };
}

/// [`in_tags`] for a doc.
macro_rules! doc_in {
    ($id:literal, $n:literal) => {
        $crate::service::in_tags!("doc_tags", "doc_id", $id, $n)
    };
}

/// SQL: whether `col` is one of the card ids in parameter `?n` (from
/// [`App::reach`]), or NULL for every card.
macro_rules! among {
    ($col:literal, $n:literal) => {
        concat!(
            "(?",
            $n,
            " IS NULL OR ",
            $col,
            " IN (SELECT value FROM json_each(?",
            $n,
            ")))"
        )
    };
}

pub(crate) use {among, card_in, doc_in, in_tags, open_in, under};

/// The cards a count runs over, bound as one parameter for [`among`]:
/// their ids, or NULL for every card of the account.
pub(crate) type Reach = Option<Json<Vec<i64>>>;

impl App {
    /// The cards in reach that carry `tag` (or a tag nested under it), as
    /// [`Reach`]: NULL when that is every card, so the common case costs
    /// nothing.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub(crate) async fn reach(
        &self,
        access: &Access,
        tag: Option<&str>,
    ) -> Result<Reach> {
        let (scope, filter) = (access.scope_json(), tag.map(tag_json));
        if scope.is_none() && filter.is_none() {
            return Ok(None);
        }
        let ids: Json<Vec<i64>> = sqlx::query_scalar(concat!(
            "SELECT json_group_array(id) FROM cards c WHERE user_id = ?1 AND ",
            card_in!("c.id", "2"),
            " AND ",
            card_in!("c.id", "3"),
        ))
        .bind(access.user_id())
        .bind(scope)
        .bind(filter)
        .fetch_one(&self.db)
        .await?;
        Ok(Some(ids))
    }
}

mod card;
mod doc;
mod open;
mod question;
mod queue;
mod settings;
mod stats;
mod study;
mod tag;
mod task;

pub use card::*;
pub use doc::*;
pub use open::*;
pub use question::card_block;
pub use queue::*;
pub use settings::*;
pub use stats::*;
pub use study::*;
pub use tag::*;
pub use task::*;

/// Show learning cards up to this many seconds early when nothing else is due.
const LEARN_AHEAD_SECS: i64 = 20 * 60;

/// One field of an update: keep what is stored, or replace it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Patch<T> {
    #[default]
    Keep,
    Set(T),
}

impl<T> Patch<T> {
    /// The new value, or `current` when the field is kept.
    pub fn or(self, current: T) -> T {
        match self {
            Self::Keep => current,
            Self::Set(v) => v,
        }
    }
}

pub const MAX_CARD_TEXT: usize = 20_000;

/// Reject oversized text so one request can't bloat the database or pages.
fn check_len(what: &str, value: &str, max: usize) -> Result<()> {
    if value.chars().count() > max {
        Err(AppError::bad(format!(
            "{what} is too long (at most {max} characters)"
        )))
    } else {
        Ok(())
    }
}

/// Ids bound as one JSON array, for `IN (SELECT value FROM json_each(?))`.
/// One parameter however many ids: no placeholder lists to build, no
/// limit on their number, and the SQL stays a fixed string.
pub(crate) const fn id_list(ids: &[i64]) -> sqlx::types::Json<&[i64]> {
    sqlx::types::Json(ids)
}

/// One tag as a filter bound into SQL (see [`in_tags`]): a JSON array of
/// it as tags are stored (`#Biology` finds `biology`). A word that is no
/// tag stays as it is, and finds nothing.
pub(crate) fn tag_json(tag: &str) -> Json<Vec<String>> {
    Json(vec![ainki_core::tag::tag(tag).unwrap_or_else(|| tag.to_string())])
}
