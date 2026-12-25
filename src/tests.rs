//! Tests against an in-memory database: the service first, then the
//! website and MCP over HTTP (the `http` module).
#![allow(
    clippy::too_many_lines,
    reason = "a scenario test reads best as one story, top to bottom"
)]

use std::{str::FromStr, sync::Arc};

use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

use crate::{
    App, Config,
    auth::Access,
    error::AppError,
    now,
    scheduler::{CardState, Rating},
    service::{CardFilter, CardInput, NewCard, PresetInput},
};

mod anki;
mod concurrency;
mod docs;
mod first_look;
mod merge;
mod open;
mod questions;
mod stats;
mod upgrade;

async fn app() -> Arc<App> {
    app_with(|_| {}).await
}

async fn app_with(configure: impl FnOnce(&mut Config)) -> Arc<App> {
    let opts = SqliteConnectOptions::from_str("sqlite::memory:")
        .unwrap()
        .foreign_keys(true);
    // One connection: every in-memory connection is its own database.
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    sqlx::migrate!("./migrations").run(&db).await.unwrap();
    let dir = std::env::temp_dir()
        .join(format!("ainki-test-{}", uuid::Uuid::new_v4().simple()));
    let mut config = Config {
        data_dir: dir,
        bind: "127.0.0.1:0".into(),
        allow_signup: true,
        secure_cookies: false,
        default_timezone: "UTC".into(),
        public_url: None,
    };
    configure(&mut config);
    Arc::new(App::new(db, config))
}

async fn user(app: &App, name: &str) -> Access {
    Access::web(
        app.create_user(name, "password123", "Europe/Berlin").await.unwrap(),
    )
}

#[tokio::test]
async fn study_flow_and_undo() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    assert_eq!(app.list_presets(&a).await.unwrap().len(), 5);
    let deck = app.create_deck(&a, "German", "", None).await.unwrap();
    for (f, b) in [("Hund", "dog"), ("Katze", "cat"), ("Maus", "mouse")] {
        app.create_card(&a, deck.id, NewCard::new(f, b)).await.unwrap();
    }

    let first = app.next_card(&a, None).await.unwrap().unwrap();
    assert_eq!(first.card.front, "Hund");
    assert_eq!(first.remaining, 3);
    assert_eq!(first.previews.len(), 4);

    let r = app
        .answer_card(&a, first.card.id, Rating::Good, Some(1500), Some(0))
        .await
        .unwrap();
    assert_eq!(r.card.card_state(), CardState::Review);
    assert!(r.card.stability.is_some());

    // A double submit is rejected.
    let dup =
        app.answer_card(&a, first.card.id, Rating::Good, None, Some(0)).await;
    assert!(matches!(dup, Err(AppError::Conflict(_))));

    let stats = app.stats(&a, None).await.unwrap();
    assert_eq!(stats.reviews_today, 1);
    assert_eq!(stats.new, 2);

    let restored = app.undo_last(&a).await.unwrap().unwrap();
    assert_eq!(restored.id, first.card.id);
    assert_eq!(restored.card_state(), CardState::New);
    assert_eq!(app.stats(&a, None).await.unwrap().reviews_today, 0);

    // Again keeps the card in learning; it comes back within the session.
    let r = app
        .answer_card(&a, first.card.id, Rating::Again, None, None)
        .await
        .unwrap();
    assert_eq!(r.card.card_state(), CardState::Learning);
    assert_eq!(r.interval_secs, 600);
}

#[tokio::test]
async fn a_learning_card_studied_ahead_still_counts_as_due() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "German", "", None).await.unwrap();
    let card = app
        .create_card(&a, deck.id, NewCard::new("Hund", "dog"))
        .await
        .unwrap();
    app.answer_card(&a, card.id, Rating::Again, None, None).await.unwrap();

    // Due in ten minutes, so studying shows it already; the home page and
    // the deck list must not call the day done meanwhile.
    assert_eq!(
        app.next_card(&a, None).await.unwrap().unwrap().card.id,
        card.id
    );
    let decks = app.deck_summaries(&a).await.unwrap();
    assert_eq!(decks[0].due_total(), 1);
}

#[tokio::test]
async fn clozes_remember_each_part() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Literary Studies", "", None).await.unwrap();
    // A back that marks nothing is a plain card.
    let plain = app
        .create_card(&a, deck.id, NewCard::new("q", "just text"))
        .await
        .unwrap();
    assert!(!plain.cloze);
    assert!(app.card_items(&plain).await.unwrap().is_empty());
    let back = "Cohen:\n1. {{Cultural body}}\n2. {{Always escapes}}\n3. {{Category crisis}}";
    let card = app
        .create_card(&a, deck.id, NewCard::new("Theses on monsters?", back))
        .await
        .unwrap();
    assert!(card.cloze);
    assert_eq!(card.card_state(), CardState::New);
    let items = app.card_items(&card).await.unwrap();
    assert_eq!(
        items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
        ["Cultural body", "Always escapes", "Category crisis"]
    );
    assert_eq!(crate::cloze::asked(&card, &items, now()), [true, true, true]);

    // 1 of 3: the second and third were missed.
    let r =
        app.answer_list(&a, card.id, vec![1, 2], None, Some(0)).await.unwrap();
    let card = r.card;
    assert_eq!(card.card_state(), CardState::Learning);
    let items = app.card_items(&card).await.unwrap();
    assert!(items.iter().all(|i| i.reps == 1));
    assert!(items[1].due < items[0].due);
    // Next time only the missed ones are asked; the other shows as known.
    let asked = crate::cloze::asked(&card, &items, now());
    assert_eq!(asked, [false, true, true]);
    assert!(
        app.answer_list(&a, card.id, vec![0], None, Some(card.reps))
            .await
            .is_err()
    );
    let r = app
        .answer_list(&a, card.id, vec![], None, Some(card.reps))
        .await
        .unwrap();
    let items = app.card_items(&r.card).await.unwrap();
    assert_eq!(items.iter().map(|i| i.reps).collect::<Vec<_>>(), [1, 2, 2]);
    let history = app.card_history(&a, card.id).await.unwrap();
    assert_eq!(history[0]["items_asked"], 3);
    assert_eq!(history[0]["items_recalled"], 1);
    assert_eq!(history[0]["rating"], "again");
    assert_eq!(history[1]["items_asked"], 2);
    // The optimizer learns from the items, not the card's summary.
    assert_eq!(app.optimizable_reviews(&a).await.unwrap(), 5);

    // Undo puts the items back too.
    app.undo_last(&a).await.unwrap().unwrap();
    let card = app.card(&a, card.id).await.unwrap();
    let items = app.card_items(&card).await.unwrap();
    assert_eq!(items.iter().map(|i| i.reps).collect::<Vec<_>>(), [1, 1, 1]);

    // Editing keeps the memory of parts that stay; a new one starts fresh.
    let edited = format!("{back}\n4. {{{{Gates of difference}}}}");
    let card = app
        .update_card(
            &a,
            card.id,
            CardInput { back: Some(edited.clone()), ..Default::default() },
        )
        .await
        .unwrap();
    let items = app.card_items(&card).await.unwrap();
    assert_eq!(items.iter().map(|i| i.reps).collect::<Vec<_>>(), [1, 1, 1, 0]);
    // A plain rating counts for every asked part.
    app.answer_card(&a, card.id, Rating::Again, None, None).await.unwrap();

    // Taking the marks out makes a plain card that keeps its schedule.
    let card = app
        .update_card(
            &a,
            card.id,
            CardInput {
                back: Some(edited.replace("{{", "").replace("}}", "")),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!card.cloze);
    assert!(card.back.contains("4. Gates of difference"));
    assert!(app.card_items(&card).await.unwrap().is_empty());
    assert_ne!(card.card_state(), CardState::New);
}

#[tokio::test]
async fn one_marked_part_makes_a_cloze() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Geo", "", None).await.unwrap();
    let card = app
        .create_card(
            &a,
            deck.id,
            NewCard::new("Capital of France?", "It is {{Paris}}."),
        )
        .await
        .unwrap();
    assert!(card.cloze);
    let r = app.answer_list(&a, card.id, vec![], None, Some(0)).await.unwrap();
    let items = app.card_items(&r.card).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].reps, 1);
}

#[tokio::test]
async fn a_studied_card_turned_into_a_cloze_keeps_its_memory() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Math", "", None).await.unwrap();
    let card = app
        .create_card(
            &a,
            deck.id,
            NewCard::new(
                "Operations on F^n?",
                "1. Scalar multiplication\n2. Addition",
            ),
        )
        .await
        .unwrap();
    let card = app
        .answer_card(&a, card.id, Rating::Good, None, None)
        .await
        .unwrap()
        .card;
    let cloze = app
        .update_card(
            &a,
            card.id,
            CardInput {
                back: Some(
                    "1. {{Scalar multiplication}}\n2. {{Addition}}".into(),
                ),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(cloze.cloze);
    assert_eq!(cloze.due, card.due);
    assert_eq!(cloze.card_state(), card.card_state());
    let items = app.card_items(&cloze).await.unwrap();
    assert!(
        items
            .iter()
            .all(|i| i.stability == card.stability && i.due == card.due)
    );
    // A cloze in review asks for every part.
    assert_eq!(crate::cloze::asked(&cloze, &items, now()), [true, true]);
}

#[tokio::test]
async fn clozes_are_matched_again_and_keep_their_memory() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Lit", "", None).await.unwrap();
    let back =
        "1. {{Cultural body}}\n2. {{Always escapes}}\n\nRemark: Cohen, 1996";
    let card = app
        .create_card(&a, deck.id, NewCard::new("Theses?", back))
        .await
        .unwrap();
    let card =
        app.answer_list(&a, card.id, vec![], None, Some(0)).await.unwrap().card;
    // Before multicards the remark was part of the last item.
    sqlx::query("UPDATE card_items SET text = 'Always escapes\nRemark: Cohen, 1996' WHERE position = 1")
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 0").execute(&app.db).await.unwrap();
    app.resync_clozes().await.unwrap();
    let items = app.card_items(&card).await.unwrap();
    assert_eq!(
        items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
        ["Cultural body", "Always escapes"]
    );
    assert!(items.iter().all(|i| i.reps == 1));
}

#[tokio::test]
async fn daily_new_limit_is_respected() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    app.set_new_per_day(a.user_id(), 1).await.unwrap();
    let a = reload(&app, "kolja").await;
    let deck = app.create_deck(&a, "Small", "", None).await.unwrap();
    for f in ["a", "b", "c"] {
        app.create_card(&a, deck.id, NewCard::new(f, "x")).await.unwrap();
    }
    let sc = app.next_card(&a, Some(deck.id)).await.unwrap().unwrap();
    app.answer_card(&a, sc.card.id, Rating::Good, None, None).await.unwrap();
    assert!(app.next_card(&a, Some(deck.id)).await.unwrap().is_none());
    let summary = &app.deck_summaries(&a).await.unwrap()[0];
    assert_eq!(summary.new_today, 0);
    assert_eq!(summary.new, 2);
}

#[tokio::test]
async fn the_daily_count_is_one_for_all_namespaces() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    app.set_new_per_day(a.user_id(), 3).await.unwrap();
    let a = reload(&app, "kolja").await;
    let one = app.create_deck(&a, "One", "", None).await.unwrap();
    let two = app.create_deck(&a, "Two", "", None).await.unwrap();
    // Written in this order: two in Two, then three in One.
    for (d, f) in [(two.id, "t1"), (two.id, "t2"), (one.id, "o1")] {
        app.create_card(&a, d, NewCard::new(f, "x")).await.unwrap();
    }
    for f in ["o2", "o3"] {
        app.create_card(&a, one.id, NewCard::new(f, "x")).await.unwrap();
    }
    // The count goes to the questions written first, wherever they are.
    let shares = |s: Vec<crate::service::DeckSummary>| {
        s.iter().map(|s| (s.deck.name.clone(), s.new_today)).collect::<Vec<_>>()
    };
    assert_eq!(
        shares(app.deck_summaries(&a).await.unwrap()),
        [("One".to_string(), 1), ("Two".to_string(), 2)]
    );
    // Studying One alone may use all of the count left.
    let one_alone = app.study_summaries(&a, Some(one.id)).await.unwrap();
    assert_eq!(one_alone[0].new_today, 3);
    let sc = app.next_card(&a, Some(one.id)).await.unwrap().unwrap();
    assert_eq!(sc.card.front, "o1");
    app.answer_card(&a, sc.card.id, Rating::Good, None, None).await.unwrap();
    // One used, two left for everything.
    assert_eq!(
        shares(app.deck_summaries(&a).await.unwrap()),
        [("One".to_string(), 0), ("Two".to_string(), 2)]
    );
    assert!(app.set_new_per_day(a.user_id(), -1).await.is_err());
    assert!(app.set_new_per_day(a.user_id(), 10_000).await.is_err());
}

#[tokio::test]
async fn a_waiting_question_says_when_it_starts_and_can_start_now() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    app.set_new_per_day(a.user_id(), 2).await.unwrap();
    let a = reload(&app, "kolja").await;
    let deck = app.create_deck(&a, "Words", "", None).await.unwrap();
    let mut cards = Vec::new();
    for f in ["a", "b", "c", "d", "e", "f"] {
        cards.push(
            app.create_card(&a, deck.id, NewCard::new(f, "x")).await.unwrap(),
        );
    }
    let day = |i: usize| {
        let (app, a, c) = (&app, &a, cards[i].clone());
        async move { app.start_day(a, &c).await.unwrap() }
    };
    // Two a day: a and b today, c and d tomorrow, e and f the day after.
    assert_eq!(
        [day(0).await, day(1).await, day(2).await, day(4).await],
        [Some(0), Some(0), Some(1), Some(2)]
    );
    app.start_now(&a, cards[5].id).await.unwrap();
    let f = app.card(&a, cards[5].id).await.unwrap();
    assert_eq!(app.start_day(&a, &f).await.unwrap(), Some(0));
    // It comes on top of the count, and first.
    let s = &app.deck_summaries(&a).await.unwrap()[0];
    assert_eq!(s.new_today, 3);
    let sc = app.next_card(&a, None).await.unwrap().unwrap();
    assert_eq!(sc.card.id, f.id);
    app.answer_card(&a, f.id, Rating::Good, None, None).await.unwrap();
    // Learning it used none of the count: a and b are still to come.
    let s = &app.deck_summaries(&a).await.unwrap()[0];
    assert_eq!(s.new_today, 2);
    // Only a new question can start now.
    assert!(app.start_now(&a, f.id).await.is_err());
    let learned = app.card(&a, f.id).await.unwrap();
    assert_eq!(app.start_day(&a, &learned).await.unwrap(), None);
}

#[tokio::test]
async fn token_permissions() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let other = user(&app, "eve").await;
    let d1 = app.create_deck(&a, "One", "", None).await.unwrap();
    let d2 = app.create_deck(&a, "Two", "", None).await.unwrap();
    let c2 =
        app.create_card(&a, d2.id, NewCard::new("secret", "x")).await.unwrap();

    let (_, raw) = app
        .create_token(a.user_id(), "reader", false, false, Some(vec![d1.id]))
        .await
        .unwrap();
    let t = app.token_access(&raw).await.unwrap();
    assert_eq!(t.source(), "agent");
    assert_eq!(app.decks(&t).await.unwrap().len(), 1);
    assert!(matches!(app.card(&t, c2.id).await, Err(AppError::NotFound)));
    assert!(matches!(
        app.create_card(&t, d1.id, NewCard::new("q", "a")).await,
        Err(AppError::Forbidden(_))
    ));
    assert!(matches!(
        app.create_deck(&t, "New", "", None).await,
        Err(AppError::Forbidden(_))
    ));

    // Other users never see each other's data.
    assert!(app.decks(&other).await.unwrap().is_empty());
    assert!(matches!(app.card(&other, c2.id).await, Err(AppError::NotFound)));
    let (cards, total) =
        app.list_cards(&other, &CardFilter::default()).await.unwrap();
    assert!(cards.is_empty() && total == 0);

    // A writer agent's cards are labelled.
    let (tok, raw) = app
        .create_token(a.user_id(), "writer", true, true, None)
        .await
        .unwrap();
    let w = app.token_access(&raw).await.unwrap();
    let c = app
        .create_card(&w, d1.id, NewCard::new("from agent", ""))
        .await
        .unwrap();
    assert_eq!(c.created_by, "agent");

    app.revoke_token(a.user_id(), tok.id).await.unwrap();
    assert!(app.token_access(&raw).await.is_err());
}

#[tokio::test]
async fn usernames_with_tags() {
    let app = app().await;
    let a = app.create_user("anna", "password123", "UTC").await.unwrap();
    let b = app.create_user("Anna", "password456", "UTC").await.unwrap();
    assert_ne!(a.discriminator, b.discriminator);
    assert!(matches!(
        app.authenticate("anna", "password123").await,
        Err(AppError::BadRequest(_))
    ));
    assert_eq!(
        app.authenticate(&a.handle(), "password123").await.unwrap().id,
        a.id
    );
    assert!(app.authenticate(&b.handle(), "password123").await.is_err());
    assert!(app.create_user("x", "password123", "UTC").await.is_err());
    assert!(app.create_user("bob", "short", "UTC").await.is_err());
}

#[tokio::test]
async fn optimizer_fits_parameters() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Big", "", None).await.unwrap();
    let start = now() - 200 * 86_400;
    // Synthetic history: 300 cards, reviews at growing intervals with some lapses.
    for i in 0..300i64 {
        let card = app
            .create_card(&a, deck.id, NewCard::new(&format!("q{i}"), "a"))
            .await
            .unwrap();
        let mut t = start + i * 600;
        let mut ivl = 1;
        for n in 0..6 {
            let rating = if (i + n) % 7 == 0 { 1 } else { 3 };
            let state_before = if n == 0 { 0 } else { 2 };
            sqlx::query(
                "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before,
                    elapsed_days, scheduled_secs, source)
                 VALUES (?, ?, ?, ?, ?, ?, 0, 0, 'web')",
            )
            .bind(a.user_id())
            .bind(card.id)
            .bind(deck.id)
            .bind(rating)
            .bind(t)
            .bind(state_before)
            .execute(&app.db)
            .await
            .unwrap();
            ivl = if rating == 1 { 1 } else { ivl * 3 };
            t += ivl * 86_400;
        }
    }
    let result = app.optimize_parameters(&a).await.unwrap();
    assert_eq!(result["parameters"].as_array().unwrap().len(), 21);
    assert_eq!(result["changed"], true);
    let user = app.user(a.user_id()).await.unwrap();
    assert_eq!(user.params().len(), 21);
    assert!(user.optimize_note.is_some() && user.optimized_at.is_some());

    // The deck's preset has well over 400 reviews: it was fitted on its own,
    // starting from the user's parameters, and kept only if better.
    let preset = app.preset(&a, deck.preset_id).await.unwrap();
    let presets = result["presets"].as_array().unwrap();
    assert_eq!(presets.len(), 1);
    assert_eq!(preset.has_own_params(), presets[0]["changed"] == true);

    // Running it again right away finds nothing better.
    let again =
        app.optimize_parameters(&Access::web(user.clone())).await.unwrap();
    assert_eq!(again["changed"], false);

    // What the preset costs at each retention: more remembered costs more time.
    let w = app
        .workload(&Access::web(user.clone()), deck.preset_id, 30)
        .await
        .unwrap();
    assert_eq!(
        w.iter().map(|w| w.retention).collect::<Vec<_>>(),
        vec![0.80, 0.85, 0.90, 0.95]
    );
    assert_eq!(w.iter().filter(|w| w.current).count(), 1);
    assert!(w[3].reviews_per_day > w[0].reviews_per_day, "{w:?}");
    assert!(w[3].remembered > w[0].remembered, "{w:?}");

    app.reset_parameters(&Access::web(user)).await.unwrap();
    assert_eq!(app.user(a.user_id()).await.unwrap().params(), [] as [f32; 0]);
}

#[tokio::test]
async fn csv_round_trip_and_exam_date() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Csv", "", None).await.unwrap();
    let report = app
        .import_csv(&a, deck.id, "front;back\nuno;one\ndos;two\n")
        .await
        .unwrap();
    assert_eq!(report.cards_imported, 2);
    let csv = app.export_csv(&a, deck.id).await.unwrap();
    assert_eq!(csv, "front,back\nuno,one\ndos,two\n");

    assert!(
        app.update_deck(&a, deck.id, None, None, None, Some("not a date"))
            .await
            .is_err()
    );
    let d = app
        .update_deck(&a, deck.id, None, None, None, Some("2030-01-31"))
        .await
        .unwrap();
    assert_eq!(
        d.exam_date.map(|e| e.to_string()).as_deref(),
        Some("2030-01-31")
    );
    let d =
        app.update_deck(&a, deck.id, None, None, None, Some("")).await.unwrap();
    assert!(d.exam_date.is_none());
}

#[tokio::test]
async fn sharing_gives_an_independent_copy() {
    let app = app().await;
    let kolja = user(&app, "kolja").await;
    let anna = user(&app, "anna").await;
    let deck = app.create_deck(&kolja, "Spanish", "verbs", None).await.unwrap();
    let img = app.store_image(&kolja, tiny_png()).await.unwrap();
    let c = app
        .create_card(
            &kolja,
            deck.id,
            NewCard {
                front_image: Some(img.id.clone()),
                ..NewCard::new("hablar", "to speak")
            },
        )
        .await
        .unwrap();
    app.answer_card(&kolja, c.id, Rating::Good, None, None).await.unwrap();

    assert!(
        app.share_deck(&kolja, deck.id, &kolja.user.handle()).await.is_err()
    );
    assert!(app.share_deck(&kolja, deck.id, "nobody#0001").await.is_err());
    let out =
        app.share_deck(&kolja, deck.id, &anna.user.handle()).await.unwrap();
    assert_eq!(out.to, anna.user.handle());
    // Sharing again doesn't duplicate.
    app.share_deck(&kolja, deck.id, &anna.user.handle()).await.unwrap();
    let incoming = app.incoming_shares(&anna).await.unwrap();
    assert_eq!(incoming.len(), 1);
    assert_eq!(incoming[0].cards, 1);
    assert_eq!(incoming[0].from, kolja.user.handle());

    // Anna already has a deck with that name.
    app.create_deck(&anna, "Spanish", "", None).await.unwrap();
    let copy = app.accept_share(&anna, incoming[0].id).await.unwrap();
    assert!(copy.name.starts_with("Spanish (from kolja#"));
    let (cards, _) = app
        .list_cards(
            &anna,
            &CardFilter { deck_id: Some(copy.id), ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].card_state(), CardState::New);
    assert_eq!(cards[0].created_by, "shared");
    let anna_img = cards[0].front_image.clone().unwrap();
    assert_ne!(anna_img, img.id);
    assert!(app.media(anna.user_id(), &anna_img).await.is_ok());
    assert!(app.media(anna.user_id(), &img.id).await.is_err());
    assert!(app.incoming_shares(&anna).await.unwrap().is_empty());

    // Edits to the original don't reach the copy.
    app.update_card(
        &kolja,
        c.id,
        crate::service::CardInput {
            front: Some("comer".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(app.card(&anna, cards[0].id).await.unwrap().front, "hablar");

    // Decline and cancel.
    let s = app.share_deck(&kolja, deck.id, &anna.user.handle()).await.unwrap();
    app.cancel_share(&kolja, s.id).await.unwrap();
    assert!(app.incoming_shares(&anna).await.unwrap().is_empty());
    let s = app.share_deck(&kolja, deck.id, &anna.user.handle()).await.unwrap();
    assert!(app.decline_share(&kolja, s.id).await.is_err());
    app.decline_share(&anna, s.id).await.unwrap();
}

fn tiny_png() -> Vec<u8> {
    let img = image::RgbImage::from_pixel(4, 4, image::Rgb([200, 10, 10]));
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

#[tokio::test]
async fn unused_images_are_removed_after_a_day() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Spanish", "", None).await.unwrap();
    let kept = app.store_image(&a, tiny_png()).await.unwrap();
    let dropped = app.store_image(&a, tiny_png()).await.unwrap();
    let fresh = app.store_image(&a, tiny_png()).await.unwrap();
    app.create_card(
        &a,
        deck.id,
        NewCard {
            front_image: Some(kept.id.clone()),
            ..NewCard::new("gato", "cat")
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE media SET created_at = created_at - 2 * 86400 WHERE id != ?",
    )
    .bind(&fresh.id)
    .execute(&app.db)
    .await
    .unwrap();
    assert_eq!(app.delete_unused_images(now() - 86_400).await.unwrap(), 1);
    assert!(app.media(a.user_id(), &kept.id).await.is_ok());
    assert!(app.media(a.user_id(), &fresh.id).await.is_ok());
    assert!(app.media(a.user_id(), &dropped.id).await.is_err());
    assert!(!app.media_path(&dropped.id).exists());
}

#[tokio::test]
async fn accepting_a_share_twice_makes_one_copy() {
    let app = app().await;
    let kolja = user(&app, "kolja").await;
    let anna = user(&app, "anna").await;
    let deck = app.create_deck(&kolja, "Spanish", "", None).await.unwrap();
    app.create_card(&kolja, deck.id, NewCard::new("hablar", "to speak"))
        .await
        .unwrap();
    let share =
        app.share_deck(&kolja, deck.id, &anna.user.handle()).await.unwrap();
    let (first, second) = tokio::join!(
        app.accept_share(&anna, share.id),
        app.accept_share(&anna, share.id)
    );
    assert_ne!(first.is_ok(), second.is_ok());
    assert_eq!(app.decks(&anna).await.unwrap().len(), 1);
}

#[tokio::test]
async fn oauth_flow() {
    use base64::Engine;
    use sha2::Digest;

    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "D", "", None).await.unwrap();
    app.create_card(&a, deck.id, NewCard::new("q", "a")).await.unwrap();

    let reg = app
        .register_client(crate::oauth::RegistrationRequest {
            redirect_uris: vec![
                "https://claude.ai/api/mcp/auth_callback".into(),
            ],
            client_name: Some("Claude".into()),
            token_endpoint_auth_method: Some("none".into()),
        })
        .await
        .unwrap();
    let client_id = reg["client_id"].as_str().unwrap().to_string();
    assert!(reg.get("client_secret").is_none());
    let client = app.client(&client_id).await.unwrap().unwrap();

    let verifier = "a".repeat(50);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    let redirect = "https://claude.ai/api/mcp/auth_callback";
    let code = app
        .create_auth_code(
            a.user_id(),
            &client,
            redirect,
            &challenge,
            true,
            false,
            None,
        )
        .await
        .unwrap();

    // Wrong verifier fails and burns the code.
    assert!(
        app.exchange_code(
            &client_id,
            None,
            &code,
            Some(redirect),
            &"b".repeat(50)
        )
        .await
        .is_err()
    );
    assert!(
        app.exchange_code(&client_id, None, &code, Some(redirect), &verifier)
            .await
            .is_err()
    );

    let code = app
        .create_auth_code(
            a.user_id(),
            &client,
            redirect,
            &challenge,
            true,
            false,
            None,
        )
        .await
        .unwrap();
    let tokens = app
        .exchange_code(&client_id, None, &code, Some(redirect), &verifier)
        .await
        .unwrap();
    assert_eq!(tokens.scope, "read write");
    let agent = app.token_access(&tokens.access_token).await.unwrap();
    assert_eq!(app.decks(&agent).await.unwrap().len(), 1);
    assert!(agent.require_write().is_ok());
    assert!(agent.require_review().is_err());
    // The refresh token is not an access token.
    assert!(app.token_access(&tokens.refresh_token).await.is_err());

    // Refresh rotates: the old refresh token stops working. A quick retry
    // is just refused...
    let fresh = app
        .refresh_tokens(&client_id, None, &tokens.refresh_token)
        .await
        .unwrap();
    assert!(
        app.refresh_tokens(&client_id, None, &tokens.refresh_token)
            .await
            .is_err()
    );
    assert!(app.token_access(&fresh.access_token).await.is_ok());
    // ...but reuse later means the token leaked: the connection is revoked.
    sqlx::query("UPDATE oauth_tokens SET used_at = used_at - 3600 WHERE kind = 'refresh_used'")
        .execute(&app.db)
        .await
        .unwrap();
    assert!(
        app.refresh_tokens(&client_id, None, &tokens.refresh_token)
            .await
            .is_err()
    );
    assert!(app.token_access(&fresh.access_token).await.is_err());
    assert!(
        app.refresh_tokens(&client_id, None, &fresh.refresh_token)
            .await
            .is_err()
    );
    // Connect again for the rest of the test.
    let code = app
        .create_auth_code(
            a.user_id(),
            &client,
            redirect,
            &challenge,
            true,
            false,
            None,
        )
        .await
        .unwrap();
    let tokens = app
        .exchange_code(&client_id, None, &code, Some(redirect), &verifier)
        .await
        .unwrap();
    let fresh = app
        .refresh_tokens(&client_id, None, &tokens.refresh_token)
        .await
        .unwrap();
    assert!(app.token_access(&fresh.access_token).await.is_ok());
    // Another client can't use it.
    assert!(
        app.refresh_tokens("someone-else", None, &fresh.refresh_token)
            .await
            .is_err()
    );

    // The connection shows up next to tokens; disconnecting kills it.
    let list = app.list_tokens(a.user_id()).await.unwrap();
    assert_eq!(list.len(), 1, "the revoked connection is gone");
    assert_eq!(list[0].0.name, "Claude");
    assert_eq!(list[0].0.oauth_client_id.as_deref(), Some(client_id.as_str()));
    app.revoke_token(a.user_id(), list[0].0.id).await.unwrap();
    assert!(app.token_access(&fresh.access_token).await.is_err());
    assert!(
        app.refresh_tokens(&client_id, None, &fresh.refresh_token)
            .await
            .is_err()
    );

    // Confidential clients must present their secret.
    let reg = app
        .register_client(crate::oauth::RegistrationRequest {
            redirect_uris: vec!["https://example.com/cb".into()],
            client_name: None,
            token_endpoint_auth_method: Some("client_secret_post".into()),
        })
        .await
        .unwrap();
    let id = reg["client_id"].as_str().unwrap();
    let secret = reg["client_secret"].as_str().unwrap();
    let client = app.client(id).await.unwrap().unwrap();
    let code = app
        .create_auth_code(
            a.user_id(),
            &client,
            "https://example.com/cb",
            &challenge,
            false,
            true,
            Some(vec![deck.id]),
        )
        .await
        .unwrap();
    assert!(
        app.exchange_code(id, Some("wrong"), &code, None, &verifier)
            .await
            .is_err()
    );
    let code = app
        .create_auth_code(
            a.user_id(),
            &client,
            "https://example.com/cb",
            &challenge,
            false,
            true,
            Some(vec![deck.id]),
        )
        .await
        .unwrap();
    let t = app
        .exchange_code(id, Some(secret), &code, None, &verifier)
        .await
        .unwrap();
    let agent = app.token_access(&t.access_token).await.unwrap();
    assert!(agent.require_write().is_err());
    assert!(agent.require_all_decks().is_err());

    // Bad registrations.
    assert!(
        app.register_client(crate::oauth::RegistrationRequest {
            redirect_uris: vec!["http://evil.example/cb".into()],
            client_name: None,
            token_endpoint_auth_method: None,
        })
        .await
        .is_err()
    );
}

/// Moves an account (and its invites) `days` into the past.
async fn age(app: &App, user_id: i64, days: i64) {
    let secs = days * 86_400;
    sqlx::query("UPDATE users SET created_at = created_at - ? WHERE id = ?")
        .bind(secs)
        .bind(user_id)
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE invites SET created_at = created_at - ? WHERE user_id = ?",
    )
    .bind(secs)
    .bind(user_id)
    .execute(&app.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn one_invite_a_week_after_the_first_week() {
    let app = app().await;
    let kolja = app.create_user("kolja", "password123", "UTC").await.unwrap();
    // A new account waits a week.
    let first = app.invites(&kolja).await.unwrap();
    assert!(first.new_account);
    assert_eq!(first.next_at, Some(kolja.created_at + crate::invites::WEEK));
    assert!(app.create_invite(&kolja).await.is_err());

    age(&app, kolja.id, 8).await;
    let kolja = app.user(kolja.id).await.unwrap();
    let invite = app.create_invite(&kolja).await.unwrap();
    // One a week.
    assert!(app.create_invite(&kolja).await.is_err());
    let state = app.invites(&kolja).await.unwrap();
    assert!(!state.new_account);
    assert_eq!(state.open.len(), 1);
    assert!(state.next_at.is_some());

    // Taking an unused link back gives the week back.
    app.cancel_invite(&kolja, invite.id).await.unwrap();
    assert!(app.invites(&kolja).await.unwrap().next_at.is_none());
    let invite = app.create_invite(&kolja).await.unwrap();

    // The link makes one account, which remembers who invited it.
    let (_, from) = app.open_invite(&invite.token).await.unwrap().unwrap();
    assert_eq!(from.id, kolja.id);
    let anna = app
        .create_account(
            "anna",
            "password123",
            "UTC",
            Some(&invite.token),
            false,
        )
        .await
        .unwrap();
    assert_eq!(anna.invited_by, Some(kolja.id));
    assert!(app.open_invite(&invite.token).await.unwrap().is_none());
    assert!(
        app.create_account(
            "ben",
            "password123",
            "UTC",
            Some(&invite.token),
            false
        )
        .await
        .is_err()
    );
    assert!(app.find_user("ben").await.is_err());
    // A used link can't be taken back.
    assert!(app.cancel_invite(&kolja, invite.id).await.is_err());
    let state = app.invites(&kolja).await.unwrap();
    assert_eq!(state.joined.len(), 1);
    assert!(state.open.is_empty());

    // A week later there is a new one.
    age(&app, kolja.id, 7).await;
    assert!(app.create_invite(&kolja).await.is_ok());
}

#[tokio::test]
async fn invites_expire_and_admins_have_no_limit() {
    let app = app().await;
    let admin = app
        .create_account("admin", "password123", "UTC", None, true)
        .await
        .unwrap();
    let a = app.create_invite(&admin).await.unwrap();
    let b = app.create_invite(&admin).await.unwrap();
    sqlx::query("UPDATE invites SET expires_at = ? WHERE id = ?")
        .bind(now() - 1)
        .bind(a.id)
        .execute(&app.db)
        .await
        .unwrap();
    assert!(app.open_invite(&a.token).await.unwrap().is_none());
    assert!(
        app.create_account("late", "password123", "UTC", Some(&a.token), false)
            .await
            .is_err()
    );
    assert!(app.open_invite(&b.token).await.unwrap().is_some());
    assert!(app.open_invite("not-a-token").await.unwrap().is_none());

    let anna = app
        .create_account("anna", "password123", "UTC", Some(&b.token), false)
        .await
        .unwrap();
    // Only the admin sees the accounts.
    assert!(app.accounts(&anna).await.is_err());
    let all = app.accounts(&admin).await.unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].invited_by, Some(admin.id));
    assert_eq!(all[0].invites_sent, 2);
}

// ----- HTTP: security and the website flows ---------------------------------

mod http {
    mod accounts;
    mod api;
    mod docs;
    mod extension;
    mod mcp_tools;
    mod namespaces;
    mod pages;
    mod perf;

    use super::*;
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt;

    async fn send(
        app: &Arc<App>,
        req: Request<Body>,
    ) -> axum::response::Response {
        crate::web::router(app.clone()).oneshot(req).await.unwrap()
    }

    fn form(path: &str, body: &str) -> axum::http::request::Builder {
        let _ = body;
        Request::post(path)
            .header(header::HOST, "cards.example.com")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
    }

    async fn login_cookie(app: &Arc<App>, name: &str) -> String {
        let user = app.find_user(name).await.unwrap();
        let token = app.create_session(user.id).await.unwrap();
        format!("{}={token}", app.config.session_cookie_name())
    }

    /// A same-site form post from a logged-in browser.
    async fn submit(
        app: &Arc<App>,
        cookie: &str,
        path: &str,
        body: &str,
    ) -> axum::response::Response {
        let req = form(path, "")
            .header(header::ORIGIN, "https://cards.example.com")
            .header(header::COOKIE, cookie)
            .body(Body::from(body.to_string()))
            .unwrap();
        send(app, req).await
    }

    fn urlencode(v: &str) -> String {
        v.bytes()
            .map(|b| match b {
                b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'.'
                | b'_' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    }

    /// The same for a multipart form (the card form), text fields only.
    async fn submit_multipart(
        app: &Arc<App>,
        cookie: &str,
        path: &str,
        fields: &[(&str, &str)],
    ) -> axum::response::Response {
        let mut body = String::new();
        for (k, v) in fields {
            body += &format!(
                "--XX\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"
            );
        }
        body += "--XX--\r\n";
        let req = Request::post(path)
            .header(header::HOST, "cards.example.com")
            .header(header::ORIGIN, "https://cards.example.com")
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=XX")
            .header(header::COOKIE, cookie)
            .body(Body::from(body))
            .unwrap();
        send(app, req).await
    }

    async fn text(res: axum::response::Response) -> String {
        String::from_utf8_lossy(
            &axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap(),
        )
        .into_owned()
    }

    fn location(res: &axum::response::Response) -> &str {
        res.headers()[header::LOCATION].to_str().unwrap()
    }

    /// The flash message a redirect carries, decoded.
    fn flash(res: &axum::response::Response) -> String {
        let c = res
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|c| c.to_str().unwrap().to_string())
            .find(|c| c.starts_with("ainki_flash="))
            .unwrap_or_default();
        let v = c
            .trim_start_matches("ainki_flash=")
            .split(';')
            .next()
            .unwrap_or("");
        crate::security::percent_decode(v)
    }

    #[tokio::test]
    async fn quick_find_is_fuzzy_and_private() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        let deck = app
            .create_deck(&a, "Languages::Spanish verbs", "", None)
            .await
            .unwrap();
        app.create_card(&a, deck.id, NewCard::new("**hablar**", "to speak"))
            .await
            .unwrap();
        let b = user(&app, "anna").await;
        let theirs =
            app.create_deck(&b, "Anna's secrets", "", None).await.unwrap();
        app.create_card(
            &b,
            theirs.id,
            NewCard::new("hablar en secreto", "whisper"),
        )
        .await
        .unwrap();
        let cookie = login_cookie(&app, "kolja").await;
        let find = |q: &str| {
            let req = Request::get(format!("/find?q={}", urlencode(q)))
                .header(header::COOKIE, cookie.clone())
                .body(Body::empty())
                .unwrap();
            let app = app.clone();
            async move {
                let res = send(&app, req).await;
                assert_eq!(res.status(), StatusCode::OK);
                found_rows(&text(res).await)
            }
        };

        // A typo still finds the deck, shown with its path.
        let r = find("spnish").await;
        assert_eq!(
            (r[0].0.as_str(), r[0].1.as_str()),
            (
                format!("/decks/{}", deck.id).as_str(),
                "Languages › Spanish verbs"
            )
        );
        // Cards are found by their words, without the Markdown.
        let r = find("hblr").await;
        let card = r.iter().find(|x| x.2 == "card").unwrap();
        assert_eq!(card.1, "hablar");
        // Only your own cards.
        assert!(!find("secreto").await.iter().any(|x| x.2 == "card"));
        // Places by other words for them.
        assert_eq!(find("password").await[0].0, "/settings");
        // Nothing typed: the places and the decks.
        let r = find("").await;
        assert_eq!(r[0].1, "Today");
        assert!(r.iter().any(|x| x.2 == "deck"));
    }

    /// The rows of the find page: (href, title, kind), in order. Places
    /// carry no kind.
    fn found_rows(html: &str) -> Vec<(String, String, String)> {
        let results =
            html.split(r#"id="find-results""#).nth(1).unwrap_or_default();
        let results = results.split("</div>").next().unwrap_or_default();
        results
            .split(r#"<a class="row" href=""#)
            .skip(1)
            .map(|row| {
                let href =
                    row.split('"').next().unwrap_or_default().to_string();
                // The words, without the bold on what was typed.
                let grow = row
                    .split(r#"<span class="grow">"#)
                    .nth(1)
                    .unwrap_or_default();
                let grow = grow
                    .split(r#"<span class="back">"#)
                    .next()
                    .unwrap_or_default();
                let mut title = String::new();
                let mut inside = false;
                for c in grow.chars() {
                    match c {
                        '<' => inside = true,
                        '>' => inside = false,
                        _ if !inside => title.push(c),
                        _ => {}
                    }
                }
                let title = title.trim().to_string();
                let kind = if href.starts_with("/cards/") {
                    "card"
                } else if href.starts_with("/decks/") {
                    "deck"
                } else {
                    ""
                }
                .to_string();
                (href, title, kind)
            })
            .collect()
    }

    #[tokio::test]
    async fn card_create_and_edit_through_the_website() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        let deck = app.create_deck(&a, "Spanish", "", None).await.unwrap();
        let cookie = login_cookie(&app, "kolja").await;
        let d = deck.id.to_string();

        let res = submit_multipart(
            &app,
            &cookie,
            "/cards/new",
            &[
                ("namespace", deck.name.as_str()),
                ("front", "el gato"),
                ("back", "the cat"),
            ],
        )
        .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&res), format!("/cards/new?deck={d}"));
        let (cards, _) = app
            .list_cards(
                &a,
                &CardFilter { deck_id: Some(deck.id), ..Default::default() },
            )
            .await
            .unwrap();
        assert_eq!(cards.len(), 1);
        let id = cards[0].id;

        // A mistake shows the form again with what was typed.
        let res = submit_multipart(
            &app,
            &cookie,
            "/cards/new",
            &[
                ("namespace", deck.name.as_str()),
                ("front", ""),
                ("back", "kept back"),
            ],
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(text(res).await.contains("kept back"));

        let res = submit_multipart(
            &app,
            &cookie,
            &format!("/cards/{id}"),
            &[
                ("namespace", deck.name.as_str()),
                ("front", "el gato negro"),
                ("back", "the black cat"),
            ],
        )
        .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(app.card(&a, id).await.unwrap().front, "el gato negro");

        // Opened from studying, saving goes back to the session.
        let res = submit_multipart(
            &app,
            &cookie,
            &format!("/cards/{id}?study=1&deck={d}"),
            &[
                ("namespace", deck.name.as_str()),
                ("front", "el gato"),
                ("back", "the cat"),
            ],
        )
        .await;
        assert_eq!(location(&res), format!("/study?deck={d}"));
        assert_eq!(flash(&res), "Question saved.");
        let page = text(
            send(
                &app,
                Request::get(format!("/cards/{id}?study=1"))
                    .header(header::COOKIE, cookie.clone())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await,
        )
        .await;
        assert!(
            page.contains(r#"href="/study""#)
                && page.contains("Back to studying")
        );

        let res =
            submit(&app, &cookie, &format!("/cards/{id}/suspend"), "").await;
        assert_eq!(location(&res), format!("/cards/{id}"));
        assert!(app.card(&a, id).await.unwrap().suspended);
        let res =
            submit(&app, &cookie, &format!("/cards/{id}/delete"), "").await;
        assert_eq!(location(&res), format!("/decks/{d}"));
        assert_eq!(flash(&res), "Question deleted.");
        assert!(app.card(&a, id).await.is_err());
    }

    #[tokio::test]
    async fn a_timed_card_that_runs_out_counts_as_forgotten() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        let deck = app.create_deck(&a, "Spanish", "", None).await.unwrap();
        app.update_preset(
            &a,
            deck.preset_id,
            PresetInput { time_limit: Some(10), ..Default::default() },
        )
        .await
        .unwrap();
        let card = app
            .create_card(&a, deck.id, NewCard::new("el perro", "the dog"))
            .await
            .unwrap();
        let cookie = login_cookie(&app, "kolja").await;
        let get = |path: &str| {
            send(
                &app,
                Request::get(path)
                    .header(header::COOKIE, cookie.clone())
                    .body(Body::empty())
                    .unwrap(),
            )
        };

        // A new card is never timed.
        assert!(!text(get("/study").await).await.contains("data-limit"));
        make_review(&app, card.id, 5.0, 6, 1).await;
        assert!(text(get("/study").await).await.contains(r#"data-limit="10""#));

        let body = format!(
            "card={}&reps=3&t={}&rating=3&timeout=1&sure=1",
            card.id,
            now() - 12
        );
        let res = submit(&app, &cookie, "/study/answer", &body).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        let (rating, timed_out, confidence): (i64, bool, Option<i64>) =
            sqlx::query_as("SELECT rating, timed_out, confidence FROM review_log WHERE card_id = ?")
                .bind(card.id)
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert_eq!(
            (rating, timed_out, confidence),
            (Rating::Again as i64, true, Some(1))
        );

        // Without JavaScript, showing the answer too late is a timeout too.
        make_review(&app, card.id, 5.0, 6, 1).await;
        sqlx::query("UPDATE cards SET reps = 3 WHERE id = ?")
            .bind(card.id)
            .execute(&app.db)
            .await
            .unwrap();
        let late = text(
            get(&format!("/study?card={}&show=1&t={}", card.id, now() - 30))
                .await,
        )
        .await;
        assert!(late.contains(r#"class="study revealed timed-out""#), "{late}");
    }

    #[tokio::test]
    async fn a_new_card_shows_its_answer_with_got_it() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        let deck = app.create_deck(&a, "Spanish", "", None).await.unwrap();
        let card = app
            .create_card(&a, deck.id, NewCard::new("el perro", "the dog"))
            .await
            .unwrap();
        let cookie = login_cookie(&app, "kolja").await;
        let get = |path: &str| {
            send(
                &app,
                Request::get(path)
                    .header(header::COOKIE, cookie.clone())
                    .body(Body::empty())
                    .unwrap(),
            )
        };

        let page = text(get("/study").await).await;
        assert!(
            page.contains("first-look")
                && page.contains("the dog")
                && page.contains("Got it"),
            "{page}"
        );
        assert!(!page.contains(r#"name="rating""#), "no rating buttons");

        let body = format!(
            "card={}&reps=0&t={}&look=1&answer_ms=9000",
            card.id,
            now() - 3
        );
        assert_eq!(
            location(&submit(&app, &cookie, "/study/answer", &body).await),
            "/study"
        );
        let logged: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM review_log")
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(logged, 0);
        // No answer, but time on the card all the same.
        let look: Option<i64> =
            sqlx::query_scalar("SELECT first_look_ms FROM cards WHERE id = ?")
                .bind(card.id)
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert_eq!(look, Some(9000));
        let s = app.stats(&a, None).await.unwrap();
        assert!((s.minutes_today - 0.2).abs() < 1e-9, "{}", s.minutes_today);

        // Back for its first test: the front alone, then the usual buttons.
        let page = text(get("/study").await).await;
        assert!(
            !page.contains("first-look") && page.contains(r#"name="rating""#),
            "{page}"
        );
        // A second Got it (a double submit) changes nothing.
        assert_eq!(
            location(&submit(&app, &cookie, "/study/answer", &body).await),
            "/study"
        );
    }

    #[tokio::test]
    async fn the_browser_timing_is_kept_with_the_answer() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        let deck = app.create_deck(&a, "Spanish", "", None).await.unwrap();
        let cookie = login_cookie(&app, "kolja").await;
        let timing = |id: i64| {
            sqlx::query_as::<_, (Option<i64>, Option<i64>, Option<i64>, Option<i64>, Option<String>)>(
                "SELECT think_ms, answer_ms, away_ms, paused_ms, input FROM review_log WHERE card_id = ?",
            )
            .bind(id)
            .fetch_one(&app.db)
        };

        let card = app
            .create_card(&a, deck.id, NewCard::new("el perro", "the dog"))
            .await
            .unwrap();
        let body = format!(
            "card={}&reps=0&rating=3&think_ms=2345&answer_ms=812&away_ms=0&paused_ms=60000&input=key",
            card.id
        );
        assert_eq!(
            submit(&app, &cookie, "/study/answer", &body).await.status(),
            StatusCode::SEE_OTHER
        );
        assert_eq!(
            timing(card.id).await.unwrap(),
            (Some(2345), Some(812), Some(0), Some(60000), Some("key".into()))
        );
        let duration = |id: i64| {
            sqlx::query_scalar::<_, Option<i64>>(
                "SELECT duration_ms FROM review_log WHERE card_id = ?",
            )
            .bind(id)
            .fetch_one(&app.db)
        };
        // The time on the card: front and back, the minute paused left out.
        assert_eq!(duration(card.id).await.unwrap(), Some(3157));

        // A card left showing counts five minutes at most.
        let card = app
            .create_card(&a, deck.id, NewCard::new("el sol", "the sun"))
            .await
            .unwrap();
        let body = format!(
            "card={}&reps=0&rating=3&think_ms=900000&answer_ms=1000",
            card.id
        );
        submit(&app, &cookie, "/study/answer", &body).await;
        assert_eq!(duration(card.id).await.unwrap(), Some(300_000));

        // Nonsense is dropped, not stored and not an error.
        let card = app
            .create_card(&a, deck.id, NewCard::new("el gato", "the cat"))
            .await
            .unwrap();
        let body = format!(
            "card={}&reps=0&rating=3&think_ms=-5&answer_ms=99999999999&paused_ms=-1&input=telepathy",
            card.id
        );
        assert_eq!(
            submit(&app, &cookie, "/study/answer", &body).await.status(),
            StatusCode::SEE_OTHER
        );
        assert_eq!(
            timing(card.id).await.unwrap(),
            (None, None, None, None, None)
        );

        // Without JavaScript nothing is measured.
        let card = app
            .create_card(&a, deck.id, NewCard::new("la casa", "the house"))
            .await
            .unwrap();
        let body = format!("card={}&reps=0&rating=1&t={}", card.id, now() - 4);
        assert_eq!(
            submit(&app, &cookie, "/study/answer", &body).await.status(),
            StatusCode::SEE_OTHER
        );
        assert_eq!(
            timing(card.id).await.unwrap(),
            (None, None, None, None, None)
        );
        // The server's rough measure stays (a second may tick meanwhile).
        let rough = duration(card.id).await.unwrap().unwrap();
        assert!((4000..=5000).contains(&rough), "{rough}");

        // Answers from before take the browser's measure too.
        sqlx::query(
            "UPDATE review_log SET duration_ms = 60000, think_ms = 1500, answer_ms = 500 WHERE card_id = ?",
        )
        .bind(card.id)
        .execute(&app.db)
        .await
        .unwrap();
        sqlx::raw_sql(include_str!("../migrations/0025_measured_duration.sql"))
            .execute(&app.db)
            .await
            .unwrap();
        assert_eq!(duration(card.id).await.unwrap(), Some(2000));
    }

    #[tokio::test]
    async fn a_question_page_offers_to_start_it_now() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        app.set_new_per_day(a.user_id(), 1).await.unwrap();
        let deck = app.create_deck(&a, "Words", "", None).await.unwrap();
        app.create_card(&a, deck.id, NewCard::new("first", "x")).await.unwrap();
        let later = app
            .create_card(&a, deck.id, NewCard::new("second", "x"))
            .await
            .unwrap();
        let cookie = login_cookie(&app, "kolja").await;
        let page = |c: String| {
            let app = app.clone();
            async move {
                text(
                    send(
                        &app,
                        Request::get(format!("/cards/{}", later.id))
                            .header(header::COOKIE, c)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await,
                )
                .await
            }
        };
        let waiting = page(cookie.clone()).await;
        assert!(waiting.contains("<dt>Starts</dt>"), "{waiting}");
        assert!(
            waiting.contains("tomorrow")
                && waiting.contains("Start learning now")
        );
        let res =
            submit(&app, &cookie, &format!("/cards/{}/start", later.id), "")
                .await;
        assert_eq!(location(&res), format!("/cards/{}", later.id));
        let started = page(cookie.clone()).await;
        assert!(
            started.contains("today")
                && !started.contains("Start learning now")
        );
    }

    #[tokio::test]
    async fn settings_set_the_new_questions_a_day() {
        let app = app().await;
        user(&app, "kolja").await;
        let cookie = login_cookie(&app, "kolja").await;
        let page = text(
            send(
                &app,
                Request::get("/settings")
                    .header(header::COOKIE, cookie.clone())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await,
        )
        .await;
        assert!(page.contains("New questions a day"), "{page}");
        assert!(page.contains(
            r#"name="new_per_day" min="0" max="9999" required value="20""#
        ));
        let res = submit(
            &app,
            &cookie,
            "/settings/study",
            "session_minutes=0&catch_up_reviews=100&new_per_day=7",
        )
        .await;
        assert_eq!(location(&res), "/settings#studying");
        assert_eq!(app.find_user("kolja").await.unwrap().new_per_day, 7);
        // Out of range: nothing changes, and the page says why.
        let res = submit(
            &app,
            &cookie,
            "/settings/study",
            "session_minutes=0&catch_up_reviews=100&new_per_day=-3",
        )
        .await;
        assert_eq!(res.status(), 303);
        assert_eq!(app.find_user("kolja").await.unwrap().new_per_day, 7);
    }

    #[tokio::test]
    async fn quiet_hours_show_a_rest_screen() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        let deck = app.create_deck(&a, "Spanish", "", None).await.unwrap();
        app.create_card(&a, deck.id, NewCard::new("el perro", "the dog"))
            .await
            .unwrap();
        let cookie = login_cookie(&app, "kolja").await;
        // Quiet all day but this hour's end: from the next hour round to this one.
        let res = submit(
            &app,
            &cookie,
            "/settings/study",
            "quiet_from=0&quiet_to=0&session_minutes=0&catch_up_reviews=100",
        )
        .await;
        assert_eq!(location(&res), "/settings#studying");
        use chrono::{TimeZone, Timelike};
        let hour = a.user.tz().timestamp_opt(now(), 0).unwrap().hour();
        let body = format!(
            "quiet_from={hour}&quiet_to={}&session_minutes=0&catch_up_reviews=100",
            (hour + 1) % 24
        );
        submit(&app, &cookie, "/settings/study", &body).await;
        let page = |c: String| {
            send(
                &app,
                Request::get("/study")
                    .header(header::COOKIE, c)
                    .body(Body::empty())
                    .unwrap(),
            )
        };
        let rest = text(page(cookie.clone()).await).await;
        assert!(rest.contains("Quiet hours") && !rest.contains("el perro"));

        let res = submit(&app, &cookie, "/study/anyway", "").await;
        assert_eq!(location(&res), "/study");
        assert!(text(page(cookie.clone()).await).await.contains("el perro"));
    }

    #[tokio::test]
    async fn deck_edit_stays_on_the_deck_settings() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        let deck = app.create_deck(&a, "Spanish", "", None).await.unwrap();
        let cookie = login_cookie(&app, "kolja").await;
        let path = format!("/decks/{}/edit", deck.id);

        let res = submit(
            &app,
            &cookie,
            &path,
            "name=Spanish+A1&description=&exam_date=",
        )
        .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&res), path);
        assert_eq!(flash(&res), "Namespace saved.");
        assert_eq!(app.deck(&a, deck.id).await.unwrap().name, "Spanish A1");

        let res =
            submit(&app, &cookie, &path, "name=&description=still+here").await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(text(res).await.contains("still here"));
    }

    #[tokio::test]
    async fn presets_are_created_on_submit_and_deleted() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        let cookie = login_cookie(&app, "kolja").await;
        let before = app.list_presets(&a).await.unwrap().len();

        // Opening the form creates nothing.
        let res = send(
            &app,
            Request::get("/presets/new")
                .header(header::COOKIE, cookie.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(app.list_presets(&a).await.unwrap().len(), before);

        let body = "name=Exam&description=&desired_retention=93&new_per_day=30&reviews_per_day=300\
                    &learning_steps=1m+10m&relearning_steps=10m&max_interval=180";
        let res = submit(&app, &cookie, "/presets/new", body).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        let presets = app.list_presets(&a).await.unwrap();
        let p = presets.iter().find(|p| p.name == "Exam").unwrap();
        // Retention is typed in percent.
        assert!((p.desired_retention - 0.93).abs() < 1e-9);

        let res =
            submit(&app, &cookie, &format!("/presets/{}/delete", p.id), "")
                .await;
        assert_eq!(location(&res), "/presets");
        assert_eq!(app.list_presets(&a).await.unwrap().len(), before);
    }

    #[tokio::test]
    async fn cancelling_a_share_goes_back_to_the_deck() {
        let app = app().await;
        let kolja = user(&app, "kolja").await;
        let anna = user(&app, "anna").await;
        let deck = app.create_deck(&kolja, "Spanish", "", None).await.unwrap();
        let share =
            app.share_deck(&kolja, deck.id, &anna.user.handle()).await.unwrap();
        let cookie = login_cookie(&app, "kolja").await;

        let res =
            submit(&app, &cookie, &format!("/shares/{}/cancel", share.id), "")
                .await;
        assert_eq!(location(&res), format!("/decks/{}/edit#share", deck.id));
        assert_eq!(flash(&res), "Share cancelled.");
        assert!(app.incoming_shares(&anna).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn sessions_in_use_stay_alive() {
        let app = app().await;
        user(&app, "kolja").await;
        let cookie = login_cookie(&app, "kolja").await;
        let get = |c: &str| {
            Request::get("/")
                .header(header::COOKIE, c.to_string())
                .body(Body::empty())
                .unwrap()
        };
        // Fresh: nothing to renew.
        let res = send(&app, get(&cookie)).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(!res.headers().contains_key(header::SET_COOKIE));
        // Ten days later the session gets its full lifetime again.
        sqlx::query("UPDATE sessions SET expires_at = expires_at - 10 * 86400")
            .execute(&app.db)
            .await
            .unwrap();
        let res = send(&app, get(&cookie)).await;
        assert!(
            res.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .starts_with("ainki_session=")
        );
        let left: i64 =
            sqlx::query_scalar("SELECT expires_at - ? FROM sessions")
                .bind(now())
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert!(left > (crate::auth::SESSION_DAYS - 1) * 86_400);
    }

    #[tokio::test]
    async fn settings_with_a_cleared_number_keep_its_value() {
        let app = app().await;
        user(&app, "kolja").await;
        let cookie = login_cookie(&app, "kolja").await;
        let res = submit(
            &app,
            &cookie,
            "/settings",
            "timezone=Europe%2FBerlin&rollover_hour=&font_scale=120",
        )
        .await;
        assert_eq!(location(&res), "/settings");
        let u = app.find_user("kolja").await.unwrap();
        assert_eq!((u.rollover_hour, u.font_scale), (4, 120));
    }

    #[tokio::test]
    async fn exported_file_keeps_the_deck_name() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        let deck = app.create_deck(&a, "Español", "", None).await.unwrap();
        let cookie = login_cookie(&app, "kolja").await;
        let req = Request::get(format!("/decks/{}/export.csv", deck.id))
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap();
        let res = send(&app, req).await;
        let d = res.headers()[header::CONTENT_DISPOSITION].to_str().unwrap();
        assert_eq!(
            d,
            "attachment; filename=\"Espa_ol.csv\"; filename*=UTF-8''Espa%C3%B1ol.csv"
        );
    }

    #[tokio::test]
    async fn favicons_and_the_build_on_settings() {
        let app = app().await;
        for path in ["/favicon.ico", "/favicon.svg", "/apple-touch-icon.png"] {
            let res =
                send(&app, Request::get(path).body(Body::empty()).unwrap())
                    .await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
        }
        user(&app, "kolja").await;
        let cookie = login_cookie(&app, "kolja").await;
        let res = send(
            &app,
            Request::get("/settings")
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        let page = text(res).await;
        assert!(page.contains(&format!("Version {}", env!("AINKI_BUILD"))));
        assert!(page.contains(r#"rel="icon""#));
    }

    #[tokio::test]
    async fn logged_out_links_come_back_after_login() {
        let app = app().await;
        let res = send(
            &app,
            Request::get("/decks/7?q=perro").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(location(&res), "/login?next=%2Fdecks%2F7%3Fq%3Dperro");
        let res =
            send(&app, Request::get("/tokens").body(Body::empty()).unwrap())
                .await;
        assert_eq!(location(&res), "/access");
    }

    #[tokio::test]
    async fn security_headers_everywhere() {
        let app = app().await;
        let res =
            send(&app, Request::get("/login").body(Body::empty()).unwrap())
                .await;
        let h = res.headers();
        assert!(
            h["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("script-src 'self'")
        );
        assert!(
            h["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("frame-ancestors 'none'")
        );
        assert_eq!(h["x-frame-options"], "DENY");
        assert_eq!(h["x-content-type-options"], "nosniff");
        assert_eq!(h[header::CACHE_CONTROL], "no-store");
        assert!(!h.contains_key(header::STRICT_TRANSPORT_SECURITY));

        let secure = app_with(|c| {
            c.public_url = Some("https://cards.example.com".into());
        })
        .await;
        let res =
            send(&secure, Request::get("/login").body(Body::empty()).unwrap())
                .await;
        assert!(res.headers().contains_key(header::STRICT_TRANSPORT_SECURITY));
        assert_eq!(secure.config.session_cookie_name(), "__Host-ainki_session");
    }

    #[tokio::test]
    async fn cross_origin_posts_are_blocked() {
        let app = app().await;
        user(&app, "kolja").await;
        let cookie = login_cookie(&app, "kolja").await;
        let post = |origin: &str| {
            form("/docs/new", "")
                .header(header::ORIGIN, origin)
                .header(header::COOKIE, cookie.clone())
                .body(Body::from("path=Evil"))
                .unwrap()
        };
        assert_eq!(
            send(&app, post("https://evil.example")).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(&app, post("https://sub.cards.example.com")).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(&app, post("null")).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(&app, post("https://cards.example.com")).await.status(),
            StatusCode::SEE_OTHER
        );
        // Token endpoints are meant to be called cross-origin.
        let res = send(
            &app,
            Request::post("/oauth/token")
                .header(header::ORIGIN, "https://evil.example")
                .header(
                    header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(Body::from(
                    "grant_type=refresh_token&client_id=x&refresh_token=y",
                ))
                .unwrap(),
        )
        .await;
        assert_ne!(res.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn login_is_throttled() {
        let app = app().await;
        user(&app, "kolja").await;
        let attempt = |pw: &str| {
            form("/login", "")
                .header("x-forwarded-for", "203.0.113.5")
                .body(Body::from(format!("username=kolja&password={pw}")))
                .unwrap()
        };
        for _ in 0..20 {
            assert_eq!(
                send(&app, attempt("wrong-password")).await.status(),
                StatusCode::UNAUTHORIZED
            );
        }
        // Even the right password is refused while throttled.
        assert_eq!(
            send(&app, attempt("password123")).await.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[tokio::test]
    async fn oversized_bodies_are_rejected() {
        let app = app().await;
        let big =
            format!("username=a&password={}", "x".repeat(2 * 1024 * 1024));
        let res =
            send(&app, form("/login", "").body(Body::from(big)).unwrap()).await;
        assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn signup_closes_after_first_account() {
        let app = app_with(|c| c.allow_signup = false).await;
        let signup = |name: &str| {
            form("/signup", "")
                .body(Body::from(format!(
                    "username={name}&password=password123"
                )))
                .unwrap()
        };
        let first = send(&app, signup("owner")).await;
        assert_eq!(first.status(), StatusCode::SEE_OTHER);
        assert!(
            first
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .any(|c| c.to_str().unwrap().contains("ainki_session="))
        );
        let second = send(&app, signup("stranger")).await;
        assert_eq!(second.headers()[header::LOCATION], "/login");
        assert!(app.find_user("stranger").await.is_err());
    }

    #[tokio::test]
    async fn invite_link_makes_an_account_once() {
        let app = app_with(|c| c.allow_signup = false).await;
        let kolja =
            app.create_user("kolja", "password123", "UTC").await.unwrap();
        age(&app, kolja.id, 8).await;
        let cookie = login_cookie(&app, "kolja").await;
        let made = submit(&app, &cookie, "/invites", "").await;
        assert_eq!(made.headers()[header::LOCATION], "/invites");
        let token =
            app.invites(&app.user(kolja.id).await.unwrap()).await.unwrap().open
                [0]
            .token
            .clone();
        let path = format!("/invite/{token}");

        // The page says who sent it.
        let page =
            send(&app, Request::get(&path).body(Body::empty()).unwrap()).await;
        assert_eq!(page.status(), StatusCode::OK);
        let body =
            axum::body::to_bytes(page.into_body(), usize::MAX).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("Kolja invited you."));

        // A bad password keeps the link working.
        let join = |name: &str, pw: &str| {
            form(&path, "")
                .body(Body::from(format!("username={name}&password={pw}")))
                .unwrap()
        };
        assert_eq!(
            send(&app, join("anna", "short")).await.status(),
            StatusCode::BAD_REQUEST
        );
        let ok = send(&app, join("anna", "password123")).await;
        assert_eq!(ok.headers()[header::LOCATION], "/");
        assert!(
            ok.headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .any(|c| c.to_str().unwrap().contains("ainki_session="))
        );
        assert_eq!(
            app.find_user("anna").await.unwrap().invited_by,
            Some(kolja.id)
        );

        // Used up: a second try gets the "no longer works" page.
        let again = send(&app, join("ben", "password123")).await;
        assert_eq!(again.status(), StatusCode::NOT_FOUND);
        assert!(app.find_user("ben").await.is_err());
        // Signing up without a link stays closed.
        let open = send(
            &app,
            form("/signup", "")
                .body(Body::from("username=ben&password=password123"))
                .unwrap(),
        )
        .await;
        assert_eq!(open.headers()[header::LOCATION], "/login");
    }

    #[tokio::test]
    async fn the_admin_account_sees_only_the_admin_panel() {
        let app = app().await;
        app.create_account("admin", "password123", "UTC", None, true)
            .await
            .unwrap();
        user(&app, "kolja").await;
        let admin = login_cookie(&app, "admin").await;
        let get = |path: &str, cookie: &str| {
            Request::get(path)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap()
        };
        for path in ["/", "/settings", "/docs/new", "/study"] {
            let res = send(&app, get(path, &admin)).await;
            assert_eq!(res.headers()[header::LOCATION], "/admin", "{path}");
        }
        let panel = send(&app, get("/admin", &admin)).await;
        assert_eq!(panel.status(), StatusCode::OK);
        let body = String::from_utf8_lossy(
            &axum::body::to_bytes(panel.into_body(), usize::MAX).await.unwrap(),
        )
        .to_string();
        assert!(body.contains("invite-graph") && body.contains("kolja#"));
        assert!(!body.contains("nav class=\"top\""));
        // The admin invites without waiting.
        let made = submit(&app, &admin, "/invites", "").await;
        assert_eq!(made.headers()[header::LOCATION], "/admin");
        // Nobody else finds the panel.
        let kolja = login_cookie(&app, "kolja").await;
        assert_eq!(
            send(&app, get("/admin", &kolja)).await.status(),
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn flash_messages_come_from_cookies_only() {
        let app = app().await;
        user(&app, "kolja").await;
        let cookie = login_cookie(&app, "kolja").await;
        // A crafted ?msg= link shows nothing.
        let res = send(
            &app,
            Request::get("/?msg=Your%20account%20is%20locked")
                .header(header::COOKIE, cookie.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        let body =
            axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        assert!(!String::from_utf8_lossy(&body).contains("locked"));
        // The flash cookie is shown once and then cleared.
        let res = send(
            &app,
            Request::get("/")
                .header(
                    header::COOKIE,
                    format!("{cookie}; ainki_flash=Saved%20it."),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert!(
            res.headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .any(|c| c.to_str().unwrap().starts_with("ainki_flash=;"))
        );
        let body =
            axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("Saved it."));
    }

    #[tokio::test]
    async fn login_redirect_stays_on_site() {
        let app = app().await;
        user(&app, "kolja").await;
        for (next, expect) in [
            ("/decks/1", "/decks/1"),
            ("//evil.example", "/"),
            ("/\\evil.example", "/"),
            ("/%09/evil.example", "/%09/evil.example"),
            ("https://evil.example", "/"),
        ] {
            let body = format!(
                "username=kolja&password=password123&next={}",
                crate::web::urlenc(next)
            );
            let res =
                send(&app, form("/login", "").body(Body::from(body)).unwrap())
                    .await;
            assert_eq!(res.headers()[header::LOCATION], expect, "next={next}");
        }
        // A literal tab inside the path is refused.
        let body = format!(
            "username=kolja&password=password123&next={}",
            crate::web::urlenc("/\t/evil.example")
        );
        let res =
            send(&app, form("/login", "").body(Body::from(body)).unwrap())
                .await;
        assert_eq!(res.headers()[header::LOCATION], "/");
    }

    #[tokio::test]
    async fn one_plain_look_with_its_two_scripts() {
        let app = app().await;
        user(&app, "kolja").await;
        let cookie = login_cookie(&app, "kolja").await;
        let page = Request::get("/")
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap();
        let body = axum::body::to_bytes(
            send(&app, page).await.into_body(),
            usize::MAX,
        )
        .await
        .unwrap();
        let html = String::from_utf8_lossy(&body);
        assert!(html.contains(r#"<link rel="stylesheet" href="/style.css?v="#));
        assert!(html.contains(r#"<script src="/app.js?v="#));
        assert!(html.contains(r#"<script type="module" src="/parts.js?v="#));
        for gone in [
            "calm.css",
            "theme.js",
            "desk.js",
            "data-look",
            "calm-only",
            "simple-only",
        ] {
            assert!(!html.contains(gone), "{gone} is still on the page");
        }
        for (path, kind, status) in [
            ("/style.css", "text/css", StatusCode::OK),
            ("/parts.js", "text/javascript", StatusCode::OK),
            ("/calm.css", "", StatusCode::NOT_FOUND),
            (
                "/fonts/eb-garamond-normal-latin.woff2",
                "",
                StatusCode::NOT_FOUND,
            ),
        ] {
            let res =
                send(&app, Request::get(path).body(Body::empty()).unwrap())
                    .await;
            assert_eq!(res.status(), status, "{path}");
            if status == StatusCode::OK {
                assert!(
                    res.headers()[header::CONTENT_TYPE]
                        .to_str()
                        .unwrap()
                        .starts_with(kind)
                );
            }
        }
    }

    #[tokio::test]
    async fn study_page_carries_both_sides() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        let deck =
            app.create_deck(&a, "Languages::Spanish", "", None).await.unwrap();
        let card = app
            .create_card(&a, deck.id, NewCard::new("el perro", "the dog"))
            .await
            .unwrap();
        // Past its first look, the front comes alone.
        app.look_card(&a, card.id, None).await.unwrap();
        let cookie = login_cookie(&app, "kolja").await;
        let res = send(
            &app,
            Request::get("/study")
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        let html = String::from_utf8_lossy(
            &axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap(),
        )
        .into_owned();
        // The answer is already on the page, hidden until revealed.
        assert!(html.contains("the dog"));
        assert!(
            html.contains(r#"<section class="face back" id="answer" hidden>"#)
        );
        assert!(html.contains(r#"action="/study/answer" hidden>"#));
        // Nested deck names are shown as a path, not with "::".
        assert!(!html.contains("Languages::Spanish"));
        assert!(html.contains("Languages › Spanish"));
        assert!(!html.contains("/offline"));
    }

    #[tokio::test]
    async fn clozes_through_the_website() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        let deck =
            app.create_deck(&a, "Literary Studies", "", None).await.unwrap();
        let cookie = login_cookie(&app, "kolja").await;
        let back = "1. {{Cultural body}}\n2. {{Always escapes}}\n3. {{Category crisis}}";

        // Marking parts is all it takes: there is nothing to pick.
        let res = send(
            &app,
            Request::get("/cards/new")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert!(!text(res).await.contains("multi-pick"));
        let res = submit_multipart(
            &app,
            &cookie,
            "/cards/new",
            &[
                ("namespace", deck.name.as_str()),
                ("front", "Theses?"),
                ("back", back),
            ],
        )
        .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        let (cards, _) = app
            .list_cards(
                &a,
                &CardFilter { deck_id: Some(deck.id), ..Default::default() },
            )
            .await
            .unwrap();
        let card = &cards[0];
        assert!(card.cloze);
        app.look_card(&a, card.id, None).await.unwrap();
        let res = send(
            &app,
            Request::get(format!("/cards/{}?edit=1", card.id))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        let html = text(res).await;
        assert!(html.contains("<h2>Parts</h2>"));
        assert!(html.contains("Always escapes"));

        // Studying: every part to tap where it stands, one Done.
        let res = send(
            &app,
            Request::get("/study")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        let html = text(res).await;
        assert!(html.contains(
            r#"<form class="list-answer" method="post" action="/study/answer">"#
        ));
        assert!(
            html.contains(
                r#"<input type="checkbox" name="recalled" value="2">"#
            )
        );
        assert!(html.contains("0 of 3 remembered"));
        let res = submit(
            &app,
            &cookie,
            "/study/answer",
            &format!(
                "card={}&reps=0&asked=0&asked=1&asked=2&recalled=1",
                card.id
            ),
        )
        .await;
        assert_eq!(location(&res), "/study");
        let history = app.card_history(&a, card.id).await.unwrap();
        assert_eq!(history[0]["items_recalled"], 1);
        let res = send(
            &app,
            Request::get(format!("/cards/{}", card.id))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert!(text(res).await.contains("1 of 3 remembered"));
    }

    #[tokio::test]
    async fn a_cloze_keeps_what_is_not_marked() {
        let app = app().await;
        let a = user(&app, "kolja").await;
        let deck = app.create_deck(&a, "English", "", None).await.unwrap();
        let cookie = login_cookie(&app, "kolja").await;
        let back = "will\n    - {{decisions made at the moment of speaking: That looks heavy. I'll give you a hand.}}\n    \
            - {{guesses and opinions about the future: I think I'll make it on time.}}\n\nbe going to\n    \
            - {{intentions planned beforehand: We're going to have a barbecue.}}\n\n\
            ⚠️ Remark: will is for spontaneous decisions.";

        // The preview shows the card as it is studied.
        let body = format!("front=Future+simple&back={}", urlencode(back));
        let res = submit(&app, &cookie, "/cards/preview", &body).await;
        let v: serde_json::Value =
            serde_json::from_str(&text(res).await).unwrap();
        let html = v["html"].as_str().unwrap();
        assert!(html.contains("<p>be going to</p>"));
        assert!(html.contains(r#"<span class="seg shown">"#));
        assert!(!html.contains("name=\"recalled\""));

        submit_multipart(
            &app,
            &cookie,
            "/cards/new",
            &[
                ("namespace", deck.name.as_str()),
                ("front", "Future simple?"),
                ("back", back),
            ],
        )
        .await;
        let (cards, _) = app
            .list_cards(
                &a,
                &CardFilter { deck_id: Some(deck.id), ..Default::default() },
            )
            .await
            .unwrap();
        let card = &cards[0];
        app.look_card(&a, card.id, None).await.unwrap();
        // The pasted indent became a real list.
        assert!(card.back.contains("\n- {{guesses"));
        assert_eq!(app.card_items(card).await.unwrap().len(), 3);
        let res = send(
            &app,
            Request::get(format!("/study?card={}&show=1", card.id))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        let html = text(res).await;
        for kept in [
            "<p>will</p>",
            "<p>be going to</p>",
            "Remark: will is for spontaneous decisions.",
        ] {
            assert!(html.contains(kept), "{kept}");
        }
        assert!(
            html.contains(
                r#"<input type="checkbox" name="recalled" value="2">"#
            )
        );
    }

    /// Call an MCP tool with a token and return its structured result.
    async fn mcp_tool(
        app: &Arc<App>,
        token: &str,
        name: &str,
        args: serde_json::Value,
    ) -> serde_json::Value {
        let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
        let res = send(
            app,
            Request::post("/mcp")
                .header(header::HOST, "cards.example.com")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await;
        let v: serde_json::Value =
            serde_json::from_str(&text(res).await).unwrap();
        let content = v["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{v}"));
        serde_json::from_str(content).unwrap()
    }

    #[tokio::test]
    async fn agents_respect_quiet_hours_and_see_the_coach() {
        use chrono::{TimeZone, Timelike};
        let app = app().await;
        let a = user(&app, "kolja").await;
        let deck = app.create_deck(&a, "Facts", "", None).await.unwrap();
        app.create_card(&a, deck.id, NewCard::new("Hund", "dog"))
            .await
            .unwrap();
        let (_, token) = app
            .create_token(a.user_id(), "test", true, true, None)
            .await
            .unwrap();

        let next =
            mcp_tool(&app, &token, "get_next_question", serde_json::json!({}))
                .await;
        assert_eq!(next["done"], false);
        let hour =
            i64::from(a.user.tz().timestamp_opt(now(), 0).unwrap().hour());
        app.update_study_settings(
            a.user_id(),
            Some((hour, (hour + 1) % 24)),
            0,
            false,
            100,
            false,
        )
        .await
        .unwrap();
        let next =
            mcp_tool(&app, &token, "get_next_question", serde_json::json!({}))
                .await;
        assert_eq!(
            (next["done"].clone(), next["quiet_hours"].clone()),
            (serde_json::json!(true), serde_json::json!(true))
        );
        let overview =
            mcp_tool(&app, &token, "get_overview", serde_json::json!({})).await;
        assert_eq!(overview["studying"]["quiet_now"], true);

        let attention = mcp_tool(
            &app,
            &token,
            "list_questions_needing_attention",
            serde_json::json!({}),
        )
        .await;
        assert_eq!(
            attention["questions"].as_array().unwrap().as_slice(),
            [] as [serde_json::Value; 0]
        );
        let insights =
            mcp_tool(&app, &token, "get_insights", serde_json::json!({})).await;
        assert_eq!(insights["week"]["reviews"], 0);
        let advice =
            mcp_tool(&app, &token, "get_coach_advice", serde_json::json!({}))
                .await;
        assert_eq!(
            advice["advice"].as_array().unwrap().as_slice(),
            [] as [serde_json::Value; 0]
        );
        let work = mcp_tool(
            &app,
            &token,
            "get_workload",
            serde_json::json!({ "preset_id": deck.preset_id }),
        )
        .await;
        assert!(work["options"].as_array().unwrap().len() >= 4);
    }

    #[tokio::test]
    async fn mcp_requires_a_token() {
        let app = app().await;
        let res = send(
            &app,
            Request::post("/mcp")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, "Bearer ainki_not_a_real_token")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        assert!(
            res.headers()[header::WWW_AUTHENTICATE]
                .to_str()
                .unwrap()
                .contains("resource_metadata=")
        );
    }
}

#[tokio::test]
async fn the_coach_flags_leeches_lists_and_duplicates() {
    use crate::coach::Kind;
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Facts", "", None).await.unwrap();
    let leech = app
        .create_card(
            &a,
            deck.id,
            NewCard::new("Capital of Burkina Faso", "Ouagadougou"),
        )
        .await
        .unwrap();
    let list = app
        .create_card(
            &a,
            deck.id,
            NewCard::new("Three primary colours", "- red\n- yellow\n- blue"),
        )
        .await
        .unwrap();
    let twin = app
        .create_card(
            &a,
            deck.id,
            NewCard::new("capital of burkina faso?", "Ouagadougou"),
        )
        .await
        .unwrap();
    let fine = app
        .create_card(&a, deck.id, NewCard::new("Hund", "dog"))
        .await
        .unwrap();

    // Forget the first card five times and the list card three times.
    for (id, lapses) in [(leech.id, 5), (list.id, 3)] {
        sqlx::query("UPDATE cards SET state = 2, stability = 3.0, difficulty = 7.0, lapses = ?, last_review = ?, due = ? WHERE id = ?")
            .bind(lapses)
            .bind(now() - 86_400)
            .bind(now() + 86_400)
            .bind(id)
            .execute(&app.db)
            .await
            .unwrap();
    }

    let list_of = |v: &[crate::coach::Attention], id: i64| -> Vec<Kind> {
        v.iter().find(|x| x.card.id == id).map_or_else(Default::default, |x| {
            x.flags.iter().map(|f| f.kind).collect()
        })
    };
    let found = app.attention(&a, Some(deck.id)).await.unwrap();
    assert_eq!(found[0].card.id, leech.id, "leeches come first");
    assert_eq!(list_of(&found, leech.id), vec![Kind::Leech, Kind::Duplicate]);
    assert_eq!(list_of(&found, list.id), vec![Kind::Split]);
    assert_eq!(list_of(&found, twin.id), vec![Kind::Duplicate]);
    assert_eq!(list_of(&found, fine.id), [] as [Kind; 0]);

    // Keep as is: gone until the card slips three more times.
    app.dismiss_flag(&a, leech.id, Kind::Leech).await.unwrap();
    let found = app.attention(&a, None).await.unwrap();
    assert_eq!(list_of(&found, leech.id), vec![Kind::Duplicate]);
    sqlx::query("UPDATE cards SET lapses = 8 WHERE id = ?")
        .bind(leech.id)
        .execute(&app.db)
        .await
        .unwrap();
    let card = app.card(&a, leech.id).await.unwrap();
    assert!(
        app.card_flags(&a, &card)
            .await
            .unwrap()
            .iter()
            .any(|f| f.kind == Kind::Leech)
    );
    assert!(app.leech_note(&card).await.unwrap().is_some());

    // Writing a card like an existing one finds it.
    let similar =
        app.similar_cards(&a, "Capital of Burkina Faso", None).await.unwrap();
    assert_eq!(similar.len(), 2);

    // Split the list card into three; the original goes.
    let new = app
        .split_card(
            &a,
            list.id,
            vec![
                ("Primary colour 1".into(), "red".into()),
                ("Primary colour 2".into(), "yellow".into()),
                ("Primary colour 3".into(), "blue".into()),
            ],
            false,
        )
        .await
        .unwrap();
    assert_eq!(new.len(), 3);
    assert!(app.card(&a, list.id).await.is_err());
}

#[tokio::test]
async fn calibration_compares_predicted_and_actual_recall() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Facts", "", None).await.unwrap();
    let card =
        app.create_card(&a, deck.id, NewCard::new("q", "a")).await.unwrap();
    // 20 reviews nine days after the last, of a card with a ten-day memory
    // (a little over 90% predicted): 15 remembered.
    let t = now() - 86_400;
    for n in 0..20 {
        let prev = format!(
            r#"{{"state":"review","step":0,"stability":10.0,"difficulty":5.0,"due":0,"last_review":{},"reps":3,"lapses":0}}"#,
            t - 9 * 86_400
        );
        sqlx::query(
            "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before,
                elapsed_days, scheduled_secs, source, prev_card)
             VALUES (?, ?, ?, ?, ?, 2, 10, 0, 'web', ?)",
        )
        .bind(a.user_id())
        .bind(card.id)
        .bind(deck.id)
        .bind(if n < 15 { 3 } else { 1 })
        .bind(t)
        .bind(prev)
        .execute(&app.db)
        .await
        .unwrap();
    }
    let c = app.calibration(&a, None).await.unwrap();
    assert_eq!(c.reviews, 20);
    assert!((c.actual - 0.75).abs() < 1e-9);
    assert!(c.predicted > 0.9 && c.predicted < 0.93, "{c:?}");
    assert_eq!(c.bins.len(), 1);
    assert_eq!((c.bins[0].from, c.bins[0].to), (90, 95));
}

/// A fresh view of the user after their settings changed.
async fn reload(app: &App, name: &str) -> Access {
    Access::web(app.find_user(name).await.unwrap())
}

/// Make a card a review card due since `days_overdue` days, with the given
/// stability, last reviewed `elapsed_days` ago.
async fn make_review(
    app: &App,
    card_id: i64,
    stability: f64,
    elapsed_days: i64,
    days_overdue: i64,
) {
    sqlx::query(
        "UPDATE cards SET state = 2, stability = ?, difficulty = 5.0, reps = 3, last_review = ?, due = ? WHERE id = ?",
    )
    .bind(stability)
    .bind(now() - elapsed_days * 86_400)
    .bind(now() - days_overdue * 86_400)
    .bind(card_id)
    .execute(&app.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn catch_up_mode_caps_reviews_and_starts_with_the_best_remembered() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Facts", "", None).await.unwrap();
    let mut ids = vec![];
    for n in 0..5 {
        ids.push(
            app.create_card(&a, deck.id, NewCard::new(&format!("q{n}"), "a"))
                .await
                .unwrap()
                .id,
        );
    }
    // Three overdue reviews: 30 days gone on a 10-day memory, 30 on a
    // 100-day memory, 12 on a 10-day one. Two cards stay new.
    make_review(&app, ids[0], 10.0, 30, 20).await;
    make_review(&app, ids[1], 100.0, 30, 3).await;
    make_review(&app, ids[2], 10.0, 12, 2).await;
    assert_eq!(app.overdue(&a).await.unwrap(), 3);

    sqlx::query(
        "UPDATE users SET catch_up = 1, catch_up_reviews = 2 WHERE id = ?",
    )
    .bind(a.user_id())
    .execute(&app.db)
    .await
    .unwrap();
    let a = reload(&app, "kolja").await;
    let s = &app.deck_summaries(&a).await.unwrap()[0];
    assert_eq!((s.new_today, s.review_due), (0, 2));

    // Highest chance of recall first: 30/100, then 12/10; never 30/10.
    let first = app.next_card(&a, None).await.unwrap().unwrap().card;
    assert_eq!(first.id, ids[1]);
    app.answer_card(&a, first.id, Rating::Good, None, None).await.unwrap();
    let second = app.next_card(&a, None).await.unwrap().unwrap().card;
    assert_eq!(second.id, ids[2]);
    app.answer_card(&a, second.id, Rating::Good, None, None).await.unwrap();
    assert!(app.next_card(&a, None).await.unwrap().is_none());
}

#[tokio::test]
async fn quiet_hours_rest_until_they_end_or_are_lifted() {
    use chrono::{TimeZone, Timelike};
    let app = app().await;
    let a = user(&app, "kolja").await;
    let hour = i64::from(a.user.tz().timestamp_opt(now(), 0).unwrap().hour());
    sqlx::query("UPDATE users SET quiet_from = ?, quiet_to = ? WHERE id = ?")
        .bind(hour)
        .bind((hour + 2) % 24)
        .bind(a.user_id())
        .execute(&app.db)
        .await
        .unwrap();
    let a = reload(&app, "kolja").await;
    let until = crate::study::quiet_until(&a.user, now()).expect("quiet now");
    assert!(until > now() + 3600 && until <= now() + 2 * 3600, "{until}");
    // Outside the window it isn't quiet.
    assert!(crate::study::quiet_until(&a.user, until + 60).is_none());

    app.lift_quiet(&a.user).await.unwrap();
    let a = reload(&app, "kolja").await;
    assert!(crate::study::quiet_until(&a.user, now()).is_none());
    // Lifting lasts until those quiet hours are over, not for the next ones.
    assert!(
        crate::study::quiet_until(&a.user, until + 22 * 3600 + 60).is_some()
    );
}

#[tokio::test]
async fn a_break_is_suggested_after_the_session_length() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Facts", "", None).await.unwrap();
    let card =
        app.create_card(&a, deck.id, NewCard::new("q", "a")).await.unwrap();
    let log = |mins_ago: i64| {
        sqlx::query(
            "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before,
                elapsed_days, scheduled_secs, source)
             VALUES (?, ?, ?, 3, ?, 2, 1, 0, 'web')",
        )
        .bind(a.user_id())
        .bind(card.id)
        .bind(deck.id)
        .bind(now() - mins_ago * 60)
        .execute(&app.db)
    };
    // An old session, a long pause, then 25 minutes with short gaps.
    for m in [90, 85, 25, 18, 11, 5, 1] {
        log(m).await.unwrap();
    }
    assert!(app.break_due(&a).await.unwrap().is_none(), "off by default");
    sqlx::query("UPDATE users SET session_minutes = 20 WHERE id = ?")
        .bind(a.user_id())
        .execute(&app.db)
        .await
        .unwrap();
    let a = reload(&app, "kolja").await;
    let due = crate::study::BreakDue {
        studied: 25,
        length: 5,
        smart: false,
        long: false,
        slowing: false,
    };
    assert_eq!(app.break_due(&a).await.unwrap(), Some(due));

    app.skip_break(&a.user).await.unwrap();
    let a = reload(&app, "kolja").await;
    assert_eq!(app.break_due(&a).await.unwrap(), None);
}

#[tokio::test]
async fn smart_breaks_keep_a_rhythm_and_learn_it() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Facts", "", None).await.unwrap();
    sqlx::query("UPDATE users SET session_minutes = -1 WHERE id = ?")
        .bind(a.user_id())
        .execute(&app.db)
        .await
        .unwrap();
    let a = reload(&app, "kolja").await;
    let mut cards = vec![];
    for i in 0..20 {
        cards.push(
            app.create_card(&a, deck.id, NewCard::new(&format!("q{i}"), "a"))
                .await
                .unwrap()
                .id,
        );
    }
    // Twenty cards in turn, one answer every 20 s, the last `ago_secs`
    // before now: 9 s on the front and 2 s on the back, so 11 s of work
    // each. From answer `slow_from` on, fronts take 15 s.
    let session = |n: i64, slow_from: i64, ago_secs: i64| {
        let (app, deck_id, user_id, cards) =
            (&app, deck.id, a.user_id(), cards.clone());
        async move {
            sqlx::query("DELETE FROM review_log")
                .execute(&app.db)
                .await
                .unwrap();
            let end = now() - ago_secs;
            for i in 0..n {
                let think =
                    if i >= slow_from { 15_000 } else { 9000 + (i % 3) * 300 };
                sqlx::query(
                    "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before,
                        elapsed_days, scheduled_secs, source, think_ms, answer_ms, away_ms)
                     VALUES (?, ?, ?, 3, ?, 2, 3, 0, 'web', ?, 2000, 0)",
                )
                .bind(user_id)
                .bind(cards[crate::num::i64_usize(i % 20)])
                .bind(deck_id)
                .bind(end - (n - 1 - i) * 20)
                .bind(think)
                .execute(&app.db)
                .await
                .unwrap();
            }
        }
    };

    // 22 fresh minutes on cards: no break yet.
    session(120, 999, 0).await;
    assert_eq!(
        app.break_due(&a).await.unwrap(),
        None,
        "fresh, inside the stretch"
    );
    // 30 minutes: the stretch is over, a plain five-minute break.
    session(160, 999, 0).await;
    let due = app.break_due(&a).await.unwrap().expect("1.1 stretches");
    assert_eq!(
        due,
        crate::study::BreakDue {
            studied: 30,
            length: 5,
            smart: true,
            long: false,
            slowing: false
        }
    );
    // Back after four minutes away: that was the break.
    session(160, 999, 4 * 60).await;
    assert_eq!(app.break_due(&a).await.unwrap(), None);

    // Slower from the 30th answer: a break well before the stretch is up.
    session(80, 30, 0).await;
    let due = app.break_due(&a).await.unwrap().expect("answers slump");
    assert!(due.slowing && due.studied < 22, "{due:?}");

    // Keep going right away: longer stretches, shorter breaks, and the
    // watch starts over.
    app.break_shown(a.user_id()).await.unwrap();
    let a = reload(&app, "kolja").await;
    app.skip_break(&a.user).await.unwrap();
    let a = reload(&app, "kolja").await;
    assert!(
        (a.user.break_work_min - 27.5).abs() < 1e-9 && a.user.break_mult < 1.0
    );
    assert_eq!(app.break_due(&a).await.unwrap(), None);

    // A pause of the user's own after 15 minutes: the other way.
    sqlx::query("UPDATE users SET break_work_min = 25, break_mult = 1, break_skipped_at = NULL, break_shown_at = NULL WHERE id = ?")
        .bind(a.user_id())
        .execute(&app.db)
        .await
        .unwrap();
    session(80, 999, 5 * 60).await;
    sqlx::query(
        "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before, elapsed_days, scheduled_secs, source, think_ms, answer_ms, away_ms)
         VALUES (?, ?, ?, 3, ?, 2, 3, 0, 'web', 9000, 2000, 0)",
    )
    .bind(a.user_id())
    .bind(cards[0])
    .bind(deck.id)
    .bind(now())
    .execute(&app.db)
    .await
    .unwrap();
    let a = reload(&app, "kolja").await;
    app.note_rest(&a).await.unwrap();
    let a = reload(&app, "kolja").await;
    assert!(
        (a.user.break_work_min - 25.0 / 1.1).abs() < 1e-9
            && (a.user.break_mult - 1.1).abs() < 1e-9
    );
}

#[tokio::test]
async fn sure_or_not_is_kept_with_the_answer() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Facts", "", None).await.unwrap();
    for (n, sure, rating) in [
        (0, true, Rating::Good),
        (1, true, Rating::Again),
        (2, false, Rating::Good),
    ] {
        let c = app
            .create_card(&a, deck.id, NewCard::new(&format!("q{n}"), "a"))
            .await
            .unwrap();
        app.answer_card(&a, c.id, rating, None, None).await.unwrap();
        app.note_answer(
            &a,
            c.id,
            Some(sure),
            false,
            &crate::study::Timing::default(),
        )
        .await
        .unwrap();
    }
    let c = app.confidence(&a, None).await.unwrap();
    assert_eq!(
        (c.sure, c.sure_recalled, c.unsure, c.unsure_recalled),
        (2, 1, 1, 1)
    );
    assert_eq!(c.sure_pct(), Some(50.0));
}

#[tokio::test]
async fn the_week_compares_retention_with_the_aim() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Facts", "", None).await.unwrap();
    let card =
        app.create_card(&a, deck.id, NewCard::new("q", "a")).await.unwrap();
    // 25 reviews of a learned card over two days, 15 remembered: 60%
    // against the Standard aim of 90%.
    for n in 0..25 {
        sqlx::query(
            "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before,
                elapsed_days, scheduled_secs, duration_ms, answer_ms, source)
             VALUES (?, ?, ?, ?, ?, 2, 3, 0, 6000, 6000, 'web')",
        )
        .bind(a.user_id())
        .bind(card.id)
        .bind(deck.id)
        .bind(if n < 15 { 3 } else { 1 })
        .bind(now() - (n % 2) * 86_400 - 60)
        .execute(&app.db)
        .await
        .unwrap();
    }
    let w = app.week(&a).await.unwrap();
    assert_eq!((w.reviews, w.retention_sample, w.new_cards), (25, 25, 0));
    assert!(w.days_studied >= 1 && w.days_studied <= 3);
    assert!((w.retention.unwrap() - 0.6).abs() < 1e-9);
    assert!((w.target.unwrap() - 0.9).abs() < 1e-9);
    assert_eq!(w.tip, crate::insight::Tip::BelowTarget);
    assert!((w.minutes - 2.5).abs() < 1e-9);

    let r = app.deck_retention(&a).await.unwrap();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].reviews, 25);
    assert!(r[0].short());
}

/// Log one answer as if it happened `days_ago` days back, at noon.
async fn log_answer(
    app: &App,
    a: &Access,
    card: i64,
    deck: i64,
    days_ago: i64,
    state_before: i64,
    remembered: bool,
) {
    let clock = a.user.clock();
    let at = clock.day_start(clock.today() - chrono::Duration::days(days_ago))
        + 8 * 3600;
    sqlx::query(
        "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before, elapsed_days,
            scheduled_secs, duration_ms, source) VALUES (?, ?, ?, ?, ?, ?, 1, 86400, 6000, 'web')",
    )
    .bind(a.user_id())
    .bind(card)
    .bind(deck)
    .bind(if remembered { 3 } else { 1 })
    .bind(at)
    .bind(state_before)
    .execute(&app.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn the_coach_stays_quiet_for_a_new_user() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "German", "", None).await.unwrap();
    app.create_card(&a, deck.id, NewCard::new("Hund", "dog")).await.unwrap();
    assert!(app.advice(&a).await.unwrap().is_empty());
}

#[tokio::test]
async fn the_coach_warns_before_an_exam() {
    use crate::advice::Rule;
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck =
        app.create_deck(&a, "Languages::Spanish", "", None).await.unwrap();
    for i in 0..300 {
        app.create_card(&a, deck.id, NewCard::new(&format!("word {i}"), "x"))
            .await
            .unwrap();
    }
    let exam = (a.user.clock().today() + chrono::Duration::days(12))
        .format("%Y-%m-%d")
        .to_string();
    app.update_deck(&a, deck.id, None, None, None, Some(&exam)).await.unwrap();
    let notes = app.advice(&a).await.unwrap();
    assert_eq!(notes[0].rule, Rule::ExamClose);
    assert!(
        notes[0].text.starts_with(
            "Your Spanish exam is in 12 days and 300 questions are still new."
        ),
        "{}",
        notes[0].text
    );

    // "Not now" keeps it quiet for three days, then it is back.
    app.snooze_advice(&a, Rule::ExamClose).await.unwrap();
    assert!(
        app.advice(&a).await.unwrap().iter().all(|n| n.rule != Rule::ExamClose)
    );
    sqlx::query("UPDATE coach_snoozes SET until = ?")
        .bind(now() - 1)
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(app.advice(&a).await.unwrap()[0].rule, Rule::ExamClose);
}

#[tokio::test]
async fn the_coach_reads_recall_and_pace_from_the_log() {
    use crate::advice::{Known, Rule};
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Facts", "", None).await.unwrap();
    let card = app
        .create_card(&a, deck.id, NewCard::new("Capital of Peru", "Lima"))
        .await
        .unwrap();
    // Twenty answers a day for fourteen days, only seven in ten remembered.
    for day in 1..=14 {
        for i in 0..20 {
            log_answer(&app, &a, card.id, deck.id, day, 2, i % 10 < 7).await;
        }
    }
    let decks = app.deck_summaries(&a).await.unwrap();
    let stats = app.stats(&a, None).await.unwrap();
    let known =
        Known { decks: &decks, stats: &stats, attention: &[], overdue: 0 };
    let s = app.signals(&a, &known).await.unwrap();
    // The fourteen days end today, so the oldest day falls out.
    assert_eq!(s.study_days_14, 13);
    assert!((s.usual_per_day - 20.0).abs() < f64::EPSILON);
    assert_eq!(s.recall_30d.reviews, 280);
    assert_eq!(s.recall_30d.remembered, 196);
    assert_eq!(s.days_since_review, Some(1));
    assert_eq!(s.days_studied_7, 6);
    assert!((s.target - 0.9).abs() < 1e-9);
    let notes = app.advice(&a).await.unwrap();
    assert!(notes.iter().any(|n| n.rule == Rule::BelowTarget), "{notes:?}");
    assert!(
        notes.iter().all(|n| n.rule != Rule::DeckLags),
        "one deck is the whole picture"
    );
}

#[tokio::test]
async fn the_last_review_of_each_deck_skips_imports_and_ratingless_rows() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let other = user(&app, "other").await;
    let (facts, words, idle) = (
        app.create_deck(&a, "Facts", "", None).await.unwrap(),
        app.create_deck(&a, "Words", "", None).await.unwrap(),
        app.create_deck(&a, "Idle", "", None).await.unwrap(),
    );
    let fact = app
        .create_card(&a, facts.id, NewCard::new("Capital of Peru", "Lima"))
        .await
        .unwrap();
    let word = app
        .create_card(&a, words.id, NewCard::new("Hund", "dog"))
        .await
        .unwrap();
    log_answer(&app, &a, fact.id, facts.id, 5, 2, true).await;
    log_answer(&app, &a, fact.id, facts.id, 3, 2, false).await;
    log_answer(&app, &a, word.id, words.id, 9, 2, true).await;
    // Later rows that do not count: an import, and a row without a rating.
    let clock = a.user.clock();
    for (rating, source) in [(3, "import"), (0, "web")] {
        sqlx::query(
            "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before, elapsed_days,
                scheduled_secs, duration_ms, source) VALUES (?, ?, ?, ?, ?, 2, 1, 86400, 6000, ?)",
        )
        .bind(a.user_id())
        .bind(word.id)
        .bind(words.id)
        .bind(rating)
        .bind(clock.now)
        .bind(source)
        .execute(&app.db)
        .await
        .unwrap();
    }
    let at = |days_ago: i64| {
        clock.day_start(clock.today() - chrono::Duration::days(days_ago))
            + 8 * 3600
    };
    let mut last = app.last_reviews(&a).await.unwrap();
    last.sort_unstable();
    assert_eq!(last, [(facts.id, at(3)), (words.id, at(9))]);
    assert!(last.iter().all(|(d, _)| *d != idle.id));
    assert_eq!(app.last_reviews(&other).await.unwrap(), []);
}

#[tokio::test]
async fn a_paused_deck_rests_and_resuming_wakes_only_its_own_cards() {
    use crate::service::DeckStatus;
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "German", "", None).await.unwrap();
    let other = app.create_deck(&a, "French", "", None).await.unwrap();
    let hund = app
        .create_card(&a, deck.id, NewCard::new("Hund", "dog"))
        .await
        .unwrap();
    let katze = app
        .create_card(&a, deck.id, NewCard::new("Katze", "cat"))
        .await
        .unwrap();
    let maus = app
        .create_card(&a, deck.id, NewCard::new("Maus", "mouse"))
        .await
        .unwrap();
    app.create_card(&a, other.id, NewCard::new("chat", "cat")).await.unwrap();
    // Suspended by hand before the pause.
    app.set_suspended(&a, maus.id, true).await.unwrap();

    let paused =
        app.set_deck_status(&a, deck.id, DeckStatus::Paused).await.unwrap();
    assert_eq!(paused.status, DeckStatus::Paused);
    assert!(app.card(&a, hund.id).await.unwrap().suspended);
    assert!(app.card(&a, katze.id).await.unwrap().suspended);
    // Nothing from the paused deck is studied, the other deck still is.
    let next = app.next_card(&a, None).await.unwrap().unwrap();
    assert_eq!(next.card.front, "chat");
    assert_eq!(next.remaining, 1);
    assert!(app.next_card(&a, Some(deck.id)).await.unwrap().is_none());
    let summary = app.deck_summaries(&a).await.unwrap();
    let s = summary.iter().find(|s| s.deck.id == deck.id).unwrap();
    assert_eq!((s.total, s.suspended, s.due_total()), (3, 3, 0));

    // A card added while paused rests too, and so does one moved in.
    let added = app
        .create_card(&a, deck.id, NewCard::new("Vogel", "bird"))
        .await
        .unwrap();
    assert!(added.suspended);
    let moved_in = app
        .create_card(&a, other.id, NewCard::new("Pferd", "horse"))
        .await
        .unwrap();
    assert!(app.move_card(&a, moved_in.id, deck.id).await.unwrap().suspended);
    // Moved out to a deck being studied, a resting card wakes.
    assert!(!app.move_card(&a, katze.id, other.id).await.unwrap().suspended);
    app.move_card(&a, katze.id, deck.id).await.unwrap();

    let resumed =
        app.set_deck_status(&a, deck.id, DeckStatus::Active).await.unwrap();
    assert_eq!(resumed.status, DeckStatus::Active);
    for id in [hund.id, katze.id, added.id, moved_in.id] {
        assert!(
            !app.card(&a, id).await.unwrap().suspended,
            "card {id} should be awake"
        );
    }
    // The card suspended by hand stays suspended.
    assert!(app.card(&a, maus.id).await.unwrap().suspended);
}

#[tokio::test]
async fn an_archived_deck_rests_and_comes_back_on_restore() {
    use crate::service::DeckStatus;
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Old exam", "", None).await.unwrap();
    let c = app.create_card(&a, deck.id, NewCard::new("Q", "A")).await.unwrap();

    // Pausing first and archiving after keeps the card the deck's to wake.
    app.set_deck_status(&a, deck.id, DeckStatus::Paused).await.unwrap();
    let archived =
        app.set_deck_status(&a, deck.id, DeckStatus::Archived).await.unwrap();
    assert_eq!(archived.status, DeckStatus::Archived);
    assert!(app.card(&a, c.id).await.unwrap().suspended);
    assert!(app.next_card(&a, None).await.unwrap().is_none());

    // Unsuspended by hand while archived: from then on the card is its own.
    app.set_suspended(&a, c.id, false).await.unwrap();
    app.set_suspended(&a, c.id, true).await.unwrap();
    app.set_deck_status(&a, deck.id, DeckStatus::Active).await.unwrap();
    assert!(app.card(&a, c.id).await.unwrap().suspended);
}

#[tokio::test]
async fn a_read_only_token_cannot_pause_a_deck() {
    use crate::service::DeckStatus;
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "German", "", None).await.unwrap();
    let (_, raw) = app
        .create_token(a.user_id(), "reader", false, false, None)
        .await
        .unwrap();
    let read = app.token_access(&raw).await.unwrap();
    assert!(matches!(
        app.set_deck_status(&read, deck.id, DeckStatus::Paused).await,
        Err(AppError::Forbidden(_))
    ));
    assert_eq!(app.deck(&a, deck.id).await.unwrap().status, DeckStatus::Active);
}

#[tokio::test]
async fn a_card_with_an_unknown_state_fails_to_load() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "D", "", None).await.unwrap();
    let card = app
        .create_card(&a, deck.id, NewCard::new("Hund", "dog"))
        .await
        .unwrap();
    sqlx::query("UPDATE cards SET state = 9 WHERE id = ?")
        .bind(card.id)
        .execute(&app.db)
        .await
        .unwrap();
    // Before, state 9 quietly read as a new card.
    assert!(matches!(
        app.card(&a, card.id).await,
        Err(crate::error::AppError::Internal(_))
    ));
}

#[tokio::test]
async fn damaged_steps_or_parameters_fail_instead_of_resetting() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "D", "", None).await.unwrap();
    let card = app
        .create_card(&a, deck.id, NewCard::new("Hund", "dog"))
        .await
        .unwrap();

    // Steps that no longer parse used to mean "no steps".
    sqlx::query("UPDATE presets SET learning_steps = '5x' WHERE id = ?")
        .bind(deck.preset_id)
        .execute(&app.db)
        .await
        .unwrap();
    assert!(matches!(
        app.answer_card(&a, card.id, Rating::Good, None, None).await,
        Err(AppError::Internal(_))
    ));
    sqlx::query("UPDATE presets SET learning_steps = '1m 10m' WHERE id = ?")
        .bind(deck.preset_id)
        .execute(&app.db)
        .await
        .unwrap();

    // Three parameters are no FSRS set; they used to mean the defaults.
    sqlx::query(
        "UPDATE presets SET fsrs_params = '[1.0, 2.0, 3.0]' WHERE id = ?",
    )
    .bind(deck.preset_id)
    .execute(&app.db)
    .await
    .unwrap();
    assert!(matches!(
        app.answer_card(&a, card.id, Rating::Good, None, None).await,
        Err(AppError::Internal(_))
    ));
}

#[tokio::test]
async fn an_unknown_time_zone_fails_to_load() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    sqlx::query("UPDATE users SET timezone = 'Mars/Olympus' WHERE id = ?")
        .bind(a.user_id())
        .execute(&app.db)
        .await
        .unwrap();
    // Before, it quietly became UTC and every day boundary moved.
    assert!(app.find_user(&a.user.handle()).await.is_err());
}

#[tokio::test]
async fn a_damaged_deck_grant_never_widens_to_all_decks() {
    use base64::Engine;
    use sha2::Digest;
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "D", "", None).await.unwrap();
    let reg = app
        .register_client(crate::oauth::RegistrationRequest {
            redirect_uris: vec![
                "https://claude.ai/api/mcp/auth_callback".into(),
            ],
            client_name: Some("Claude".into()),
            token_endpoint_auth_method: Some("none".into()),
        })
        .await
        .unwrap();
    let client_id = reg["client_id"].as_str().unwrap().to_string();
    let client = app.client(&client_id).await.unwrap().unwrap();
    let verifier = "a".repeat(50);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    let redirect = "https://claude.ai/api/mcp/auth_callback";
    let code = app
        .create_auth_code(
            a.user_id(),
            &client,
            redirect,
            &challenge,
            true,
            false,
            Some(vec![deck.id]),
        )
        .await
        .unwrap();
    sqlx::query("UPDATE oauth_codes SET decks = 'not json'")
        .execute(&app.db)
        .await
        .unwrap();
    // Before, the grant parsed as None, which means every deck.
    assert!(
        app.exchange_code(&client_id, None, &code, Some(redirect), &verifier)
            .await
            .is_err()
    );
}
