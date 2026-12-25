//! What Stats and the end of a session say: each number means what its
//! label says.

use chrono::Duration;

use super::{app, user};
use crate::{App, auth::Access, service::NewCard};

/// One answer: `days_ago` days back at 08:00 local time plus `minute`.
struct Log {
    days_ago: i64,
    minute: i64,
    state_before: i64,
    rating: i64,
    duration_ms: Option<i64>,
    /// The browser measured `duration_ms`; false = the server's guess.
    measured: bool,
    think_ms: Option<i64>,
    timed_out: bool,
}

impl Default for Log {
    fn default() -> Self {
        Self {
            days_ago: 0,
            minute: 0,
            state_before: 2,
            rating: 3,
            duration_ms: Some(6000),
            measured: true,
            think_ms: None,
            timed_out: false,
        }
    }
}

async fn log(app: &App, a: &Access, card: i64, l: Log) {
    let clock = a.user.clock();
    let at = clock.day_start(clock.today() - Duration::days(l.days_ago))
        + 8 * 3600
        + l.minute * 60;
    sqlx::query(
        "INSERT INTO review_log (user_id, card_id, rating, reviewed_at, state_before, elapsed_days,
            scheduled_secs, duration_ms, answer_ms, think_ms, timed_out, source)
            VALUES (?, ?, ?, ?, ?, 1, 86400, ?, ?, ?, ?, 'web')",
    )
    .bind(a.user_id())
    .bind(card)
    .bind(l.rating)
    .bind(at)
    .bind(l.state_before)
    .bind(l.duration_ms)
    .bind(l.duration_ms.filter(|_| l.measured))
    .bind(l.think_ms)
    .bind(l.timed_out)
    .execute(&app.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn thinking_time_counts_only_measured_fronts() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "facts";
    let card =
        app.create_card(&a, NewCard::new("q", "a").tagged(deck)).await.unwrap();
    for (think, timed_out) in
        [(Some(2_500), false), (Some(2_900), false), (Some(30_000), false)]
            .into_iter()
            .chain([(Some(9_000), true), (None, false)])
    {
        let l = Log { think_ms: think, timed_out, ..Log::default() };
        log(&app, &a, card.id, l).await;
    }
    let p = app.period(&a, None, 7).await.unwrap();
    let t = p.times.expect("three measured fronts");
    assert_eq!(
        t.counts.iter().sum::<i64>(),
        3,
        "time-outs and unmeasured answers left out"
    );
    assert_eq!(t.median_ms, 2_900);
    assert_eq!(t.counts[crate::service::TimeBins::MIDDLE], 1);
    assert_eq!(
        t.counts[crate::service::TimeBins::BARS - 1],
        1,
        "30 s at the slow end"
    );
    assert_eq!(p.reviews, 5);
}

#[tokio::test]
async fn recall_is_what_was_remembered_when_due() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let one = "one";
    let two = "two";
    let c1 =
        app.create_card(&a, NewCard::new("q", "a").tagged(one)).await.unwrap();
    let c2 =
        app.create_card(&a, NewCard::new("q", "a").tagged(two)).await.unwrap();
    // Tagged one: 3 of 4 reviews remembered, plus a new card and a relearning
    // step, which aren't recall when due.
    for rating in [3, 3, 1, 4] {
        log(&app, &a, c1.id, Log { rating, ..Log::default() }).await;
    }
    for state_before in [0, 3] {
        let l = Log { state_before, rating: 1, ..Log::default() };
        log(&app, &a, c1.id, l).await;
    }
    // Tagged two: 1 of 1; and one from before the week, which doesn't count.
    log(&app, &a, c2.id, Log::default()).await;
    let l = Log { days_ago: 7, rating: 1, ..Log::default() };
    log(&app, &a, c2.id, l).await;

    let p = app.period(&a, None, 7).await.unwrap();
    let by_tag: Vec<(&str, i64, i64)> = p
        .by_tag
        .iter()
        .map(|(t, r)| (t.as_str(), r.reviews, r.recalled))
        .collect();
    assert_eq!(by_tag, [(one, 4, 3), (two, 1, 1)]);
    let all = p.recall;
    assert_eq!((all.reviews, all.recalled), (5, 4));
    assert!((all.share().unwrap() - 0.8).abs() < 1e-9);
    assert!((all.aim.unwrap() - 0.9).abs() < 1e-9);
    // One tag's stretch counts only its questions.
    let p = app.period(&a, Some(two), 7).await.unwrap();
    assert_eq!((p.recall.reviews, p.recall.recalled), (1, 1));
}

#[tokio::test]
async fn a_new_user_is_averaged_over_the_days_since_starting() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "facts";
    let card =
        app.create_card(&a, NewCard::new("q", "a").tagged(deck)).await.unwrap();
    // Started two days ago: 30 answers over three days.
    for i in 0..30 {
        let l = Log { days_ago: i % 3, minute: i, ..Log::default() };
        log(&app, &a, card.id, l).await;
    }
    let p = app.period(&a, None, 30).await.unwrap();
    assert_eq!((p.reviews, p.active_days, p.comparable), (30, 3, false));
    let today = a.user.clock().today();
    assert_eq!(p.since, Some(today - Duration::days(2)));
    assert_eq!(
        (p.timed_days, p.timed_since),
        (3, None),
        "timed from the start"
    );
    // No bars for the days before the first answer.
    assert_eq!(p.bar_days, 1);
    assert_eq!(p.bars.len(), 3);
    assert_eq!(p.bars[0].0, today - Duration::days(2));
    assert_eq!(p.bars.iter().map(|(_, n)| n).sum::<i64>(), 30);
    assert_eq!(p.bars.last().unwrap().1, 10, "today's bar comes last");
    assert_eq!(p.bars.last().unwrap().0, a.user.clock().today());

    // With answers from before the stretch before, the two compare.
    let l = Log { days_ago: 60, ..Log::default() };
    log(&app, &a, card.id, l).await;
    let p = app.period(&a, None, 30).await.unwrap();
    assert_eq!((p.active_days, p.comparable, p.since), (30, true, None));
    assert_eq!(p.bars.len(), 30);
    let week = app.period(&a, None, 7).await.unwrap();
    assert_eq!((week.active_days, week.comparable), (7, true));
}

#[tokio::test]
async fn time_a_day_counts_only_the_days_it_was_measured() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "facts";
    let card =
        app.create_card(&a, NewCard::new("q", "a").tagged(deck)).await.unwrap();
    // Answers from 44 days ago with only the server's guess of their
    // time, measured ones (a minute each) for the last four days.
    for days_ago in [44, 30, 20, 10, 5] {
        let l = Log { days_ago, measured: false, ..Log::default() };
        log(&app, &a, card.id, l).await;
    }
    for days_ago in 0..4 {
        let l = Log { days_ago, duration_ms: Some(60_000), ..Log::default() };
        log(&app, &a, card.id, l).await;
    }
    let today = a.user.clock().today();
    let p = app.period(&a, None, 30).await.unwrap();
    assert_eq!((p.active_days, p.since), (30, None));
    assert_eq!(p.timed_days, 4);
    assert_eq!(p.timed_since, Some(today - Duration::days(3)));
    assert_eq!(p.ms, 240_000);

    // The card's history says which times are only the server's guess.
    let h = app.card_history(&a, card.id).await.unwrap();
    let measured: Vec<bool> =
        h.iter().map(|r| r["duration_measured"] == true).collect();
    assert_eq!(
        measured,
        [false, false, false, false, false, true, true, true, true]
    );

    // A year: the bars go back to the first answer, in weeks.
    let y = app.period(&a, None, 364).await.unwrap();
    assert_eq!(
        (y.active_days, y.since),
        (45, Some(today - Duration::days(44)))
    );
    assert_eq!((y.bar_days, y.bars.len()), (7, 7));
    assert!(y.bars[0].0 <= today - Duration::days(44));
    assert_eq!(y.bars.iter().map(|(_, n)| n).sum::<i64>(), 9);

    // Nothing timed in the stretch's days: none.
    let none = app.period(&a, None, 7).await.unwrap();
    assert_eq!(none.timed_days, 4);
    sqlx::query("UPDATE review_log SET duration_ms = NULL, answer_ms = NULL")
        .execute(&app.db)
        .await
        .unwrap();
    let none = app.period(&a, None, 7).await.unwrap();
    assert_eq!((none.timed_days, none.timed_since), (0, None));
}

#[tokio::test]
async fn a_year_is_shown_in_weeks() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "facts";
    let card =
        app.create_card(&a, NewCard::new("q", "a").tagged(deck)).await.unwrap();
    for days_ago in [0, 6, 7, 300, 363, 364] {
        log(&app, &a, card.id, Log { days_ago, ..Log::default() }).await;
    }
    let p = app.period(&a, None, 364).await.unwrap();
    assert_eq!((p.bar_days, p.bars.len()), (7, 52));
    let n: Vec<i64> = p.bars.iter().map(|(_, n)| *n).collect();
    assert_eq!(n[51], 2, "this week: today and six days ago");
    assert_eq!(n[50], 1);
    assert_eq!(n[0], 1, "364 days ago is before the year");
    assert_eq!(p.reviews, 5);
}

#[tokio::test]
async fn today_counts_cards_right_the_first_time_and_time_per_card() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "facts";
    let mut cards = vec![];
    for i in 0..4 {
        let front = format!("q{i}");
        let c = NewCard::new(&front, "a");
        cards.push(app.create_card(&a, c.tagged(deck)).await.unwrap().id);
    }
    // Card 0 missed, then right twice on relearning; cards 1-3 right.
    // Six answers, four cards, three right the first time.
    for (card, rating, minute) in
        [(0, 1, 0), (0, 3, 5), (0, 3, 15), (1, 3, 1), (2, 3, 2), (3, 4, 3)]
    {
        let l =
            Log { rating, minute, duration_ms: Some(10_000), ..Log::default() };
        log(&app, &a, cards[card], l).await;
    }
    // Yesterday card 1 took 20 s and card 2 took 10 s over two answers:
    // 90 s on six cards-on-a-day in all.
    for (card, ms) in [(1, 20_000), (2, 5_000), (2, 5_000)] {
        let l = Log { days_ago: 1, duration_ms: Some(ms), ..Log::default() };
        log(&app, &a, cards[card], l).await;
    }
    for &card in &cards {
        // Old answers without a time don't count toward the time per card.
        let l = Log { days_ago: 2, duration_ms: None, ..Log::default() };
        log(&app, &a, card, l).await;
    }
    let s = app.stats(&a, None).await.unwrap();
    assert_eq!((s.reviews_today, s.cards_today), (6, 4));
    assert_eq!(s.cards_right_today, 3);
    assert!((s.right_today.unwrap() - 0.75).abs() < 1e-9);
    assert!((s.minutes_today - 1.0).abs() < 1e-9);
    // Under ten cards-on-a-day: too few to measure, the guess stands.
    assert_eq!(s.seconds_per_card, None);
    assert_eq!(s.minutes_for(8), 2);

    for &card in &cards {
        let l =
            Log { days_ago: 3, duration_ms: Some(15_000), ..Log::default() };
        log(&app, &a, card, l).await;
    }
    // 90 s + 60 s on ten cards-on-a-day.
    let s = app.stats(&a, None).await.unwrap();
    assert!((s.seconds_per_card.unwrap() - 15.0).abs() < 1e-9);
}

#[tokio::test]
async fn the_simulation_learns_only_the_cards_you_have_or_add() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "facts";
    let mut cards = vec![];
    for i in 0..12 {
        let front = format!("q{i}");
        let c = NewCard::new(&front, "a");
        cards.push(app.create_card(&a, c.tagged(deck)).await.unwrap().id);
    }
    // No history: the twelve cards there are, not twenty new ones a day.
    let w = app.workload(&a, 365).await.unwrap();
    for o in &w {
        assert!(o.remembered <= 12.0 + 1e-3, "{o:?}");
        assert!((o.new_per_day - 12.0 / 365.0).abs() < 1e-9, "{o:?}");
    }

    // Started six days ago with two new cards a day: about two a day more
    // from here on, on top of the twelve still waiting.
    for (n, &card) in cards.iter().enumerate() {
        let days_ago = 5 - i64::try_from(n / 2).unwrap();
        let l = Log { days_ago, state_before: 0, ..Log::default() };
        log(&app, &a, card, l).await;
    }
    let w = app.workload(&a, 30).await.unwrap();
    for o in &w {
        let twelve_and_two_a_day = (2.0..=3.0).contains(&o.new_per_day);
        assert!(twelve_and_two_a_day, "{o:?}");
        assert!(o.remembered <= 12.0 + 75.0, "{o:?}");
    }
}

#[tokio::test]
async fn a_session_starts_when_its_first_card_showed() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "facts";
    let card =
        app.create_card(&a, NewCard::new("q", "a").tagged(deck)).await.unwrap();
    sqlx::query("UPDATE users SET session_minutes = 20 WHERE id = ?")
        .bind(a.user_id())
        .execute(&app.db)
        .await
        .unwrap();
    let a = Access::web(app.find_user("kolja").await.unwrap());
    // Answered 19 minutes ago after two minutes on the card, then more.
    for (mins_ago, ms) in [(19, 120_000), (11, 5_000), (3, 5_000)] {
        sqlx::query(
            "INSERT INTO review_log (user_id, card_id, rating, reviewed_at, state_before,
                elapsed_days, scheduled_secs, duration_ms, source)
             VALUES (?, ?, 3, ?, 2, 1, 0, ?, 'web')",
        )
        .bind(a.user_id())
        .bind(card.id)
        .bind(crate::now() - mins_ago * 60)
        .bind(ms)
        .execute(&app.db)
        .await
        .unwrap();
    }
    let due = app.break_due(&a).await.unwrap().expect("21 minutes studied");
    assert_eq!(due.studied, 21);
}

#[tokio::test]
async fn first_looks_count_as_time_studied() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "facts";
    let card =
        app.create_card(&a, NewCard::new("q", "a").tagged(deck)).await.unwrap();
    let looked = app
        .create_card(&a, NewCard::new("q2", "a").tagged(deck))
        .await
        .unwrap();
    // A look two minutes ago that took 30 s, then an answer of 30 s.
    sqlx::query(
        "UPDATE cards SET first_look_at = ?, first_look_ms = 30000 WHERE id = ?",
    )
    .bind(crate::now() - 120)
    .bind(looked.id)
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO review_log (user_id, card_id, rating, reviewed_at, state_before,
            elapsed_days, scheduled_secs, duration_ms, answer_ms, source)
         VALUES (?, ?, 3, ?, 2, 1, 0, 30000, 30000, 'web')",
    )
    .bind(a.user_id())
    .bind(card.id)
    .bind(crate::now() - 60)
    .execute(&app.db)
    .await
    .unwrap();
    let s = app.stats(&a, None).await.unwrap();
    assert!((s.minutes_today - 1.0).abs() < 1e-9, "{}", s.minutes_today);
    let p = app.period(&a, None, 7).await.unwrap();
    assert_eq!(p.ms, 60_000);
    // The session began when the look's card showed.
    let start = app.session_start(&a).await.unwrap().unwrap();
    assert!((crate::now() - 151..=crate::now() - 149).contains(&start));
}

#[tokio::test]
async fn a_new_learner_who_studied_every_day_gets_no_spread_tip() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "facts";
    let card =
        app.create_card(&a, NewCard::new("q", "a").tagged(deck)).await.unwrap();
    // Started yesterday, studied both days.
    for days_ago in [0, 1] {
        log(&app, &a, card.id, Log { days_ago, ..Log::default() }).await;
    }
    let w = app.week(&a).await.unwrap();
    assert_eq!((w.days_studied, w.days_known), (2, 2));
    assert_eq!(w.tip, crate::insight::Tip::Nothing);

    // Two days out of a known week is too few.
    let l = Log { days_ago: 20, ..Log::default() };
    log(&app, &a, card.id, l).await;
    let w = app.week(&a).await.unwrap();
    assert_eq!((w.days_studied, w.days_known), (2, 7));
    assert_eq!(w.tip, crate::insight::Tip::Spread);
}

#[tokio::test]
async fn a_tags_recall_matches_the_stats_for_it() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let tag = "bio";
    let learned = app
        .create_card(&a, NewCard::new("q", "a").tagged("bio/cells"))
        .await
        .unwrap();
    app.create_card(&a, NewCard::new("new", "a").tagged(tag)).await.unwrap();
    app.create_card(&a, NewCard::new("other", "a").tagged("chem"))
        .await
        .unwrap();
    assert_eq!(app.recall(&a, tag).await.unwrap(), None);
    let three_days_ago = crate::now() - 3 * 86_400;
    sqlx::query("UPDATE cards SET state = 2, stability = 10.0, last_review = ? WHERE id = ?")
        .bind(three_days_ago)
        .bind(learned.id)
        .execute(&app.db)
        .await
        .unwrap();
    let recall = app.recall(&a, tag).await.unwrap().unwrap();
    let stats = app.stats(&a, Some(tag)).await.unwrap();
    assert!((recall - stats.average_retrievability.unwrap()).abs() < 1e-9);
    assert!(recall > 0.5 && recall < 1.0, "{recall}");
}

#[tokio::test]
async fn a_tag_and_the_tags_under_it_and_nothing_else() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    for tag in ["bio", "bio/cells", "bio-x", "biology", "bio/cells/atp"] {
        app.create_card(&a, NewCard::new("q", "a").tagged(tag)).await.unwrap();
    }
    let under: Vec<String> = app
        .tags_under(&a, "bio")
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.tag)
        .collect();
    assert_eq!(under, ["bio", "bio/cells", "bio/cells/atp"]);
    assert_eq!(app.tags(&a).await.unwrap().len(), 5);
}
