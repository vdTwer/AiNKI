//! A new card's first look: front and back together, then "Got it",
//! which rates nothing. The card stays new and its first test comes later.

use super::*;

/// Moves a card's due time into the past, as if minutes went by.
async fn come_due(app: &App, card_id: i64) {
    sqlx::query("UPDATE cards SET due = ? WHERE id = ?")
        .bind(now() - 1)
        .bind(card_id)
        .execute(&app.db)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_first_look_rates_nothing_and_the_card_comes_back_new() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "German", "", None).await.unwrap();
    for (f, b) in [("Hund", "dog"), ("Katze", "cat")] {
        app.create_card(&a, deck.id, NewCard::new(f, b)).await.unwrap();
    }
    let first = app.next_card(&a, None).await.unwrap().unwrap().card;
    assert!(first.first_look());

    let looked = app.look_card(&a, first.id, Some(first.reps)).await.unwrap();
    assert_eq!(looked.card_state(), CardState::New);
    assert!(!looked.first_look());
    assert!(looked.due > now(), "it waits like a missed card");
    let logged: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM review_log")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(logged, 0, "no rating, no miss");

    // The other card comes first, then the looked one, before the day is done.
    let next = app.next_card(&a, None).await.unwrap().unwrap();
    assert_eq!(next.card.front, "Katze");
    assert_eq!(next.remaining, 2);
    app.look_card(&a, next.card.id, None).await.unwrap();
    let back = app.next_card(&a, None).await.unwrap().unwrap().card;
    assert_eq!(back.id, first.id, "studied ahead once nothing else is left");
    assert!(!back.first_look());

    // Its first test is its first review: rated from new, no lapse.
    let r = app
        .answer_card(&a, first.id, Rating::Good, None, Some(back.reps))
        .await
        .unwrap();
    assert_eq!(r.card.lapses, 0);
    let before: i64 = sqlx::query_scalar(
        "SELECT state_before FROM review_log WHERE card_id = ?",
    )
    .bind(first.id)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(before, CardState::New as i64);
    let stats = app.stats(&a, None).await.unwrap();
    assert_eq!(stats.reviews_today, 1);
}

#[tokio::test]
async fn a_looked_card_uses_the_daily_new_limit_once() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let preset = app
        .create_preset(
            &a,
            Some("standard"),
            PresetInput { new_per_day: Some(1), ..Default::default() },
        )
        .await
        .unwrap();
    let deck = app.create_deck(&a, "Small", "", Some(preset.id)).await.unwrap();
    for f in ["a", "b"] {
        app.create_card(&a, deck.id, NewCard::new(f, "x")).await.unwrap();
    }
    let sc = app.next_card(&a, Some(deck.id)).await.unwrap().unwrap();
    app.look_card(&a, sc.card.id, None).await.unwrap();
    let s = &app.deck_summaries(&a).await.unwrap()[0];
    assert_eq!(
        (s.new, s.new_today, s.learning_due),
        (1, 0, 1),
        "b waits for tomorrow, a is being learned"
    );

    // The looked card is the only one left today, also once rated.
    assert_eq!(
        app.next_card(&a, Some(deck.id)).await.unwrap().unwrap().card.id,
        sc.card.id
    );
    come_due(&app, sc.card.id).await;
    app.answer_card(&a, sc.card.id, Rating::Good, None, None).await.unwrap();
    assert!(app.next_card(&a, Some(deck.id)).await.unwrap().is_none());
    let s = &app.deck_summaries(&a).await.unwrap()[0];
    assert_eq!((s.new_today, s.due_total()), (0, 0));
}

#[tokio::test]
async fn a_card_is_looked_at_once_and_only_while_new() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "German", "", None).await.unwrap();
    let card = app
        .create_card(&a, deck.id, NewCard::new("Hund", "dog"))
        .await
        .unwrap();
    app.look_card(&a, card.id, None).await.unwrap();
    assert!(matches!(
        app.look_card(&a, card.id, None).await,
        Err(AppError::Conflict(_))
    ));

    app.answer_card(&a, card.id, Rating::Good, None, None).await.unwrap();
    assert!(matches!(
        app.look_card(&a, card.id, None).await,
        Err(AppError::Conflict(_))
    ));

    // Forgetting a card starts it over, first look included.
    app.reset_card(&a, card.id).await.unwrap();
    assert!(app.card(&a, card.id).await.unwrap().first_look());
}

#[tokio::test]
async fn a_looked_card_counts_half_done_in_the_session() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "German", "", None).await.unwrap();
    let card = app
        .create_card(&a, deck.id, NewCard::new("Hund", "dog"))
        .await
        .unwrap();
    assert_eq!(app.session_progress(&a, None).await.unwrap(), (0, 1));
    app.look_card(&a, card.id, None).await.unwrap();
    assert_eq!(app.session_progress(&a, None).await.unwrap(), (1, 1));
}

#[tokio::test]
async fn a_read_only_token_cannot_look() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "German", "", None).await.unwrap();
    let card = app
        .create_card(&a, deck.id, NewCard::new("Hund", "dog"))
        .await
        .unwrap();
    let (_, raw) = app
        .create_token(a.user_id(), "reader", false, false, None)
        .await
        .unwrap();
    let ro = app.token_access(&raw).await.unwrap();
    assert!(matches!(
        app.look_card(&ro, card.id, None).await,
        Err(AppError::Forbidden(_))
    ));
}
