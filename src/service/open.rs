//! Open questions: asked, not answered yet, and never scheduled until
//! they are. One lives in a doc (see `question.rs`) or directly in a deck.
//! Answering one makes it a card, written into its doc too; dropping one
//! takes it out of its doc.
//!
//! Which ones to offer next: an open question is ready when what is near
//! it (the questions of its doc and of the docs linked to or from it) is
//! at least half solid, so the answer has something to hold on to, and it
//! is at least two days old. Ready ones come by how much near them is
//! solid, then oldest first. One not offered for 30 days comes first,
//! ready or not, so none is forgotten.

use std::collections::{HashMap, HashSet};

use ainki_core::doc::{self as core_doc, Question};

use super::question::{cut_block, tidy};
#[allow(
    clippy::wildcard_imports,
    reason = "an area of the service sees the service's shared imports and types"
)]
use super::*;

/// An open question: asked, not answered yet.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow, Serialize)]
pub struct OpenQuestion {
    pub id: i64,
    #[serde(skip)]
    pub user_id: i64,
    pub deck_id: i64,
    pub doc_id: Option<i64>,
    #[serde(skip)]
    pub doc_pos: Option<i64>,
    pub front: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub offered_at: Option<i64>,
}

/// A card is solid once FSRS expects it to last this many days.
pub const SOLID_DAYS: f64 = 21.0;
/// An open question younger than this is not offered (unless forgotten).
const READY_AGE: i64 = 2 * 86_400;
/// One not offered for this long comes first.
const FORGOTTEN: i64 = 30 * 86_400;

/// Why an open question is offered now, or why not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Readiness {
    /// Not offered for 30 days or more: comes first, ready or not.
    Waiting { days: i64 },
    /// Enough of what is near it is solid.
    Ready { solid: i64, of: i64 },
    /// Too young, or too little near it is solid yet.
    NotYet { solid: i64, of: i64 },
    /// Nothing near it: no doc, or a doc without questions.
    Alone,
}

impl Readiness {
    /// Offered after a session.
    #[must_use]
    pub const fn is_ready(self) -> bool {
        matches!(self, Self::Waiting { .. } | Self::Ready { .. })
    }
}

/// An open question with why it is offered or not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Offer {
    pub question: OpenQuestion,
    pub readiness: Readiness,
}

/// How ready an open question is, given how many of the questions near
/// it are solid (`solid` of `of`).
#[must_use]
pub const fn readiness(
    q: &OpenQuestion,
    (solid, of): (i64, i64),
    now: i64,
) -> Readiness {
    let since = match q.offered_at {
        Some(t) => t,
        None => q.created_at,
    };
    if now - since >= FORGOTTEN {
        return Readiness::Waiting { days: (now - since) / 86_400 };
    }
    if of == 0 {
        return Readiness::Alone;
    }
    if now - q.created_at >= READY_AGE && solid * 2 >= of {
        Readiness::Ready { solid, of }
    } else {
        Readiness::NotYet { solid, of }
    }
}

/// Every open question with its readiness, best to offer first: waiting
/// longest, then ready by how much near it is solid, then the rest; ties
/// oldest first.
///
/// `links` are doc to doc, either way; `cards` are each card's doc and
/// stability in days.
#[must_use]
pub fn rank(
    questions: Vec<OpenQuestion>,
    links: &[(i64, i64)],
    cards: &[(i64, Option<f64>)],
    now: i64,
) -> Vec<Offer> {
    let mut by_doc: HashMap<i64, (i64, i64)> = HashMap::new();
    for (doc, stability) in cards {
        let e = by_doc.entry(*doc).or_default();
        e.0 += i64::from(stability.is_some_and(|s| s >= SOLID_DAYS));
        e.1 += 1;
    }
    let near = |doc: i64| -> (i64, i64) {
        let mut docs: HashSet<i64> = HashSet::from([doc]);
        for (a, b) in links {
            if *a == doc {
                docs.insert(*b);
            } else if *b == doc {
                docs.insert(*a);
            }
        }
        docs.iter()
            .filter_map(|d| by_doc.get(d))
            .fold((0, 0), |acc, n| (acc.0 + n.0, acc.1 + n.1))
    };
    let mut offers: Vec<Offer> = questions
        .into_iter()
        .map(|q| {
            let counts = q.doc_id.map_or((0, 0), near);
            let readiness = readiness(&q, counts, now);
            Offer { question: q, readiness }
        })
        .collect();
    let key = |o: &Offer| match o.readiness {
        Readiness::Waiting { days } => (0, -days, 0),
        Readiness::Ready { solid, .. } => (1, -solid, 0),
        Readiness::NotYet { .. } | Readiness::Alone => (2, 0, 0),
    };
    offers.sort_by_key(|o| (key(o), o.question.created_at, o.question.id));
    offers
}

/// How well a question is remembered, for a doc's "What you remember".
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Memory {
    /// Not tested yet.
    New,
    /// Expected to last `days` days or more: solid.
    Solid { days: i64, recall: f64 },
    /// Recall has dropped under 80%, or it was missed today.
    Fading { recall: f64, missed_today: bool },
    /// On its way: tested, not solid yet.
    Growing { days: i64, recall: f64 },
}

impl Memory {
    /// How a question is remembered: from its stability, how likely
    /// recall is now, and whether it was missed since `today_from`.
    #[must_use]
    pub fn of(
        state: CardState,
        stability: Option<f64>,
        last_review: Option<i64>,
        recall: Option<f64>,
        today_from: i64,
    ) -> Self {
        let (Some(stability), Some(recall)) = (stability, recall) else {
            return Self::New;
        };
        let days = num::f64_i64(stability.round());
        let missed_today = state == CardState::Relearning
            && last_review.is_some_and(|t| t >= today_from);
        if missed_today || recall < 0.8 {
            Self::Fading { recall, missed_today }
        } else if stability >= SOLID_DAYS {
            Self::Solid { days, recall }
        } else {
            Self::Growing { days, recall }
        }
    }
}

/// How many questions (cards) and open questions a doc or a deck has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub questions: i64,
    pub open: i64,
}

/// What Library shows besides the docs: counts per doc, and per deck for
/// what is in no doc.
#[derive(Debug, Default)]
pub struct LibraryCounts {
    pub docs: HashMap<i64, Counts>,
    pub loose: HashMap<i64, Counts>,
}

impl App {
    /// One open question.
    ///
    /// # Errors
    ///
    /// `NotFound` if it isn't the user's or its deck lies outside the
    /// token's decks; `Internal` if the database fails.
    pub async fn open_question(
        &self,
        access: &Access,
        id: i64,
    ) -> Result<OpenQuestion> {
        let q: Option<OpenQuestion> = sqlx::query_as(
            "SELECT * FROM open_questions WHERE id = ? AND user_id = ?",
        )
        .bind(id)
        .bind(access.user_id())
        .fetch_optional(&self.db)
        .await?;
        q.filter(|q| access.can_see_deck(q.deck_id)).ok_or(AppError::NotFound)
    }

    /// Every open question, each with why it is offered or not, best to
    /// offer first (see the module).
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn offers(&self, access: &Access) -> Result<Vec<Offer>> {
        let uid = access.user_id();
        let questions: Vec<OpenQuestion> = sqlx::query_as(
            "SELECT * FROM open_questions WHERE user_id = ? ORDER BY id",
        )
        .bind(uid)
        .fetch_all(&self.db)
        .await?;
        let questions: Vec<OpenQuestion> = questions
            .into_iter()
            .filter(|q| access.can_see_deck(q.deck_id))
            .collect();
        let index = self.doc_index(access).await?;
        let rows: Vec<(i64, i64, String)> = sqlx::query_as(
            "SELECT docs.id, docs.deck_id, doc_links.target
             FROM doc_links JOIN docs ON docs.id = doc_links.doc_id
             WHERE docs.user_id = ?",
        )
        .bind(uid)
        .fetch_all(&self.db)
        .await?;
        let links: Vec<(i64, i64)> = rows
            .iter()
            .filter_map(|(doc, deck, target)| {
                core_doc::resolve(&index, *deck, target).map(|e| (*doc, e.id))
            })
            .collect();
        let cards: Vec<(i64, Option<f64>)> = sqlx::query_as(
            "SELECT doc_id, stability FROM cards
             WHERE user_id = ? AND doc_id IS NOT NULL AND NOT suspended",
        )
        .bind(uid)
        .fetch_all(&self.db)
        .await?;
        Ok(rank(questions, &links, &cards, now()))
    }

    /// The next `n` open questions to answer, ready ones only (of one deck,
    /// if given), marked as offered now.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn offer_open_questions(
        &self,
        access: &Access,
        deck: Option<i64>,
        n: usize,
    ) -> Result<Vec<Offer>> {
        let offers: Vec<Offer> = self
            .offers(access)
            .await?
            .into_iter()
            .filter(|o| o.readiness.is_ready())
            .filter(|o| deck.is_none_or(|d| d == o.question.deck_id))
            .take(n)
            .collect();
        if access.require_write().is_ok() {
            let t = now();
            for o in &offers {
                sqlx::query(
                    "UPDATE open_questions SET offered_at = ? WHERE id = ?",
                )
                .bind(t)
                .bind(o.question.id)
                .execute(&self.db)
                .await?;
            }
        }
        Ok(offers)
    }

    /// Asks a question in a deck, without a doc and without an answer.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if the deck isn't the user's.
    /// - `BadRequest` if the question is empty or too long.
    /// - `Internal` if the database fails.
    pub async fn add_open_question(
        &self,
        access: &Access,
        deck_id: i64,
        front: &str,
    ) -> Result<OpenQuestion> {
        access.require_write()?;
        self.deck(access, deck_id).await?;
        let front = markdown::tidy(front.trim());
        if front.is_empty() {
            return Err(AppError::bad("write the question"));
        }
        check_len("question", &front, MAX_CARD_TEXT)?;
        let t = now();
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO open_questions
                (user_id, deck_id, front, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(access.user_id())
        .bind(deck_id)
        .bind(&front)
        .bind(t)
        .bind(t)
        .fetch_one(&self.db)
        .await?;
        self.open_question(access, id).await
    }

    /// Where an open question stands in its doc's text, if it is there.
    fn place_in(q: &OpenQuestion, body: &str) -> Option<Question> {
        let open: Vec<Question> = core_doc::questions(body)
            .into_iter()
            .filter(Question::is_open)
            .collect();
        let at = open
            .iter()
            .position(|o| tidy(o).0 == q.front)
            .or_else(|| q.doc_pos.and_then(|p| usize::try_from(p).ok()));
        at.and_then(|at| open.into_iter().nth(at))
    }

    /// Answers an open question: it becomes a card of its deck, seen
    /// already (it is first tested a day later). One in a doc gets its
    /// answer written there.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if it isn't the user's.
    /// - `BadRequest` if the answer is empty or too long.
    /// - `Internal` if the database fails.
    pub async fn answer_open_question(
        &self,
        access: &Access,
        id: i64,
        back: &str,
    ) -> Result<Card> {
        access.require_write()?;
        let q = self.open_question(access, id).await?;
        let back = markdown::tidy(back.trim());
        if back.is_empty() {
            return Err(AppError::bad("write the answer"));
        }
        check_len("back", &back, MAX_CARD_TEXT)?;
        if let Some(doc_id) = q.doc_id {
            let doc = self.doc(access, doc_id).await?;
            if let Some(found) = Self::place_in(&q, &doc.body) {
                let mut body = doc.body.clone();
                body.replace_range(
                    found.range,
                    &core_doc::question_block(&q.front, &back),
                );
                let edit =
                    DocEdit { body: Patch::Set(body), ..DocEdit::default() };
                // Saving the doc makes the card (see `sync_questions`).
                self.update_doc(access, doc_id, edit).await?;
                let card: Option<i64> = sqlx::query_scalar(
                    "SELECT id FROM cards WHERE doc_id = ? AND front = ?
                     ORDER BY id DESC LIMIT 1",
                )
                .bind(doc_id)
                .bind(&q.front)
                .fetch_optional(&self.db)
                .await?;
                if let Some(card) = card {
                    return self.card(access, card).await;
                }
                return Err(AppError::Internal(anyhow::anyhow!(
                    "open question {id} did not become a card"
                )));
            }
        }
        // In no doc, or no longer found in it: a card of the deck.
        let card = self
            .create_card(access, q.deck_id, NewCard::new(&q.front, &back))
            .await?;
        self.seen_already(card.id).await?;
        sqlx::query("DELETE FROM open_questions WHERE id = ?")
            .bind(id)
            .execute(&self.db)
            .await?;
        self.card(access, card.id).await
    }

    /// Drops an open question that no longer interests the learner; one in
    /// a doc is taken out of its text.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `NotFound` if it isn't the user's.
    /// - `Internal` if the database fails.
    pub async fn drop_open_question(
        &self,
        access: &Access,
        id: i64,
    ) -> Result<()> {
        access.require_write()?;
        let q = self.open_question(access, id).await?;
        if let Some(doc_id) = q.doc_id {
            let doc = self.doc(access, doc_id).await?;
            if let Some(found) = Self::place_in(&q, &doc.body) {
                let mut body = doc.body.clone();
                cut_block(&mut body, found.range);
                let edit =
                    DocEdit { body: Patch::Set(body), ..DocEdit::default() };
                // Saving the doc drops it (see `sync_questions`).
                self.update_doc(access, doc_id, edit).await?;
            }
        }
        sqlx::query("DELETE FROM open_questions WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(access.user_id())
            .execute(&self.db)
            .await?;
        Ok(())
    }

    /// Puts an open question that has no doc into a new doc of its deck:
    /// the doc starts with the question. It keeps its age.
    ///
    /// # Errors
    ///
    /// - `BadRequest` if it is in a doc already, or as [`App::create_doc`].
    /// - As [`App::create_doc`] otherwise.
    pub async fn open_question_into_doc(
        &self,
        access: &Access,
        id: i64,
        title: &str,
    ) -> Result<Doc> {
        let q = self.open_question(access, id).await?;
        if q.doc_id.is_some() {
            return Err(AppError::bad("this question is in a doc already"));
        }
        let doc = self.create_doc(access, q.deck_id, title, "").await?;
        sqlx::query(
            "UPDATE open_questions SET doc_id = ?, doc_pos = 0 WHERE id = ?",
        )
        .bind(doc.id)
        .bind(id)
        .execute(&self.db)
        .await?;
        let body = format!("{}\n", core_doc::question_block(&q.front, ""));
        let edit = DocEdit { body: Patch::Set(body), ..DocEdit::default() };
        self.update_doc(access, doc.id, edit).await
    }

    /// A doc's questions with how well each is remembered, in its order.
    ///
    /// # Errors
    ///
    /// `NotFound` if the doc isn't the user's; `Internal` if the database
    /// or the FSRS parameters fail.
    pub async fn doc_memory(
        &self,
        access: &Access,
        doc_id: i64,
    ) -> Result<Vec<(Card, Memory)>> {
        let cards = self.doc_cards(access, doc_id).await?;
        let book = self.param_book(access).await?;
        let clock = access.user.clock();
        let today_from = clock.day_start(clock.today());
        cards
            .into_iter()
            .map(|c| {
                let decay = scheduler::decay_for(book.for_deck(c.deck_id))
                    .map_err(|e| AppError::Internal(e.into()))?;
                let recall =
                    scheduler::retrievability(&c.sched(), decay, &clock)
                        .map(f64::from);
                let memory = Memory::of(
                    c.card_state(),
                    c.stability,
                    c.last_review,
                    recall,
                    today_from,
                );
                Ok((c, memory))
            })
            .collect()
    }

    /// Questions and open questions per doc, and per deck for those in no
    /// doc, for Library.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn library_counts(
        &self,
        access: &Access,
    ) -> Result<LibraryCounts> {
        let uid = access.user_id();
        let rows: Vec<(i64, i64, Option<i64>, i64)> = sqlx::query_as(
            "SELECT 0, deck_id, doc_id, COUNT(*) FROM cards
               WHERE user_id = ?1 GROUP BY deck_id, doc_id
             UNION ALL
             SELECT 1, deck_id, doc_id, COUNT(*) FROM open_questions
               WHERE user_id = ?1 GROUP BY deck_id, doc_id",
        )
        .bind(uid)
        .fetch_all(&self.db)
        .await?;
        let mut out = LibraryCounts::default();
        for (open, deck, doc, n) in rows {
            if !access.can_see_deck(deck) {
                continue;
            }
            let c = match doc {
                Some(doc) => out.docs.entry(doc).or_default(),
                None => out.loose.entry(deck).or_default(),
            };
            if open == 1 {
                c.open += n;
            } else {
                c.questions += n;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::{Memory, OpenQuestion, Readiness, rank};
    use crate::scheduler::CardState;

    const DAY: i64 = 86_400;

    fn q(id: i64, doc: Option<i64>, age_days: i64) -> OpenQuestion {
        OpenQuestion {
            id,
            user_id: 1,
            deck_id: 1,
            doc_id: doc,
            doc_pos: Some(0),
            front: format!("Q{id}?"),
            created_at: 100 * DAY - age_days * DAY,
            updated_at: 0,
            offered_at: None,
        }
    }

    #[test]
    fn open_questions_are_ready_when_what_is_near_them_is_solid() {
        let now = 100 * DAY;
        // Doc 1: 2 of 3 solid. Doc 2: 0 of 2, but linked to doc 3 with 3
        // solid. Doc 4: 1 of 4.
        let cards = [
            (1, Some(30.0)),
            (1, Some(21.0)),
            (1, Some(2.0)),
            (2, None),
            (2, Some(5.0)),
            (3, Some(40.0)),
            (3, Some(40.0)),
            (3, Some(40.0)),
            (4, Some(40.0)),
            (4, None),
            (4, None),
            (4, None),
        ];
        let links = [(3, 2)];
        let qs = vec![
            q(1, Some(1), 5),
            q(2, Some(2), 3),
            q(3, Some(4), 9),
            q(4, Some(1), 1),
            q(5, None, 3),
            q(6, None, 31),
        ];
        let ranked = rank(qs, &links, &cards, now);
        let got: Vec<(i64, Readiness)> =
            ranked.iter().map(|o| (o.question.id, o.readiness)).collect();
        assert_eq!(
            got,
            [
                (6, Readiness::Waiting { days: 31 }),
                (2, Readiness::Ready { solid: 3, of: 5 }),
                (1, Readiness::Ready { solid: 2, of: 3 }),
                // The rest, oldest first.
                (3, Readiness::NotYet { solid: 1, of: 4 }),
                (5, Readiness::Alone),
                (4, Readiness::NotYet { solid: 2, of: 3 }),
            ]
        );
    }

    #[test]
    fn an_offered_question_waits_from_when_it_was_offered() {
        let now = 100 * DAY;
        let mut old = q(1, None, 60);
        old.offered_at = Some(now - 10 * DAY);
        let ranked = rank(vec![old], &[], &[], now);
        assert_eq!(ranked.first().map(|o| o.readiness), Some(Readiness::Alone));
    }

    #[test]
    fn a_question_is_solid_growing_fading_or_new() {
        use CardState::{New, Relearning, Review};
        let at = Some(10 * DAY);
        let today = 20 * DAY;
        assert_eq!(
            Memory::of(Review, Some(30.4), at, Some(0.95), today),
            Memory::Solid { days: 30, recall: 0.95 }
        );
        assert_eq!(
            Memory::of(Review, Some(30.4), at, Some(0.7), today),
            Memory::Fading { recall: 0.7, missed_today: false }
        );
        assert_eq!(
            Memory::of(Review, Some(4.0), at, Some(0.9), today),
            Memory::Growing { days: 4, recall: 0.9 }
        );
        assert_eq!(
            Memory::of(
                Relearning,
                Some(4.0),
                Some(today + 5),
                Some(0.9),
                today
            ),
            Memory::Fading { recall: 0.9, missed_today: true }
        );
        assert_eq!(Memory::of(New, None, None, None, 0), Memory::New);
    }
}
