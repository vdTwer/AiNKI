//! Cards: adding, editing, listing and moving them.

#[allow(
    clippy::wildcard_imports,
    reason = "an area of the service sees the service's shared imports and types"
)]
use super::*;

/// A card. Read one with `query_as`; read many with [`CARD_JSON`], which is
/// several times quicker than a row per card.
#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "a row of the cards table: each is a column of its own"
)]
pub struct Card {
    pub id: i64,
    #[serde(skip_serializing)]
    pub user_id: i64,
    pub deck_id: i64,
    pub front: String,
    pub back: String,
    pub front_image: Option<String>,
    pub back_image: Option<String>,
    #[serde(deserialize_with = "stored_state")]
    pub state: CardState,
    pub step: i64,
    pub stability: Option<f64>,
    pub difficulty: Option<f64>,
    pub due: i64,
    pub last_review: Option<i64>,
    pub reps: i64,
    pub lapses: i64,
    #[serde(deserialize_with = "stored_bool")]
    pub suspended: bool,
    pub position: i64,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// Its back marks parts to recall, `{{like this}}`, each with its own
    /// memory (see `cloze`). Kept by the server, never set directly.
    #[serde(deserialize_with = "stored_bool")]
    pub cloze: bool,
    /// When the card was first shown with its answer, while still new.
    /// See `App::look_card`.
    pub first_look_at: Option<i64>,
    /// The doc it is a question in, if any.
    #[serde(default)]
    pub doc_id: Option<i64>,
    /// Its place among that doc's questions (for keeping them in step).
    #[serde(default, skip_serializing)]
    pub doc_pos: Option<i64>,
    /// New and asked to start today, past the daily count of new cards
    /// (see `App::start_now`).
    #[serde(default, deserialize_with = "stored_bool")]
    pub start_now: bool,
    /// The chance of recall it is scheduled for, 0.70 to 0.99.
    pub desired_retention: f64,
    /// Nothing is scheduled past this day.
    pub exam_date: Option<chrono::NaiveDate>,
    /// Seconds to answer once seen before; 0 for no limit.
    pub time_limit: i64,
    /// Type the answer before it is shown.
    #[serde(deserialize_with = "stored_bool")]
    pub typed_answers: bool,
}

/// Every column of a card as one JSON object, for reading many cards in one
/// row: `SELECT json_group_array({CARD_JSON}) FROM cards WHERE ...` decodes
/// as `Json<Vec<Card>>`. sqlx hands rows over one at a time, which costs
/// about 30 µs per card; this costs about 1.
pub(crate) const CARD_JSON: &str = "json_object('id', id, 'user_id', user_id, 'deck_id', deck_id, 'front', front,
    'back', back, 'front_image', front_image, 'back_image', back_image, 'state', state, 'step', step,
    'stability', stability, 'difficulty', difficulty, 'due', due, 'last_review', last_review, 'reps', reps,
    'lapses', lapses, 'suspended', suspended, 'position', position, 'created_by', created_by,
    'created_at', created_at, 'updated_at', updated_at, 'cloze', cloze,
    'first_look_at', first_look_at, 'doc_id', doc_id, 'doc_pos', doc_pos, 'start_now', start_now,
    'desired_retention', desired_retention, 'exam_date', exam_date, 'time_limit', time_limit,
    'typed_answers', typed_answers)";

/// A card state as stored, a number (the API writes it as a word).
fn stored_state<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<CardState, D::Error> {
    let n = i64::deserialize(d)?;
    CardState::from_stored(n).ok_or_else(|| {
        serde::de::Error::custom(format!("unknown card state {n}"))
    })
}

/// Booleans as stored: 0 and 1.
fn stored_bool<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<bool, D::Error> {
    match i64::deserialize(d)? {
        0 => Ok(false),
        1 => Ok(true),
        n => Err(serde::de::Error::custom(format!("{n} is no boolean"))),
    }
}

impl Card {
    pub fn sched(&self) -> CardSched {
        CardSched {
            state: self.state,
            step: self.step,
            stability: self.stability.map(num::f64_f32),
            difficulty: self.difficulty.map(num::f64_f32),
            due: self.due,
            last_review: self.last_review,
            reps: self.reps,
            lapses: self.lapses,
        }
    }

    pub const fn card_state(&self) -> CardState {
        self.state
    }

    /// A new card never shown yet: it comes with its answer and "Got it".
    pub fn first_look(&self) -> bool {
        self.state == CardState::New && self.first_look_at.is_none()
    }

    /// JSON shape used by the MCP API.
    pub fn to_json(&self, clock: &Clock, decay: f32) -> Value {
        let state = self.card_state();
        let due = if state == CardState::New {
            Value::Null
        } else {
            json!(crate::format::iso(self.due, clock))
        };
        json!({
            "id": self.id,
            "deck_id": self.deck_id,
            "front": self.front,
            "back": self.back,
            "front_image": self.front_image,
            "back_image": self.back_image,
            "state": state.as_str(),
            "suspended": self.suspended,
            "due": due,
            "is_due": state != CardState::New && self.due <= clock.now,
            "stability_days": self.stability.map(|s| (s * 100.0).round() / 100.0),
            "difficulty": self.difficulty.map(|d| (d * 100.0).round() / 100.0),
            "retrievability": scheduler::retrievability(&self.sched(), decay, clock)
                .map(|r| (f64::from(r) * 1000.0).round() / 1000.0),
            "reps": self.reps,
            "lapses": self.lapses,
            "created_by": self.created_by,
            "cloze": self.cloze,
            "first_look": self.first_look(),
        })
    }
}

#[derive(Debug, Default)]
pub struct CardInput {
    pub front: Option<String>,
    pub back: Option<String>,
    /// `Set(None)` clears the image.
    pub front_image: Patch<Option<String>>,
    pub back_image: Patch<Option<String>>,
}

/// A card to add. `NewCard::new(front, back)` for plain text; set the
/// other fields with struct update syntax.
#[derive(Debug, Default, Clone)]
pub struct NewCard<'a> {
    pub front: &'a str,
    pub back: &'a str,
    pub front_image: Option<String>,
    pub back_image: Option<String>,
}

impl<'a> NewCard<'a> {
    pub fn new(front: &'a str, back: &'a str) -> Self {
        Self { front, back, ..Self::default() }
    }
}

/// Whether a back may mark parts to recall; most don't, and skip matching
/// items.
pub(crate) fn may_mark(back: &str) -> bool {
    back.contains("{{")
}

/// A card's text, as the quick find reads it.
#[derive(Debug)]
pub struct CardText {
    pub id: i64,
    pub deck_id: i64,
    pub front: String,
    pub back: String,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct CardFilter {
    pub deck_id: Option<i64>,
    pub query: Option<String>,
    /// new | learning | review | relearning | due | suspended
    pub state: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

impl App {
    /// # Errors
    ///
    /// - `NotFound` if the card isn't the user's or lies outside the token's decks.
    /// - `Internal` if the database fails.
    pub async fn card(&self, access: &Access, id: i64) -> Result<Card> {
        let card: Card =
            sqlx::query_as("SELECT * FROM cards WHERE id = ? AND user_id = ?")
                .bind(id)
                .bind(access.user_id())
                .fetch_one(&self.db)
                .await?;
        access.require_deck(card.deck_id)?;
        Ok(card)
    }

    async fn check_media(
        &self,
        access: &Access,
        id: Option<&str>,
    ) -> Result<()> {
        if let Some(id) = id {
            let found: Option<String> = sqlx::query_scalar(
                "SELECT id FROM media WHERE id = ? AND user_id = ?",
            )
            .bind(id)
            .bind(access.user_id())
            .fetch_optional(&self.db)
            .await?;
            if found.is_none() {
                return Err(AppError::bad(format!("unknown image id '{id}'")));
            }
        }
        Ok(())
    }

    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the deck isn't the user's or lies outside the token's decks.
    /// - `BadRequest` if the front has neither text nor an image, a side is too long, or an image id isn't the
    ///   user's.
    /// - `Internal` if the database fails.
    pub async fn create_card(
        &self,
        access: &Access,
        deck_id: i64,
        new: NewCard<'_>,
    ) -> Result<Card> {
        access.require_write()?;
        self.deck(access, deck_id).await?;
        if new.front.trim().is_empty() && new.front_image.is_none() {
            return Err(AppError::bad("the front needs text or an image"));
        }
        let (front, back) =
            (markdown::tidy(new.front), markdown::tidy(new.back));
        check_len("front", &front, MAX_CARD_TEXT)?;
        check_len("back", &back, MAX_CARD_TEXT)?;
        self.check_media(access, new.front_image.as_deref()).await?;
        self.check_media(access, new.back_image.as_deref()).await?;
        let source = match access.actor {
            Actor::Web => "web",
            Actor::Agent { .. } => "agent",
        };
        let tidy = NewCard { front: &front, back: &back, ..new };
        let id =
            self.insert_card(access.user_id(), deck_id, &tidy, source).await?;
        let card = self.card(access, id).await?;
        if may_mark(&card.back) {
            self.sync_items(&card).await?;
            return self.card(access, id).await;
        }
        Ok(card)
    }

    /// Stores a card's text and images unchecked, for imports and copies.
    /// It does not match a cloze's items: the caller syncs them.
    pub(crate) async fn insert_card(
        &self,
        user_id: i64,
        deck_id: i64,
        new: &NewCard<'_>,
        created_by: &str,
    ) -> Result<i64> {
        let t = now();
        // Imports and copies are not validated field by field; cap them here.
        let cap = |x: &str| -> String {
            x.trim().chars().take(MAX_CARD_TEXT).collect()
        };
        Ok(sqlx::query_scalar(
            "INSERT INTO cards (user_id, deck_id, front, back, front_image, back_image, position,
                created_by, created_at, updated_at, suspended, held, desired_retention)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6,
                (SELECT COALESCE(MAX(position), 0) + 1 FROM cards WHERE user_id = ?1), ?7, ?8, ?8,
                (SELECT status != 'active' FROM decks WHERE id = ?2),
                (SELECT status != 'active' FROM decks WHERE id = ?2),
                (SELECT desired_retention FROM users WHERE id = ?1))
             RETURNING id",
        )
        .bind(user_id)
        .bind(deck_id)
        .bind(cap(new.front))
        .bind(cap(new.back))
        .bind(&new.front_image)
        .bind(&new.back_image)
        .bind(created_by)
        .bind(t)
        .fetch_one(&self.db)
        .await?)
    }

    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the card isn't the user's or lies outside the token's decks.
    /// - `BadRequest` if the front has neither text nor an image, a side is too long, or an image id isn't the
    ///   user's.
    /// - `Internal` if the database fails.
    pub async fn update_card(
        &self,
        access: &Access,
        id: i64,
        input: CardInput,
    ) -> Result<Card> {
        let before = self.card(access, id).await?;
        let card = self.update_card_only(access, id, input).await?;
        if card.front != before.front || card.back != before.back {
            self.write_back(access, &before, Some(&card)).await?;
            return self.card(access, id).await;
        }
        Ok(card)
    }

    /// Changes a card, and not the doc it is a question in.
    pub(crate) async fn update_card_only(
        &self,
        access: &Access,
        id: i64,
        input: CardInput,
    ) -> Result<Card> {
        access.require_write()?;
        let mut card = self.card(access, id).await?;
        if let Some(f) = input.front {
            card.front = markdown::tidy(f.trim());
        }
        if let Some(b) = input.back {
            card.back = markdown::tidy(b.trim());
        }
        if let Patch::Set(img) = input.front_image {
            self.check_media(access, img.as_deref()).await?;
            card.front_image = img;
        }
        if let Patch::Set(img) = input.back_image {
            self.check_media(access, img.as_deref()).await?;
            card.back_image = img;
        }
        if card.front.is_empty() && card.front_image.is_none() {
            return Err(AppError::bad("the front needs text or an image"));
        }
        check_len("front", &card.front, MAX_CARD_TEXT)?;
        check_len("back", &card.back, MAX_CARD_TEXT)?;
        sqlx::query(
            "UPDATE cards SET front = ?, back = ?, front_image = ?, back_image = ?, updated_at = ?
             WHERE id = ? AND user_id = ?",
        )
        .bind(&card.front)
        .bind(&card.back)
        .bind(&card.front_image)
        .bind(&card.back_image)
        .bind(now())
        .bind(id)
        .bind(access.user_id())
        .execute(&self.db)
        .await?;
        if card.cloze || may_mark(&card.back) {
            self.sync_items(&card).await?;
        }
        self.card(access, id).await
    }

    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the card isn't the user's or lies outside the token's decks.
    /// - `Internal` if the database fails.
    pub async fn delete_card(&self, access: &Access, id: i64) -> Result<()> {
        access.require_write()?;
        let before = self.card(access, id).await?;
        sqlx::query("DELETE FROM cards WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(access.user_id())
            .execute(&self.db)
            .await?;
        // A question in a doc goes from the doc too.
        self.write_back(access, &before, None).await
    }

    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the card isn't the user's or lies outside the token's decks, or the same for the target
    ///   deck.
    /// - `Internal` if the database fails.
    pub async fn move_card(
        &self,
        access: &Access,
        id: i64,
        deck_id: i64,
    ) -> Result<Card> {
        access.require_write()?;
        let before = self.card(access, id).await?;
        if before.deck_id != deck_id {
            // Out of its doc's deck, a card leaves the doc: the question
            // goes from the doc, which lets go of the card.
            self.deck(access, deck_id).await?;
            self.write_back(access, &before, None).await?;
        }
        self.move_card_only(access, id, deck_id).await
    }

    /// Moves a card, and not out of its doc.
    pub(crate) async fn move_card_only(
        &self,
        access: &Access,
        id: i64,
        deck_id: i64,
    ) -> Result<Card> {
        // A card moved into a resting deck rests with it; one the deck held
        // wakes when it moves to a deck being studied. Suspended by hand
        // stays suspended.
        let rests = !self.deck(access, deck_id).await?.status.is_active();
        sqlx::query(
            "UPDATE cards SET deck_id = ?, updated_at = ?,
                suspended = CASE WHEN ? THEN 1 WHEN held = 1 THEN 0 ELSE suspended END,
                held = CASE WHEN ? THEN (held = 1 OR suspended = 0) ELSE 0 END
             WHERE id = ? AND user_id = ?",
        )
        .bind(deck_id)
        .bind(now())
        .bind(rests)
        .bind(rests)
        .bind(id)
        .bind(access.user_id())
        .execute(&self.db)
        .await?;
        self.card(access, id).await
    }

    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the card isn't the user's or lies outside the token's decks.
    /// - `Internal` if the database fails.
    pub async fn set_suspended(
        &self,
        access: &Access,
        id: i64,
        suspended: bool,
    ) -> Result<Card> {
        access.require_write()?;
        self.card(access, id).await?;
        // By hand: no longer the deck's to wake.
        sqlx::query("UPDATE cards SET suspended = ?, held = 0, updated_at = ? WHERE id = ? AND user_id = ?")
            .bind(suspended)
            .bind(now())
            .bind(id)
            .bind(access.user_id())
            .execute(&self.db)
            .await?;
        self.card(access, id).await
    }

    /// Forget all progress; the card becomes new again. Review history is
    /// kept but the optimizer ignores everything before the reset.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the card isn't the user's or lies outside the token's decks.
    /// - `Internal` if the database fails.
    pub async fn reset_card(&self, access: &Access, id: i64) -> Result<Card> {
        access.require_write()?;
        let card = self.card(access, id).await?;
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "UPDATE cards SET state = 0, step = 0, stability = NULL, difficulty = NULL, due = 0, first_look_at = NULL,
                last_review = NULL, reps = 0, lapses = 0, start_now = 0, updated_at = ? WHERE id = ? AND user_id = ?",
        )
        .bind(now())
        .bind(id)
        .bind(access.user_id())
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE card_items SET state = 0, step = 0, stability = NULL, difficulty = NULL, due = 0,
                last_review = NULL, reps = 0, lapses = 0 WHERE card_id = ?",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before,
                elapsed_days, scheduled_secs, source)
             VALUES (?, ?, ?, 0, ?, ?, 0, 0, 'manual')",
        )
        .bind(access.user_id())
        .bind(id)
        .bind(card.deck_id)
        .bind(now())
        .bind(card.state)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.card(access, id).await
    }

    /// Every visible card's front and the start of its back, for the quick
    /// find, newest first. Only the text: the find scores it in memory.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn card_texts(&self, access: &Access) -> Result<Vec<CardText>> {
        // One JSON array: quick find reads every card, and sqlx hands rows
        // over one at a time.
        let Json(all): Json<Vec<(i64, i64, String, String)>> = sqlx::query_scalar(
            "SELECT json_group_array(json_array(id, deck_id, front, back)) FROM (
                 SELECT id, deck_id, front, substr(back, 1, 300) AS back FROM cards
                 WHERE user_id = ? ORDER BY created_at DESC, id DESC)",
        )
        .bind(access.user_id())
        .fetch_one(&self.db)
        .await?;
        Ok(all
            .into_iter()
            .filter(|c| access.can_see_deck(c.1))
            .map(|(id, deck_id, front, back)| CardText {
                id,
                deck_id,
                front,
                back,
            })
            .collect())
    }

    /// A card as JSON with its scheduling state; clozes carry their
    /// items, and on a study turn (`studying`) which of them are asked.
    ///
    /// # Errors
    ///
    /// - `NotFound` if the card's deck lies outside the access.
    /// - `Internal` if the database or FSRS fails.
    pub async fn card_json(
        &self,
        access: &Access,
        card: &Card,
        studying: bool,
    ) -> Result<Value> {
        let clock = access.user.clock();
        let params = access.user.params();
        let decay = crate::scheduler::decay_for(&params)?;
        let mut v = card.to_json(&clock, decay);
        if card.cloze {
            let items = self.card_items(card).await?;
            let asked =
                studying.then(|| crate::cloze::asked(card, &items, clock.now));
            if let Some(o) = v.as_object_mut() {
                o.insert(
                    "items".into(),
                    json!(crate::cloze::items_json(
                        &items,
                        asked.as_deref(),
                        &clock,
                        decay
                    )),
                );
            }
        }
        Ok(v)
    }

    /// One page of [`Self::list_cards`] as JSON: `{ total, cards }`.
    ///
    /// # Errors
    ///
    /// As [`Self::list_cards`], and `Internal` if FSRS fails.
    pub async fn cards_json(
        &self,
        access: &Access,
        filter: &CardFilter,
    ) -> Result<Value> {
        let (cards, total) = self.list_cards(access, filter).await?;
        let clock = access.user.clock();
        let decay = crate::scheduler::decay_for(&access.user.params())?;
        let cards: Vec<Value> =
            cards.iter().map(|c| c.to_json(&clock, decay)).collect();
        Ok(json!({ "total": total, "cards": cards }))
    }

    /// # Errors
    ///
    /// - `NotFound` if a deck is given that the access doesn't see.
    /// - `BadRequest` if the state filter is no state.
    /// - `Internal` if the database fails.
    pub async fn list_cards(
        &self,
        access: &Access,
        filter: &CardFilter,
    ) -> Result<(Vec<Card>, i64)> {
        let deck_ids: Vec<i64> = match filter.deck_id {
            Some(id) => {
                self.deck(access, id).await?;
                vec![id]
            }
            None => {
                self.decks(access).await?.into_iter().map(|d| d.id).collect()
            }
        };
        if deck_ids.is_empty() {
            return Ok((vec![], 0));
        }
        let mut cond = String::from(
            "user_id = ? AND deck_id IN (SELECT value FROM json_each(?))",
        );
        let query =
            filter.query.as_deref().map(str::trim).filter(|q| !q.is_empty());
        if query.is_some() {
            cond.push_str(
                " AND (front LIKE ? ESCAPE '\\' OR back LIKE ? ESCAPE '\\')",
            );
        }
        match filter.state.as_deref().unwrap_or("") {
            "" | "all" => {}
            "new" => cond.push_str(" AND state = 0 AND suspended = 0"),
            "learning" => {
                cond.push_str(" AND state IN (1, 3) AND suspended = 0");
            }
            "review" => cond.push_str(" AND state = 2 AND suspended = 0"),
            "relearning" => cond.push_str(" AND state = 3 AND suspended = 0"),
            "due" => {
                cond.push_str(" AND state != 0 AND suspended = 0 AND due <= ?");
            }
            "suspended" => cond.push_str(" AND suspended = 1"),
            "slipping" => cond
                .push_str(" AND state != 0 AND suspended = 0 AND lapses >= 3"),
            other => {
                return Err(AppError::bad(format!(
                    "unknown state filter '{other}'"
                )));
            }
        }
        let like = query.map(|q| {
            format!(
                "%{}%",
                q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
            )
        });
        let due_bound = filter.state.as_deref() == Some("due");
        let limit = filter.limit.unwrap_or(50).clamp(1, 500);
        let offset = filter.offset.unwrap_or(0).max(0);

        // Safe: `cond` holds only fixed fragments; user text is bound.
        let count_sql = format!("SELECT COUNT(*) FROM cards WHERE {cond}");
        let list_sql = format!(
            "SELECT * FROM cards WHERE {cond} ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?"
        );
        let mut count_q =
            sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count_sql))
                .bind(access.user_id());
        let mut list_q =
            sqlx::query_as::<_, Card>(sqlx::AssertSqlSafe(list_sql))
                .bind(access.user_id());
        count_q = count_q.bind(id_list(&deck_ids));
        list_q = list_q.bind(id_list(&deck_ids));
        if let Some(l) = &like {
            count_q = count_q.bind(l.clone()).bind(l.clone());
            list_q = list_q.bind(l.clone()).bind(l.clone());
        }
        if due_bound {
            count_q = count_q.bind(now());
            list_q = list_q.bind(now());
        }
        let total = count_q.fetch_one(&self.db).await?;
        let cards = list_q.bind(limit).bind(offset).fetch_all(&self.db).await?;
        Ok((cards, total))
    }
}

/// How questions are scheduled and asked, each their own. `None` keeps
/// what a question has.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct QuestionSettings {
    pub desired_retention: Option<f64>,
    pub exam_date: Option<ExamChange>,
    pub time_limit: Option<i64>,
    pub typed_answers: Option<bool>,
}

impl QuestionSettings {
    /// # Errors
    ///
    /// `BadRequest` if the aim is outside 0.70–0.99 or the time limit
    /// outside 0–600 seconds.
    pub fn check(&self) -> Result<()> {
        if let Some(r) = self.desired_retention
            && !(MIN_AIM..=MAX_AIM).contains(&r)
        {
            return Err(AppError::bad(
                "the recall aim must be between 70% and 99%",
            ));
        }
        if let Some(t) = self.time_limit
            && !(0..=MAX_TIME_LIMIT).contains(&t)
        {
            return Err(AppError::bad(
                "the time limit must be between 0 (none) and 600 seconds",
            ));
        }
        Ok(())
    }

    pub const fn is_empty(&self) -> bool {
        self.desired_retention.is_none()
            && self.exam_date.is_none()
            && self.time_limit.is_none()
            && self.typed_answers.is_none()
    }
}

/// A new exam date for questions, or none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExamChange {
    Set(NaiveDate),
    Clear,
}

/// The recall a question may aim for.
pub const MIN_AIM: f64 = 0.70;
pub const MAX_AIM: f64 = 0.99;
/// The longest time limit, in seconds.
pub const MAX_TIME_LIMIT: i64 = 600;

/// The questions a change of settings goes to.
#[derive(Debug, Clone)]
pub enum Questions {
    These(Vec<i64>),
    /// Those written in a doc.
    Doc(i64),
    /// Those in a namespace and in the namespaces under it.
    Namespace(i64),
}

impl App {
    /// The ids of the questions a change of settings would go to.
    ///
    /// # Errors
    ///
    /// - `NotFound` if a question, doc or namespace isn't the user's or lies
    ///   outside the token's decks.
    /// - `Internal` if the database fails.
    pub async fn question_ids(
        &self,
        access: &Access,
        which: &Questions,
    ) -> Result<Vec<i64>> {
        Ok(match which {
            Questions::These(ids) => {
                for id in ids {
                    self.card(access, *id).await?;
                }
                ids.clone()
            }
            Questions::Doc(doc) => {
                self.doc(access, *doc).await?;
                sqlx::query_scalar(
                    "SELECT id FROM cards WHERE user_id = ? AND doc_id = ?",
                )
                .bind(access.user_id())
                .bind(doc)
                .fetch_all(&self.db)
                .await?
            }
            Questions::Namespace(deck) => {
                let d = self.deck(access, *deck).await?;
                let under: Vec<i64> = self
                    .decks(access)
                    .await?
                    .into_iter()
                    .filter(|o| {
                        o.id == d.id
                            || (!d.name.is_empty()
                                && o.name.starts_with(&format!("{}::", d.name)))
                    })
                    .map(|o| o.id)
                    .collect();
                sqlx::query_scalar(
                    "SELECT id FROM cards WHERE user_id = ? AND deck_id IN (SELECT value FROM json_each(?))",
                )
                .bind(access.user_id())
                .bind(id_list(&under))
                .fetch_all(&self.db)
                .await?
            }
        })
    }

    /// Change how questions are scheduled and asked, all at once. A new
    /// aim or exam date counts from the next review on; nothing is
    /// rescheduled now. Returns how many questions changed.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if a question, doc or namespace isn't the user's or lies
    ///   outside the token's decks.
    /// - `BadRequest` if a value is out of range.
    /// - `Internal` if the database fails.
    pub async fn set_question_settings(
        &self,
        access: &Access,
        which: &Questions,
        s: &QuestionSettings,
    ) -> Result<u64> {
        access.require_write()?;
        s.check()?;
        let ids = self.question_ids(access, which).await?;
        if s.is_empty() || ids.is_empty() {
            return Ok(0);
        }
        let done = sqlx::query(
            "UPDATE cards SET
                desired_retention = COALESCE(?, desired_retention),
                exam_date = CASE WHEN ? THEN ? ELSE exam_date END,
                time_limit = COALESCE(?, time_limit),
                typed_answers = COALESCE(?, typed_answers),
                updated_at = ?
             WHERE user_id = ? AND id IN (SELECT value FROM json_each(?))",
        )
        .bind(s.desired_retention)
        .bind(s.exam_date.is_some())
        .bind(match s.exam_date {
            Some(ExamChange::Set(d)) => Some(d),
            _ => None,
        })
        .bind(s.time_limit)
        .bind(s.typed_answers)
        .bind(now())
        .bind(access.user_id())
        .bind(id_list(&ids))
        .execute(&self.db)
        .await?;
        Ok(done.rows_affected())
    }
}
