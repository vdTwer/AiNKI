//! The card coach: simple rules that point at cards worth a second look.
//! Most forgetting comes from cards that ask too much at once, not from the
//! schedule. The coach never changes a card by itself; it says what it
//! noticed and the user decides.
//!
//! The rules follow common practice (Anki, `SuperMemo`, `RemNote`) and the
//! FSRS community's findings; none of them is a tested threshold, so they
//! stay simple and explainable.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use sqlx::types::Json;

use crate::{
    App,
    auth::Access,
    cloze::{self, Split},
    error::{AppError, Result},
    now, num,
    scheduler::CardState,
    service::{CARD_JSON, Card, id_list},
};

/// A card is a leech after this many lapses...
pub const LEECH_LAPSES: i64 = 5;
/// ...while its memory is still short (stability in days). A card forgotten
/// five times over ten years is fine; one forgotten five times in a month
/// is not. Stability stands in for the interval, which a card in
/// relearning no longer has.
const LEECH_STABILITY_DAYS: f64 = 60.0;
/// "Keep as is" holds until this many more lapses, like Anki warning again
/// at every half threshold.
const AGAIN_AFTER_LAPSES: i64 = 3;
/// A back that lists several things, forgotten this often, asks for too
/// much at once.
const SPLIT_LAPSES: i64 = 3;
/// Answers that take this long on average (over the last few timed ones)
/// with lapses as well point the same way. Answer times are counted up to
/// 60 seconds, so 45 is already a long think.
const SLOW_SECS: f64 = 45.0;
const SLOW_LAPSES: i64 = 2;
/// While writing: from this many list items on, suggest learning them item
/// by item.
const MULTI_HINT_ITEMS: usize = 3;
/// Fronts this alike (shared three-letter pieces) are near-duplicates.
const SIMILAR: f64 = 0.8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Forgotten again and again.
    Leech,
    /// Asks for several things at once, or takes very long.
    Split,
    /// Almost the same front as another card; the two get mixed up.
    Duplicate,
}

impl Kind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Leech => "leech",
            Self::Split => "split",
            Self::Duplicate => "duplicate",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "leech" => Some(Self::Leech),
            "split" => Some(Self::Split),
            "duplicate" => Some(Self::Duplicate),
            _ => None,
        }
    }

    /// A short label for lists.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Leech => "Keeps slipping",
            Self::Split => "Asks a lot at once",
            Self::Duplicate => "Looks like another question",
        }
    }
}

/// One thing the coach noticed about a card.
#[derive(Debug, Clone, Serialize)]
pub struct Flag {
    pub kind: Kind,
    /// What was noticed, in a sentence.
    pub reason: String,
    /// For a leech on a cloze: the part (from 0) that keeps slipping.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<usize>,
    /// For a duplicate: the other card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_card: Option<i64>,
}

/// A card and what the coach noticed about it.
#[derive(Debug, Serialize)]
pub struct Attention {
    pub card: Card,
    pub flags: Vec<Flag>,
}

/// Lowercase words only: no Markdown, punctuation or extra spaces. Two
/// fronts that read the same compare equal.
pub fn normalize(text: &str) -> String {
    let mut out = String::new();
    for word in
        text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(word.chars().flat_map(char::to_lowercase));
    }
    out
}

fn trigrams(s: &str) -> HashSet<[char; 3]> {
    let padded: Vec<char> = format!("  {s} ").chars().collect();
    padded.windows(3).filter_map(|w| <[char; 3]>::try_from(w).ok()).collect()
}

/// How alike two normalized fronts are, from 0 to 1: the share of their
/// three-letter pieces they have in common.
pub fn similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let (x, y) = (trigrams(a), trigrams(b));
    let shared = x.intersection(&y).count();
    let all = x.union(&y).count();
    if all == 0 { 0.0 } else { num::usize_f64(shared) / num::usize_f64(all) }
}

/// Very short fronts ("Hund") only count when they are the same; three
/// letters more or less would make anything look alike.
fn near_duplicate(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    a.chars().count().min(b.chars().count()) >= 12
        && similarity(a, b) >= SIMILAR
}

/// How many list items the back has (0 when it has no list of two or more).
pub fn list_items(back: &str) -> usize {
    cloze::items(back, Split::List).map_or(0, |i| i.len())
}

fn is_leech(lapses: i64, stability: Option<f64>, state: CardState) -> bool {
    lapses >= LEECH_LAPSES
        && matches!(state, CardState::Review | CardState::Relearning)
        && stability.is_none_or(|s| s < LEECH_STABILITY_DAYS)
}

/// Whether a flag the user kept as is should show again.
fn back_again(kind: Kind, dismissed_at: Option<i64>, lapses: i64) -> bool {
    match dismissed_at {
        None => true,
        Some(_) if kind == Kind::Duplicate => false,
        Some(at) => lapses >= at + AGAIN_AFTER_LAPSES,
    }
}

/// The leech flag of a plain card, or of a cloze's weakest part.
fn leech_flag(card: &Card, items: &[cloze::CardItem]) -> Option<Flag> {
    if card.cloze {
        let (n, item) = items
            .iter()
            .enumerate()
            .filter(|(_, i)| is_leech(i.lapses, i.stability, i.card_state()))
            .max_by_key(|(_, i)| i.lapses)?;
        return Some(Flag {
            kind: Kind::Leech,
            reason: format!(
                "Part {} (\"{}\") was forgotten {} times and still doesn't stay.",
                n + 1,
                short(cloze::title(&item.text), 40),
                item.lapses
            ),
            item: Some(n),
            other_card: None,
        });
    }
    is_leech(card.lapses, card.stability, card.card_state()).then(|| Flag {
        kind: Kind::Leech,
        reason: format!(
            "Forgotten {} times, and it still doesn't stay.",
            card.lapses
        ),
        item: None,
        other_card: None,
    })
}

fn split_flag(card: &Card, avg_secs: Option<f64>) -> Option<Flag> {
    let lapses = card.lapses;
    let items = if card.cloze { 0 } else { list_items(&card.back) };
    let reason = if items >= 2 && lapses >= SPLIT_LAPSES {
        format!(
            "The back lists {items} things and the question was forgotten {lapses} times. Each thing on its own is easier to remember."
        )
    } else if lapses >= SLOW_LAPSES && avg_secs.is_some_and(|s| s >= SLOW_SECS)
    {
        format!(
            "Answers take about {:.0} seconds and the question was forgotten {lapses} times. A question that asks for less is quicker and sticks better.",
            avg_secs.unwrap_or_default()
        )
    } else {
        return None;
    };
    Some(Flag { kind: Kind::Split, reason, item: None, other_card: None })
}

/// Hints while writing a card, before it has any history.
pub fn write_hints(back: &str, cloze: bool) -> Vec<String> {
    let mut hints = Vec::new();
    let n = list_items(back);
    if !cloze && n >= MULTI_HINT_ITEMS {
        hints.push(format!(
            "The back lists {n} things. Mark them {{{{like this}}}} to learn each one on its own; or make a question of each."
        ));
    }
    hints
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>().trim_end())
    }
}

/// A card's front as the duplicate rules compare it.
struct Front {
    id: i64,
    text: String,
    /// The card this one was copied from, or its own id.
    family: i64,
}

/// A card that looks like the one being written.
#[derive(Debug, Serialize)]
pub struct Similar {
    pub card_id: i64,
    pub front: String,
}

impl App {
    async fn dismissals(
        &self,
        card_ids: &[i64],
    ) -> Result<HashMap<(i64, Kind), i64>> {
        let rows: Vec<(i64, String, i64)> = sqlx::query_as(
            "SELECT card_id, kind, lapses FROM coach_dismissals WHERE card_id IN (SELECT value FROM json_each(?))",
        )
        .bind(id_list(card_ids))
        .fetch_all(&self.db)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, kind, lapses)| {
                Some(((id, Kind::parse(&kind)?), lapses))
            })
            .collect())
    }

    /// Average time over each card's last five answers the browser timed,
    /// for cards with at least three.
    async fn answer_seconds(
        &self,
        card_ids: &[i64],
    ) -> Result<HashMap<i64, f64>> {
        // One JSON array: a heavy user has thousands of such cards.
        let Json(rows): Json<Vec<(i64, f64)>> = sqlx::query_scalar(
            // Each card's last five answers straight from the (card_id,
            // reviewed_at) index: a few rows per card instead of sorting
            // every answer of every card.
            "SELECT json_group_array(json_array(id, ms)) FROM (
                SELECT c.value AS id, AVG(r.duration_ms) AS ms
                FROM json_each(?) c
                JOIN review_log r ON r.id IN (
                    SELECT id FROM review_log
                    WHERE card_id = c.value AND rating > 0 AND duration_ms > 0 AND answer_ms IS NOT NULL
                    ORDER BY reviewed_at DESC, id DESC LIMIT 5)
                GROUP BY c.value HAVING COUNT(*) >= 3)",
        )
        .bind(id_list(card_ids))
        .fetch_one(&self.db)
        .await?;
        Ok(rows.into_iter().map(|(id, ms)| (id, ms / 1000.0)).collect())
    }

    /// Every card in reach: its id and normalized front, with the card it
    /// was copied from (itself if it is no copy).
    async fn fronts(&self, access: &Access) -> Result<Vec<Front>> {
        // One row of JSON instead of a row per card: decoding rows one by
        // one is what costs time with tens of thousands of cards.
        let json: String = sqlx::query_scalar(
            concat!(
                "SELECT COALESCE(json_group_array(json_array(id, front, COALESCE(copy_of, id))), '[]')
                 FROM cards c WHERE user_id = ?1 AND ",
                crate::service::card_in!("c.id", "2")
            ),
        )
        .bind(access.user_id())
        .bind(access.scope_json())
        .fetch_one(&self.db)
        .await?;
        let rows: Vec<(i64, String, i64)> = serde_json::from_str(&json)
            .map_err(|e| {
                AppError::Internal(anyhow::anyhow!("card fronts: {e}"))
            })?;
        Ok(rows
            .into_iter()
            .map(|(id, front, family)| Front {
                id,
                text: normalize(&front),
                family,
            })
            .collect())
    }

    /// Cards whose front reads (almost) like `front`, other than `except`.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn similar_cards(
        &self,
        access: &Access,
        front: &str,
        except: Option<i64>,
    ) -> Result<Vec<Similar>> {
        let want = normalize(front);
        if want.is_empty() {
            return Ok(vec![]);
        }
        let mut hits: Vec<(f64, i64)> = self
            .fronts(access)
            .await?
            .into_iter()
            .filter(|f| Some(f.id) != except && near_duplicate(&want, &f.text))
            .map(|f| (similarity(&want, &f.text), f.id))
            .collect();
        hits.sort_by(|a, b| {
            b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal)
        });
        hits.truncate(3);
        let mut out = Vec::new();
        for (_, id) in hits {
            let front: String =
                sqlx::query_scalar("SELECT front FROM cards WHERE id = ?")
                    .bind(id)
                    .fetch_one(&self.db)
                    .await?;
            out.push(Similar { card_id: id, front });
        }
        Ok(out)
    }

    /// What the coach notices about one card.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn card_flags(
        &self,
        access: &Access,
        card: &Card,
    ) -> Result<Vec<Flag>> {
        let items = self.card_items(card).await?;
        let secs = self.answer_seconds(&[card.id]).await?;
        let dismissed = self.dismissals(&[card.id]).await?;
        let mut flags: Vec<Flag> = leech_flag(card, &items)
            .into_iter()
            .chain(split_flag(card, secs.get(&card.id).copied()))
            .collect();
        let me = normalize(&card.front);
        let fronts = self.fronts(access).await?;
        let family = fronts
            .iter()
            .find(|f| f.id == card.id)
            .map_or(card.id, |f| f.family);
        if let Some(other) = fronts
            .iter()
            .find(|f| f.family != family && near_duplicate(&me, &f.text))
        {
            flags.push(duplicate_flag(other.id));
        }
        flags.retain(|f| {
            back_again(
                f.kind,
                dismissed.get(&(card.id, f.kind)).copied(),
                lapses_for(card, &items, f),
            )
        });
        Ok(flags)
    }

    /// Only the leech flag, cheap enough for every studied card.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn leech_note(&self, card: &Card) -> Result<Option<Flag>> {
        let items = self.card_items(card).await?;
        let Some(flag) = leech_flag(card, &items) else { return Ok(None) };
        let dismissed = self.dismissals(&[card.id]).await?;
        let lapses = lapses_for(card, &items, &flag);
        Ok(back_again(
            Kind::Leech,
            dismissed.get(&(card.id, Kind::Leech)).copied(),
            lapses,
        )
        .then_some(flag))
    }

    /// Every flagged card in reach (carrying `tag`, or one nested under
    /// it, if given): leeches first, then the rest, newest problems first.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn attention(
        &self,
        access: &Access,
        tag: Option<&str>,
    ) -> Result<Vec<Attention>> {
        let reach: Option<HashSet<i64>> = self
            .reach(access, tag)
            .await?
            .map(|Json(ids)| ids.into_iter().collect());
        let in_scope =
            |card: i64| reach.as_ref().is_none_or(|ids| ids.contains(&card));

        let (candidates, secs) =
            self.lapse_candidates(access, &in_scope).await?;

        // Each flag with the lapse count it is judged by.
        type Flagged = (Option<Card>, Vec<(Flag, i64)>);
        let mut found: HashMap<i64, Flagged> = HashMap::new();
        for card in candidates {
            let items = self.card_items(&card).await?;
            let flags: Vec<(Flag, i64)> = leech_flag(&card, &items)
                .into_iter()
                .chain(split_flag(&card, secs.get(&card.id).copied()))
                .map(|f| {
                    let lapses = lapses_for(&card, &items, &f);
                    (f, lapses)
                })
                .collect();
            if !flags.is_empty() {
                found.insert(card.id, (Some(card), flags));
            }
        }
        let fronts = self.fronts(access).await?;
        for (id, flag) in duplicate_flags(&fronts, &in_scope) {
            found.entry(id).or_insert((None, vec![])).1.push((flag, 0));
        }

        let all_ids: Vec<i64> = found.keys().copied().collect();
        let dismissed = self.dismissals(&all_ids).await?;
        let mut out = Vec::new();
        for (id, (card, flags)) in found {
            let flags: Vec<Flag> = flags
                .into_iter()
                .filter(|(f, lapses)| {
                    back_again(
                        f.kind,
                        dismissed.get(&(id, f.kind)).copied(),
                        *lapses,
                    )
                })
                .map(|(f, _)| f)
                .collect();
            if flags.is_empty() {
                continue;
            }
            let card = match card {
                Some(c) => c,
                None => match self.card(access, id).await {
                    Ok(c) if !c.suspended => c,
                    _ => continue,
                },
            };
            out.push(Attention { card, flags });
        }
        out.sort_by_key(|a| {
            (
                !a.flags.iter().any(|f| f.kind == Kind::Leech),
                std::cmp::Reverse(a.card.lapses),
                std::cmp::Reverse(a.card.id),
            )
        });
        Ok(out)
    }

    /// Cards forgotten often enough to maybe earn a leech or split flag,
    /// with the average thinking time of each card considered. First only
    /// what the rules need (as one row of JSON, which is much quicker to
    /// read than a row per card), then whole cards only for those that may
    /// get a flag.
    async fn lapse_candidates(
        &self,
        access: &Access,
        in_scope: &(impl Fn(i64) -> bool + Sync),
    ) -> Result<(Vec<Card>, HashMap<i64, f64>)> {
        let light: String = sqlx::query_scalar(
            "SELECT COALESCE(json_group_array(json_array(id, lapses, cloze,
                CASE WHEN lapses >= ? AND cloze = 0 THEN back END)), '[]')
             FROM cards WHERE user_id = ? AND suspended = 0
             AND (lapses >= ? OR (cloze = 1 AND EXISTS
                 (SELECT 1 FROM card_items i WHERE i.card_id = cards.id AND i.lapses >= ?)))",
        )
        .bind(SPLIT_LAPSES)
        .bind(access.user_id())
        .bind(SLOW_LAPSES.min(SPLIT_LAPSES))
        .bind(LEECH_LAPSES)
        .fetch_one(&self.db)
        .await?;
        let light: Vec<(i64, i64, i64, Option<String>)> =
            serde_json::from_str(&light).map_err(|e| {
                AppError::Internal(anyhow::anyhow!("coach candidates: {e}"))
            })?;
        let light: Vec<_> =
            light.into_iter().filter(|c| in_scope(c.0)).collect();
        let ids: Vec<i64> = light.iter().map(|c| c.0).collect();
        let secs = self.answer_seconds(&ids).await?;
        let maybe: Vec<i64> = light
            .iter()
            .filter(|(id, lapses, cloze, back)| {
                *lapses >= LEECH_LAPSES
                    || *cloze == 1
                    || back.as_deref().is_some_and(|b| list_items(b) >= 2)
                    || secs.get(id).is_some_and(|s| *s >= SLOW_SECS)
            })
            .map(|c| c.0)
            .collect();
        // Safe: CARD_JSON is a constant column list.
        let Json(candidates): Json<Vec<Card>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT json_group_array({CARD_JSON}) FROM cards WHERE id IN (SELECT value FROM json_each(?))"
        )))
        .bind(id_list(&maybe))
        .fetch_one(&self.db)
        .await?;

        Ok((candidates, secs))
    }

    /// "Keep as is": hide the flag until the card slips a few more times
    /// (a duplicate stays hidden).
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the card isn't the user's or is out of the token's reach.
    /// - `Internal` if the database fails.
    pub async fn dismiss_flag(
        &self,
        access: &Access,
        card_id: i64,
        kind: Kind,
    ) -> Result<()> {
        access.require_write()?;
        let card = self.card(access, card_id).await?;
        let items = self.card_items(&card).await?;
        let lapses = if card.cloze {
            items.iter().map(|i| i.lapses).max().unwrap_or(0)
        } else {
            card.lapses
        };
        sqlx::query(
            "INSERT INTO coach_dismissals (card_id, kind, lapses, created_at) VALUES (?, ?, ?, ?)
             ON CONFLICT (card_id, kind) DO UPDATE SET lapses = excluded.lapses, created_at = excluded.created_at",
        )
        .bind(card.id)
        .bind(kind.as_str())
        .bind(lapses)
        .bind(now())
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Replace a card by one card per item of its back: the same front, each
    /// item as a back, fresh progress. The original is deleted, or kept and
    /// suspended. Returns the new cards.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the card isn't the user's or is out of the token's reach.
    /// - `BadRequest` if fewer than two cards are given or one has no front.
    /// - `Internal` if the database fails.
    pub async fn split_card(
        &self,
        access: &Access,
        card_id: i64,
        cards: Vec<(String, String)>,
        keep_original: bool,
    ) -> Result<Vec<Card>> {
        access.require_write()?;
        let card = self.card(access, card_id).await?;
        let cards: Vec<(String, String)> = cards
            .into_iter()
            .filter(|(f, b)| !f.trim().is_empty() || !b.trim().is_empty())
            .collect();
        if cards.len() < 2 {
            return Err(AppError::bad("a split needs at least two cards"));
        }
        if cards.iter().any(|(f, _)| f.trim().is_empty()) {
            return Err(AppError::bad("every new card needs a front"));
        }
        let mut out = Vec::new();
        for (front, back) in &cards {
            out.push(
                self.create_card(
                    access,
                    crate::service::NewCard {
                        tags: card.tags.clone(),
                        ..crate::service::NewCard::new(front, back)
                    },
                )
                .await?,
            );
        }
        if keep_original {
            self.set_suspended(access, card.id, true).await?;
        } else {
            self.delete_card(access, card.id).await?;
        }
        Ok(out)
    }
}

fn duplicate_flag(other: i64) -> Flag {
    Flag {
        kind: Kind::Duplicate,
        reason: "Another question is (almost) the same. Questions this alike get mixed up; learn one well first, or make them clearly different.".into(),
        item: None,
        other_card: Some(other),
    }
}

/// The lapse count a flag is judged by: the flagged item's, or the card's.
fn lapses_for(card: &Card, items: &[cloze::CardItem], flag: &Flag) -> i64 {
    match flag.item.and_then(|n| items.get(n)) {
        Some(i) => i.lapses,
        None => card.lapses,
    }
}

/// Near-duplicate fronts: the same words. Copies of one card (shared or
/// imported twice) are one family, not duplicates. Gives each card in scope its flag.
fn duplicate_flags(
    fronts: &[Front],
    in_scope: &impl Fn(i64) -> bool,
) -> Vec<(i64, Flag)> {
    let mut by_text: HashMap<&str, Vec<&Front>> = HashMap::new();
    for f in fronts.iter().filter(|f| !f.text.is_empty()) {
        by_text.entry(f.text.as_str()).or_default().push(f);
    }
    let mut out = Vec::new();
    for same in by_text.values() {
        for me in same.iter().filter(|f| in_scope(f.id)) {
            if let Some(other) = same.iter().find(|o| o.family != me.family) {
                out.push((me.id, duplicate_flag(other.id)));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_fronts() {
        assert_eq!(
            normalize("**What** is  the capital of France?"),
            "what is the capital of france"
        );
        assert_eq!(normalize("Hund"), normalize("hund!"));
    }

    #[test]
    fn near_duplicates() {
        let a = normalize("What is the capital of France?");
        let b = normalize("What's the capital of France?");
        assert!(near_duplicate(&a, &b));
        assert!(!near_duplicate(
            &a,
            &normalize("What is the capital of Spain?")
        ));
        // Short fronts only when equal.
        assert!(near_duplicate("hund", "hund"));
        assert!(!near_duplicate("hund", "hunde"));
    }

    #[test]
    fn leeches_need_lapses_and_a_short_memory() {
        assert!(is_leech(5, Some(10.0), CardState::Review));
        assert!(is_leech(6, None, CardState::Relearning));
        assert!(!is_leech(4, Some(10.0), CardState::Review));
        assert!(!is_leech(8, Some(400.0), CardState::Review));
        assert!(!is_leech(8, Some(1.0), CardState::New));
    }

    #[test]
    fn kept_flags_come_back_after_more_lapses() {
        assert!(back_again(Kind::Leech, None, 5));
        assert!(!back_again(Kind::Leech, Some(5), 7));
        assert!(back_again(Kind::Leech, Some(5), 8));
        assert!(!back_again(Kind::Duplicate, Some(0), 99));
    }

    #[test]
    fn hints_for_long_lists() {
        assert_eq!(write_hints("- a\n- b", false), [] as [String; 0]);
        assert_eq!(write_hints("- a\n- b\n- c", false).len(), 1);
        assert_eq!(write_hints("- a\n- b\n- c", true), [] as [String; 0]);
    }
}
