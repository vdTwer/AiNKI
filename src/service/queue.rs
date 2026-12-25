//! What is due: today's counts for everything in reach, or for one tag,
//! and where a new question waits.

#[allow(
    clippy::wildcard_imports,
    reason = "an area of the service sees the service's shared imports and types"
)]
use super::*;

/// Today's counts of the questions in reach (or carrying one tag).
#[derive(Debug, Clone, Default, Serialize)]
pub struct Summary {
    pub total: i64,
    pub new: i64,
    pub suspended: i64,
    /// Learning cards due now, or soon enough that studying shows them
    /// already (see `LEARN_AHEAD_SECS`).
    pub learning_due: i64,
    /// Review cards due now.
    pub review_due: i64,
    /// New cards still to come today: as many waiting as the account's
    /// daily count still allows, in the order studying draws them, and
    /// those asked to start now.
    pub new_today: i64,
    /// New cards the account's daily count still allows today.
    #[serde(skip)]
    pub new_left_today: i64,
    /// New cards asked to start now, which come past the count.
    #[serde(skip)]
    pub started_today: i64,
    /// New cards introduced today, in the whole account.
    #[serde(skip)]
    pub new_done_today: i64,
    /// Reviews answered today, in the whole account.
    #[serde(skip)]
    pub review_done_today: i64,
}

impl Summary {
    pub const fn due_total(&self) -> i64 {
        self.learning_due + self.review_due + self.new_today
    }
}

/// Cards in one state, counted in the database.
#[derive(sqlx::FromRow)]
struct StateCount {
    state: CardState,
    suspended: bool,
    /// New cards after their first look, which are learned like learning ones.
    looked: bool,
    cnt: i64,
    due_now: i64,
    /// Due within the learn-ahead window.
    due_soon: i64,
    /// Waiting new cards asked to start now.
    started: i64,
}

impl App {
    /// Today's counts of the questions in reach, or of those carrying
    /// `tag` (or a tag nested under it). The daily count of new cards is
    /// the account's: new cards introduced today anywhere use it up.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn summary(
        &self,
        access: &Access,
        tag: Option<&str>,
    ) -> Result<Summary> {
        let clock = access.user.clock();
        let rows: Vec<StateCount> = sqlx::query_as(concat!(
            "SELECT state, suspended, first_look_at IS NOT NULL AS looked, COUNT(*) AS cnt,
                    SUM(due <= ?1) AS due_now, SUM(due <= ?2) AS due_soon, SUM(start_now) AS started
             FROM cards c WHERE user_id = ?3 AND ",
            card_in!("c.id", "4"),
            " AND ",
            card_in!("c.id", "5"),
            " GROUP BY state, suspended, looked"
        ))
        .bind(clock.now)
        .bind(clock.now + LEARN_AHEAD_SECS)
        .bind(access.user_id())
        .bind(access.scope_json())
        .bind(tag.map(tag_json))
        .fetch_all(&self.db)
        .await?;
        let (new_done, review_done): (i64, i64) = sqlx::query_as(
            "SELECT COALESCE(SUM(state_before = 0), 0), COALESCE(SUM(state_before = 2), 0) FROM (
                SELECT state_before FROM review_log
                WHERE user_id = ?1 AND reviewed_at >= ?2 AND rating > 0 AND source != 'import'
                  AND (state_before != 0 OR card_id NOT IN (SELECT id FROM cards WHERE user_id = ?1 AND start_now = 1))
                GROUP BY card_id, state_before
                UNION ALL
                SELECT 0 FROM cards
                WHERE user_id = ?1 AND state = 0 AND first_look_at >= ?2 AND start_now = 0)",
        )
        .bind(access.user_id())
        .bind(clock.start_of_today())
        .fetch_one(&self.db)
        .await?;
        let user = &access.user;
        let mut s = Summary {
            new_done_today: new_done,
            review_done_today: review_done,
            ..Summary::default()
        };
        let mut waiting = 0;
        for r in &rows {
            s.total += r.cnt;
            if r.suspended {
                s.suspended += r.cnt;
                continue;
            }
            match r.state {
                CardState::New if r.looked => s.learning_due += r.due_soon,
                CardState::New => {
                    s.new += r.cnt;
                    s.started_today += r.started;
                    waiting += r.cnt - r.started;
                }
                // Studying learns ahead, so these count as due too;
                // otherwise a left session reads "all done" while
                // studying still has cards to show.
                CardState::Learning | CardState::Relearning => {
                    s.learning_due += r.due_soon;
                }
                CardState::Review => s.review_due += r.due_now,
            }
        }
        s.new_left_today = if user.catch_up {
            0
        } else {
            (user.new_per_day - new_done).max(0)
        };
        s.new_today = waiting.min(s.new_left_today) + s.started_today;
        // Catch-up mode: no new cards, and one review budget for the day.
        if user.catch_up {
            s.review_due =
                s.review_due.min((user.catch_up_reviews - review_done).max(0));
        }
        Ok(s)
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
        let left = self.summary(access, None).await?.new_left_today;
        let ahead: i64 = sqlx::query_scalar(concat!(
            "SELECT COUNT(*) FROM cards c
             WHERE user_id = ?1 AND suspended = 0 AND state = 0 AND first_look_at IS NULL
               AND start_now = 0 AND (position < ?2 OR (position = ?2 AND id < ?3)) AND ",
            card_in!("c.id", "4"),
        ))
        .bind(access.user_id())
        .bind(card.position)
        .bind(card.id)
        .bind(access.scope_json())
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
    /// - `NotFound` if the card isn't the user's or out of reach.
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
        tag: Option<&str>,
    ) -> Result<(i64, i64)> {
        let summary = self.summary(access, tag).await?;
        let clock = access.user.clock();

        #[derive(sqlx::FromRow)]
        struct Touched {
            state: CardState,
            due: i64,
            looked: bool,
            last_rating: Option<i64>,
        }
        let touched: Vec<Touched> = sqlx::query_as(concat!(
            "SELECT c.state, c.due, c.first_look_at IS NOT NULL AS looked,
                (SELECT r.rating FROM review_log r
                 WHERE r.card_id = c.id AND r.reviewed_at >= ?1 AND r.rating > 0 AND r.source != 'import'
                 ORDER BY r.reviewed_at DESC, r.id DESC LIMIT 1) AS last_rating
             FROM cards c
             WHERE c.user_id = ?2 AND c.suspended = 0 AND c.id IN (
                SELECT card_id FROM review_log
                WHERE user_id = ?2 AND reviewed_at >= ?1 AND rating > 0 AND source != 'import'
                UNION SELECT id FROM cards WHERE user_id = ?2 AND state = 0 AND first_look_at >= ?1)
               AND ",
            card_in!("c.id", "3"),
            " AND ",
            card_in!("c.id", "4"),
        ))
        .bind(clock.start_of_today())
        .bind(access.user_id())
        .bind(access.scope_json())
        .bind(tag.map(tag_json))
        .fetch_all(&self.db)
        .await?;

        let (mut done, mut total, mut touched_due_now) = (0, 0, 0);
        for t in &touched {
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
        Ok((done, total + (summary.due_total() - touched_due_now).max(0)))
    }
}
