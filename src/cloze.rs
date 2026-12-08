//! Clozes. A card whose back marks parts to recall `{{like this}}` (words
//! in a sentence, whole list items, whole paragraphs or sections) is
//! learned part by part: the front asks, after the reveal you mark the
//! parts you remembered, and every part keeps its own FSRS memory (the
//! card's *items*). Everything on the back that is not marked stays and is
//! shown with the answer. The card's own scheduling fields always hold a
//! summary of its items (see [`summarize`]), so queues, counts and stats
//! work as for any other card.
//!
//! Clozes replaced multicards, whose backs were split into items as a list,
//! sections or parts ([`Split`]); those backs were written out with their
//! items marked (see [`mark`]), and the API still accepts the older way.

use std::cmp::Ordering;
use std::ops::Range;

use pulldown_cmark::{Event, HeadingLevel, Parser, Tag};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    App,
    auth::Access,
    error::{AppError, Result},
    format, markdown, num,
    scheduler::{self, CardSched, CardState, Clock, Rating},
    service::{AnswerResult, Card, save_answered_card},
};

/// Raised whenever splitting changes, so stored items are matched to the
/// backs again on the next start (see [`App::resync_clozes`]).
const SPLIT_VERSION: i64 = 2;

/// How a back is split into items: the parts it marks, or how multicards
/// were split before clozes (the API still takes those, and marks them).
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    sqlx::Type,
    schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "TEXT", rename_all = "lowercase")]
pub enum Split {
    /// The words you marked with `{{` and `}}`, inline or whole list
    /// items. Everything else on the back is shown, never asked.
    Marked,
    /// The items of the back's lists, numbered or not. Sub-items belong to
    /// their item.
    List,
    /// One item per heading, down to the next heading of the same level.
    Sections,
    /// The parts between `---` lines.
    Parts,
}

impl Split {
    pub const ALL: [Self; 4] =
        [Self::Marked, Self::List, Self::Sections, Self::Parts];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Marked => "marked",
            Self::List => "list",
            Self::Sections => "sections",
            Self::Parts => "parts",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// A piece of a cloze's back, in order: text shown as it is, or an
/// item to recall. Both are Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    Item(String),
}

/// The back split into pieces, if the split finds at least two items.
pub fn split(back: &str, how: Split) -> Option<Vec<Piece>> {
    let back = &markdown::tidy(back);
    let items = match how {
        Split::Marked => marks(back),
        Split::List => list_items(back),
        Split::Sections => sections(back),
        Split::Parts => parts(back),
    };
    // One marked part makes a cloze; a list, sections or parts split only
    // when there are at least two.
    let least = if how == Split::Marked { 1 } else { 2 };
    if items.len() < least {
        return None;
    }
    let mut pieces = Vec::new();
    let mut at = 0;
    for (range, text) in items {
        let gap = back[at..range.start].trim();
        if !gap.is_empty() {
            pieces.push(Piece::Text(gap.to_string()));
        }
        pieces.push(Piece::Item(text));
        at = range.end;
    }
    let rest = back[at..].trim();
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest.to_string()));
    }
    Some(pieces)
}

/// The items alone.
pub fn items(back: &str, how: Split) -> Option<Vec<String>> {
    split(back, how).map(|p| {
        p.into_iter()
            .filter_map(|p| match p {
                Piece::Item(t) => Some(t),
                Piece::Text(_) => None,
            })
            .collect()
    })
}

/// The back with the items of `how` marked `{{like this}}`, so it asks
/// the same items as a cloze: the way older multicards were split, written
/// out. Each item is marked where it stands (parts are written anew, their
/// `---` lines dropped); should that not ask the same
/// items again, the back is written anew, its texts as paragraphs and every
/// item a marked block. `None` when the back doesn't split this way.
pub fn mark(back: &str, how: Split) -> Option<String> {
    let src = markdown::tidy(back);
    let want: Vec<String> = items(&src, how)?.iter().map(|t| key(t)).collect();
    let asks_the_same = |b: &str| {
        items(b, Split::Marked).is_some_and(|got| {
            got.iter().map(|t| key(t)).collect::<Vec<_>>() == want
        })
    };
    if how == Split::Marked {
        return Some(src);
    }
    let spans: Vec<Range<usize>> = match how {
        Split::List => list_items(&src)
            .into_iter()
            .map(|(r, _)| item_body(&src, r))
            .collect(),
        Split::Sections => sections(&src),
        Split::Parts => parts(&src),
        Split::Marked => vec![],
    }
    .into_iter()
    .map(|(r, text)| {
        let lead = src[r.start..].len() - src[r.start..].trim_start().len();
        let start = r.start + lead;
        start..start + text.len()
    })
    .collect();
    let mut out = src.clone();
    for r in spans.iter().rev() {
        out.insert_str(r.end, "}}");
        out.insert_str(r.start, "{{");
    }
    // A `---` now starts a card's muted rest, so parts lose their rules.
    if how != Split::Parts && asks_the_same(&out) {
        return Some(out);
    }
    let anew = split(&src, how)?
        .into_iter()
        .map(|p| match p {
            Piece::Text(t) => t,
            Piece::Item(t) => format!("{{{{{t}}}}}"),
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    asks_the_same(&anew).then_some(anew)
}

/// A list item's own text in the source, without its marker: its range,
/// and the text as written there (trimmed, lines keeping their indent).
fn item_body(src: &str, range: Range<usize>) -> (Range<usize>, String) {
    let raw = &src[range.clone()];
    let digits = raw.bytes().take_while(u8::is_ascii_digit).count();
    let marker = if digits > 0 { digits + 1 } else { 1 };
    let start = range.start + marker.min(raw.len());
    let body = src[start..range.end].trim();
    (start..range.end, body.to_string())
}

/// The splits this back allows.
pub fn splits(back: &str) -> Vec<Split> {
    Split::ALL.into_iter().filter(|&k| split(back, k).is_some()).collect()
}

/// Every event of the back with its source range and how deep it sits: 0
/// for the blocks at the top, 1 for what they hold directly, and so on. An
/// end tag has the depth of its start.
fn walk(src: &str, mut f: impl FnMut(usize, &Event, Range<usize>)) {
    let mut depth = 0usize;
    for (event, range) in
        Parser::new_ext(src, markdown::options()).into_offset_iter()
    {
        match &event {
            Event::Start(_) => {
                f(depth, &event, range);
                depth += 1;
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                f(depth, &event, range);
            }
            _ => f(depth, &event, range),
        }
    }
}

/// The items of the lists at the top of the back, without their markers and
/// with their own lines unindented.
fn list_items(src: &str) -> Vec<(Range<usize>, String)> {
    let mut in_list = false;
    let mut out = Vec::new();
    walk(src, |depth, e, range| match (depth, e) {
        (0, Event::Start(tag)) => in_list = matches!(tag, Tag::List(_)),
        (1, Event::Start(Tag::Item)) if in_list => {
            let text = item_text(src, range.clone());
            if !text.is_empty() {
                out.push((range, text));
            }
        }
        _ => {}
    });
    out
}

/// A list item's text: the marker is dropped, and the lines after the first
/// lose the indent that put them inside the item.
fn item_text(src: &str, range: Range<usize>) -> String {
    let line_start = src[..range.start].rfind('\n').map_or(0, |i| i + 1);
    let col = src[line_start..range.start].chars().count();
    let raw = &src[range];
    // "-", "*", "+", or digits and "." or ")".
    let digits = raw.bytes().take_while(u8::is_ascii_digit).count();
    let marker = if digits > 0 { digits + 1 } else { 1 };
    let after = &raw[marker.min(raw.len())..];
    let gap = after.len() - after.trim_start_matches([' ', '\t']).len();
    let indent = col + marker + if (1..=4).contains(&gap) { gap } else { 1 };
    let mut lines = after.lines();
    let mut out = lines.next().unwrap_or("").trim().to_string();
    for line in lines {
        let lead = line.len() - line.trim_start_matches(' ').len();
        out.push('\n');
        out.push_str(&line[lead.min(indent)..]);
    }
    out.trim().to_string()
}

/// The segments marked `{{like this}}`, with their braces' range and the
/// words inside. Braces in code are code; an empty mark, an unclosed one or
/// one running across a blank line is left as text.
pub fn marks(src: &str) -> Vec<(Range<usize>, String)> {
    // Most backs mark nothing: they skip the Markdown parse below, which
    // pages that check every card's splits (Home, Stats) would pay for.
    if !src.contains("{{") {
        return Vec::new();
    }
    let mut code: Vec<Range<usize>> = Vec::new();
    walk(src, |_, e, range| {
        if matches!(e, Event::Code(_) | Event::Start(Tag::CodeBlock(_))) {
            code.push(range);
        }
    });
    let in_code = |at: usize| code.iter().any(|r| r.contains(&at));
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(open) =
        src.get(at..).and_then(|rest| rest.find("{{")).map(|i| at + i)
    {
        let Some(close) = src
            .get(open + 2..)
            .and_then(|rest| rest.find("}}"))
            .map(|i| open + 2 + i)
        else {
            break;
        };
        let inner = src.get(open + 2..close).unwrap_or("");
        if in_code(open) {
            at = open + 2;
            continue;
        }
        let blocks = inner.contains("\n\n");
        if inner.contains("{{")
            || inner.trim().is_empty()
            || (blocks && !fills_lines(src, open, close + 2))
        {
            at = open + 2;
            continue;
        }
        out.push((open..close + 2, inner.trim().to_string()));
        at = close + 2;
    }
    out
}

/// A mark fills whole lines when only a list marker (or nothing) stands
/// before its `{{` and nothing after its `}}`. Only such a mark may run
/// across blank lines: it holds whole blocks (paragraphs, a section), while
/// a stray pair of braces in running text never swallows half the back.
fn fills_lines(src: &str, open: usize, close: usize) -> bool {
    let line_start = src[..open].rfind('\n').map_or(0, |i| i + 1);
    let before = src[line_start..open].trim();
    let digits = before.bytes().take_while(u8::is_ascii_digit).count();
    let marker = before.is_empty()
        || matches!(before, "-" | "*" | "+")
        || (digits > 0
            && digits + 1 == before.len()
            && before.ends_with(['.', ')']));
    let after = src[close..].split('\n').next().unwrap_or("");
    marker && after.trim().is_empty()
}

/// One item per heading of the highest level used at the top of the back,
/// each running to the next such heading.
fn sections(src: &str) -> Vec<(Range<usize>, String)> {
    let mut heads: Vec<(HeadingLevel, usize)> = Vec::new();
    walk(src, |depth, e, range| {
        if let (0, Event::Start(Tag::Heading { level, .. })) = (depth, e) {
            heads.push((*level, range.start));
        }
    });
    let Some(top) = heads.iter().map(|h| h.0).min() else { return vec![] };
    let starts: Vec<usize> =
        heads.iter().filter(|h| h.0 == top).map(|h| h.1).collect();
    starts
        .iter()
        .enumerate()
        .map(|(n, &s)| {
            let e = starts.get(n + 1).copied().unwrap_or(src.len());
            (s..e, src[s..e].trim().to_string())
        })
        .collect()
}

/// The parts between thematic breaks (`---`, `***`) at the top of the back.
fn parts(src: &str) -> Vec<(Range<usize>, String)> {
    let mut rules: Vec<Range<usize>> = Vec::new();
    walk(src, |depth, e, range| {
        if depth == 0 && matches!(e, Event::Rule) {
            rules.push(range);
        }
    });
    if rules.is_empty() {
        return vec![];
    }
    let mut out = Vec::new();
    let mut at = 0;
    for r in rules.iter().cloned().chain(std::iter::once(src.len()..src.len()))
    {
        // The rule after a part goes with it, so it isn't shown as text.
        let text = src[at..r.start].trim();
        if !text.is_empty() {
            out.push((at..r.end, text.to_string()));
        }
        at = r.end;
    }
    out
}

/// A short name for an item: its first line, without a heading's `#`s.
pub fn title(text: &str) -> &str {
    text.lines().next().unwrap_or("").trim_start_matches('#').trim()
}

/// Items match across edits by their words, ignoring case and spacing.
/// Which stored item each new item continues, as an index into `old`: an
/// item with the same words first, then the item at the same place when one
/// starts the way the other does. Each stored item is continued at most once;
/// `None` is a new item.
fn match_items(old: &[String], new: &[String]) -> Vec<Option<usize>> {
    let mut used = vec![false; old.len()];
    let mut pick: Vec<Option<usize>> = new
        .iter()
        .map(|k| {
            let n = old.iter().zip(&used).position(|(o, u)| !u && o == k)?;
            if let Some(u) = used.get_mut(n) {
                *u = true;
            }
            Some(n)
        })
        .collect();
    for ((pos, slot), k) in pick.iter_mut().enumerate().zip(new) {
        let (Some(o), Some(u)) = (old.get(pos), used.get_mut(pos)) else {
            continue;
        };
        let same_start = !k.is_empty()
            && !o.is_empty()
            && (o.starts_with(k.as_str()) || k.starts_with(o.as_str()));
        if slot.is_none() && !*u && same_start {
            *u = true;
            *slot = Some(pos);
        }
    }
    pick
}

fn key(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct CardItem {
    pub id: i64,
    pub card_id: i64,
    pub position: i64,
    pub text: String,
    pub state: CardState,
    pub step: i64,
    pub stability: Option<f64>,
    pub difficulty: Option<f64>,
    pub due: i64,
    pub last_review: Option<i64>,
    pub reps: i64,
    pub lapses: i64,
}

impl CardItem {
    pub const fn card_state(&self) -> CardState {
        self.state
    }

    pub fn sched(&self) -> CardSched {
        CardSched {
            state: self.card_state(),
            step: self.step,
            stability: self.stability.map(num::f64_f32),
            difficulty: self.difficulty.map(num::f64_f32),
            due: self.due,
            last_review: self.last_review,
            reps: self.reps,
            lapses: self.lapses,
        }
    }

    fn set(&mut self, s: &CardSched) {
        self.state = s.state;
        self.step = s.step;
        self.stability = s.stability.map(f64::from);
        self.difficulty = s.difficulty.map(f64::from);
        self.due = s.due;
        self.last_review = s.last_review;
        self.reps = s.reps;
        self.lapses = s.lapses;
    }

    /// Still being learned: new, learning or relearning.
    fn learning(&self) -> bool {
        self.card_state() != CardState::Review
    }
}

/// Which items a study turn asks for. A new card and a card in review ask
/// for the whole list. While (re)learning, only the items still being
/// learned that are due are asked; the others are shown as known. A card
/// shown early asks for the items that fall due first (items answered the
/// same way in one turn are due at the same moment).
pub fn asked(card: &Card, items: &[CardItem], now: i64) -> Vec<bool> {
    if matches!(card.card_state(), CardState::New | CardState::Review) {
        return vec![true; items.len()];
    }
    let Some(first) =
        items.iter().filter(|i| i.learning()).map(|i| i.due).min()
    else {
        return vec![true; items.len()];
    };
    let until = now.max(first + 60);
    items.iter().map(|i| i.learning() && i.due <= until).collect()
}

/// The card's scheduling fields for its items: due when the first item is,
/// (re)learning while any item is, and as strong as its weakest item.
/// Reviews, lapses and the last review stay the card's own.
fn summarize(items: &[CardItem], card: &CardSched) -> CardSched {
    let mut out = card.clone();
    out.step = 0;
    if items.iter().all(|i| i.card_state() == CardState::New) {
        out.state = CardState::New;
        out.stability = None;
        out.difficulty = None;
        out.due = 0;
        return out;
    }
    let learning: Vec<&CardItem> =
        items.iter().filter(|i| i.learning()).collect();
    out.state = if learning.is_empty() {
        CardState::Review
    } else if learning.iter().any(|i| i.card_state() == CardState::Relearning) {
        CardState::Relearning
    } else {
        CardState::Learning
    };
    let pool =
        if learning.is_empty() { items.iter().collect() } else { learning };
    out.due = pool.iter().map(|i| i.due).min().unwrap_or(0);
    let weakest =
        items.iter().filter(|i| i.stability.is_some()).min_by(|a, b| {
            a.stability.partial_cmp(&b.stability).unwrap_or(Ordering::Equal)
        });
    out.stability = weakest.and_then(|i| i.stability).map(num::f64_f32);
    out.difficulty = weakest.and_then(|i| i.difficulty).map(num::f64_f32);
    out
}

/// What was missed in a list answer.
pub enum Missed {
    /// Every asked item ("Again" on a list card).
    All,
    /// Positions in the list, from 0.
    These(Vec<usize>),
}

impl App {
    /// A list card's items in list order (empty for other cards). The caller
    /// has already checked that the card is visible.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn card_items(&self, card: &Card) -> Result<Vec<CardItem>> {
        if !card.cloze {
            return Ok(vec![]);
        }
        Ok(sqlx::query_as(
            "SELECT * FROM card_items WHERE card_id = ? ORDER BY position, id",
        )
        .bind(card.id)
        .fetch_all(&self.db)
        .await?)
    }

    /// Match the card's items to the parts its back marks, or drop them
    /// when it marks none (a plain card). Items whose words stay the same
    /// keep their memory, and so does an item that only gained or lost
    /// words at its end; a studied card that becomes a cloze starts every
    /// item from its memory.
    pub(crate) async fn sync_items(&self, card: &Card) -> Result<()> {
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        let cloze = card.type_id.is_none()
            && match_items_to_back(&mut tx, card.id, &card.back, &card.sched())
                .await?;
        sqlx::query("UPDATE cards SET cloze = ? WHERE id = ?")
            .bind(cloze)
            .bind(card.id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Record a list answer: missed items count as Again, the other asked
    /// items as Good, each on its own memory. The review log gets one row
    /// for the card (Again if anything was missed) plus one per item.
    pub(crate) async fn answer_items(
        &self,
        access: &Access,
        card: &Card,
        missed: Missed,
        duration_ms: Option<i64>,
    ) -> Result<AnswerResult> {
        let mut items = self.card_items(card).await?;
        if items.is_empty() {
            return Err(AppError::bad("this cloze has no parts"));
        }
        let clock = access.user.clock();
        let asked = asked(card, &items, clock.now);
        let missed = missed_flags(&asked, missed)?;
        let deck = self.deck(access, card.deck_id).await?;
        let cfg = self.sched_config(access, &deck).await?;
        let fsrs =
            scheduler::fsrs_for(&self.deck_params(access, deck.id).await?)?;
        let before_items = serde_json::to_string(&items).ok();
        let item_logs =
            rate_items(&fsrs, &cfg, &mut items, &asked, &missed, &clock)?;

        let before = card.sched();
        let n_asked = num::usize_i64(asked.iter().filter(|a| **a).count());
        let n_missed = num::usize_i64(missed.iter().filter(|m| **m).count());
        let c = answered_card(&items, &before, n_missed > 0, clock.now);
        let elapsed_days = before
            .last_review
            .map_or(0, |last| clock.days_between(last, clock.now).max(0));
        let interval_secs = (c.due - clock.now).max(0);

        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        save_answered_card(&mut tx, access, card, &c, clock.now).await?;
        for (item, _) in items.iter().zip(&asked).filter(|(_, a)| **a) {
            save_item(&mut tx, item).await?;
        }
        let rating = if n_missed > 0 { Rating::Again } else { Rating::Good };
        let log_id: i64 = sqlx::query_scalar(
            "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before,
                elapsed_days, scheduled_secs, stability, difficulty, duration_ms, source, prev_card,
                items_asked, items_recalled, prev_items)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(access.user_id())
        .bind(card.id)
        .bind(card.deck_id)
        .bind(rating as i64)
        .bind(clock.now)
        .bind(card.state)
        .bind(elapsed_days)
        .bind(interval_secs)
        .bind(c.stability.map(f64::from))
        .bind(c.difficulty.map(f64::from))
        .bind(duration_ms.map(|d| d.clamp(0, 3_600_000)))
        .bind(access.source())
        .bind(serde_json::to_string(&before).ok())
        .bind(n_asked)
        .bind(n_asked - n_missed)
        .bind(before_items)
        .fetch_one(&mut *tx)
        .await?;
        log_item_reviews(&mut tx, log_id, &item_logs, clock.now).await?;
        tx.commit().await?;

        let interval = if c.state == CardState::Review {
            format::days(clock.days_between(clock.now, c.due).max(1))
        } else {
            format::interval(interval_secs)
        };
        Ok(AnswerResult {
            card: self.card(access, card.id).await?,
            interval_secs,
            interval,
        })
    }

    /// Match every cloze's items to its back again, once after an update
    /// that changed which parts a back marks (`SPLIT_VERSION`). Items keep
    /// their memory (see [`App::sync_items`]).
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn resync_clozes(&self) -> Result<()> {
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&self.db)
            .await?;
        if version >= SPLIT_VERSION {
            return Ok(());
        }
        let cards: Vec<Card> = sqlx::query_as(
            "SELECT * FROM cards WHERE cloze = 1 OR instr(back, '{{') > 0",
        )
        .fetch_all(&self.db)
        .await?;
        for card in &cards {
            if let Err(e) = self.sync_items(card).await {
                tracing::warn!(
                    "card {}: could not match its items again: {e}",
                    card.id
                );
            }
        }
        // Safe: SPLIT_VERSION is a constant.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {SPLIT_VERSION}"
        )))
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Put items back as they were before an answer (undo).
    pub(crate) async fn restore_items(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        card_id: i64,
        prev_items: &str,
    ) -> Result<()> {
        let items: Vec<CardItem> =
            serde_json::from_str(prev_items).map_err(|e| {
                AppError::Internal(anyhow::anyhow!(
                    "card {card_id} has broken item snapshots: {e}"
                ))
            })?;
        for i in items {
            sqlx::query(
                "UPDATE card_items SET state = ?, step = ?, stability = ?, difficulty = ?, due = ?,
                    last_review = ?, reps = ?, lapses = ? WHERE id = ? AND card_id = ?",
            )
            .bind(i.state)
            .bind(i.step)
            .bind(i.stability)
            .bind(i.difficulty)
            .bind(i.due)
            .bind(i.last_review)
            .bind(i.reps)
            .bind(i.lapses)
            .bind(i.id)
            .bind(card_id)
            .execute(&mut **tx)
            .await?;
        }
        Ok(())
    }
}

/// Match a card's items to the parts its back marks, in one transaction:
/// stored items continue by their words (see `match_items`), new parts
/// start from the card's memory when it has no items yet (else as new),
/// and items no longer marked are dropped. The card's scheduling fields
/// become the items' summary. Returns whether the back marks anything; if
/// not, the card has no items left and its fields are as they were.
async fn match_items_to_back(
    tx: &mut Tx<'_>,
    card_id: i64,
    back: &str,
    card: &CardSched,
) -> Result<bool> {
    let texts = items(back, Split::Marked).unwrap_or_default();
    let old: Vec<CardItem> = sqlx::query_as(
        "SELECT * FROM card_items WHERE card_id = ? ORDER BY position, id",
    )
    .bind(card_id)
    .fetch_all(&mut **tx)
    .await?;
    if texts.is_empty() {
        sqlx::query("DELETE FROM card_items WHERE card_id = ?")
            .bind(card_id)
            .execute(&mut **tx)
            .await?;
        return Ok(false);
    }
    let first_time = old.is_empty();
    let keys: Vec<String> = texts.iter().map(|t| key(t)).collect();
    let old_keys: Vec<String> = old.iter().map(|o| key(&o.text)).collect();
    let pick = match_items(&old_keys, &keys);
    for (n, item) in old.iter().enumerate() {
        if !pick.contains(&Some(n)) {
            sqlx::query("DELETE FROM card_items WHERE id = ?")
                .bind(item.id)
                .execute(&mut **tx)
                .await?;
        }
    }
    for (pos, (text, picked)) in texts.iter().zip(&pick).enumerate() {
        if let Some(item) = picked.and_then(|n| old.get(n)) {
            sqlx::query(
                "UPDATE card_items SET position = ?, text = ? WHERE id = ?",
            )
            .bind(num::usize_i64(pos))
            .bind(text)
            .bind(item.id)
            .execute(&mut **tx)
            .await?;
        } else {
            let s =
                if first_time { card.clone() } else { CardSched::new_card() };
            insert_item(tx, card_id, num::usize_i64(pos), text, &s).await?;
        }
    }
    let items: Vec<CardItem> = sqlx::query_as(
        "SELECT * FROM card_items WHERE card_id = ? ORDER BY position, id",
    )
    .bind(card_id)
    .fetch_all(&mut **tx)
    .await?;
    let s = summarize(&items, card);
    sqlx::query(
        "UPDATE cards SET state = ?, step = ?, stability = ?, difficulty = ?, due = ? WHERE id = ?",
    )
    .bind(s.state as i64)
    .bind(s.step)
    .bind(s.stability.map(f64::from))
    .bind(s.difficulty.map(f64::from))
    .bind(s.due)
    .bind(card_id)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}

/// The last migration before clozes: `cards.multi` still says how each
/// multicard's back was split.
pub const BEFORE_CLOZES: i64 = 23;

/// A card as it was stored before clozes.
#[derive(sqlx::FromRow)]
struct OldCard {
    id: i64,
    back: String,
    multi: Option<String>,
    state: CardState,
    step: i64,
    stability: Option<f64>,
    difficulty: Option<f64>,
    due: i64,
    last_review: Option<i64>,
    reps: i64,
    lapses: i64,
}

/// Every multicard becomes a cloze: its back is written with its items
/// marked (see [`mark`]), and its items, matched by their words, keep
/// their memory and their review history. A plain card whose back already
/// marks parts becomes a cloze too, every part starting from the card's
/// memory. Runs once, between the migrations before clozes and the one
/// that drops `cards.multi`; a back that can't be written as a cloze any
/// more (its items no longer split) is left a plain card, and said so.
///
/// # Errors
///
/// `Internal` if the database fails.
pub async fn write_multicards_as_clozes(db: &sqlx::SqlitePool) -> Result<()> {
    let has_multi: bool = sqlx::query_scalar(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('cards') WHERE name = 'multi'",
    )
    .fetch_one(db)
    .await?;
    if !has_multi {
        return Ok(());
    }
    let cards: Vec<OldCard> = sqlx::query_as(
        "SELECT id, back, multi, state, step, stability, difficulty, due, last_review, reps, lapses
         FROM cards WHERE multi IS NOT NULL OR instr(back, '{{') > 0",
    )
    .fetch_all(db)
    .await?;
    for c in cards {
        let back = match c.multi.as_deref().map(Split::parse) {
            None => markdown::tidy(&c.back),
            Some(Some(how)) => mark(&c.back, how).unwrap_or_else(|| {
                tracing::warn!(
                    "card {}: its back no longer splits as {how:?}; it stays a plain card",
                    c.id
                );
                c.back.clone()
            }),
            Some(None) => {
                tracing::warn!("card {}: unknown split {:?}", c.id, c.multi);
                c.back.clone()
            }
        };
        let sched = CardSched {
            state: c.state,
            step: c.step,
            stability: c.stability.map(num::f64_f32),
            difficulty: c.difficulty.map(num::f64_f32),
            due: c.due,
            last_review: c.last_review,
            reps: c.reps,
            lapses: c.lapses,
        };
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
        let cloze = match_items_to_back(&mut tx, c.id, &back, &sched).await?;
        sqlx::query("UPDATE cards SET back = ?, multi = ? WHERE id = ?")
            .bind(if cloze { &back } else { &c.back })
            .bind(cloze.then_some("marked"))
            .bind(c.id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    Ok(())
}

pub fn no_items(how: Split) -> AppError {
    let what = match how {
        Split::Marked => "a part marked {{like this}}",
        Split::List => "two list items",
        Split::Sections => "two sections with headings",
        Split::Parts => "two parts between --- lines",
    };
    AppError::bad(format!("a cloze this way needs at least {what} on the back"))
}

/// The back as a cloze split `how`, for callers that still say how a
/// multicard splits (`multi` in the API): marked parts must be there, and
/// a list, sections or parts are marked (see [`mark`]).
///
/// # Errors
///
/// `BadRequest` if the back doesn't split that way.
pub fn as_cloze(back: &str, how: Split) -> Result<String> {
    mark(back, how).ok_or_else(|| no_items(how))
}

/// The back with its marks taken out, the words left in place: a plain
/// card again.
pub fn unmark(back: &str) -> String {
    let src = markdown::tidy(back);
    let mut out = src.clone();
    for (r, _) in marks(&src).iter().rev() {
        let inner = src.get(r.start + 2..r.end - 2).unwrap_or("");
        out.replace_range(r.clone(), inner);
    }
    out
}

/// Items as the MCP API shows them: numbered from 1, with recall chances,
/// and for a study turn whether each one is asked.
pub fn items_json(
    items: &[CardItem],
    asked: Option<&[bool]>,
    clock: &Clock,
    decay: f32,
) -> Vec<Value> {
    items
        .iter()
        .enumerate()
        .map(|(n, i)| {
            let mut v = json!({
                "number": n + 1,
                "text": i.text,
                "state": i.card_state().as_str(),
                "retrievability": scheduler::retrievability(&i.sched(), decay, clock)
                    .map(|r| (f64::from(r) * 1000.0).round() / 1000.0),
            });
            if let (Some(a), Some(o)) = (asked.and_then(|a| a.get(n)), v.as_object_mut()) {
                o.insert("asked".into(), json!(a));
            }
            v
        })
        .collect()
}

/// The card's schedule after an answer to its items: the items' summary,
/// one more rep, and a lapse when a learned card missed anything.
fn answered_card(
    items: &[CardItem],
    before: &CardSched,
    missed_any: bool,
    now: i64,
) -> CardSched {
    let mut c = summarize(items, before);
    c.last_review = Some(now);
    c.reps = before.reps + 1;
    if missed_any && before.state == CardState::Review {
        c.lapses += 1;
    }
    c
}

/// Answers each asked item on its own memory: Again if missed, else Good.
/// Returns (item, rating, state before) for the log.
fn rate_items(
    fsrs: &fsrs::FSRS,
    cfg: &scheduler::SchedConfig,
    items: &mut [CardItem],
    asked: &[bool],
    missed: &[bool],
    clock: &Clock,
) -> Result<Vec<(i64, Rating, CardState)>> {
    let mut logs = Vec::new();
    for ((item, _), &was_missed) in
        items.iter_mut().zip(asked).zip(missed).filter(|((_, a), _)| **a)
    {
        let rating = if was_missed { Rating::Again } else { Rating::Good };
        let out = scheduler::answer(
            fsrs,
            cfg,
            item.id,
            &item.sched(),
            rating,
            clock,
        )?;
        logs.push((item.id, rating, item.state));
        item.set(&out.card);
    }
    Ok(logs)
}

type Tx<'a> = sqlx::Transaction<'a, sqlx::Sqlite>;

/// Which asked items were missed. `These` names positions, and naming one
/// that wasn't asked is an error.
fn missed_flags(asked: &[bool], missed: Missed) -> Result<Vec<bool>> {
    match missed {
        Missed::All => Ok(asked.to_vec()),
        Missed::These(positions) => {
            let mut m = vec![false; asked.len()];
            for p in positions {
                match (asked.get(p), m.get_mut(p)) {
                    (Some(true), Some(slot)) => *slot = true,
                    _ => {
                        return Err(AppError::bad(format!(
                            "item {} was not asked this time",
                            p + 1
                        )));
                    }
                }
            }
            Ok(m)
        }
    }
}

async fn insert_item(
    tx: &mut Tx<'_>,
    card_id: i64,
    position: i64,
    text: &str,
    s: &CardSched,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO card_items (card_id, position, text, state, step, stability, difficulty,
            due, last_review, reps, lapses)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(card_id)
    .bind(position)
    .bind(text)
    .bind(s.state)
    .bind(s.step)
    .bind(s.stability.map(f64::from))
    .bind(s.difficulty.map(f64::from))
    .bind(s.due)
    .bind(s.last_review)
    .bind(s.reps)
    .bind(s.lapses)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn save_item(tx: &mut Tx<'_>, item: &CardItem) -> Result<()> {
    sqlx::query(
        "UPDATE card_items SET state = ?, step = ?, stability = ?, difficulty = ?, due = ?,
            last_review = ?, reps = ?, lapses = ? WHERE id = ?",
    )
    .bind(item.state)
    .bind(item.step)
    .bind(item.stability)
    .bind(item.difficulty)
    .bind(item.due)
    .bind(item.last_review)
    .bind(item.reps)
    .bind(item.lapses)
    .bind(item.id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// One row per asked item, under the card's review: (item, rating, state
/// before).
async fn log_item_reviews(
    tx: &mut Tx<'_>,
    log_id: i64,
    logs: &[(i64, Rating, CardState)],
    now: i64,
) -> Result<()> {
    for &(item_id, rating, state_before) in logs {
        sqlx::query(
            "INSERT INTO item_review_log (review_log_id, item_id, rating, state_before, reviewed_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(log_id)
        .bind(item_id)
        .bind(rating as i64)
        .bind(state_before)
        .bind(now)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_keep_their_memory_by_words_then_by_place() {
        let v = |xs: &[&str]| {
            xs.iter().map(|x| (*x).to_string()).collect::<Vec<_>>()
        };
        // Moved items keep theirs; a reworded item at its old place keeps its own.
        assert_eq!(
            match_items(&v(&["a", "b", "c"]), &v(&["c", "a"])),
            [Some(2), Some(0)]
        );
        assert_eq!(
            match_items(&v(&["paris", "rome"]), &v(&["paris", "rome italy"])),
            [Some(0), Some(1)]
        );
        // A new item is new, and no stored item is continued twice.
        assert_eq!(
            match_items(&v(&["a"]), &v(&["a", "a", "z"])),
            [Some(0), None, None]
        );
        assert_eq!(match_items(&[], &v(&["x"])), [None]);
    }

    fn texts(back: &str, how: Split) -> Vec<String> {
        items(back, how).unwrap_or_default()
    }

    #[test]
    fn finds_list_items() {
        let back =
            "Cohen says:\r\n1. One\r\n2) Two\r\n   still two\r\n\r\n3. Three";
        assert_eq!(
            texts(back, Split::List),
            ["One", "Two\nstill two", "Three"]
        );
        assert_eq!(
            texts("- a\n- b\n  - b1\n  - b2", Split::List),
            ["a", "b\n- b1\n- b2"]
        );
        assert!(split("1. Only one", Split::List).is_none());
        assert!(split("2026. was a year\nno list", Split::List).is_none());
        assert!(split("1.5 is a number\n2.5 too", Split::List).is_none());
        // A list inside a quote is text.
        assert!(split("> - a\n> - b", Split::List).is_none());
    }

    #[test]
    fn keeps_what_is_not_an_item() {
        let back = "will\n    - decisions made now: I'll give you a hand.\n    - guesses: I think I'll make it.\n\n\
            be going to\n    - intentions: We're going to have a barbecue.\n\n\
            ⚠️ Remark: will is for spontaneous decisions.\nOther future forms: the present simple.";
        let pieces = split(back, Split::List).unwrap();
        assert_eq!(
            pieces,
            [
                Piece::Text("will".into()),
                Piece::Item("decisions made now: I'll give you a hand.".into()),
                Piece::Item("guesses: I think I'll make it.".into()),
                Piece::Text("be going to".into()),
                Piece::Item("intentions: We're going to have a barbecue.".into()),
                Piece::Text(
                    "⚠️ Remark: will is for spontaneous decisions.\nOther future forms: the present simple.".into()
                ),
            ]
        );
    }

    #[test]
    fn finds_sections_and_parts() {
        let back =
            "Intro\n\n## will\nnow\n### detail\nx\n\n## going to\nplanned";
        assert_eq!(
            split(back, Split::Sections).unwrap(),
            [
                Piece::Text("Intro".into()),
                Piece::Item("## will\nnow\n### detail\nx".into()),
                Piece::Item("## going to\nplanned".into()),
            ]
        );
        assert!(split("# only one\ntext", Split::Sections).is_none());
        let back = "one\n\n---\n\ntwo\nlines\n\n***\n\nthree";
        assert_eq!(texts(back, Split::Parts), ["one", "two\nlines", "three"]);
        assert!(
            split(back, Split::Parts)
                .unwrap()
                .iter()
                .all(|p| matches!(p, Piece::Item(_)))
        );
        // Text right above --- is a heading, not a part.
        assert!(split("one\n---\ntwo", Split::Parts).is_none());
        assert_eq!(splits("- a\n- b"), [Split::List]);
    }

    #[test]
    fn finds_marked_segments_inline_and_in_lists() {
        assert_eq!(
            texts("Both {{good}} and {{ bad }}.", Split::Marked),
            ["good", "bad"]
        );
        assert_eq!(
            texts(
                "- {{an action in progress}}\n- {{a temporary situation}}, mostly",
                Split::Marked
            ),
            ["an action in progress", "a temporary situation"]
        );
        // Text around the segments stays, in place.
        assert_eq!(
            split("Both {{good}} and {{bad}}.", Split::Marked).unwrap(),
            [
                Piece::Text("Both".into()),
                Piece::Item("good".into()),
                Piece::Text("and".into()),
                Piece::Item("bad".into()),
                Piece::Text(".".into()),
            ]
        );
    }

    #[test]
    fn marks_skip_code_and_broken_braces() {
        // Braces in code are code, an empty or unclosed mark is text, and a
        // mark in running text never runs across a blank line.
        assert_eq!(texts("`{{a}}` and {{b}}", Split::Marked), ["b"]);
        assert_eq!(texts("```\n{{a}}\n```\n{{b}}", Split::Marked), ["b"]);
        assert_eq!(texts("{{}} {{ }} {{a}}", Split::Marked), ["a"]);
        assert_eq!(texts("{{a}} {{b", Split::Marked), ["a"]);
        assert_eq!(texts("{{a\n\nb}} {{c}}", Split::Marked), ["c"]);
        assert!(split("`{{a}}` and {{}}", Split::Marked).is_none());
        assert_eq!(texts("{{a}}{{b}}", Split::Marked), ["a", "b"]);
        // Marked comes first: it is what you meant when you marked words.
        assert_eq!(splits("- {{a}}\n- {{b}}"), [Split::Marked, Split::List]);
    }

    /// Kolja's own list cards, as they are.
    const LISTS: [&str; 6] = [
        "- To perform the tricks of a juggler; \n- to handle or deal with usually several things at one time",
        "- Key terms in textbooks. \n- Headings\n\n*Not* for emphasis in running text.",
        "Tell stories: \n- ballad, \n- epic. \n\nExpress feelings: \n- sonnet, \n- ode.",
        "1. the **duration** of an activity: *I've been learning.*\n2. a repeated effort\n3. an activity that **may not be finished**: *Who's been drinking?*\n  Compare: *Who's drunk?* (it's all gone)\n\nCommon with *wait, rain, work*",
        "1. Activities happening *now*.\n1. Mild surprise or irritation.\n1. Conversational simple future",
        "Verbs that convey:\n1. Cognition \"Verbs of the mind\"\n2. Relation\n3. A use of the senses\n\n*Static verbs* don't usually take the progressive.",
    ];

    fn keys(back: &str, how: Split) -> Vec<String> {
        texts(back, how).iter().map(|t| key(t)).collect()
    }

    #[test]
    fn lists_become_marked_items() {
        assert_eq!(
            mark("- a\n- b c\n\nAfter.", Split::List).unwrap(),
            "- {{a}}\n- {{b c}}\n\nAfter."
        );
        assert_eq!(
            mark("1. a\n2. b\n   - sub", Split::List).unwrap(),
            "1. {{a}}\n2. {{b\n   - sub}}"
        );
        for back in LISTS {
            let marked = mark(back, Split::List).unwrap();
            assert_eq!(keys(&marked, Split::Marked), keys(back, Split::List));
            // The words around the items stay as they were.
            assert_eq!(marked.replace("{{", "").replace("}}", ""), back.trim());
        }
        // A loose list's items hold paragraphs.
        let loose = "- a\n\n  more a\n\n- b";
        assert_eq!(
            keys(&mark(loose, Split::List).unwrap(), Split::Marked),
            keys(loose, Split::List)
        );
    }

    #[test]
    fn sections_and_parts_become_marked_blocks() {
        let back = "Intro\n\n## One\n\nfirst\n\n## Two\nsecond";
        assert_eq!(
            mark(back, Split::Sections).unwrap(),
            "Intro\n\n{{## One\n\nfirst}}\n\n{{## Two\nsecond}}"
        );
        let back = "first\n\n---\n\nsecond\n\nmore";
        assert_eq!(
            mark(back, Split::Parts).unwrap(),
            "{{first}}\n\n{{second\n\nmore}}"
        );
        assert_eq!(mark("just text", Split::List), None);
    }

    #[test]
    fn marks_filling_lines_may_hold_blocks() {
        // A mark that fills its lines may hold paragraphs or a section.
        assert_eq!(
            texts("{{## One\n\nfirst}}\n\n{{## Two\n\nsecond}}", Split::Marked),
            ["## One\n\nfirst", "## Two\n\nsecond"]
        );
        assert_eq!(
            texts("- {{a\n\n  more}}\n- {{b}}", Split::Marked),
            ["a\n\n  more", "b"]
        );
        assert_eq!(
            texts("1. {{a\n\n   more}}\n2. {{b}}", Split::Marked),
            ["a\n\n   more", "b"]
        );
        // In running text it may not: the pair is left as text.
        assert_eq!(
            texts("x {{a\n\nb}} {{c}} {{d}}", Split::Marked),
            ["c", "d"]
        );
        assert_eq!(
            texts("{{a\n\nb}} y {{c}} {{d}}", Split::Marked),
            ["c", "d"]
        );
    }

    #[test]
    fn keys_ignore_case_and_spacing() {
        assert_eq!(
            key("The  Monster Always\nEscapes"),
            key("the monster always escapes")
        );
    }
}
