//! Decks: creating, listing and counting them.

#[allow(
    clippy::wildcard_imports,
    reason = "an area of the service sees the service's shared imports and types"
)]
use super::*;

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct Deck {
    pub id: i64,
    #[serde(skip)]
    pub user_id: i64,
    pub name: String,
    pub description: String,
    pub preset_id: i64,
    pub exam_date: Option<NaiveDate>,
    pub created_at: i64,
    pub status: DeckStatus,
}

/// Whether a deck is studied. Paused and archived decks rest: their cards
/// are suspended until the deck is resumed. An archived deck is also put
/// away, out of the deck list.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
    Serialize,
    Deserialize,
    sqlx::Type,
    schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "TEXT", rename_all = "lowercase")]
pub enum DeckStatus {
    #[default]
    Active,
    Paused,
    Archived,
}

impl DeckStatus {
    pub fn is_active(self) -> bool {
        self == Self::Active
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DeckSummary {
    #[serde(flatten)]
    pub deck: Deck,
    pub preset_name: String,
    pub total: i64,
    pub new: i64,
    pub suspended: i64,
    /// Learning cards due now, or soon enough that studying shows them
    /// already (see `LEARN_AHEAD_SECS`).
    pub learning_due: i64,
    /// Review cards due now.
    pub review_due: i64,
    /// New cards still to come today: this namespace's share of the
    /// account's daily count, in the order studying draws them.
    pub new_today: i64,
    /// New cards the account's daily count still allows today, in all
    /// namespaces together.
    #[serde(skip)]
    pub new_left_today: i64,
    /// New cards asked to start now, which come past the count.
    #[serde(skip)]
    pub started_today: i64,
    #[serde(skip)]
    pub new_done_today: i64,
    #[serde(skip)]
    pub review_done_today: i64,
}

impl DeckSummary {
    pub const fn due_total(&self) -> i64 {
        self.learning_due + self.review_due + self.new_today
    }
}

/// Cards of one deck in one state, counted in the database.
#[derive(sqlx::FromRow)]
struct StateCount {
    deck_id: i64,
    state: CardState,
    suspended: bool,
    /// New cards after their first look, which are learned like learning ones.
    looked: bool,
    cnt: i64,
    due_now: i64,
    /// Due within the learn-ahead window.
    due_soon: i64,
}

/// Cards of one deck answered today, by the state they were in.
#[derive(sqlx::FromRow)]
struct DoneToday {
    deck_id: i64,
    state_before: CardState,
    cnt: i64,
}

impl DeckSummary {
    /// A deck's counts from the per-state rows. New cards are allotted
    /// afterwards, from the account's daily count.
    fn tally(
        deck: Deck,
        preset: Option<&Preset>,
        rows: &[StateCount],
        done: &[DoneToday],
    ) -> Self {
        let mut s = Self {
            preset_name: preset
                .map_or_else(Default::default, |p| p.name.clone()),
            deck,
            total: 0,
            new: 0,
            suspended: 0,
            learning_due: 0,
            review_due: 0,
            new_today: 0,
            new_left_today: 0,
            started_today: 0,
            new_done_today: 0,
            review_done_today: 0,
        };
        for r in rows.iter().filter(|r| r.deck_id == s.deck.id) {
            s.total += r.cnt;
            if r.suspended {
                s.suspended += r.cnt;
                continue;
            }
            match r.state {
                CardState::New if r.looked => s.learning_due += r.due_soon,
                CardState::New => s.new += r.cnt,
                // Studying learns ahead, so these count as due too;
                // otherwise a left session reads "all done" while
                // studying still has cards to show.
                CardState::Learning | CardState::Relearning => {
                    s.learning_due += r.due_soon;
                }
                CardState::Review => s.review_due += r.due_now,
            }
        }
        // New cards looked at today and not yet rated come as rows of their
        // own, also of state New: introduced today either way.
        for d in done.iter().filter(|d| d.deck_id == s.deck.id) {
            match d.state_before {
                CardState::New => s.new_done_today += d.cnt,
                CardState::Review => s.review_done_today += d.cnt,
                _ => {}
            }
        }
        s
    }
}

impl App {
    /// # Errors
    ///
    /// - `NotFound` if the deck isn't the user's or lies outside the token's decks.
    /// - `Internal` if the database fails.
    pub async fn deck(&self, access: &Access, id: i64) -> Result<Deck> {
        access.require_deck(id)?;
        Ok(sqlx::query_as("SELECT * FROM decks WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(access.user_id())
            .fetch_one(&self.db)
            .await?)
    }

    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn decks(&self, access: &Access) -> Result<Vec<Deck>> {
        let all: Vec<Deck> = sqlx::query_as("SELECT * FROM decks WHERE user_id = ? ORDER BY name COLLATE NOCASE")
            .bind(access.user_id())
            .fetch_all(&self.db)
            .await?;
        Ok(all.into_iter().filter(|d| access.can_see_deck(d.id)).collect())
    }

    /// The namespaces with something in them: a question, an open
    /// question or a doc. Pages list these; an emptied namespace drops out
    /// until something is written into it again.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn namespaces(&self, access: &Access) -> Result<Vec<Deck>> {
        let all: Vec<Deck> = sqlx::query_as(
            "SELECT * FROM decks d WHERE user_id = ?
               AND (EXISTS (SELECT 1 FROM cards WHERE deck_id = d.id)
                 OR EXISTS (SELECT 1 FROM open_questions WHERE deck_id = d.id)
                 OR EXISTS (SELECT 1 FROM docs WHERE deck_id = d.id))
             ORDER BY name COLLATE NOCASE",
        )
        .bind(access.user_id())
        .fetch_all(&self.db)
        .await?;
        Ok(all.into_iter().filter(|d| access.can_see_deck(d.id)).collect())
    }

    /// The visible deck a card was most recently added to.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn last_used_deck(&self, access: &Access) -> Result<Option<i64>> {
        let recent: Vec<i64> = sqlx::query_scalar(
            "SELECT deck_id FROM cards WHERE user_id = ? ORDER BY created_at DESC, id DESC LIMIT 50",
        )
        .bind(access.user_id())
        .fetch_all(&self.db)
        .await?;
        Ok(recent.into_iter().find(|d| access.can_see_deck(*d)))
    }

    /// Cards written today, for "Added 6 today" on the Add page.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn cards_added_today(&self, access: &Access) -> Result<i64> {
        Ok(sqlx::query_scalar(
            "SELECT COUNT(*) FROM cards WHERE user_id = ? AND created_at >= ?",
        )
        .bind(access.user_id())
        .bind(access.user.clock().start_of_today())
        .fetch_one(&self.db)
        .await?)
    }

    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn deck_by_name(
        &self,
        access: &Access,
        name: &str,
    ) -> Result<Option<Deck>> {
        let deck: Option<Deck> = sqlx::query_as(
            "SELECT * FROM decks WHERE user_id = ? AND name = ? COLLATE NOCASE",
        )
        .bind(access.user_id())
        .bind(name.trim())
        .fetch_optional(&self.db)
        .await?;
        Ok(deck.filter(|d| access.can_see_deck(d.id)))
    }

    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn deck_summaries(
        &self,
        access: &Access,
    ) -> Result<Vec<DeckSummary>> {
        let decks = self.decks(access).await?;
        let presets: HashMap<i64, Preset> = self
            .list_presets(access)
            .await?
            .into_iter()
            .map(|p| (p.id, p))
            .collect();
        let clock = access.user.clock();
        let rows: Vec<StateCount> = sqlx::query_as(
            "SELECT deck_id, state, suspended, first_look_at IS NOT NULL AS looked, COUNT(*) AS cnt,
                    SUM(due <= ?) AS due_now, SUM(due <= ?) AS due_soon
             FROM cards WHERE user_id = ? GROUP BY deck_id, state, suspended, looked",
        )
        .bind(clock.now)
        .bind(clock.now + LEARN_AHEAD_SECS)
        .bind(access.user_id())
        .fetch_all(&self.db)
        .await?;
        let done: Vec<DoneToday> = sqlx::query_as(
            "SELECT deck_id, state_before, COUNT(DISTINCT card_id) AS cnt FROM review_log
             WHERE user_id = ? AND reviewed_at >= ? AND rating > 0 AND source != 'import'
               AND (state_before != 0 OR card_id NOT IN (SELECT id FROM cards WHERE start_now = 1))
             GROUP BY deck_id, state_before
             UNION ALL
             SELECT deck_id, 0, COUNT(*) FROM cards
             WHERE user_id = ? AND state = 0 AND first_look_at >= ? AND start_now = 0
             GROUP BY deck_id",
        )
        .bind(access.user_id())
        .bind(clock.start_of_today())
        .bind(access.user_id())
        .bind(clock.start_of_today())
        .fetch_all(&self.db)
        .await?;
        let mut out: Vec<DeckSummary> = decks
            .into_iter()
            .map(|deck| {
                let preset = presets.get(&deck.preset_id);
                DeckSummary::tally(deck, preset, &rows, &done)
            })
            .collect();
        let user = &access.user;
        // The daily count is the account's: new cards introduced today in
        // any deck, seen through this token or not, use it up.
        let new_done: i64 = done
            .iter()
            .filter(|d| d.state_before == CardState::New)
            .map(|d| d.cnt)
            .sum();
        let left = if user.catch_up {
            0
        } else {
            (user.new_per_day - new_done).max(0)
        };
        let ids: Vec<i64> = out.iter().map(|s| s.deck.id).collect();
        // Those asked to start now come on top of the count.
        let shares: Vec<(i64, i64, i64)> = sqlx::query_as(
            "SELECT deck_id, SUM(start_now = 0), SUM(start_now) FROM (
                SELECT deck_id, 1 AS start_now FROM cards
                WHERE user_id = ?1 AND suspended = 0 AND state = 0 AND first_look_at IS NULL
                  AND start_now = 1 AND deck_id IN (SELECT value FROM json_each(?2))
                UNION ALL
                SELECT deck_id, 0 FROM (
                  SELECT deck_id FROM cards
                  WHERE user_id = ?1 AND suspended = 0 AND state = 0 AND first_look_at IS NULL
                    AND start_now = 0 AND deck_id IN (SELECT value FROM json_each(?2))
                  ORDER BY position, id LIMIT ?3))
             GROUP BY deck_id",
        )
        .bind(access.user_id())
        .bind(id_list(&ids))
        .bind(left)
        .fetch_all(&self.db)
        .await?;
        for s in &mut out {
            let (counted, started) = shares
                .iter()
                .find(|(id, ..)| *id == s.deck.id)
                .map_or((0, 0), |(_, c, n)| (*c, *n));
            s.new_left_today = left;
            s.started_today = started;
            s.new_today = counted + s.started_today;
        }
        // Catch-up mode: no new cards, and one review budget for all decks.
        if user.catch_up {
            let done: i64 = out.iter().map(|s| s.review_done_today).sum();
            let mut budget = (user.catch_up_reviews - done).max(0);
            for s in &mut out {
                s.review_due = s.review_due.min(budget);
                budget -= s.review_due;
            }
        }
        Ok(out)
    }

    /// The decks a session draws from: all of them, or one. Studying one
    /// deck alone, its new cards may use all of the daily count still left,
    /// not only its share.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn study_summaries(
        &self,
        access: &Access,
        deck_id: Option<i64>,
    ) -> Result<Vec<DeckSummary>> {
        let all = self.deck_summaries(access).await?;
        let Some(id) = deck_id else {
            return Ok(all);
        };
        Ok(all
            .into_iter()
            .filter(|s| s.deck.id == id)
            .map(|mut s| {
                s.new_today = (s.new - s.started_today).min(s.new_left_today)
                    + s.started_today;
                s
            })
            .collect())
    }

    /// When a new card would first come up, in days from today (0 is
    /// today), going by the account's daily count and the cards written
    /// before it; one asked to start now starts today. `None` when it isn't
    /// waiting (not new, looked at already, resting) or no new cards come at
    /// all.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn start_day(
        &self,
        access: &Access,
        card: &Card,
    ) -> Result<Option<i64>> {
        if card.card_state() != CardState::New
            || card.first_look_at.is_some()
            || card.suspended
        {
            return Ok(None);
        }
        if card.start_now {
            return Ok(Some(0));
        }
        let summaries = self.deck_summaries(access).await?;
        let left = summaries.first().map_or(0, |s| s.new_left_today);
        let ids: Vec<i64> = summaries.iter().map(|s| s.deck.id).collect();
        let ahead: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM cards
             WHERE user_id = ? AND suspended = 0 AND state = 0 AND first_look_at IS NULL
               AND start_now = 0 AND deck_id IN (SELECT value FROM json_each(?))
               AND (position < ? OR (position = ? AND id < ?))",
        )
        .bind(access.user_id())
        .bind(id_list(&ids))
        .bind(card.position)
        .bind(card.position)
        .bind(card.id)
        .fetch_one(&self.db)
        .await?;
        let per_day = access.user.new_per_day;
        Ok(if ahead < left {
            Some(0)
        } else if per_day <= 0 || access.user.catch_up {
            None
        } else {
            Some(1 + (ahead - left) / per_day)
        })
    }

    /// Start a new card today, past the daily count: it comes first among
    /// the new ones and uses none of the count.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the card isn't the user's or lies outside the token's decks.
    /// - `BadRequest` if it isn't new any more.
    /// - `Internal` if the database fails.
    pub async fn start_now(&self, access: &Access, id: i64) -> Result<()> {
        access.require_write()?;
        let card = self.card(access, id).await?;
        if card.card_state() != CardState::New || card.first_look_at.is_some() {
            return Err(AppError::bad(
                "this question is being learned already",
            ));
        }
        sqlx::query(
            "UPDATE cards SET start_now = 1, updated_at = ? WHERE id = ? AND user_id = ?",
        )
        .bind(now())
        .bind(id)
        .bind(access.user_id())
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// How far into today's session, in half cards: (done, total cards).
    /// A card studied today counts fully once it has left learning, half
    /// while it is still being learned and the last answer was right, and
    /// not at all after a miss. So the line only fills when the last card
    /// has really been learned, and a miss takes its share back.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn session_progress(
        &self,
        access: &Access,
        deck_id: Option<i64>,
    ) -> Result<(i64, i64)> {
        let summaries = self.study_summaries(access, deck_id).await?;
        let clock = access.user.clock();

        #[derive(sqlx::FromRow)]
        struct Touched {
            deck_id: i64,
            state: CardState,
            due: i64,
            looked: bool,
            last_rating: Option<i64>,
        }
        let touched: Vec<Touched> = sqlx::query_as(
            "SELECT c.deck_id, c.state, c.due, c.first_look_at IS NOT NULL AS looked,
                (SELECT r.rating FROM review_log r
                 WHERE r.card_id = c.id AND r.reviewed_at >= ? AND r.rating > 0 AND r.source != 'import'
                 ORDER BY r.reviewed_at DESC, r.id DESC LIMIT 1) AS last_rating
             FROM cards c
             WHERE c.user_id = ? AND c.suspended = 0 AND c.id IN (
                SELECT card_id FROM review_log
                WHERE user_id = ? AND reviewed_at >= ? AND rating > 0 AND source != 'import'
                UNION SELECT id FROM cards WHERE user_id = ? AND state = 0 AND first_look_at >= ?)",
        )
        .bind(clock.start_of_today())
        .bind(access.user_id())
        .bind(access.user_id())
        .bind(clock.start_of_today())
        .bind(access.user_id())
        .bind(clock.start_of_today())
        .fetch_all(&self.db)
        .await?;

        let (mut done, mut total, mut touched_due_now) = (0, 0, 0);
        for t in touched
            .iter()
            .filter(|t| summaries.iter().any(|s| s.deck.id == t.deck_id))
        {
            total += 1;
            // A new card after its first look is half done, like one
            // being learned whose last answer was right.
            let learning =
                matches!(t.state, CardState::Learning | CardState::Relearning)
                    || (t.state == CardState::New
                        && t.looked
                        && t.last_rating.is_none());
            if learning {
                if t.due <= clock.now + LEARN_AHEAD_SECS {
                    touched_due_now += 1;
                }
                if t.last_rating != Some(Rating::Again as i64) {
                    done += 1;
                }
            } else {
                done += 2;
            }
        }
        let waiting: i64 = summaries.iter().map(DeckSummary::due_total).sum();
        Ok((done, total + (waiting - touched_due_now).max(0)))
    }

    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only or limited to some decks.
    /// - `NotFound` if the preset isn't the user's (when one is given).
    /// - `BadRequest` if the name is empty or too long.
    /// - `Conflict` if another deck already has the name.
    /// - `Internal` if the database fails.
    pub async fn create_deck(
        &self,
        access: &Access,
        name: &str,
        description: &str,
        preset_id: Option<i64>,
    ) -> Result<Deck> {
        access.require_write()?;
        access.require_all_decks()?;
        let name = name.trim();
        if name.is_empty() {
            return Err(AppError::bad("deck name is empty"));
        }
        check_len("deck name", name, MAX_NAME)?;
        check_len("description", description, MAX_DESCRIPTION)?;
        if self.deck_by_name(access, name).await?.is_some() {
            return Err(AppError::Conflict(format!(
                "a deck called '{name}' already exists"
            )));
        }
        let preset_id = match preset_id {
            Some(id) => self.preset(access, id).await?.id,
            None => self.default_preset_id(access.user_id()).await?,
        };
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO decks (user_id, name, description, preset_id, created_at)
             VALUES (?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(access.user_id())
        .bind(name)
        .bind(description.trim())
        .bind(preset_id)
        .bind(now())
        .fetch_one(&self.db)
        .await?;
        self.deck(access, id).await
    }

    /// The namespace at a path such as `Science::Biology`, made if it
    /// doesn't exist yet: nobody creates a namespace on its own, it comes
    /// into being where something is written into it. An empty path is the
    /// top level, a namespace with no name. The `bool` says whether it is
    /// new.
    ///
    /// # Errors
    ///
    /// - `BadRequest` if the path is too long.
    /// - `Forbidden` if a new one is needed and the token may not make decks.
    /// - `Internal` if the database fails.
    pub async fn namespace(
        &self,
        access: &Access,
        path: &str,
    ) -> Result<(Deck, bool)> {
        let path = namespace_path(path);
        if let Some(d) = self.deck_by_name(access, &path).await? {
            return Ok((d, false));
        }
        if !path.is_empty() {
            return Ok((
                self.create_deck(access, &path, "", None).await?,
                true,
            ));
        }
        // The top level: a namespace with no name, made the first time
        // something is written there.
        access.require_write()?;
        access.require_all_decks()?;
        let preset = self.default_preset_id(access.user_id()).await?;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO decks (user_id, name, description, preset_id, created_at)
             VALUES (?, '', '', ?, ?) RETURNING id",
        )
        .bind(access.user_id())
        .bind(preset)
        .bind(now())
        .fetch_one(&self.db)
        .await?;
        Ok((self.deck(access, id).await?, true))
    }

    /// `exam_date`: `Some("")` clears it.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the deck isn't the user's or lies outside the token's decks.
    /// - `NotFound` if the preset isn't the user's (when one is given).
    /// - `BadRequest` if the name is empty or too long, or the exam date isn't `YYYY-MM-DD`.
    /// - `Conflict` if another deck already has the name.
    /// - `Internal` if the database fails.
    pub async fn update_deck(
        &self,
        access: &Access,
        id: i64,
        name: Option<&str>,
        description: Option<&str>,
        preset_id: Option<i64>,
        exam_date: Option<&str>,
    ) -> Result<Deck> {
        access.require_write()?;
        let mut deck = self.deck(access, id).await?;
        if let Some(n) = name {
            let n = n.trim();
            if n.is_empty() {
                return Err(AppError::bad("deck name is empty"));
            }
            check_len("deck name", n, MAX_NAME)?;
            if let Some(other) = self.deck_by_name(access, n).await?
                && other.id != id
            {
                return Err(AppError::Conflict(format!(
                    "a deck called '{n}' already exists"
                )));
            }
            deck.name = n.to_string();
        }
        if let Some(d) = description {
            check_len("description", d, MAX_DESCRIPTION)?;
            deck.description = d.trim().to_string();
        }
        if let Some(p) = preset_id {
            deck.preset_id = self.preset(access, p).await?.id;
        }
        if let Some(e) = exam_date {
            let e = e.trim();
            deck.exam_date = if e.is_empty() {
                None
            } else {
                Some(NaiveDate::parse_from_str(e, "%Y-%m-%d").map_err(
                    |_| AppError::bad("exam date must look like 2026-12-31"),
                )?)
            };
        }
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        let renamed: bool = sqlx::query_scalar(
            "SELECT name != ? FROM decks WHERE id = ? AND user_id = ?",
        )
        .bind(&deck.name)
        .bind(id)
        .bind(access.user_id())
        .fetch_one(&mut *tx)
        .await?;
        // Links that name the deck (`[[Deck/Title]]`) follow a new name.
        let before = if renamed {
            super::doc::index_of(&mut tx, access.user_id()).await?
        } else {
            Vec::new()
        };
        sqlx::query(
            "UPDATE decks SET name = ?, description = ?, preset_id = ?, exam_date = ? WHERE id = ? AND user_id = ?",
        )
        .bind(&deck.name)
        .bind(&deck.description)
        .bind(deck.preset_id)
        .bind(deck.exam_date)
        .bind(id)
        .bind(access.user_id())
        .execute(&mut *tx)
        .await?;
        let followed = if renamed {
            Self::follow_deck_rename(&mut tx, access.user_id(), &before, id)
                .await?
        } else {
            Vec::new()
        };
        tx.commit().await?;
        self.sync_docs(access, &followed).await?;
        Ok(deck)
    }

    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only or limited to some decks.
    /// - `NotFound` if the deck isn't the user's or lies outside the token's decks.
    /// - `Internal` if the database fails.
    pub async fn delete_deck(&self, access: &Access, id: i64) -> Result<i64> {
        access.require_write()?;
        access.require_all_decks()?;
        self.deck(access, id).await?;
        let cards: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM cards WHERE deck_id = ?")
                .bind(id)
                .fetch_one(&self.db)
                .await?;
        sqlx::query("DELETE FROM decks WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(access.user_id())
            .execute(&self.db)
            .await?;
        Ok(cards)
    }

    /// Pause, archive or resume a deck. A deck at rest has all its cards
    /// suspended; resuming wakes the ones it suspended and leaves cards that
    /// were suspended by hand as they are.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the deck isn't the user's or lies outside the token's decks.
    /// - `Internal` if the database fails.
    pub async fn set_deck_status(
        &self,
        access: &Access,
        id: i64,
        status: DeckStatus,
    ) -> Result<Deck> {
        access.require_write()?;
        self.deck(access, id).await?;
        let t = now();
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query("UPDATE decks SET status = ? WHERE id = ? AND user_id = ?")
            .bind(status)
            .bind(id)
            .bind(access.user_id())
            .execute(&mut *tx)
            .await?;
        let cards = if status.is_active() {
            "UPDATE cards SET suspended = 0, held = 0, updated_at = ?
             WHERE deck_id = ? AND user_id = ? AND held = 1"
        } else {
            "UPDATE cards SET suspended = 1, held = 1, updated_at = ?
             WHERE deck_id = ? AND user_id = ? AND suspended = 0"
        };
        sqlx::query(cards)
            .bind(t)
            .bind(id)
            .bind(access.user_id())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.deck(access, id).await
    }
}

/// A namespace path as stored: its parts trimmed, empty parts dropped,
/// joined by `::` (`Science :: Biology::` is `Science::Biology`).
#[must_use]
pub fn namespace_path(path: &str) -> String {
    path.split("::")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("::")
}
