//! Questions in docs, kept in step with cards both ways.
//!
//! A question in a doc (`> [!question] ...`, see `ainki_core::doc`) with an
//! answer is a card tied to the doc; one without is an open question,
//! which is never scheduled. Saving a doc matches its questions to the
//! cards and open questions it had: by the same question, then by the
//! same answer, then by place. So rewording one keeps its memory, and so
//! does clearing an answer to write it again (the card waits as it was). A
//! question gone from the doc leaves its card behind, no longer tied to
//! the doc, with its reviews; an open question gone from the doc is gone.
//! Editing or deleting such a card changes the doc in turn. A question
//! never takes the doc's tags: it carries its own, set on its own page
//! (an open question answered keeps the tags it had).

use ainki_core::doc::{self as core_doc, Question};

#[allow(
    clippy::wildcard_imports,
    reason = "an area of the service sees the service's shared imports and types"
)]
use super::*;

/// The first look of a card the learner wrote the answer to: none, as
/// the start of time, before any day's first looks.
const WRITTEN: i64 = 0;

/// A card or open question a doc had, as it was.
#[derive(sqlx::FromRow)]
struct Held {
    id: i64,
    front: String,
    back: String,
    /// Paired with a question of the doc as it is now.
    #[sqlx(skip)]
    taken: bool,
}

/// What a question of the doc as it is now is paired with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Free,
    Card(i64),
    Open(i64),
}

/// Takes a block out of a doc's text, with the blank lines after it.
pub(crate) fn cut_block(body: &mut String, range: std::ops::Range<usize>) {
    let after = body.get(range.end..).unwrap_or_default();
    let end =
        after.find(|c: char| c != '\n').map_or(body.len(), |n| range.end + n);
    body.replace_range(range.start..end, "");
}

/// The question a card of a doc is there: the one with its question and
/// answer, else its question (also with the answer cleared), else its
/// answer, else the answered one at its place.
pub fn card_block(body: &str, card: &Card) -> Option<Question> {
    let qs = core_doc::questions(body);
    let tidied: Vec<(String, String)> = qs.iter().map(tidy).collect();
    let answered: Vec<usize> = qs
        .iter()
        .enumerate()
        .filter(|(_, q)| !q.is_open())
        .map(|(i, _)| i)
        .collect();
    let at = tidied
        .iter()
        .position(|(f, b)| *f == card.front && *b == card.back)
        .or_else(|| tidied.iter().position(|(f, _)| *f == card.front))
        .or_else(|| {
            tidied
                .iter()
                .zip(&qs)
                .position(|((_, b), q)| !q.is_open() && *b == card.back)
        })
        .or_else(|| {
            card.doc_pos
                .and_then(|p| usize::try_from(p).ok())
                .and_then(|p| answered.get(p).copied())
        });
    at.and_then(|at| qs.into_iter().nth(at))
}

/// A question as cards keep it.
pub(crate) fn tidy(q: &Question) -> (String, String) {
    (markdown::tidy(q.front.trim()), markdown::tidy(q.back.trim()))
}

/// Pairs each free slot with the first held item not taken yet that is
/// `same` as its question, in order.
fn take<W>(
    wanted: &[W],
    slots: &mut [Slot],
    held: &mut [Held],
    same: impl Fn(&W, &Held) -> bool,
    make: fn(i64) -> Slot,
) {
    for (w, slot) in wanted.iter().zip(slots.iter_mut()) {
        if *slot != Slot::Free {
            continue;
        }
        if let Some(h) = held.iter_mut().find(|h| !h.taken && same(w, h)) {
            h.taken = true;
            *slot = make(h.id);
        }
    }
}

/// Pairs what is left by place: the n-th free slot with the n-th held item
/// not taken yet.
fn take_rest(slots: &mut [Slot], held: &mut [Held], make: fn(i64) -> Slot) {
    let mut free = held.iter_mut().filter(|h| !h.taken);
    for slot in slots.iter_mut().filter(|s| **s == Slot::Free) {
        let Some(h) = free.next() else { break };
        h.taken = true;
        *slot = make(h.id);
    }
}

/// Pairs the doc's questions with what it had. Answered ones: the same
/// card, an open question now answered, a card with the same answer (its
/// question reworded), then by place. Open ones: the same, a card with the
/// same question (its answer cleared), then by place.
fn plan(
    answered: &[(String, String)],
    open: &[String],
    cards: &mut [Held],
    opens: &mut [Held],
) -> (Vec<Slot>, Vec<Slot>) {
    let mut a = vec![Slot::Free; answered.len()];
    take(answered, &mut a, cards, |w, h| w.0 == h.front, Slot::Card);
    take(answered, &mut a, opens, |w, h| w.0 == h.front, Slot::Open);
    take(answered, &mut a, cards, |w, h| w.1 == h.back, Slot::Card);
    take_rest(&mut a, cards, Slot::Card);
    let mut o = vec![Slot::Free; open.len()];
    take(open, &mut o, opens, |w, h| *w == h.front, Slot::Open);
    // A card whose answer is being written again: autosave catches the
    // answer empty for a moment, and the card must not go.
    take(open, &mut o, cards, |w, h| *w == h.front, Slot::Card);
    take_rest(&mut o, opens, Slot::Open);
    (a, o)
}

impl App {
    /// Brings a doc's cards and open questions in step with its questions.
    /// Safe to run again: a doc in step changes nothing.
    ///
    /// # Errors
    ///
    /// As [`App::create_card`] and [`App::update_card`]; `Internal` if the
    /// database fails.
    pub(crate) async fn sync_questions(
        &self,
        access: &Access,
        doc_id: i64,
    ) -> Result<()> {
        let doc = self.doc(access, doc_id).await?;
        let (answered, open): (Vec<Question>, Vec<Question>) =
            core_doc::questions(&doc.body)
                .into_iter()
                .partition(|q| !q.is_open());
        let answered: Vec<(String, String)> =
            answered.iter().map(tidy).collect();
        let open: Vec<String> = open.iter().map(|q| tidy(q).0).collect();
        let mut cards: Vec<Held> = sqlx::query_as(
            "SELECT id, front, back FROM cards WHERE doc_id = ? AND user_id = ?
             ORDER BY doc_pos, id",
        )
        .bind(doc_id)
        .bind(access.user_id())
        .fetch_all(&self.db)
        .await?;
        let mut opens: Vec<Held> = sqlx::query_as(
            "SELECT id, front, '' AS back FROM open_questions
             WHERE doc_id = ? AND user_id = ? ORDER BY doc_pos, id",
        )
        .bind(doc_id)
        .bind(access.user_id())
        .fetch_all(&self.db)
        .await?;
        let (a, o) = plan(&answered, &open, &mut cards, &mut opens);
        for (pos, (q, slot)) in answered.iter().zip(&a).enumerate() {
            self.keep_answered(
                access,
                &doc,
                num::usize_i64(pos),
                q,
                *slot,
                &cards,
            )
            .await?;
        }
        for (pos, (front, slot)) in open.iter().zip(&o).enumerate() {
            self.keep_open(access, &doc, num::usize_i64(pos), front, *slot)
                .await?;
        }
        // What the doc no longer has: cards stay, without it; open
        // questions go (those answered went in keep_answered).
        for h in cards.iter().filter(|h| !h.taken) {
            sqlx::query(
                "UPDATE cards SET doc_id = NULL, doc_pos = NULL WHERE id = ?",
            )
            .bind(h.id)
            .execute(&self.db)
            .await?;
        }
        for h in opens.iter().filter(|h| !h.taken) {
            sqlx::query("DELETE FROM open_questions WHERE id = ?")
                .bind(h.id)
                .execute(&self.db)
                .await?;
        }
        Ok(())
    }

    /// An answered question of a doc, as a card: the one it is paired
    /// with, changed if it was reworded, or a new one (an open question it
    /// was then goes).
    async fn keep_answered(
        &self,
        access: &Access,
        doc: &Doc,
        pos: i64,
        (front, back): &(String, String),
        slot: Slot,
        cards: &[Held],
    ) -> Result<()> {
        let id = if let Slot::Card(id) = slot {
            let changed = cards
                .iter()
                .find(|h| h.id == id)
                .is_some_and(|h| h.front != *front || h.back != *back);
            if changed {
                let input = CardInput {
                    front: Some(front.clone()),
                    back: Some(back.clone()),
                    ..CardInput::default()
                };
                self.update_card_only(access, id, input).await?;
            }
            id
        } else {
            let tags = if let Slot::Open(open) = slot {
                let mut db = self.db.acquire().await?;
                tags_of(&mut db, Tagged::OpenQuestion, open).await?
            } else {
                Vec::new()
            };
            let card = self
                .create_card(
                    access,
                    NewCard { tags, ..NewCard::new(front, back) },
                )
                .await?;
            self.seen_already(card.id).await?;
            if let Slot::Open(open) = slot {
                sqlx::query("DELETE FROM open_questions WHERE id = ?")
                    .bind(open)
                    .execute(&self.db)
                    .await?;
            }
            card.id
        };
        sqlx::query(
            "UPDATE cards SET doc_id = ?, doc_pos = ? WHERE id = ? AND user_id = ?",
        )
        .bind(doc.id)
        .bind(pos)
        .bind(id)
        .bind(access.user_id())
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// A card the learner wrote the answer to has been seen: no first
    /// look. Its first test comes a day later. Its first look is marked at
    /// [`WRITTEN`], not today, so it is no new card introduced today: it
    /// neither uses up the day's new ones nor counts in today's session.
    pub(crate) async fn seen_already(&self, card_id: i64) -> Result<()> {
        sqlx::query(
            "UPDATE cards SET first_look_at = ?, due = ?
             WHERE id = ? AND state = 0 AND first_look_at IS NULL",
        )
        .bind(WRITTEN)
        .bind(now() + 86_400)
        .bind(card_id)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// An open question of a doc: the one it is paired with, kept up to
    /// date, or a new one.
    async fn keep_open(
        &self,
        access: &Access,
        doc: &Doc,
        pos: i64,
        front: &str,
        slot: Slot,
    ) -> Result<()> {
        let t = now();
        if let Slot::Card(_) = slot {
            // Its answer cleared: the card stays as it was, in the doc,
            // until the answer is written again.
            return Ok(());
        }
        if let Slot::Open(id) = slot {
            sqlx::query(
                "UPDATE open_questions SET doc_pos = ?, front = ?,
                    updated_at = CASE WHEN front = ? THEN updated_at ELSE ? END
                 WHERE id = ? AND user_id = ?",
            )
            .bind(pos)
            .bind(front)
            .bind(front)
            .bind(t)
            .bind(id)
            .bind(access.user_id())
            .execute(&self.db)
            .await?;
        } else {
            let mut tx = self.db.begin().await?;
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO open_questions
                    (user_id, doc_id, doc_pos, front, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?) RETURNING id",
            )
            .bind(access.user_id())
            .bind(doc.id)
            .bind(pos)
            .bind(front)
            .bind(t)
            .bind(t)
            .fetch_one(&mut *tx)
            .await?;
            // No tags of its own yet; a token limited to some tags gives
            // it one it sees.
            let tags = access.tags_to_write(Vec::new());
            write_tags(&mut tx, Tagged::OpenQuestion, id, &tags).await?;
            tx.commit().await?;
        }
        Ok(())
    }

    /// A doc's open questions, in its order.
    ///
    /// # Errors
    ///
    /// `NotFound` if the doc isn't the user's; `Internal` if the database
    /// fails.
    pub async fn doc_open_questions(
        &self,
        access: &Access,
        doc_id: i64,
    ) -> Result<Vec<OpenQuestion>> {
        self.doc(access, doc_id).await?;
        let qs = sqlx::query_as(
            "SELECT * FROM open_questions WHERE doc_id = ? AND user_id = ?
             ORDER BY doc_pos, id",
        )
        .bind(doc_id)
        .bind(access.user_id())
        .fetch_all(&self.db)
        .await?;
        self.with_open_tags(qs).await
    }

    /// A doc's cards, in its order.
    ///
    /// # Errors
    ///
    /// `NotFound` if the doc isn't the user's; `Internal` if the database
    /// fails.
    pub async fn doc_cards(
        &self,
        access: &Access,
        doc_id: i64,
    ) -> Result<Vec<Card>> {
        self.doc(access, doc_id).await?;
        // CARD_JSON is a constant: no input goes into the text.
        let sql = format!(
            "SELECT json_group_array({CARD_JSON}) FROM
                (SELECT * FROM cards WHERE doc_id = ? AND user_id = ? ORDER BY doc_pos, id) AS cards"
        );
        let Json(cards): Json<Vec<Card>> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(doc_id)
                .bind(access.user_id())
                .fetch_one(&self.db)
                .await?;
        Ok(cards)
    }

    /// The doc a card comes from, with its question there; none when the
    /// card has no doc or the doc no longer has it.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn card_doc(
        &self,
        access: &Access,
        card: &Card,
    ) -> Result<Option<(Doc, Question)>> {
        let Some(doc_id) = card.doc_id else { return Ok(None) };
        let doc = match self.doc(access, doc_id).await {
            Ok(doc) => doc,
            Err(AppError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(card_block(&doc.body, card).map(|q| (doc, q)))
    }

    /// Writes a card's change into its doc: the question it was there
    /// becomes the card as it is now, or goes when `now` is `None`.
    /// Nothing happens when the doc no longer has it.
    ///
    /// # Errors
    ///
    /// As [`App::update_doc`].
    pub(crate) async fn write_back(
        &self,
        access: &Access,
        before: &Card,
        now_card: Option<&Card>,
    ) -> Result<()> {
        let Some(doc_id) = before.doc_id else { return Ok(()) };
        let Ok(doc) = self.doc(access, doc_id).await else { return Ok(()) };
        let Some(range) = card_block(&doc.body, before).map(|q| q.range) else {
            return Ok(());
        };
        let mut body = doc.body.clone();
        if let Some(c) = now_card {
            body.replace_range(
                range,
                &core_doc::question_block(&c.front, &c.back),
            );
        } else {
            cut_block(&mut body, range);
        }
        if body == doc.body {
            return Ok(());
        }
        let edit = DocEdit { body: Patch::Set(body), ..DocEdit::default() };
        self.update_doc(access, doc_id, edit).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Held, Slot, plan};

    fn held(id: i64, front: &str, back: &str) -> Held {
        Held { id, front: front.into(), back: back.into(), taken: false }
    }

    fn qa(f: &str, b: &str) -> (String, String) {
        (f.into(), b.into())
    }

    #[test]
    fn questions_pair_by_question_then_answer_then_place() {
        let mut cards =
            vec![held(1, "A?", "1"), held(2, "B?", "2"), held(3, "C?", "3")];
        let mut opens = vec![held(7, "D?", ""), held(8, "E?", "")];
        let (a, o) = plan(
            &[qa("B?", "two"), qa("Bee?", "1"), qa("D?", "4"), qa("X?", "x")],
            &["Eh?".into()],
            &mut cards,
            &mut opens,
        );
        // B by its question, A reworded by its answer, D answered, X takes
        // the place C left.
        assert_eq!(
            a,
            [Slot::Card(2), Slot::Card(1), Slot::Open(7), Slot::Card(3)]
        );
        assert_eq!(o, [Slot::Open(8)]);
        assert!(cards.iter().all(|h| h.taken));
    }

    #[test]
    fn a_card_with_its_answer_cleared_stays_paired() {
        let mut cards = vec![held(1, "A?", "1")];
        let mut opens = vec![held(7, "B?", "")];
        let (a, o) =
            plan(&[], &["B?".into(), "A?".into()], &mut cards, &mut opens);
        assert_eq!(a, []);
        assert_eq!(o, [Slot::Open(7), Slot::Card(1)]);
    }
}
