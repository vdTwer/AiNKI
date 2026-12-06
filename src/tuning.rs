//! Fitting FSRS to the user and showing what settings cost: per-preset
//! parameters, the optimizer (which only keeps parameters that fit better),
//! monthly re-optimization, the workload simulator and the calibration view.
//!
//! Following the FSRS project's and Anki's guidance (2025): re-optimize about
//! once a month; give material that behaves differently its own preset and
//! parameters once it has a few hundred reviews; and show the workload of a
//! desired retention by simulation rather than suggest one "optimal" value
//! (Anki 25.07 removed its "compute minimum recommended retention").

use sqlx::types::Json;
use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    App,
    auth::{Access, User},
    error::{AppError, Result},
    now, num,
    scheduler::{self, CardState},
    service::id_list,
};

/// A preset gets parameters of its own from this many reviews on.
pub const PRESET_MIN_REVIEWS: usize = 400;
/// Automatic optimization: at most this often...
const AUTO_EVERY_SECS: i64 = 30 * 86_400;
/// ...once there are this many reviews in all...
const AUTO_MIN_REVIEWS: i64 = 400;
/// ...and this many new ones since the last run.
const AUTO_MIN_NEW_REVIEWS: i64 = 100;

/// Which FSRS parameters apply to which deck: its preset's own, or the
/// user's (which may be the defaults, an empty list).
pub struct ParamBook {
    user: Vec<f32>,
    by_deck: HashMap<i64, Vec<f32>>,
}

impl ParamBook {
    pub fn for_deck(&self, deck_id: i64) -> &[f32] {
        self.by_deck.get(&deck_id).map_or(&self.user, Vec::as_slice)
    }
}

/// One review in the optimizer's input, keyed by card (negative: a part
/// of a cloze).
#[derive(sqlx::FromRow)]
struct Row {
    card_id: i64,
    deck_id: i64,
    rating: i64,
    reviewed_at: i64,
    state_before: CardState,
}

/// What the optimizer learns from, per card: the reviews since the card
/// was last reset, when they start from the card being new.
struct History {
    card_id: i64,
    deck_id: i64,
    reviews: Vec<fsrs::FSRSReview>,
}

fn training_set(
    histories: &[&History],
) -> (Vec<fsrs::FSRSItem>, Vec<i64>, usize) {
    let mut items = Vec::new();
    let mut card_ids = Vec::new();
    let mut used = 0;
    for h in histories {
        used += h.reviews.len();
        for (i, review) in h.reviews.iter().enumerate().skip(1) {
            if review.delta_t > 0
                && let Some(prefix) = h.reviews.get(..=i)
            {
                items.push(fsrs::FSRSItem { reviews: prefix.to_vec() });
                card_ids.push(h.card_id);
            }
        }
    }
    (items, card_ids, used)
}

/// The result of fitting one set of parameters.
#[derive(Debug, Clone, Serialize)]
pub struct Fit {
    /// The parameters now in use for this scope.
    pub parameters: Vec<f32>,
    /// New parameters were found and kept (they predict better).
    pub changed: bool,
    /// How much better the new ones predict, as a share of the old error
    /// (log loss); `None` when nothing was fitted.
    pub improvement: Option<f64>,
    pub reviews: usize,
}

/// Fit parameters and keep them only if they predict this history better
/// than `current` (empty: the defaults). Runs on a blocking thread.
fn fit(
    items: &[fsrs::FSRSItem],
    card_ids: Vec<i64>,
    current: Vec<f32>,
    reviews: usize,
) -> std::result::Result<Fit, fsrs::FSRSError> {
    let new = fsrs::compute_parameters(fsrs::ComputeParametersInput {
        train_set: items.to_vec(),
        card_ids: Some(card_ids),
        ..Default::default()
    })?;
    let loss = |p: &[f32]| -> Option<f32> {
        let model = fsrs::FSRS::new(p).ok()?;
        model.evaluate(items.to_vec(), |_| true).ok().map(|e| e.log_loss)
    };
    let (old_loss, new_loss) = (loss(&current), loss(&new));
    Ok(match (old_loss, new_loss) {
        (Some(o), Some(n)) if n < o => Fit {
            parameters: new,
            changed: true,
            improvement: Some(f64::from((o - n) / o)),
            reviews,
        },
        // A fit that could not be scored at all is kept, as before.
        (None, Some(_)) => {
            Fit { parameters: new, changed: true, improvement: None, reviews }
        }
        _ => Fit {
            parameters: current,
            changed: false,
            improvement: Some(0.0),
            reviews,
        },
    })
}

/// A desired retention and what it would cost.
#[derive(Debug, Clone, Serialize)]
pub struct Workload {
    pub retention: f64,
    /// Average study time per day over the period.
    pub minutes_per_day: f64,
    /// Average reviews per day (new cards not counted).
    pub reviews_per_day: f64,
    /// Cards you would remember at the end, if asked about all of them.
    pub remembered: f64,
    /// This is the preset's own setting.
    pub current: bool,
    /// New cards a day the simulation learns on average: those waiting,
    /// and more at your pace lately, within the preset's limit.
    pub new_per_day: f64,
}

/// One band of predicted recall: what FSRS said and what happened.
#[derive(Debug, Clone, Serialize)]
pub struct CalibrationBin {
    /// The band, as whole percents ("85" to "90").
    pub from: u32,
    pub to: u32,
    pub predicted: f64,
    pub actual: f64,
    pub reviews: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Calibration {
    pub bins: Vec<CalibrationBin>,
    pub predicted: f64,
    pub actual: f64,
    pub reviews: i64,
}

const BANDS: [(u32, u32); 7] =
    [(0, 70), (70, 75), (75, 80), (80, 85), (85, 90), (90, 95), (95, 100)];

/// Days of answers the simulation learns your answer times and buttons
/// from.
const HABIT_DAYS: i64 = 90;
/// Days over which your pace of new cards is measured.
const PACE_DAYS: i64 = 28;

/// A learned card as the workload simulation starts from it.
#[derive(Clone, Copy)]
struct SimCard {
    stability: f32,
    difficulty: f32,
    /// Days since its last review, and until it is due.
    since: f32,
    until: f32,
    lapses: u32,
}

/// How the user answers, from their own review log: seconds per answer
/// and how often each button is pressed, by card state, leaning on the
/// simulator's defaults while the log is short.
#[derive(Clone, Copy)]
struct Habits {
    first_rating_prob: [f32; 4],
    review_rating_prob: [f32; 3],
    learning_step_transitions: [[f32; 4]; 3],
    relearning_step_transitions: [[f32; 4]; 3],
    state_rating_costs: [[f32; 4]; 3],
}

impl Habits {
    /// From answers as (time, card, rating, state before, ms), oldest
    /// first. `day_start` is the start of some day, before every answer.
    fn of(
        answers: &[(i64, i64, i64, i64, Option<i64>)],
        day_start: i64,
    ) -> Self {
        let revlog: Vec<fsrs::RevlogEntry> = answers
            .iter()
            .filter_map(|&(at, card, rating, state, ms)| {
                let review_kind = match CardState::from_stored(state)? {
                    CardState::New | CardState::Learning => {
                        fsrs::RevlogReviewKind::Learning
                    }
                    CardState::Review => fsrs::RevlogReviewKind::Review,
                    CardState::Relearning => fsrs::RevlogReviewKind::Relearning,
                };
                Some(fsrs::RevlogEntry {
                    id: at.saturating_mul(1000),
                    cid: card,
                    button_chosen: u8::try_from(rating).ok()?,
                    taken_millis: ms
                        .and_then(|ms| u32::try_from(ms).ok())
                        .unwrap_or(0),
                    review_kind,
                    ..Default::default()
                })
            })
            .collect();
        let c = fsrs::extract_simulator_config(revlog, day_start, true);
        Self {
            first_rating_prob: c.first_rating_prob,
            review_rating_prob: c.review_rating_prob,
            learning_step_transitions: c.learning_step_transitions,
            relearning_step_transitions: c.relearning_step_transitions,
            state_rating_costs: c.state_rating_costs,
        }
    }
}

/// One preset's workload simulation, to run at several retentions.
struct SimPlan {
    existing: Vec<SimCard>,
    /// New cards to learn over the span.
    to_learn: usize,
    days: usize,
    habits: Habits,
    max_ivl: i64,
    /// New cards learned a day.
    new_per_day: usize,
    reviews_per_day: i64,
    learning_steps: usize,
    relearning_steps: usize,
    /// The preset's own desired retention.
    current: f64,
}

impl SimPlan {
    fn run(
        &self,
        filled: &Arc<Vec<f32>>,
        r: f64,
    ) -> std::result::Result<Workload, fsrs::FSRSError> {
        let current = (r - self.current).abs() < 0.005;
        let h = self.habits;
        let config = fsrs::SimulatorConfig {
            deck_size: self.existing.len() + self.to_learn,
            learn_span: self.days,
            max_cost_perday: f32::MAX,
            max_ivl: num::i64_f32(self.max_ivl),
            learn_limit: self.new_per_day,
            review_limit: num::i64_usize(self.reviews_per_day.max(0)),
            learning_step_count: self.learning_steps,
            relearning_step_count: self.relearning_steps,
            first_rating_prob: h.first_rating_prob,
            review_rating_prob: h.review_rating_prob,
            learning_step_transitions: h.learning_step_transitions,
            relearning_step_transitions: h.relearning_step_transitions,
            state_rating_costs: h.state_rating_costs,
            ..Default::default()
        };
        let pace =
            num::usize_f64(self.to_learn.min(self.new_per_day * self.days))
                / num::usize_f64(self.days.max(1));
        if config.deck_size == 0 {
            return Ok(Workload {
                retention: r,
                minutes_per_day: 0.0,
                reviews_per_day: 0.0,
                remembered: 0.0,
                current,
                new_per_day: 0.0,
            });
        }
        let cards: Vec<fsrs::Card> = (self.existing.iter().enumerate())
            .map(|(i, c)| fsrs::Card {
                id: num::usize_i64(i) + 1,
                difficulty: c.difficulty,
                stability: c.stability,
                last_date: -c.since,
                due: c.until,
                interval: c.since + c.until,
                lapses: c.lapses,
                desired_retention: num::f64_f32(r),
                parameters: filled.clone(),
            })
            .collect();
        let sim = fsrs::simulate(
            &config,
            filled,
            num::f64_f32(r),
            Some(42),
            Some(cards),
        )?;
        let n = num::usize_f64(self.days.max(1));
        Ok(Workload {
            retention: r,
            minutes_per_day: sim
                .cost_per_day
                .iter()
                .map(|c| f64::from(*c))
                .sum::<f64>()
                / 60.0
                / n,
            reviews_per_day: num::usize_f64(
                sim.review_cnt_per_day.iter().sum::<usize>(),
            ) / n,
            remembered: f64::from(
                sim.memorized_cnt_per_day.last().copied().unwrap_or(0.0),
            ),
            current,
            new_per_day: pace,
        })
    }
}

/// Runs `fit` off the async threads: fitting takes seconds.
async fn fit_in_background(
    items: Vec<fsrs::FSRSItem>,
    card_ids: Vec<i64>,
    current: Vec<f32>,
    used: usize,
) -> Result<std::result::Result<Fit, fsrs::FSRSError>> {
    tokio::task::spawn_blocking(move || fit(&items, card_ids, current, used))
        .await
        .map_err(|e| AppError::Internal(e.into()))
}

/// What the settings page says about the last optimization.
fn optimize_note(global: &Fit, used: usize) -> String {
    match (global.changed, global.improvement) {
        (true, Some(i)) => format!("Fitted to {} reviews; predicts {:.0}% better than before.", used, i * 100.0),
        (true, None) => format!("Fitted to {used} reviews."),
        (false, _) => "Kept the parameters in use: new ones would not predict your reviews better.".to_string(),
    }
}

impl App {
    /// The parameters for every visible deck, read once.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn param_book(&self, access: &Access) -> Result<ParamBook> {
        let rows: Vec<(i64, Json<Vec<f32>>)> = sqlx::query_as(
            "SELECT d.id, p.fsrs_params FROM decks d JOIN presets p ON p.id = d.preset_id WHERE d.user_id = ?",
        )
        .bind(access.user_id())
        .fetch_all(&self.db)
        .await?;
        Ok(ParamBook {
            user: access.user.params(),
            by_deck: rows
                .into_iter()
                .map(|(deck, Json(p))| (deck, p))
                .filter(|(_, p)| !p.is_empty())
                .collect(),
        })
    }

    /// The parameters that schedule one deck.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn deck_params(
        &self,
        access: &Access,
        deck_id: i64,
    ) -> Result<Vec<f32>> {
        let own: Option<Json<Vec<f32>>> = sqlx::query_scalar(
            "SELECT p.fsrs_params FROM decks d JOIN presets p ON p.id = d.preset_id WHERE d.id = ? AND d.user_id = ?",
        )
        .bind(deck_id)
        .bind(access.user_id())
        .fetch_optional(&self.db)
        .await?;
        Ok(own
            .map(|Json(p)| p)
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| access.user.params()))
    }

    async fn histories(&self, user: &User) -> Result<Vec<History>> {
        // A cloze's own rows only summarize its parts (items), so the optimizer
        // learns from the items instead: each item is a card of its own
        // (keyed by its negative id), reset along with its card.
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT r.card_id, c.deck_id, r.rating, r.reviewed_at, r.state_before
             FROM review_log r JOIN cards c ON c.id = r.card_id
             WHERE r.user_id = ?1 AND (r.source != 'agent' OR ?2) AND r.items_asked IS NULL
             UNION ALL
             SELECT -i.item_id, c.deck_id, i.rating, i.reviewed_at, i.state_before
             FROM item_review_log i JOIN review_log r ON r.id = i.review_log_id JOIN cards c ON c.id = r.card_id
             WHERE r.user_id = ?1 AND (r.source != 'agent' OR ?2)
               AND i.reviewed_at > COALESCE((SELECT MAX(x.reviewed_at) FROM review_log x
                   WHERE x.card_id = r.card_id AND x.rating = 0), -1)
             ORDER BY 1, 4",
        )
        .bind(user.id)
        .bind(user.optimize_include_agent)
        .fetch_all(&self.db)
        .await?;
        let clock = user.clock();
        let mut by_card: Vec<(i64, i64, Vec<&Row>)> = Vec::new();
        for r in &rows {
            match by_card.last_mut() {
                Some((id, _, v)) if *id == r.card_id => v.push(r),
                _ => by_card.push((r.card_id, r.deck_id, vec![r])),
            }
        }
        let mut out = Vec::new();
        for (card_id, deck_id, logs) in by_card {
            // Only history after the last reset, and only if it starts from
            // the card being new (otherwise the memory state is unknown).
            let start =
                logs.iter().rposition(|l| l.rating == 0).map_or(0, |i| i + 1);
            let logs = logs.get(start..).unwrap_or_default();
            if logs.first().is_none_or(|l| l.state_before != CardState::New) {
                continue;
            }
            let mut reviews = Vec::new();
            let mut prev: Option<i64> = None;
            for l in logs {
                let delta = prev
                    .map_or(0, |p| clock.days_between(p, l.reviewed_at).max(0));
                reviews.push(fsrs::FSRSReview {
                    rating: num::i64_u32(l.rating.clamp(1, 4)),
                    delta_t: num::i64_u32(delta),
                });
                prev = Some(l.reviewed_at);
            }
            out.push(History { card_id, deck_id, reviews });
        }
        Ok(out)
    }

    /// Fit FSRS to the user's history: once for everything, and once more
    /// for each preset with enough reviews of its own. New parameters are
    /// only kept where they predict the history better than the ones in use.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only or limited to some decks.
    /// - `BadRequest` if there is too little review history to fit.
    /// - `Internal` if the database or FSRS fails.
    pub async fn optimize_parameters(&self, access: &Access) -> Result<Value> {
        access.require_write()?;
        access.require_all_decks()?;
        self.optimize_user(&access.user).await
    }

    async fn optimize_user(&self, user: &User) -> Result<Value> {
        let histories = self.histories(user).await?;
        let all: Vec<&History> = histories.iter().collect();
        let (items, card_ids, used) = training_set(&all);
        if items.is_empty() {
            return Err(AppError::bad(
                "not enough review history yet (cards need reviews on at least two different days)",
            ));
        }
        let n_items = items.len();
        let global = fit_in_background(items, card_ids, user.params(), used)
            .await?
            .map_err(|e| match e {
                fsrs::FSRSError::NotEnoughData => AppError::bad(
                    "not enough review history yet to optimize; keep studying",
                ),
                e => e.into(),
            })?;
        let t = now();
        if global.changed {
            sqlx::query("UPDATE users SET fsrs_params = ?, fsrs_params_updated_at = ? WHERE id = ?")
                .bind(Json(&global.parameters))
                .bind(t)
                .bind(user.id)
                .execute(&self.db)
                .await?;
        }
        let preset_results = self
            .optimize_presets(user, &histories, &global.parameters, t)
            .await?;
        let note = optimize_note(&global, used);
        let reviews_now = self.optimizable_reviews_of(user).await?;
        sqlx::query("UPDATE users SET optimized_at = ?, optimized_reviews = ?, optimize_note = ? WHERE id = ?")
            .bind(t)
            .bind(reviews_now)
            .bind(&note)
            .bind(user.id)
            .execute(&self.db)
            .await?;
        Ok(json!({
            "parameters": global.parameters,
            "changed": global.changed,
            "improvement": global.improvement,
            "note": note,
            "reviews_used": used,
            "training_items": n_items,
            "presets": preset_results,
        }))
    }

    /// Presets with enough reviews get their own parameters, starting from
    /// the user's (`global`); the others drop theirs and use the user's.
    async fn optimize_presets(
        &self,
        user: &User,
        histories: &[History],
        global: &[f32],
        t: i64,
    ) -> Result<Vec<Value>> {
        #[derive(sqlx::FromRow)]
        struct P {
            id: i64,
            name: String,
            fsrs_params: Json<Vec<f32>>,
        }
        let presets: Vec<P> = sqlx::query_as(
            "SELECT id, name, fsrs_params FROM presets WHERE user_id = ?",
        )
        .bind(user.id)
        .fetch_all(&self.db)
        .await?;
        let deck_preset: HashMap<i64, i64> = sqlx::query_as::<_, (i64, i64)>(
            "SELECT id, preset_id FROM decks WHERE user_id = ?",
        )
        .bind(user.id)
        .fetch_all(&self.db)
        .await?
        .into_iter()
        .collect();
        let mut results = Vec::new();
        for p in presets {
            let mine: Vec<&History> = histories
                .iter()
                .filter(|h| deck_preset.get(&h.deck_id) == Some(&p.id))
                .collect();
            let reviews: usize = mine.iter().map(|h| h.reviews.len()).sum();
            let Json(own) = p.fsrs_params;
            if reviews < PRESET_MIN_REVIEWS {
                if !own.is_empty() {
                    sqlx::query("UPDATE presets SET fsrs_params = '[]', fsrs_params_updated_at = NULL WHERE id = ?")
                        .bind(p.id)
                        .execute(&self.db)
                        .await?;
                }
                continue;
            }
            let (items, card_ids, used) = training_set(&mine);
            if items.is_empty() {
                continue;
            }
            // A preset starts from the user's parameters: its own must beat those.
            let current = if own.is_empty() { global.to_vec() } else { own };
            let Ok(f) =
                fit_in_background(items, card_ids, current, used).await?
            else {
                continue;
            };
            if f.changed {
                sqlx::query("UPDATE presets SET fsrs_params = ?, fsrs_params_updated_at = ? WHERE id = ?")
                    .bind(Json(&f.parameters))
                    .bind(t)
                    .bind(p.id)
                    .execute(&self.db)
                    .await?;
            }
            results.push(
                json!({ "preset": p.name, "reviews": f.reviews, "changed": f.changed, "improvement": f.improvement }),
            );
        }
        Ok(results)
    }

    /// Count of reviews the optimizer would learn from.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn optimizable_reviews(&self, access: &Access) -> Result<i64> {
        self.optimizable_reviews_of(&access.user).await
    }

    async fn optimizable_reviews_of(&self, user: &User) -> Result<i64> {
        Ok(sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM review_log WHERE user_id = ?1 AND rating > 0
                    AND items_asked IS NULL AND (source != 'agent' OR ?2))
                  + (SELECT COUNT(*) FROM item_review_log i JOIN review_log r ON r.id = i.review_log_id
                    WHERE r.user_id = ?1 AND (r.source != 'agent' OR ?2))",
        )
        .bind(user.id)
        .bind(user.optimize_include_agent)
        .fetch_one(&self.db)
        .await?)
    }

    /// Re-optimize everyone who wants it: about once a month, when there
    /// are enough new reviews. Called from the hourly cleanup.
    ///
    /// # Errors
    ///
    /// An error if the database fails; a user whose fit fails is logged and skipped.
    pub async fn auto_optimize(&self) -> anyhow::Result<()> {
        let users: Vec<User> = sqlx::query_as(
            "SELECT * FROM users WHERE auto_optimize = 1 AND (optimized_at IS NULL OR optimized_at < ?)",
        )
        .bind(now() - AUTO_EVERY_SECS)
        .fetch_all(&self.db)
        .await?;
        for user in users {
            let reviews = self.optimizable_reviews_of(&user).await?;
            if reviews < AUTO_MIN_REVIEWS
                || reviews - user.optimized_reviews < AUTO_MIN_NEW_REVIEWS
            {
                continue;
            }
            if let Err(e) = self.optimize_user(&user).await {
                tracing::info!(
                    "automatic optimization skipped for user {}: {e:?}",
                    user.id
                );
            }
        }
        Ok(())
    }

    /// Simulate a preset's decks for `days` at several desired retentions:
    /// study time, reviews, and how much you would remember at the end. It
    /// answers as you do (your times and buttons, from your log), learns
    /// the new cards there are within the preset's daily limit, and adds
    /// more at the pace new cards were started over the last four weeks.
    ///
    /// # Errors
    ///
    /// - `NotFound` if the preset isn't the user's.
    /// - `Internal` if the database fails or the FSRS parameters are broken.
    pub async fn workload(
        &self,
        access: &Access,
        preset_id: i64,
        days: usize,
    ) -> Result<Vec<Workload>> {
        let preset = self.preset(access, preset_id).await?;
        let deck_ids: Vec<i64> = self
            .decks(access)
            .await?
            .into_iter()
            .filter(|d| d.preset_id == preset_id)
            .map(|d| d.id)
            .collect();
        let own = preset_params(self, preset_id).await?;
        let params = if own.is_empty() { access.user.params() } else { own };
        let (existing, new_cards) =
            self.simulator_cards(access, &deck_ids).await?;
        let (habits, pace) = self.answer_habits(access, &deck_ids).await?;
        let limit = num::i64_usize(preset.new_per_day.max(0));
        // The new cards there are wait for the preset's daily limit; more
        // come at the pace new cards were started lately.
        let added = pace.map_or(0, |p| {
            num::i64_usize(num::f64_i64((p * num::usize_f64(days)).round()))
        });
        let to_learn = new_cards + added;
        let current = preset.desired_retention;
        let mut retentions = vec![0.80, 0.85, 0.90, 0.95];
        if !retentions.iter().any(|r: &f64| (r - current).abs() < 0.005) {
            retentions.push(current);
            retentions.sort_by(f64::total_cmp);
        }
        let plan = SimPlan {
            to_learn,
            existing,
            days,
            habits,
            max_ivl: preset.max_interval,
            new_per_day: limit,
            reviews_per_day: preset.reviews_per_day,
            learning_steps: scheduler::parse_steps(&preset.learning_steps)
                .map_err(AppError::BadRequest)?
                .len(),
            relearning_steps: scheduler::parse_steps(&preset.relearning_steps)
                .map_err(AppError::BadRequest)?
                .len(),
            current,
        };
        let out = tokio::task::spawn_blocking(
            move || -> std::result::Result<Vec<Workload>, fsrs::FSRSError> {
                let filled =
                    Arc::new(fsrs::check_and_fill_parameters(&params)?);
                retentions.into_iter().map(|r| plan.run(&filled, r)).collect()
            },
        )
        .await
        .map_err(|e| AppError::Internal(e.into()))??;
        Ok(out)
    }

    /// How the user answers (see `Habits`), from the last `HABIT_DAYS` of
    /// answers in every deck; and how many new cards a day these decks
    /// took on over the last `PACE_DAYS`, or since their first answer if
    /// that is later. `None` when these decks have no answers yet.
    async fn answer_habits(
        &self,
        access: &Access,
        deck_ids: &[i64],
    ) -> Result<(Habits, Option<f64>)> {
        let clock = access.user.clock();
        let today = clock.start_of_today();
        type Row = (i64, i64, i64, i64, i64, Option<i64>);
        // One JSON array: months of answers are tens of thousands of rows.
        let Json(rows): Json<Vec<Row>> = sqlx::query_scalar(
            "SELECT json_group_array(json_array(reviewed_at, card_id, deck_id, rating, state_before,
                 CASE WHEN answer_ms IS NOT NULL THEN duration_ms END))
             FROM (SELECT * FROM review_log WHERE user_id = ? AND rating > 0 AND reviewed_at >= ?
                   ORDER BY reviewed_at, id)",
        )
        .bind(access.user_id())
        .bind(today - HABIT_DAYS * 86_400)
        .fetch_one(&self.db)
        .await?;
        let answers: Vec<_> = rows
            .iter()
            .map(|&(at, card, _, rating, state, ms)| {
                (at, card, rating, state, ms)
            })
            .collect();
        let habits = Habits::of(&answers, today - (HABIT_DAYS + 1) * 86_400);
        let first: Option<i64> = sqlx::query_scalar(
            "SELECT MIN((SELECT r.reviewed_at FROM review_log r
                 WHERE r.deck_id = d.value AND r.user_id = ? AND r.rating > 0
                 ORDER BY r.reviewed_at LIMIT 1))
             FROM json_each(?) d",
        )
        .bind(access.user_id())
        .bind(id_list(deck_ids))
        .fetch_one(&self.db)
        .await?;
        let pace = first.map(|first| {
            let since = (today + 86_400 - PACE_DAYS * 86_400).max(first);
            let started = rows
                .iter()
                .filter(|&&(at, _, deck, _, state, _)| {
                    at >= since
                        && state == CardState::New as i64
                        && deck_ids.contains(&deck)
                })
                .map(|r| r.1)
                .collect::<std::collections::HashSet<i64>>()
                .len();
            let days = (num::i64_f64(clock.now - since) / 86_400.0).max(1.0);
            num::usize_f64(started) / days
        });
        Ok((habits, pace))
    }

    /// The learned cards of these decks as the simulator sees them (days
    /// from today), and how many are still new.
    async fn simulator_cards(
        &self,
        access: &Access,
        deck_ids: &[i64],
    ) -> Result<(Vec<SimCard>, usize)> {
        let clock = access.user.clock();
        // state, stability, difficulty, due, last review, lapses
        type Row = (CardState, Option<f64>, Option<f64>, i64, Option<i64>, i64);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT state, stability, difficulty, due, last_review, lapses FROM cards
             WHERE user_id = ? AND suspended = 0 AND deck_id IN (SELECT value FROM json_each(?))",
        )
        .bind(access.user_id())
        .bind(id_list(deck_ids))
        .fetch_all(&self.db)
        .await?;
        let mut existing = Vec::new();
        let mut new_cards = 0usize;
        for (state, s, d, due, last, lapses) in rows {
            match (state, s, d, last) {
                (CardState::New, ..) => new_cards += 1,
                (_, Some(s), Some(d), Some(last)) => existing.push(SimCard {
                    stability: num::f64_f32(s),
                    difficulty: num::f64_f32(d),
                    since: num::i64_f32(clock.now - last) / 86_400.0,
                    until: (num::i64_f32(due - clock.now) / 86_400.0).max(0.0),
                    lapses: num::i64_u32(lapses),
                }),
                _ => {}
            }
        }
        Ok((existing, new_cards))
    }

    /// How well FSRS's predictions match what happened, over the last year:
    /// reviews of learned cards, grouped by the recall chance FSRS gave
    /// them, against the share actually remembered.
    ///
    /// # Errors
    ///
    /// - `NotFound` if a deck is given that the access doesn't see.
    /// - `Internal` if the database fails.
    pub async fn calibration(
        &self,
        access: &Access,
        deck_id: Option<i64>,
    ) -> Result<Calibration> {
        let book = self.param_book(access).await?;
        let deck_ids: Vec<i64> = match deck_id {
            Some(id) => vec![self.deck(access, id).await?.id],
            None => {
                self.decks(access).await?.into_iter().map(|d| d.id).collect()
            }
        };
        let mut out = Calibration {
            bins: vec![],
            predicted: 0.0,
            actual: 0.0,
            reviews: 0,
        };
        if deck_ids.is_empty() {
            return Ok(out);
        }
        let sql = "SELECT deck_id, rating, reviewed_at,
                json_extract(prev_card, '$.stability'), json_extract(prev_card, '$.last_review')
             FROM review_log
             WHERE user_id = ? AND reviewed_at >= ? AND rating > 0 AND state_before = 2
               AND items_asked IS NULL AND prev_card IS NOT NULL AND source != 'import'
               AND deck_id IN (SELECT value FROM json_each(?))";
        let q =
            sqlx::query_as::<_, (i64, i64, i64, Option<f64>, Option<i64>)>(sql)
                .bind(access.user_id())
                .bind(now() - 365 * 86_400)
                .bind(id_list(&deck_ids));
        let mut sums = [(0.0f64, 0i64, 0i64); BANDS.len()];
        for (deck, rating, at, s, last) in q.fetch_all(&self.db).await? {
            let (Some(s), Some(last)) = (s, last) else { continue };
            let elapsed = num::i64_f32((at - last).max(0)) / 86_400.0;
            let memory = fsrs::MemoryState {
                stability: num::f64_f32(s),
                difficulty: 5.0,
            };
            let r = f64::from(fsrs::current_retrievability(
                memory,
                elapsed,
                scheduler::decay_for(book.for_deck(deck))?,
            ));
            let pct =
                num::i64_u32(num::f64_i64((r * 100.0).clamp(0.0, 99.999)));
            let band = BANDS
                .iter()
                .position(|(from, to)| pct >= *from && pct < *to)
                .unwrap_or(0);
            if let Some(sum) = sums.get_mut(band) {
                sum.0 += r;
                sum.1 += i64::from(rating > 1);
                sum.2 += 1;
            }
        }
        let total: i64 = sums.iter().map(|s| s.2).sum();
        if total == 0 {
            return Ok(out);
        }
        out.reviews = total;
        out.predicted =
            sums.iter().map(|s| s.0).sum::<f64>() / num::i64_f64(total);
        out.actual = num::i64_f64(sums.iter().map(|s| s.1).sum::<i64>())
            / num::i64_f64(total);
        out.bins = BANDS
            .iter()
            .zip(sums)
            .filter(|(_, s)| s.2 > 0)
            .map(|(&(from, to), (p, ok, n))| CalibrationBin {
                from,
                to,
                predicted: p / num::i64_f64(n),
                actual: num::i64_f64(ok) / num::i64_f64(n),
                reviews: n,
            })
            .collect();
        Ok(out)
    }

    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn set_auto_optimize(
        &self,
        user_id: i64,
        on: bool,
    ) -> Result<()> {
        sqlx::query("UPDATE users SET auto_optimize = ? WHERE id = ?")
            .bind(on)
            .bind(user_id)
            .execute(&self.db)
            .await?;
        Ok(())
    }
}

async fn preset_params(app: &App, preset_id: i64) -> Result<Vec<f32>> {
    let Json(params) =
        sqlx::query_scalar("SELECT fsrs_params FROM presets WHERE id = ?")
            .bind(preset_id)
            .fetch_one(&app.db)
            .await?;
    Ok(params)
}

#[cfg(test)]
mod habit_tests {
    use super::Habits;

    #[test]
    fn answer_times_and_buttons_come_from_the_log() {
        let default = fsrs::SimulatorConfig::default();
        // 200 reviews over 200 days: 4 s each, one in ten forgotten.
        let answers: Vec<_> = (0..200)
            .map(|i| {
                let rating = if i % 10 == 0 { 1 } else { 3 };
                (i * 86_400 + 3_600, i, rating, 2, Some(4_000))
            })
            .collect();
        let h = Habits::of(&answers, 0);
        let good = h.state_rating_costs[1][2];
        // Mostly the user's 4 s, a little of the default while the log is
        // short.
        assert!(
            good < 0.25f32.mul_add(default.state_rating_costs[1][2] - 4.0, 4.0)
        );
        assert!(good >= 4.0, "{good}");
        // Only Good after a recall: Hard and Easy fade toward nothing.
        assert!(h.review_rating_prob[1] > default.review_rating_prob[1]);

        // No log: the simulator's defaults.
        let none = Habits::of(&[], 0);
        let same = |a: &[f32], b: &[f32]| {
            a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
        };
        assert!(same(
            none.state_rating_costs.as_flattened(),
            default.state_rating_costs.as_flattened()
        ));
        assert!(same(&none.first_rating_prob, &default.first_rating_prob));
    }
}
