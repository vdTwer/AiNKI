//! Looking back: the week in a few numbers with one tip, and how much of
//! each tag you really remembered against what its questions aim for.

use std::collections::HashSet;

use chrono::Duration;
use serde::Serialize;

use crate::App;
use crate::auth::Access;
use crate::error::Result;
use crate::num;
use crate::scheduler::CardState;

/// Below this many reviews a tag's retention says little.
pub const MIN_SAMPLE: i64 = 20;
/// Retention this far under the target is worth a word.
const SHORT_BY: f64 = 0.05;

#[derive(Debug, Serialize)]
pub struct TagRetention {
    pub tag: String,
    /// What its reviewed questions aim for, weighted by reviews.
    pub target: f64,
    /// Share of reviews of learned cards that were remembered.
    pub actual: Option<f64>,
    pub reviews: i64,
}

impl TagRetention {
    pub fn short(&self) -> bool {
        self.reviews >= MIN_SAMPLE
            && self.actual.is_some_and(|a| a < self.target - SHORT_BY)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tip {
    /// Some cards keep slipping; fixing them beats reviewing them.
    Attention,
    /// Remembered clearly less than aimed for.
    BelowTarget,
    /// Remembered clearly more; optimizing lets FSRS space cards further.
    AboveTarget,
    /// Studied on few days; little and often works better.
    Spread,
    Nothing,
}

#[derive(Debug, Serialize)]
pub struct Week {
    pub reviews: i64,
    pub minutes: f64,
    pub days_studied: i64,
    /// The days of the week since the first answer ever, at most 7: a
    /// learner who started on Tuesday hasn't skipped Monday.
    pub days_known: i64,
    pub new_cards: i64,
    pub retention: Option<f64>,
    /// Desired retention of the questions reviewed, weighted by reviews.
    pub target: Option<f64>,
    pub retention_sample: i64,
    pub attention: i64,
    pub tip: Tip,
}

impl Week {
    /// The one thing worth doing: cards that need a look first, then recall
    /// against its aim (once the sample says something), then spreading
    /// the reviews over more days.
    fn best_tip(&self) -> Tip {
        // Fewer than four days in seven, over the days there was a choice.
        let spread =
            self.reviews > 0 && self.days_studied * 7 < 4 * self.days_known;
        match (self.attention, self.retention, self.target) {
            (1.., _, _) => Tip::Attention,
            (_, Some(r), Some(t))
                if self.retention_sample >= MIN_SAMPLE && r < t - SHORT_BY =>
            {
                Tip::BelowTarget
            }
            (_, Some(r), Some(t))
                if self.retention_sample >= 100 && r > t + 0.04 =>
            {
                Tip::AboveTarget
            }
            _ if spread => Tip::Spread,
            _ => Tip::Nothing,
        }
    }
}

impl App {
    /// How much was remembered when due over the last 30 days, per tag
    /// with such answers, by name. A question with two tags counts under
    /// both.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn tag_retention(
        &self,
        access: &Access,
    ) -> Result<Vec<TagRetention>> {
        let since = access.user.clock().start_of_today() - 30 * 86_400;
        let rows: Vec<(String, i64, i64, f64)> = sqlx::query_as(concat!(
            "SELECT t.tag, COUNT(*), COALESCE(SUM(r.rating > 1), 0), AVG(c.desired_retention)
             FROM review_log r JOIN cards c ON c.id = r.card_id JOIN card_tags t ON t.card_id = c.id
             WHERE r.user_id = ?1 AND r.rating > 0 AND r.state_before = 2 AND r.source != 'import'
               AND r.reviewed_at >= ?2 AND ",
            crate::service::card_in!("c.id", "3"),
            " GROUP BY t.tag ORDER BY t.tag"
        ))
        .bind(access.user_id())
        .bind(since)
        .bind(access.scope_json())
        .fetch_all(&self.db)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(tag, n, ok, target)| TagRetention {
                tag,
                target,
                actual: (n > 0).then(|| num::i64_f64(ok) / num::i64_f64(n)),
                reviews: n,
            })
            .collect())
    }

    /// The last seven days, today included.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn week(&self, access: &Access) -> Result<Week> {
        let attention =
            num::usize_i64(self.attention(access, None).await?.len());
        self.week_with(access, attention).await
    }

    /// The same, with the number of flagged cards the caller already has.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn week_with(
        &self,
        access: &Access,
        attention: i64,
    ) -> Result<Week> {
        let clock = access.user.clock();
        let today = clock.today();
        let start = clock.day_start(today - Duration::days(6));
        let rows = self.answers_since(access, start).await?;

        let (mut reviews, mut ms, mut sample, mut passed, mut target_sum) =
            (0, 0, 0, 0, 0.0);
        let mut days = HashSet::new();
        let mut new_cards = HashSet::new();
        for r in &rows {
            reviews += 1;
            if r.measured {
                ms += r.duration_ms.unwrap_or(0);
            }
            days.insert((r.reviewed_at - start).div_euclid(86_400));
            if r.state_before == CardState::New {
                new_cards.insert(r.card_id);
            }
            if r.state_before == CardState::Review {
                sample += 1;
                passed += i64::from(r.rating > 1);
                target_sum += r.aim.unwrap_or(access.user.desired_retention);
            }
        }
        let first: Option<i64> = sqlx::query_scalar(
            "SELECT MIN(reviewed_at) FROM review_log WHERE user_id = ? AND rating > 0 AND source != 'import'",
        )
        .bind(access.user_id())
        .fetch_one(&self.db)
        .await?;
        let days_known = first.map_or(7, |f| {
            (today - clock.date_of(f)).num_days().clamp(0, 6) + 1
        });
        let reach = self.reach(access, None).await?;
        ms += self.look_ms(access, &reach, start, start).await?.0;
        let retention =
            (sample > 0).then(|| num::i64_f64(passed) / num::i64_f64(sample));
        let target = (sample > 0).then(|| target_sum / num::i64_f64(sample));
        let mut week = Week {
            reviews,
            minutes: num::i64_f64(ms) / 60_000.0,
            days_studied: num::usize_i64(days.len()),
            days_known,
            new_cards: num::usize_i64(new_cards.len()),
            retention,
            target,
            retention_sample: sample,
            attention,
            tip: Tip::Nothing,
        };
        week.tip = week.best_tip();
        Ok(week)
    }
}
