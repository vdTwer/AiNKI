//! Stats: counts, forecast, recall and streaks.

#[allow(
    clippy::wildcard_imports,
    reason = "an area of the service sees the service's shared imports and types"
)]
use super::*;
use std::collections::BTreeMap;

#[derive(Debug, Default, Serialize)]
pub struct Stats {
    pub total: i64,
    pub new: i64,
    pub learning: i64,
    pub review: i64,
    pub suspended: i64,
    pub due_now: i64,
    pub reviews_today: i64,
    /// Different cards answered today (a card can be answered more than once).
    pub cards_today: i64,
    pub minutes_today: f64,
    /// Today's cards whose first answer today wasn't Again.
    pub cards_right_today: i64,
    /// Their share of today's cards.
    pub right_today: Option<f64>,
    /// Share of mature-ish (review-state) recalls that succeeded, last 30 days.
    pub true_retention_30d: Option<f64>,
    /// How many review-state answers the retention figure is based on.
    pub retention_sample_30d: i64,
    pub reviews_30d: i64,
    pub streak_days: i64,
    /// Number of cards falling due on each of the next 14 days, by date
    /// ("2026-10-21").
    pub forecast: Vec<(String, i64)>,
    pub average_retrievability: Option<f64>,
    /// The same per tag, by tag name.
    pub recall_by_tag: Vec<(String, f64)>,
    /// Time a card takes on the day it is studied, misses and repeats
    /// included, over the last 30 days, in seconds.
    pub seconds_per_card: Option<f64>,
}

impl Stats {
    /// Time per card when there's too little history to measure it.
    const GUESS_SECONDS_PER_CARD: f64 = 15.0;

    /// Whole minutes `cards` take, rounded up: the measured time per card
    /// once there's enough history, a rough guess before.
    pub fn minutes_for(&self, cards: i64) -> i64 {
        let seconds =
            self.seconds_per_card.unwrap_or(Self::GUESS_SECONDS_PER_CARD);
        num::f64_i64((num::i64_f64(cards) * seconds / 60.0).ceil())
    }
}

/// Answers in a stretch of days, against the stretch before it.
#[derive(Debug, Clone, Default)]
pub struct Period {
    pub days: i64,
    /// The days of the stretch since the first answer, at most `days`:
    /// what per-day averages divide by, so a new user's first week isn't
    /// spread over a month.
    pub active_days: i64,
    /// The first answer's day, when it falls inside the stretch: the
    /// stretch's numbers only go back to it.
    pub since: Option<NaiveDate>,
    /// The days of the stretch since time on cards was first measured (an
    /// answer with a duration, or a timed first look), at most `days`: what
    /// time per day divides by. 0 when nothing in the stretch was timed.
    pub timed_days: i64,
    /// The first timed day, when it falls inside the stretch after `since`
    /// or with no answers before it.
    pub timed_since: Option<NaiveDate>,
    pub reviews: i64,
    pub previous: i64,
    /// Whether answers go back to the start of the stretch before, so the
    /// two stretches compare.
    pub comparable: bool,
    pub ms: i64,
    /// Answers by thinking time, from the front showing to the answer
    /// showing, as the browser measured it, binned around their median.
    /// Answers it didn't measure, and those whose time ran out, are left
    /// out. None without any.
    pub times: Option<TimeBins>,
    /// Answers in the stretch to learned cards that had come due, and how
    /// many were remembered.
    pub recall: Recall,
    /// The same per tag with such answers, by tag name. A card with two
    /// tags counts under both.
    pub by_tag: Vec<(String, Recall)>,
    /// Answers per bar, oldest first: each bar's first day. The bars end
    /// today and go back to the first answer, at most over the stretch.
    pub bars: Vec<(NaiveDate, i64)>,
    /// Days in one bar: a day, or a week when the bars span over a month.
    pub bar_days: i64,
}

/// Recall when due: answers to learned cards that had come due, and how
/// many were remembered.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Recall {
    pub reviews: i64,
    pub recalled: i64,
    /// What those questions aim for, on average; `None` without answers.
    pub aim: Option<f64>,
}

impl Recall {
    pub fn share(&self) -> Option<f64> {
        (self.reviews > 0)
            .then(|| num::i64_f64(self.recalled) / num::i64_f64(self.reviews))
    }
}

impl App {
    /// # Errors
    ///
    /// `Internal` if the database fails or stored FSRS parameters are broken.
    pub async fn stats(
        &self,
        access: &Access,
        tag: Option<&str>,
    ) -> Result<Stats> {
        let mut stats = Stats::default();
        let reach = &self.reach(access, tag).await?;
        if reach.as_ref().is_some_and(|Json(ids)| ids.is_empty()) {
            return Ok(stats);
        }
        let clock = access.user.clock();
        self.count_cards(access, reach, &clock, &mut stats).await?;
        self.forecast_and_recall(access, reach, &clock, &mut stats).await?;
        self.count_answers(access, reach, &clock, &mut stats).await?;
        stats.streak_days = self.streak(access, reach, &clock).await?;
        Ok(stats)
    }

    async fn count_cards(
        &self,
        access: &Access,
        reach: &Reach,
        clock: &Clock,
        stats: &mut Stats,
    ) -> Result<()> {
        // Everything is counted in the database: a long-time Anki user has
        // tens of thousands of cards and hundreds of thousands of reviews,
        // and loading them all made the home page take seconds.
        let rows: Vec<(CardState, bool, i64, i64)> = {
            let sql = concat!(
                "SELECT state, suspended, COUNT(*), SUM(due <= ?1) FROM cards
                 WHERE user_id = ?2 AND ",
                among!("id", "3"),
                " GROUP BY state, suspended"
            );
            let q = sqlx::query_as::<_, (CardState, bool, i64, i64)>(sql)
                .bind(clock.now)
                .bind(access.user_id())
                .bind(reach);
            q.fetch_all(&self.db).await?
        };
        for (state, suspended, n, due_now) in rows {
            stats.total += n;
            if suspended {
                stats.suspended += n;
                continue;
            }
            match state {
                CardState::New => stats.new += n,
                CardState::Learning | CardState::Relearning => {
                    stats.learning += n;
                }
                CardState::Review => stats.review += n,
            }
            if state != CardState::New {
                stats.due_now += due_now;
            }
        }

        Ok(())
    }

    /// The average chance to recall the learned questions in reach that
    /// carry `tag` (or a tag under it) right now, or None before any is
    /// learned. What a tag's page shows of the stats, without the rest.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails or the user's FSRS parameters are
    /// broken.
    pub async fn recall(
        &self,
        access: &Access,
        tag: &str,
    ) -> Result<Option<f64>> {
        let Json(learned): Json<Vec<(f64, i64)>> = sqlx::query_scalar(concat!(
            "SELECT json_group_array(json_array(stability, last_review)) FROM cards c
             WHERE user_id = ?1 AND state != 0 AND suspended = 0
               AND stability IS NOT NULL AND last_review IS NOT NULL AND ",
            card_in!("c.id", "2"),
            " AND ",
            card_in!("c.id", "3")
        ))
        .bind(access.user_id())
        .bind(access.scope_json())
        .bind(tag_json(tag))
        .fetch_one(&self.db)
        .await?;
        let decay = scheduler::decay_for(&access.user.params())?;
        let now = access.user.clock().now;
        let n = learned.len();
        Ok((n > 0).then(|| {
            learned
                .iter()
                .map(|&(s, last)| recall_now(s, last, now, decay))
                .sum::<f64>()
                / num::usize_f64(n)
        }))
    }

    async fn forecast_and_recall(
        &self,
        access: &Access,
        reach: &Reach,
        clock: &Clock,
        stats: &mut Stats,
    ) -> Result<()> {
        let today = clock.today();
        // Forecast and recall chance: only the few numbers they need.
        let horizon = 14;
        let horizon_end =
            clock.day_start(today + Duration::days(num::usize_i64(horizon)));
        let sql = concat!(
            "SELECT json_group_array(json_array(id, due, stability, last_review)) FROM cards
             WHERE user_id = ?1 AND state != 0 AND suspended = 0 AND ",
            among!("id", "2")
        );
        let q = sqlx::query_scalar::<
            _,
            Json<Vec<(i64, i64, Option<f64>, Option<i64>)>>,
        >(sql)
        .bind(access.user_id())
        .bind(reach);
        let Json(learned) = q.fetch_one(&self.db).await?;
        let decay = scheduler::decay_for(&access.user.params())?;
        let mut forecast = vec![0i64; horizon];
        let (mut r_sum, mut r_n) = (0.0, 0);
        let mut per_card: HashMap<i64, f64> = HashMap::new();
        for (card, due, stability, last_review) in learned {
            if due < horizon_end {
                let day = num::i64_usize(
                    (clock.date_of(due) - today).num_days().max(0),
                );
                if let Some(n) = forecast.get_mut(day) {
                    *n += 1;
                }
            }
            if let (Some(s), Some(last)) = (stability, last_review) {
                let r = recall_now(s, last, clock.now, decay);
                r_sum += r;
                r_n += 1;
                per_card.insert(card, r);
            }
        }
        stats.forecast = forecast
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                (
                    (today + Duration::days(num::usize_i64(i)))
                        .format("%Y-%m-%d")
                        .to_string(),
                    n,
                )
            })
            .collect();
        // Per tag: every tag of the account, of the learned cards counted.
        let Json(tagged): Json<Vec<(i64, String)>> = sqlx::query_scalar(concat!(
            "SELECT json_group_array(json_array(t.card_id, t.tag)) FROM card_tags t
             JOIN cards c ON c.id = t.card_id
             WHERE c.user_id = ?1 AND c.state != 0 AND c.suspended = 0 AND ",
            among!("c.id", "2")
        ))
        .bind(access.user_id())
        .bind(reach)
        .fetch_one(&self.db)
        .await?;
        let mut per_tag: BTreeMap<String, (f64, u32)> = BTreeMap::new();
        for (card, tag) in tagged {
            if let Some(r) = per_card.get(&card) {
                let e = per_tag.entry(tag).or_default();
                e.0 += r;
                e.1 += 1;
            }
        }
        stats.recall_by_tag = per_tag
            .into_iter()
            .map(|(t, (sum, n))| (t, sum / f64::from(n)))
            .collect();
        if r_n > 0 {
            stats.average_retrievability = Some(r_sum / f64::from(r_n));
        }

        Ok(())
    }

    /// Answers today and in the last 30 days: counts, minutes, recall,
    /// and how long a card takes.
    async fn count_answers(
        &self,
        access: &Access,
        reach: &Reach,
        clock: &Clock,
        stats: &mut Stats,
    ) -> Result<()> {
        let today = clock.today();
        // A card on a day: its id and the day, counted from `from` (a day's
        // start), so a card studied on two days counts twice.
        let since = |from: i64| {
            let sql = "SELECT COUNT(*), COUNT(DISTINCT card_id), COALESCE(SUM(CASE WHEN answer_ms IS NOT NULL THEN duration_ms END), 0),
                    COALESCE(SUM(state_before = 2), 0), COALESCE(SUM(state_before = 2 AND rating > 1), 0),
                    COALESCE(SUM(CASE WHEN answer_ms IS NOT NULL THEN duration_ms END), 0),
                    COUNT(DISTINCT CASE WHEN answer_ms IS NOT NULL THEN card_id * 1000 + (reviewed_at - ?2) / 86400 END)
                 FROM review_log
                 WHERE user_id = ?1 AND rating > 0 AND reviewed_at >= ?2 AND (?3 IS NULL OR card_id IN (SELECT value FROM json_each(?3)))";
            let user_id = access.user_id();
            async move {
                let q =
                    sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64, i64)>(
                        sql,
                    )
                    .bind(user_id)
                    .bind(from)
                    .bind(reach);
                q.fetch_one(&self.db).await
            }
        };
        let (n, cards, ms, ..) = since(clock.start_of_today()).await?;
        stats.reviews_today = n;
        stats.cards_today = cards;
        // Each card's first answer of the day.
        stats.cards_right_today = sqlx::query_scalar(
            "SELECT COALESCE(SUM(rating > 1), 0) FROM review_log WHERE id IN (
                SELECT MIN(id) FROM review_log
                WHERE user_id = ?1 AND rating > 0 AND reviewed_at >= ?2 AND (?3 IS NULL OR card_id IN (SELECT value FROM json_each(?3)))
                GROUP BY card_id)",
        )
        .bind(access.user_id())
        .bind(clock.start_of_today())
        .bind(reach)
        .fetch_one(&self.db)
        .await?;
        stats.right_today = (cards > 0).then(|| {
            num::i64_f64(stats.cards_right_today) / num::i64_f64(cards)
        });
        let thirty = clock.day_start(today - Duration::days(30));
        let (look_today, look_30d) =
            self.look_ms(access, reach, clock.start_of_today(), thirty).await?;
        stats.minutes_today =
            (num::i64_f64(ms + look_today) / 60_000.0 * 10.0).round() / 10.0;
        let (n, _, _, review_total, passed, timed_ms, timed) =
            since(thirty).await?;
        stats.reviews_30d = n;
        stats.retention_sample_30d = review_total;
        if review_total > 0 {
            stats.true_retention_30d =
                Some(num::i64_f64(passed) / num::i64_f64(review_total));
        }
        if timed >= 10 {
            stats.seconds_per_card = Some(
                num::i64_f64(timed_ms + look_30d)
                    / num::i64_f64(timed)
                    / 1000.0,
            );
        }

        Ok(())
    }

    /// Time on first looks (no answer is logged for them) from `recent`
    /// on, and from `from` on.
    pub(crate) async fn look_ms(
        &self,
        access: &Access,
        reach: &Reach,
        recent: i64,
        from: i64,
    ) -> Result<(i64, i64)> {
        Ok(sqlx::query_as(
            "SELECT COALESCE(SUM(CASE WHEN first_look_at >= ?1 THEN first_look_ms END), 0),
                COALESCE(SUM(first_look_ms), 0)
             FROM cards WHERE user_id = ?2 AND first_look_at >= ?3 AND (?4 IS NULL OR id IN (SELECT value FROM json_each(?4)))",
        )
        .bind(recent)
        .bind(access.user_id())
        .bind(from)
        .bind(reach)
        .fetch_one(&self.db)
        .await?)
    }

    /// Days in a row with a review, up to a year back; today counts once it
    /// has one, and doesn't break the streak before it has.
    async fn streak(
        &self,
        access: &Access,
        reach: &Reach,
        clock: &Clock,
    ) -> Result<i64> {
        let today = clock.today();
        // One query asks every day of the last year at once: each pair is a
        // day's start and end in the user's zone, so DST is the clock's job.
        let days = day_bounds(
            clock,
            (0..=STREAK_DAYS).map(|back| today - Duration::days(back)),
        );
        let sql = "SELECT CAST(d.key AS INTEGER) FROM json_each(?1) d WHERE EXISTS (SELECT 1 FROM review_log
                WHERE user_id = ?2 AND rating > 0 AND reviewed_at >= d.value ->> 0 AND reviewed_at < d.value ->> 1
                AND (?3 IS NULL OR card_id IN (SELECT value FROM json_each(?3))))";
        let studied: Vec<i64> = sqlx::query_scalar(sql)
            .bind(Json(&days))
            .bind(access.user_id())
            .bind(reach)
            .fetch_all(&self.db)
            .await?;
        Ok(streak_days(&studied))
    }

    /// The last `days` against the stretch before: answers, time spent,
    /// recall when due (in all and per tag), how long thinking took, and
    /// the answers per day (per week once `days` is over a month).
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn period(
        &self,
        access: &Access,
        tag: Option<&str>,
        days: i64,
    ) -> Result<Period> {
        let reach = &self.reach(access, tag).await?;
        let clock = access.user.clock();
        let today = clock.today();
        let first_day = today - Duration::days(days - 1);
        let from = clock.day_start(first_day);
        let before = clock.day_start(today - Duration::days(2 * days - 1));
        let mut p = Period { days, ..Period::default() };
        // A deleted question's answers aim for the account's default.
        let (now, previous, ms, reviews, recalled, aim): (i64, i64, i64, i64, i64, Option<f64>) = sqlx::query_as(
            "SELECT COALESCE(SUM(r.reviewed_at >= ?1), 0), COALESCE(SUM(r.reviewed_at < ?1), 0),
                COALESCE(SUM(CASE WHEN r.reviewed_at >= ?1 AND r.answer_ms IS NOT NULL THEN r.duration_ms END), 0),
                COALESCE(SUM(r.reviewed_at >= ?1 AND r.state_before = 2), 0),
                COALESCE(SUM(r.reviewed_at >= ?1 AND r.state_before = 2 AND r.rating > 1), 0),
                AVG(CASE WHEN r.reviewed_at >= ?1 AND r.state_before = 2 THEN COALESCE(c.desired_retention, ?5) END)
             FROM review_log r LEFT JOIN cards c ON c.id = r.card_id
             WHERE r.user_id = ?2 AND r.rating > 0 AND r.reviewed_at >= ?3
                AND (?4 IS NULL OR r.card_id IN (SELECT value FROM json_each(?4)))",
        )
        .bind(from)
        .bind(access.user_id())
        .bind(before)
        .bind(reach)
        .bind(access.user.desired_retention)
        .fetch_one(&self.db)
        .await?;
        p.reviews = now;
        p.previous = previous;
        p.ms = ms + self.look_ms(access, reach, from, from).await?.0;
        p.recall = Recall { reviews, recalled, aim };
        // Per tag: a card's answer counts under each of its tags.
        let by_tag: Vec<(String, i64, i64, Option<f64>)> = sqlx::query_as(
            "SELECT t.tag, COUNT(*), COALESCE(SUM(r.rating > 1), 0), AVG(c.desired_retention)
             FROM review_log r JOIN card_tags t ON t.card_id = r.card_id
             JOIN cards c ON c.id = r.card_id
             WHERE r.user_id = ?1 AND r.rating > 0 AND r.reviewed_at >= ?2 AND r.state_before = 2
                AND (?3 IS NULL OR r.card_id IN (SELECT value FROM json_each(?3)))
             GROUP BY t.tag ORDER BY t.tag",
        )
        .bind(access.user_id())
        .bind(from)
        .bind(reach)
        .fetch_all(&self.db)
        .await?;
        p.by_tag = by_tag
            .into_iter()
            .map(|(t, reviews, recalled, aim)| {
                (t, Recall { reviews, recalled, aim })
            })
            .collect();
        // The very first answer, and the first with its time; and the first
        // timed first look.
        let (first, first_timed, first_look): (
            Option<i64>,
            Option<i64>,
            Option<i64>,
        ) = sqlx::query_as(
            "SELECT MIN(reviewed_at), MIN(CASE WHEN answer_ms IS NOT NULL THEN reviewed_at END),
                 (SELECT MIN(first_look_at) FROM cards
                     WHERE user_id = ?1 AND first_look_ms IS NOT NULL AND (?2 IS NULL OR id IN (SELECT value FROM json_each(?2))))
             FROM review_log WHERE user_id = ?1 AND rating > 0
                AND (?2 IS NULL OR card_id IN (SELECT value FROM json_each(?2)))",
        )
        .bind(access.user_id())
        .bind(reach)
        .fetch_one(&self.db)
        .await?;
        let first_timed = first_timed.into_iter().chain(first_look).min();
        // Days from a first moment to today, within the stretch.
        let span =
            |at: i64| (today - clock.date_of(at).max(first_day)).num_days() + 1;
        let inside =
            |at: i64| Some(clock.date_of(at)).filter(|d| *d > first_day);
        p.since = first.and_then(inside);
        p.timed_days = first_timed.map_or(0, span);
        p.timed_since = first_timed
            .and_then(inside)
            .filter(|t| p.since.is_none_or(|s| *t > s));
        p.comparable = first.is_some_and(|f| {
            clock.date_of(f) <= first_day - Duration::days(days)
        });
        p.active_days = first.map_or(days, span);
        // One JSON array: a year is tens of thousands of answers.
        let Json(mut think): Json<Vec<i64>> = sqlx::query_scalar(
            "SELECT json_group_array(think_ms) FROM review_log
             WHERE user_id = ?1 AND rating > 0 AND think_ms IS NOT NULL AND timed_out = 0 AND reviewed_at >= ?2
                AND (?3 IS NULL OR card_id IN (SELECT value FROM json_each(?3)))",
        )
        .bind(access.user_id())
        .bind(from)
        .bind(reach)
        .fetch_one(&self.db)
        .await?;
        p.times = TimeBins::of(&mut think);
        // Bars back to the first answer: none for days before it.
        p.bar_days = if p.active_days > 31 { 7 } else { 1 };
        let n = (p.active_days + p.bar_days - 1) / p.bar_days;
        let bars_from = today - Duration::days(n * p.bar_days - 1);
        p.bars = self
            .bars(access, reach, bars_from, n * p.bar_days, p.bar_days)
            .await?;
        Ok(p)
    }

    /// Answers per bar of `bar_days` days, from `first_day` on, oldest
    /// first. Counted per bar in the database: a year is tens of thousands
    /// of answers for a heavy user, too many to ship.
    async fn bars(
        &self,
        access: &Access,
        reach: &Reach,
        first_day: NaiveDate,
        days: i64,
        bar_days: i64,
    ) -> Result<Vec<(NaiveDate, i64)>> {
        let clock = access.user.clock();
        let starts: Vec<NaiveDate> = (0..days / bar_days)
            .map(|i| first_day + Duration::days(i * bar_days))
            .collect();
        let bounds: Vec<(i64, i64)> = starts
            .iter()
            .map(|d| {
                (
                    clock.day_start(*d),
                    clock.day_start(*d + Duration::days(bar_days)),
                )
            })
            .collect();
        let sql = "SELECT CAST(d.key AS INTEGER), COUNT(*)
             FROM json_each(?1) d JOIN review_log r ON r.user_id = ?2 AND r.reviewed_at >= d.value ->> 0
                 AND r.reviewed_at < d.value ->> 1
             WHERE r.rating > 0 AND (?3 IS NULL OR r.card_id IN (SELECT value FROM json_each(?3)))
             GROUP BY d.key";
        let rows: Vec<(i64, i64)> = sqlx::query_as(sql)
            .bind(Json(bounds))
            .bind(access.user_id())
            .bind(reach)
            .fetch_all(&self.db)
            .await?;
        let mut counts = vec![0i64; starts.len()];
        for (i, n) in rows {
            if let Some(c) = counts.get_mut(num::i64_usize(i)) {
                *c = n;
            }
        }
        Ok(starts.into_iter().zip(counts).collect())
    }
}

/// One answer as the coach and the weekly review read it.
pub(crate) struct Answer {
    pub card_id: i64,
    pub rating: i64,
    pub state_before: CardState,
    pub reviewed_at: i64,
    /// Time on the card: measured, or the server's rough guess.
    pub duration_ms: Option<i64>,
    /// Whether the browser measured that time (`answer_ms` is set).
    /// Before 2026-11-21, and without JavaScript, the duration is only the
    /// server's rough guess (whole seconds, capped at a minute, pauses
    /// included): time on Stats counts only measured answers.
    pub measured: bool,
    /// The recall its card aims for; `None` once the card is deleted.
    pub aim: Option<f64>,
}

impl App {
    /// The user's own answers in reach from `since` on, oldest first,
    /// imports left out. Read as one JSON array: six weeks are tens of thousands of
    /// answers for a heavy user, and sqlx hands rows over one at a time.
    pub(crate) async fn answers_since(
        &self,
        access: &Access,
        since: i64,
    ) -> Result<Vec<Answer>> {
        type Row = (i64, i64, i64, i64, Option<i64>, bool, Option<f64>);
        let Json(rows): Json<Vec<Row>> = sqlx::query_scalar(
            "SELECT json_group_array(json_array(card_id, rating, state_before, reviewed_at, duration_ms,
                 json(CASE WHEN answer_ms IS NOT NULL THEN 'true' ELSE 'false' END), aim))
             FROM (SELECT r.card_id, r.rating, r.state_before, r.reviewed_at, r.duration_ms, r.answer_ms,
                       c.desired_retention AS aim
                   FROM review_log r LEFT JOIN cards c ON c.id = r.card_id
                   WHERE r.user_id = ?1 AND r.rating > 0 AND r.source != 'import' AND r.reviewed_at >= ?2
                     AND (?3 IS NULL OR r.card_id IN (SELECT value FROM json_each(?3)))
                   ORDER BY r.reviewed_at, r.id)",
        )
        .bind(access.user_id())
        .bind(since)
        .bind(self.reach(access, None).await?)
        .fetch_one(&self.db)
        .await?;
        rows.into_iter()
            .map(
                |(
                    card_id,
                    rating,
                    state,
                    reviewed_at,
                    duration_ms,
                    measured,
                    aim,
                )| {
                    let state_before = CardState::from_stored(state)
                        .ok_or_else(|| {
                            AppError::Internal(anyhow::anyhow!(
                                "an answer has the unknown state {state}"
                            ))
                        })?;
                    Ok(Answer {
                        card_id,
                        rating,
                        state_before,
                        reviewed_at,
                        duration_ms,
                        measured,
                        aim,
                    })
                },
            )
            .collect()
    }
}

/// Each day's start and end in the user's zone, for queries that count
/// per day with `json_each`: the clock knows DST and rollover, SQL doesn't.
fn day_bounds(
    clock: &Clock,
    days: impl Iterator<Item = NaiveDate>,
) -> Vec<(i64, i64)> {
    days.map(|day| {
        (clock.day_start(day), clock.day_start(day + Duration::days(1)))
    })
    .collect()
}

/// Thinking times in bars of equal width on a log scale, the median in
/// the middle bar: times are skewed (a long tail of slow answers), and on
/// a log scale they spread about evenly on both sides of the median.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TimeBins {
    pub median_ms: i64,
    /// Where each bar after the first starts, in ms; the first bar holds
    /// everything below `edges[0]`, the last everything from its edge on.
    pub edges: [i64; Self::BARS - 1],
    pub counts: [i64; Self::BARS],
}

impl TimeBins {
    /// Odd, so one bar sits in the middle.
    pub const BARS: usize = 11;
    pub const MIDDLE: usize = Self::BARS / 2;

    /// Bins the times (sorted in place). The inner bars reach from the
    /// median down to the 5th and up to the 95th percentile, whichever is
    /// further, at least 1.5x and at most 10x either way; the first and
    /// last bar hold the rest.
    pub fn of(ms: &mut [i64]) -> Option<Self> {
        if ms.is_empty() {
            return None;
        }
        ms.sort_unstable();
        let n = ms.len();
        let get = |i: usize| ms.get(i).copied().unwrap_or(0);
        let at = |q: usize| get((n - 1) * q / 100);
        let median_ms = if n % 2 == 1 {
            get(n / 2)
        } else {
            i64::midpoint(get(n / 2 - 1), get(n / 2))
        };
        // Floor at 100 ms so a zero median still gives a scale.
        let m = num::i64_f64(median_ms.max(100));
        let ln = |x: i64| (m / num::i64_f64(x.max(1))).ln().abs();
        let reach = ln(at(5)).max(ln(at(95))).clamp(1.5_f64.ln(), 10_f64.ln());
        // Inner bars (all but the two ends) share the reach evenly.
        let step = 2.0 * reach / num::usize_f64(Self::BARS - 2);
        let mut edges = [0; Self::BARS - 1];
        for (k, e) in edges.iter_mut().enumerate() {
            let from_middle =
                num::usize_f64(k) + 0.5 - num::usize_f64(Self::MIDDLE);
            *e = num::f64_i64((m * (from_middle * step).exp()).round());
        }
        let mut counts = [0; Self::BARS];
        for t in ms.iter() {
            // Never past the last bar: there is one more bar than edges.
            if let Some(c) = counts.get_mut(edges.partition_point(|e| e <= t)) {
                *c += 1;
            }
        }
        Some(Self { median_ms, edges, counts })
    }
}

#[cfg(test)]
mod time_bins_tests {
    use super::TimeBins;

    #[test]
    fn the_median_sits_in_the_middle_bar() {
        // Skewed: most answers quick, a long tail of slow ones.
        let mut ms: Vec<i64> = (0..200)
            .map(|i| 1_500 + i * 15 + if i % 10 == 0 { 40_000 } else { 0 })
            .collect();
        let b = TimeBins::of(&mut ms).unwrap();
        let m = TimeBins::MIDDLE;
        assert!(b.edges[m - 1] <= b.median_ms && b.median_ms < b.edges[m]);
        assert_eq!(b.counts.iter().sum::<i64>(), 200);
        // Even on a log scale: the middle bar's ends are as far from the
        // median by ratio.
        let f = crate::num::i64_f64;
        let (lo, hi) = (f(b.edges[m - 1]), f(b.edges[m]));
        let m = f(b.median_ms.max(100));
        assert!(((m / lo) - (hi / m)).abs() < 0.01);
    }

    #[test]
    fn one_answer_or_none() {
        assert_eq!(TimeBins::of(&mut []), None);
        let b = TimeBins::of(&mut [3_000]).unwrap();
        assert_eq!(b.median_ms, 3_000);
        assert_eq!(b.counts[TimeBins::MIDDLE], 1);
        // At least 1.5x either way.
        assert_eq!(b.edges[0], 2_000);
        assert_eq!(b.edges[TimeBins::BARS - 2], 4_500);
    }
}

/// How far back the streak looks, in days.
const STREAK_DAYS: i64 = 365;

/// The streak from the days studied, counted back from today (0 = today):
/// consecutive days up to yesterday, plus today once it is studied, so an
/// unfinished today doesn't break it.
fn streak_days(studied: &[i64]) -> i64 {
    let set: std::collections::HashSet<i64> = studied.iter().copied().collect();
    let first = i64::from(!set.contains(&0));
    (first..=STREAK_DAYS).take_while(|d| set.contains(d)).fold(0, |n, _| n + 1)
}

#[cfg(test)]
mod streak_tests {
    use super::streak_days;

    #[test]
    fn today_counts_once_studied_and_never_breaks_the_streak() {
        assert_eq!(streak_days(&[]), 0);
        assert_eq!(streak_days(&[0]), 1);
        assert_eq!(streak_days(&[1, 2, 3]), 3, "not yet studied today");
        assert_eq!(streak_days(&[0, 1, 2, 4]), 3, "a gap ends it");
        assert_eq!(streak_days(&[2, 3]), 0, "missed yesterday");
        assert_eq!(
            streak_days(&(0..400).collect::<Vec<_>>()),
            366,
            "capped at a year"
        );
    }
}

/// The chance to recall a learned question now, from its stability and
/// last review (difficulty doesn't enter the forgetting curve).
fn recall_now(stability: f64, last_review: i64, now: i64, decay: f32) -> f64 {
    let elapsed = num::i64_f32((now - last_review).max(0)) / 86_400.0;
    let memory = fsrs::MemoryState {
        stability: num::f64_f32(stability),
        difficulty: 5.0,
    };
    f64::from(fsrs::current_retrievability(memory, elapsed, decay))
}
