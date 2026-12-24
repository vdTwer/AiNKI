//! Open questions: asked without an answer, answered or dropped later,
//! in a doc or directly in a deck, and which come next.

use super::*;
use crate::service::{Counts, Readiness};

#[tokio::test]
async fn an_open_question_in_a_deck_becomes_a_card_when_answered() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let q = app
        .add_open_question(&a, bio.id, "  What is a stoma?  ")
        .await
        .unwrap();
    assert_eq!((q.front.as_str(), q.doc_id), ("What is a stoma?", None));
    // Never scheduled: nothing to study.
    assert!(app.next_card(&a, None).await.unwrap().is_none());

    assert!(matches!(
        app.answer_open_question(&a, q.id, " ").await,
        Err(AppError::BadRequest(_))
    ));
    let card =
        app.answer_open_question(&a, q.id, "A pore in a leaf.").await.unwrap();
    assert_eq!(
        (card.deck_id, card.front.as_str(), card.back.as_str()),
        (bio.id, "What is a stoma?", "A pore in a leaf.")
    );
    // Answered by the learner: no first look, first tested tomorrow.
    assert!(card.first_look_at.is_some());
    assert!(card.due > now() + 80_000);
    assert!(matches!(
        app.open_question(&a, q.id).await,
        Err(AppError::NotFound)
    ));
}

#[tokio::test]
async fn answering_one_in_a_doc_writes_the_answer_there() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app
        .create_doc(
            &a,
            bio.id,
            "Leaves",
            "Leaves are green.\n\n> [!question] Why red in autumn?\n\nMore text.",
        )
        .await
        .unwrap();
    let open = app.doc_open_questions(&a, doc.id).await.unwrap();
    let q = open.first().unwrap();
    let card =
        app.answer_open_question(&a, q.id, "Anthocyanins.").await.unwrap();
    assert_eq!(card.doc_id, Some(doc.id));
    assert!(card.first_look_at.is_some());
    assert_eq!(
        app.doc(&a, doc.id).await.unwrap().body,
        "Leaves are green.\n\n> [!question] Why red in autumn?\n> Anthocyanins.\n\nMore text."
    );
    assert_eq!(app.doc_open_questions(&a, doc.id).await.unwrap().len(), 0);
}

#[tokio::test]
async fn dropping_one_in_a_doc_takes_it_out_of_the_text() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app
        .create_doc(
            &a,
            bio.id,
            "Leaves",
            "Green.\n\n> [!question] Why?\n\nEnd.",
        )
        .await
        .unwrap();
    let id = app.doc_open_questions(&a, doc.id).await.unwrap()[0].id;
    app.drop_open_question(&a, id).await.unwrap();
    assert_eq!(app.doc(&a, doc.id).await.unwrap().body, "Green.\n\nEnd.");
    assert_eq!(app.offers(&a).await.unwrap().len(), 0);

    let loose = app.add_open_question(&a, bio.id, "Why?").await.unwrap();
    app.drop_open_question(&a, loose.id).await.unwrap();
    assert_eq!(app.offers(&a).await.unwrap().len(), 0);
}

#[tokio::test]
async fn one_without_a_doc_can_start_a_doc_and_keeps_its_age() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let q =
        app.add_open_question(&a, bio.id, "What is a stoma?").await.unwrap();
    let doc = app.open_question_into_doc(&a, q.id, "Stomata").await.unwrap();
    assert_eq!(doc.body, "> [!question] What is a stoma?\n");
    let moved = app.open_question(&a, q.id).await.unwrap();
    assert_eq!((moved.doc_id, moved.created_at), (Some(doc.id), q.created_at));
    assert!(matches!(
        app.open_question_into_doc(&a, q.id, "Again").await,
        Err(AppError::BadRequest(_))
    ));
}

#[tokio::test]
async fn the_next_open_questions_are_the_ready_ones() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app
        .create_doc(
            &a,
            bio.id,
            "Leaves",
            "> [!question] Green?\n> Chlorophyll.\n\n> [!question] Red?",
        )
        .await
        .unwrap();
    let loose = app.add_open_question(&a, bio.id, "Stoma?").await.unwrap();
    // Two days old, and its one neighbour solid.
    sqlx::query(
        "UPDATE open_questions SET created_at = created_at - 3 * 86400",
    )
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query("UPDATE cards SET stability = 30.0")
        .execute(&app.db)
        .await
        .unwrap();
    let offers = app.offers(&a).await.unwrap();
    let got: Vec<(&str, Readiness)> = offers
        .iter()
        .map(|o| (o.question.front.as_str(), o.readiness))
        .collect();
    assert_eq!(
        got,
        [
            ("Red?", Readiness::Ready { solid: 1, of: 1 }),
            ("Stoma?", Readiness::Alone)
        ]
    );
    let next = app.offer_open_questions(&a, None, 3).await.unwrap();
    assert_eq!(next.len(), 1);
    let offered = app.open_question(&a, next[0].question.id).await.unwrap();
    assert!(offered.offered_at.is_some());
    assert!(
        app.open_question(&a, loose.id).await.unwrap().offered_at.is_none()
    );
    let _ = doc;
}

#[tokio::test]
async fn library_counts_questions_per_doc_and_the_rest_per_deck() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app
        .create_doc(
            &a,
            bio.id,
            "Leaves",
            "> [!question] A?\n> 1\n\n> [!question] B?",
        )
        .await
        .unwrap();
    app.create_card(&a, bio.id, NewCard::new("C?", "3")).await.unwrap();
    app.add_open_question(&a, bio.id, "D?").await.unwrap();
    app.add_open_question(&a, bio.id, "E?").await.unwrap();
    let counts = app.library_counts(&a).await.unwrap();
    assert_eq!(counts.docs[&doc.id], Counts { questions: 1, open: 1 });
    assert_eq!(counts.loose[&bio.id], Counts { questions: 1, open: 2 });
}

#[tokio::test]
async fn other_peoples_open_questions_are_not_found() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let b = user(&app, "other").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let q = app.add_open_question(&a, bio.id, "Mine?").await.unwrap();
    assert!(matches!(
        app.open_question(&b, q.id).await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        app.answer_open_question(&b, q.id, "x").await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        app.drop_open_question(&b, q.id).await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        app.add_open_question(&b, bio.id, "Into yours?").await,
        Err(AppError::NotFound)
    ));
    assert_eq!(app.offers(&b).await.unwrap().len(), 0);
}
