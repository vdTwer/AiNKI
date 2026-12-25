//! Upgrading a v1 database (what runs in production on `main`) to v2.
//!
//! Production keeps its data across the switch, so this builds a database
//! with only the migrations that `main` shipped, fills it the way v1 left
//! it, runs the v2 migrations and startup on top, and checks that nothing
//! was lost and every v2 feature works on the old rows.

use std::{borrow::Cow, str::FromStr};

use sqlx::{
    SqlitePool,
    migrate::Migrator,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};

use super::*;

/// The last migration that `main` (v1, production) ships.
const LAST_V1_MIGRATION: i64 = 8;

/// SHA-384 of each v1 migration as it is on `main`. sqlx refuses to start
/// when an applied migration's file has changed, so editing one of these
/// would take production down on the next deploy.
const V1_CHECKSUMS: [(i64, &str); 8] = [
    (
        1,
        "7b56961e44764764b6f7c1bef0230709c63bf89e1200dfc7878adc65e9194273a035f0809d818066c9e83d52d34a1985",
    ),
    (
        2,
        "66ca605dff91fa0dce25e4554e9f517e2eb833a0cddb025a8d6d43ba770c0a479fa2727e3f737ad2a1f7897f30cb5455",
    ),
    (
        3,
        "d4234e63bfc8b9bf0f9fd3c2ebeb014eb697691302bfa89547a25feb2783d5782be4e9dcf520d8534ddbd23618f7323e",
    ),
    (
        4,
        "eb84443d45f8ebf270d8edf07bf3636b679744241de56f82e99e90cedee4def97d2502c504152d65b109bfba618438b4",
    ),
    (
        5,
        "45cbf27b4144dc55c1c8fc58f0add2560744c35cfa8d8b007c436b59bee28ac87d345355b0e840e7bc5a48978314a0bf",
    ),
    (
        6,
        "6d7e4798945e3610a527d6e0e2564068de10be897c4199008ad772de6c2e41981c112e91910c748496e01ab939503647",
    ),
    (
        7,
        "688476e24687cbdeca31d56499feee8fcda9b1ae70576b0dcbf2140a413bbd13b3325c0ef2c3b15a352f8a00e61d51f9",
    ),
    (
        8,
        "97bcf35891f2c984e751973f49c280df72e48d8b3137e9f62649f52838a080fc070e75d2784ae41960512aea4b0c9dd3",
    ),
];

fn all_migrations() -> Migrator {
    sqlx::migrate!("./migrations")
}

fn v1_migrations() -> Migrator {
    let all = all_migrations();
    let v1: Vec<_> = all
        .migrations
        .iter()
        .filter(|m| m.version <= LAST_V1_MIGRATION)
        .cloned()
        .collect();
    Migrator { migrations: Cow::Owned(v1), ..all_migrations() }
}

async fn v1_database() -> SqlitePool {
    let opts = SqliteConnectOptions::from_str("sqlite::memory:")
        .unwrap()
        .foreign_keys(true);
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    v1_migrations().run(&db).await.unwrap();
    db
}

fn config() -> Config {
    Config {
        data_dir: std::env::temp_dir()
            .join(format!("ainki-upgrade-{}", uuid::Uuid::new_v4().simple())),
        bind: "127.0.0.1:0".into(),
        allow_signup: false,
        secure_cookies: false,
        default_timezone: "UTC".into(),
        public_url: None,
    }
}

const DAY: i64 = 86_400;

/// What a v1 account looks like after some months of use: the five
/// presets v1 made at signup (one renamed, one added), nested decks, new,
/// learned, suspended and list cards with history, an API token, a share
/// and a session.
struct V1 {
    user: i64,
    friend: i64,
    review_card: i64,
    list_card: i64,
    suspended_card: i64,
}

async fn seed_v1(db: &SqlitePool) -> V1 {
    let t = now();
    let joined = t - 120 * DAY;
    let hash = crate::auth::hash_password("password123").unwrap();
    let mut users = vec![];
    for (name, tag) in [("kolja", 1234), ("friend", 42)] {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO users (username, discriminator, password_hash, timezone, rollover_hour, four_buttons,
                font_scale, fsrs_params, fsrs_params_updated_at, desktop_look, created_at)
             VALUES (?, ?, ?, 'Europe/Berlin', 4, 0, 110, '[]', NULL, 'calm', ?) RETURNING id",
        )
        .bind(name)
        .bind(tag)
        .bind(&hash)
        .bind(joined)
        .fetch_one(db)
        .await
        .unwrap();
        users.push(id);
    }
    let (user, friend) = (users[0], users[1]);

    // v1 made these five at signup, without a template column.
    let mut presets = vec![];
    for (name, retention) in [
        ("Standard", 0.9),
        ("Exam prep", 0.95),
        ("Language vocabulary", 0.9),
        ("Relaxed", 0.85),
        ("My own pace", 0.88), // was "Maintenance", renamed by the user
        ("Custom", 0.92),      // added by the user
    ] {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO presets (user_id, name, description, desired_retention, new_per_day, reviews_per_day,
                learning_steps, relearning_steps, max_interval, created_at)
             VALUES (?, ?, '', ?, 20, 200, '1m 10m', '10m', 36500, ?) RETURNING id",
        )
        .bind(user)
        .bind(name)
        .bind(retention)
        .bind(joined)
        .fetch_one(db)
        .await
        .unwrap();
        presets.push(id);
    }
    let friend_preset: i64 = sqlx::query_scalar(
        "INSERT INTO presets (user_id, name, desired_retention, new_per_day, reviews_per_day,
            learning_steps, relearning_steps, max_interval, created_at)
         VALUES (?, 'Standard', 0.9, 20, 200, '1m 10m', '10m', 36500, ?) RETURNING id",
    )
    .bind(friend)
    .bind(joined)
    .fetch_one(db)
    .await
    .unwrap();
    let _ = friend_preset;

    let deck = |name: &'static str, preset: i64| async move {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO decks (user_id, name, description, preset_id, created_at) VALUES (?, ?, '', ?, ?) RETURNING id",
        )
        .bind(user)
        .bind(name)
        .bind(preset)
        .bind(joined)
        .fetch_one(db)
        .await
        .unwrap()
    };
    let spanish = deck("Languages::Spanish", presets[2]).await;
    let history = deck("History", presets[4]).await;

    let card = |deck: i64,
                front: &'static str,
                back: &'static str,
                state: i64,
                due: i64,
                extra: &'static str| async move {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO cards (user_id, deck_id, front, back, state, due, created_at, updated_at, position)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, (SELECT COUNT(*) FROM cards)) RETURNING id",
        )
        .bind(user)
        .bind(deck)
        .bind(front)
        .bind(back)
        .bind(state)
        .bind(due)
        .bind(joined)
        .bind(joined)
        .fetch_one(db)
        .await
        .unwrap();
        if !extra.is_empty() {
            // Safe: `extra` is written by the test.
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE cards SET {extra} WHERE id = ?"
            )))
            .bind(id)
            .execute(db)
            .await
            .unwrap();
        }
        id
    };
    let _new = card(spanish, "el gato", "the cat", 0, 0, "").await;
    let review_card = card(
        spanish,
        "el perro",
        "the dog",
        2,
        t - DAY,
        "stability = 12.5, difficulty = 5.1, reps = 4, lapses = 1, last_review = unixepoch() - 13 * 86400",
    )
    .await;
    let suspended_card = card(
        history,
        "Year of the Battle of Hastings",
        "1066",
        0,
        0,
        "suspended = 1",
    )
    .await;
    let list_card = card(
        history,
        "The three estates",
        "- clergy\n- nobility\n- commoners",
        2,
        t - DAY,
        "multi = 'list', stability = 9.0, difficulty = 6.0, reps = 2, last_review = unixepoch() - 10 * 86400",
    )
    .await;

    // Review history for the plain card, from new.
    for (i, (rating, state_before)) in
        [(3, 0), (3, 1), (1, 2), (3, 3)].iter().enumerate()
    {
        sqlx::query(
            "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before, elapsed_days,
                scheduled_secs, stability, difficulty, duration_ms, source)
             VALUES (?, ?, ?, ?, ?, ?, ?, 86400, 3.0, 5.0, 4000, 'web')",
        )
        .bind(user)
        .bind(review_card)
        .bind(spanish)
        .bind(rating)
        .bind(t - (40 - crate::num::usize_i64(i) * 7) * DAY)
        .bind(state_before)
        .bind(crate::num::usize_i64(i) * 7)
        .execute(db)
        .await
        .unwrap();
    }
    // The list card's items with their own memory, as v1 kept them.
    for (pos, text) in ["clergy", "nobility", "commoners"].iter().enumerate() {
        let item: i64 = sqlx::query_scalar(
            "INSERT INTO card_items (card_id, position, text, state, stability, difficulty, due, last_review, reps)
             VALUES (?, ?, ?, 2, ?, 6.0, ?, unixepoch() - 10 * 86400, 2) RETURNING id",
        )
        .bind(list_card)
        .bind(crate::num::usize_i64(pos))
        .bind(text)
        .bind(9.0 + crate::num::usize_f64(pos))
        .bind(t - DAY + crate::num::usize_i64(pos))
        .fetch_one(db)
        .await
        .unwrap();
        let log: i64 = sqlx::query_scalar(
            "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before, elapsed_days,
                scheduled_secs, source, items_asked, items_recalled)
             VALUES (?, ?, ?, 3, unixepoch() - 10 * 86400, 0, 0, 864000, 'web', 3, 3) RETURNING id",
        )
        .bind(user)
        .bind(list_card)
        .bind(history)
        .fetch_one(db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO item_review_log (review_log_id, item_id, rating, state_before, reviewed_at)
             VALUES (?, ?, 3, 0, unixepoch() - 10 * 86400)",
        )
        .bind(log)
        .bind(item)
        .execute(db)
        .await
        .unwrap();
    }

    // Logged in, an agent token, and a deck offered to a friend.
    sqlx::query("INSERT INTO sessions (id, user_id, created_at, expires_at) VALUES (?, ?, ?, ?)")
        .bind(crate::auth::sha256_hex("v1-session"))
        .bind(user)
        .bind(t - DAY)
        .bind(t + 29 * DAY)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO deck_shares (deck_id, from_user, to_user, created_at) VALUES (?, ?, ?, ?)")
        .bind(spanish)
        .bind(user)
        .bind(friend)
        .bind(t - DAY)
        .execute(db)
        .await
        .unwrap();

    V1 { user, friend, review_card, list_card, suspended_card }
}

#[test]
fn v1_migrations_are_unchanged() {
    let all = all_migrations();
    for (version, expected) in V1_CHECKSUMS {
        let m = all
            .migrations
            .iter()
            .find(|m| m.version == version)
            .expect("v1 migration still present");
        assert_eq!(
            hex::encode(&*m.checksum),
            expected,
            "migration {version:04} differs from the one on main"
        );
    }
    // New migrations only come after the v1 ones and are numbered in order.
    let versions: Vec<i64> = all.migrations.iter().map(|m| m.version).collect();
    assert_eq!(
        versions,
        (1..=crate::num::usize_i64(versions.len())).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn a_v1_database_upgrades_without_losing_anything() {
    let db = v1_database().await;
    let v1 = seed_v1(&db).await;
    let count = |sql: &'static str| {
        let db = db.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql).fetch_one(&db).await.unwrap()
        }
    };
    let before = [
        count("SELECT COUNT(*) FROM cards").await,
        count("SELECT COUNT(*) FROM review_log").await,
        count("SELECT COUNT(*) FROM card_items").await,
        count("SELECT COUNT(*) FROM item_review_log").await,
    ];
    // Each question's deck, which becomes its tag.
    let decks_before: Vec<(i64, String)> = sqlx::query_as(
        "SELECT c.id, d.name FROM cards c JOIN decks d ON d.id = c.deck_id ORDER BY c.id",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    let card_before: (f64, f64, i64, i64, i64) =
        sqlx::query_as("SELECT stability, difficulty, due, reps, lapses FROM cards WHERE id = ?")
            .bind(v1.review_card)
            .fetch_one(&db)
            .await
            .unwrap();

    let items_before: Vec<(i64, f64, i64)> = sqlx::query_as(
        "SELECT id, stability, reps FROM card_items WHERE card_id = ? ORDER BY position",
    )
    .bind(v1.list_card)
    .fetch_all(&db)
    .await
    .unwrap();

    // A namespace's description becomes its tag's.
    let golden = "Golden questions:\n- How do I order food in Spanish?";
    sqlx::query(
        "UPDATE decks SET description = ? WHERE name = 'Languages::Spanish'",
    )
    .bind(golden)
    .execute(&db)
    .await
    .unwrap();

    // What production does on the first v2 start.
    crate::migrate(&db).await.unwrap();
    let app = Arc::new(App::new(db.clone(), config()));
    app.resync_clozes().await.unwrap();
    // A second start changes nothing.
    crate::migrate(&db).await.unwrap();
    app.resync_clozes().await.unwrap();

    let after = [
        count("SELECT COUNT(*) FROM cards").await,
        count("SELECT COUNT(*) FROM review_log").await,
        count("SELECT COUNT(*) FROM card_items").await,
        count("SELECT COUNT(*) FROM item_review_log").await,
    ];
    assert_eq!(before, after, "rows survive the upgrade");
    // Namespaces are gone; each question carries its namespace's path as
    // a tag, and nothing points nowhere.
    let tags_after: Vec<(i64, String)> =
        sqlx::query_as("SELECT card_id, tag FROM card_tags ORDER BY card_id")
            .fetch_all(&db)
            .await
            .unwrap();
    let expected: Vec<(i64, String)> = decks_before
        .iter()
        .filter_map(|(id, name)| Some((*id, crate::tags::of_namespace(name)?)))
        .collect();
    assert_eq!(tags_after, expected);
    assert!(expected.iter().any(|(_, t)| t == "languages/spanish"));
    let notes: Vec<(String, String)> =
        sqlx::query_as("SELECT tag, description FROM tag_notes ORDER BY tag")
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(notes, [("languages/spanish".to_string(), golden.to_string())]);
    assert_eq!(
        count("SELECT COUNT(*) FROM sqlite_master WHERE name = 'decks'").await,
        0
    );
    let dangling: Vec<(String, i64, String, i64)> =
        sqlx::query_as("PRAGMA foreign_key_check")
            .fetch_all(&db)
            .await
            .unwrap();
    assert!(dangling.is_empty(), "{dangling:?}");
    let card_after: (f64, f64, i64, i64, i64) =
        sqlx::query_as("SELECT stability, difficulty, due, reps, lapses FROM cards WHERE id = ?")
            .bind(v1.review_card)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(card_before, card_after, "memory and schedule are untouched");

    // The old password and the old session still work.
    let user = app.authenticate("kolja#1234", "password123").await.unwrap();
    assert_eq!(user.id, v1.user);
    assert_eq!(
        app.session_user("v1-session").await.unwrap().map(|u| u.id),
        Some(v1.user)
    );
    // v1 settings are kept; v2 settings start at their defaults.
    assert_eq!(
        (user.font_scale, user.timezone.0.name()),
        (110, "Europe/Berlin")
    );
    assert!(user.auto_optimize);
    assert!(!user.catch_up && !user.confidence_check && !user.is_admin);
    assert_eq!((user.session_minutes, user.catch_up_reviews), (0, 100));
    // The daily count of new questions comes from the presets in use.
    assert_eq!(user.new_per_day, 20);
    assert_eq!(
        (user.quiet_from, user.quiet_to, user.invited_by),
        (None, None, None)
    );

    // Presets are gone: each question keeps the aim its deck's preset
    // gave it, and the account takes the aim and steps of the preset most
    // questions were on.
    let aims = |deck: &str| {
        let ids: Vec<i64> = decks_before
            .iter()
            .filter(|(_, name)| name == deck)
            .map(|(id, _)| *id)
            .collect();
        let db = db.clone();
        async move {
            let mut aims = Vec::new();
            for id in ids {
                let aim: f64 = sqlx::query_scalar(
                    "SELECT desired_retention FROM cards WHERE id = ?",
                )
                .bind(id)
                .fetch_one(&db)
                .await
                .unwrap();
                if !aims.contains(&aim) {
                    aims.push(aim);
                }
            }
            aims
        }
    };
    assert_eq!(aims("Languages::Spanish").await, [0.9]);
    assert_eq!(aims("History").await, [0.88]);
    assert!(
        (user.desired_retention - 0.9).abs() < 1e-9
            || (user.desired_retention - 0.88).abs() < 1e-9
    );
    assert_eq!(
        (user.learning_steps.as_str(), user.relearning_steps.as_str()),
        ("1m 10m", "10m")
    );
    let presets_left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE name = 'presets'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(presets_left, 0);
    let a = Access::web(user.clone());

    // Studying picks up where v1 left off: two overdue reviews and the new
    // card are due; the suspended one is not.
    let next = app.next_card(&a, None).await.unwrap().unwrap();
    assert_eq!(next.remaining, 3);
    let list = app.card(&a, v1.list_card).await.unwrap();
    // The list card became a cloze: its items are marked where they stood,
    // and they are the same items, with the same memory.
    assert!(list.cloze);
    assert_eq!(list.back, "- {{clergy}}\n- {{nobility}}\n- {{commoners}}");
    let items_after: Vec<(i64, f64, i64)> = sqlx::query_as(
        "SELECT id, stability, reps FROM card_items WHERE card_id = ? ORDER BY position",
    )
    .bind(v1.list_card)
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(items_before, items_after);
    let items = app.card_items(&list).await.unwrap();
    assert_eq!(
        items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
        ["clergy", "nobility", "commoners"]
    );
    assert!(
        items.iter().all(|i| i.reps == 2 && i.stability.is_some()),
        "items keep their memory"
    );
    assert!(app.card(&a, v1.suspended_card).await.unwrap().suspended);
    let r = app
        .answer_card(&a, v1.review_card, Rating::Good, Some(2000), Some(4))
        .await
        .unwrap();
    assert_eq!(r.card.reps, 5);
    app.undo_last(&a).await.unwrap().unwrap();

    // v2 features on old data: stats, the week, the coach and the optimizer.
    let stats = app.stats(&a, None).await.unwrap();
    assert_eq!(stats.new, 1);
    app.week(&a).await.unwrap();
    app.tag_retention(&a).await.unwrap();
    // Studying a former namespace by its tag works as before.
    let spanish = app.summary(&a, Some("languages/spanish")).await.unwrap();
    assert!(spanish.total > 0);
    app.calibration(&a, None).await.unwrap();
    app.attention(&a, None).await.unwrap();
    app.workload(&a, 30).await.unwrap();
    app.optimize_parameters(&a).await.unwrap();

    // Accounts older than a week may invite right away; the share made in
    // v1 can still be accepted.
    let invite = app.create_invite(&user).await.unwrap();
    assert!(app.open_invite(&invite.token).await.unwrap().is_some());
    let friend = Access::web(app.user(v1.friend).await.unwrap());
    let shares = app.incoming_shares(&friend).await.unwrap();
    assert_eq!(shares.len(), 1);
    assert_eq!(shares[0].tag, "languages/spanish");
    let tag = app.accept_share(&friend, shares[0].id).await.unwrap();
    assert_eq!(tag, "languages/spanish");
    assert!(app.summary(&friend, Some(&tag)).await.unwrap().total > 0);

    // Signing up stays closed: there are accounts, and no invite was given.
    assert!(!app.signup_open().await);
}

#[tokio::test]
async fn an_empty_v1_database_upgrades_and_opens_signup() {
    let db = v1_database().await;
    crate::migrate(&db).await.unwrap();
    let app = Arc::new(App::new(db, config()));
    app.resync_clozes().await.unwrap();
    assert!(app.signup_open().await, "the first account can always sign up");
}

/// A database just before clozes, with a multicard of every split and a
/// plain card that marks parts: each item with its own memory and review.
#[tokio::test]
async fn every_multicard_becomes_a_cloze_and_keeps_its_items() {
    let opts = SqliteConnectOptions::from_str("sqlite::memory:")
        .unwrap()
        .foreign_keys(true);
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    let all = all_migrations();
    let before = Migrator {
        migrations: Cow::Owned(
            all.migrations
                .iter()
                .filter(|m| m.version <= crate::cloze::BEFORE_CLOZES)
                .cloned()
                .collect(),
        ),
        ..all_migrations()
    };
    before.run(&db).await.unwrap();
    let user: i64 = sqlx::query_scalar(
        "INSERT INTO users (username, discriminator, password_hash, timezone, created_at)
         VALUES ('kolja', 1, 'x', 'UTC', 0) RETURNING id",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let preset: i64 = sqlx::query_scalar(
        "INSERT INTO presets (user_id, name, desired_retention, new_per_day, reviews_per_day,
            learning_steps, relearning_steps, max_interval, created_at)
         VALUES (?, 'Standard', 0.9, 20, 200, '1m 10m', '10m', 36500, 0) RETURNING id",
    )
    .bind(user)
    .fetch_one(&db)
    .await
    .unwrap();
    let deck: i64 = sqlx::query_scalar(
        "INSERT INTO decks (user_id, name, preset_id, created_at) VALUES (?, 'Lit', ?, 0) RETURNING id",
    )
    .bind(user)
    .bind(preset)
    .fetch_one(&db)
    .await
    .unwrap();
    // (front, back, multi, its items as they were stored)
    let cards: [(&str, &str, Option<&str>, &[&str]); 6] = [
        (
            "Simple future?",
            "Express\n- activities, \n- decisions, or \n- predictions.\n\n⚠️ Remark: *will* is spontaneous.",
            Some("list"),
            &["activities,", "decisions, or", "predictions."],
        ),
        (
            "Two kinds?",
            "Intro\n\n## One\n\nfirst\n\n## Two\nsecond",
            Some("sections"),
            &["## One\n\nfirst", "## Two\nsecond"],
        ),
        (
            "Halves?",
            "first\n\n---\n\nsecond",
            Some("parts"),
            &["first", "second"],
        ),
        (
            "Both?",
            "Both {{good}} and {{bad}}.",
            Some("marked"),
            &["good", "bad"],
        ),
        ("Capital?", "It is {{Paris}}.", None, &[]),
        ("Plain?", "just text", None, &[]),
    ];
    let mut ids = Vec::new();
    for (front, back, multi, items) in cards {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO cards (user_id, deck_id, front, back, multi, state, stability, difficulty,
                due, last_review, reps, created_at, updated_at, position)
             VALUES (?, ?, ?, ?, ?, 2, 7.0, 5.0, 1000, 500, 3, 0, 0, 0) RETURNING id",
        )
        .bind(user)
        .bind(deck)
        .bind(front)
        .bind(back)
        .bind(multi)
        .fetch_one(&db)
        .await
        .unwrap();
        for (pos, text) in items.iter().enumerate() {
            let item: i64 = sqlx::query_scalar(
                "INSERT INTO card_items (card_id, position, text, state, stability, difficulty, due,
                    last_review, reps)
                 VALUES (?, ?, ?, 2, ?, 5.0, 1000, 500, 3) RETURNING id",
            )
            .bind(id)
            .bind(crate::num::usize_i64(pos))
            .bind(text)
            .bind(7.0 + crate::num::usize_f64(pos))
            .fetch_one(&db)
            .await
            .unwrap();
            let log: i64 = sqlx::query_scalar(
                "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before,
                    elapsed_days, scheduled_secs, source, items_asked, items_recalled)
                 VALUES (?, ?, ?, 3, 500, 0, 0, 500, 'web', 1, 1) RETURNING id",
            )
            .bind(user)
            .bind(id)
            .bind(deck)
            .fetch_one(&db)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO item_review_log (review_log_id, item_id, rating, state_before, reviewed_at)
                 VALUES (?, ?, 3, 0, 500)",
            )
            .bind(log)
            .bind(item)
            .execute(&db)
            .await
            .unwrap();
        }
        ids.push(id);
    }
    let items_of = |id: i64| {
        let db = db.clone();
        async move {
            sqlx::query_as::<_, (i64, String, f64, i64)>(
                "SELECT id, text, stability, reps FROM card_items WHERE card_id = ? ORDER BY position",
            )
            .bind(id)
            .fetch_all(&db)
            .await
            .unwrap()
        }
    };
    let mut before_items = Vec::new();
    for &id in &ids {
        before_items.push(items_of(id).await);
    }
    let logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM item_review_log")
        .fetch_one(&db)
        .await
        .unwrap();

    crate::migrate(&db).await.unwrap();
    let app = Arc::new(App::new(db.clone(), config()));
    app.resync_clozes().await.unwrap();
    // A second start changes nothing.
    crate::migrate(&db).await.unwrap();
    app.resync_clozes().await.unwrap();

    let backs: Vec<(String, bool)> =
        sqlx::query_as("SELECT back, cloze FROM cards ORDER BY id")
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(
        backs,
        [
            (
                "Express\n- {{activities,}} \n- {{decisions, or}} \n- {{predictions.}}\n\n⚠️ Remark: *will* is spontaneous.".into(),
                true
            ),
            (
                "Intro\n\n{{## One\n\nfirst}}\n\n{{## Two\nsecond}}".into(),
                true
            ),
            ("{{first}}\n\n{{second}}".into(), true),
            ("Both {{good}} and {{bad}}.".into(), true),
            ("It is {{Paris}}.".into(), true),
            ("just text".into(), false),
        ]
    );
    // Every multicard keeps its items: same rows, same memory.
    for (n, &id) in ids.iter().enumerate().take(4) {
        let after = items_of(id).await;
        let strip = |v: &[(i64, String, f64, i64)]| {
            v.iter().map(|i| (i.0, i.2, i.3)).collect::<Vec<_>>()
        };
        assert_eq!(strip(&after), strip(&before_items[n]), "card {n}");
    }
    // The plain card that marked a part starts it from its own memory.
    let paris = items_of(ids[4]).await;
    assert_eq!(paris.len(), 1);
    assert_eq!(
        (paris[0].1.as_str(), paris[0].2, paris[0].3),
        ("Paris", 7.0, 3)
    );
    assert_eq!(items_of(ids[5]).await.len(), 0, "a plain card has no parts");
    let logs_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM item_review_log")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(logs, logs_after, "item history survives");
}

/// The column names of `table`.
async fn columns(db: &SqlitePool, table: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
        .bind(table)
        .fetch_all(db)
        .await
        .unwrap()
}

#[tokio::test]
async fn cards_of_a_brought_type_stay_as_plain_cards() {
    let opts = SqliteConnectOptions::from_str("sqlite::memory:")
        .unwrap()
        .foreign_keys(true);
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    // The last migration that had card types.
    let before = Migrator {
        migrations: Cow::Owned(
            all_migrations()
                .migrations
                .iter()
                .filter(|m| m.version <= 26)
                .cloned()
                .collect(),
        ),
        ..all_migrations()
    };
    before.run(&db).await.unwrap();
    let user: i64 = sqlx::query_scalar(
        "INSERT INTO users (username, discriminator, password_hash, timezone, created_at)
         VALUES ('kolja', 1, 'x', 'UTC', 0) RETURNING id",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let preset: i64 = sqlx::query_scalar(
        "INSERT INTO presets (user_id, name, desired_retention, new_per_day, reviews_per_day,
            learning_steps, relearning_steps, max_interval, created_at)
         VALUES (?, 'Standard', 0.9, 20, 200, '1m 10m', '10m', 36500, 0) RETURNING id",
    )
    .bind(user)
    .fetch_one(&db)
    .await
    .unwrap();
    let deck: i64 = sqlx::query_scalar(
        "INSERT INTO decks (user_id, name, preset_id, created_at) VALUES (?, 'Chess', ?, 0) RETURNING id",
    )
    .bind(user)
    .bind(preset)
    .fetch_one(&db)
    .await
    .unwrap();
    let ty: i64 = sqlx::query_scalar(
        "INSERT INTO card_types (user_id, token, name, version, manifest, bytes, created_at)
         VALUES (?, 'tok', 'Chess', 1, '{}', 3, 0) RETURNING id",
    )
    .bind(user)
    .fetch_one(&db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO card_type_files (type_id, path, mime, body) VALUES (?, 'chess.js', 'text/javascript', x'00')",
    )
    .bind(ty)
    .execute(&db)
    .await
    .unwrap();
    let card: i64 = sqlx::query_scalar(
        "INSERT INTO cards (user_id, deck_id, front, back, type_id, fields, state, stability,
            difficulty, due, last_review, reps, created_at, updated_at, position)
         VALUES (?, ?, 'White to move: 8/8/8/8/8/8/8/K6k w', 'Kb2', ?, '{\"fen\":\"x\"}',
            2, 7.0, 5.0, 1000, 500, 3, 0, 0, 0) RETURNING id",
    )
    .bind(user)
    .bind(deck)
    .bind(ty)
    .fetch_one(&db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before,
            elapsed_days, scheduled_secs, source, response)
         VALUES (?, ?, ?, 3, 500, 0, 0, 500, 'web', '\"Kb2\"')",
    )
    .bind(user)
    .bind(card)
    .bind(deck)
    .execute(&db)
    .await
    .unwrap();

    all_migrations().run(&db).await.unwrap();

    let (front, back, state, reps): (String, String, i64, i64) =
        sqlx::query_as(
            "SELECT front, back, state, reps FROM cards WHERE id = ?",
        )
        .bind(card)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(
        (front.as_str(), back.as_str(), state, reps),
        ("White to move: 8/8/8/8/8/8/8/K6k w", "Kb2", 2, 3),
        "the summary stays as the card's sides, and so does its memory"
    );
    let reviews: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM review_log WHERE card_id = ?")
            .bind(card)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(reviews, 1, "its history stays");
    assert!(
        !columns(&db, "review_log").await.iter().any(|c| c == "response"),
        "review_log.response"
    );
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE name LIKE 'card_type%'",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(tables, Vec::<String>::new());
    let cols = columns(&db, "cards").await;
    for gone in ["type_id", "fields"] {
        assert!(!cols.iter().any(|c| c == gone), "cards.{gone}");
    }
    let fk: Vec<(String, i64, String, String)> =
        sqlx::query_as("PRAGMA foreign_key_check")
            .fetch_all(&db)
            .await
            .unwrap();
    assert!(fk.is_empty(), "{fk:?}");
}
