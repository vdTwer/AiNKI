//! Speed budgets for a heavy user: 20,000 cards in five decks and 150,000
//! answers spread over a year, the size of a few years of daily study.
//!
//! Run with `cargo test --release perf -- --ignored --nocapture`. CI runs it
//! in release mode; debug builds are ten times slower and not measured.
//!
//! Budgets are counted in yardsticks, not milliseconds: a yardstick is how
//! long this machine takes for a fixed piece of database work that depends on
//! nothing in the app. GitHub's runners differ in speed by up to two times,
//! and every page moves with them, so a page is judged against the machine
//! it runs on. A slow runner no longer fails a fast page, and a page that
//! really gets slower fails on every runner.

use super::*;

const CARDS: i64 = 20_000;
const REVIEWS: i64 = 150_000;
const DECKS: usize = 5;

/// Each page and the most yardsticks its median may take. On 2026-11-30,
/// after that day's fixes, a cloud machine measured Home 7, Stats 10.5,
/// study 1.3, a deck 2.2, quick find 2.9, attention 2.3 and settings 1.3
/// (Home and Stats were 13 and 20 before). The budgets leave about 1.7
/// times that, and on the slowest runner none is looser than the old
/// budgets in milliseconds; on faster runners all are tighter. A page that
/// starts to scale with the answers again fails here.
const BUDGETS: [(&str, f64); 8] = [
    ("/", 12.0),
    ("/stats", 18.0),
    ("/study", 2.5),
    ("/decks/DECK", 4.0),
    ("/find?q=front+number+1999", 5.0),
    ("/attention", 4.0),
    ("/settings", 2.5),
    ("/presets", 1.0),
];

/// Runs of each page; the first warms up and is left out.
const RUNS: usize = 6;

/// The yardstick in milliseconds: a scan of a table of its own, much like
/// the reads the pages make, best of seven, since a busy moment can only
/// make it slower. It shares no schema with the app.
async fn yardstick(db: &sqlx::SqlitePool) -> f64 {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS yardstick AS
         WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i + 1 < 150000)
         SELECT i AS id, i % 20000 AS card, i % 5 AS deck, 1 + i % 3 AS rating, 6000 + i % 100 AS ms FROM n",
    )
    .execute(db)
    .await
    .unwrap();
    let mut best = f64::INFINITY;
    for _ in 0..7 {
        let t = std::time::Instant::now();
        let (rows, cards): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COUNT(DISTINCT card) FROM yardstick WHERE rating > 1 AND ms > 0",
        )
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!((rows, cards), (100_000, 20_000));
        best = best.min(t.elapsed().as_secs_f64() * 1000.0);
    }
    best
}

fn median(times: &mut [f64]) -> f64 {
    times.sort_unstable_by(f64::total_cmp);
    times[times.len() / 2]
}

/// The page's median in yardsticks, and whether that is within `budget`.
fn judge(median_ms: f64, yardstick_ms: f64, budget: f64) -> (f64, bool) {
    let sticks = median_ms / yardstick_ms;
    (sticks, sticks <= budget)
}

#[test]
fn the_median_ignores_one_slow_run() {
    assert!((median(&mut [12.0, 10.0, 90.0, 11.0, 10.5]) - 11.0).abs() < 1e-9);
}

#[test]
fn a_slower_machine_does_not_fail_the_same_page() {
    // The same page on a fast and on a twice-as-slow runner.
    assert!(judge(150.0, 10.0, 18.0).1);
    assert!(judge(300.0, 20.0, 18.0).1);
}

#[test]
fn a_page_twice_as_slow_fails_on_any_machine() {
    for yardstick in [15.0, 20.0, 40.0] {
        let page = 10.0 * yardstick;
        assert!(judge(page, yardstick, 18.0).1);
        assert!(!judge(2.0 * page, yardstick, 18.0).1);
    }
}

async fn seed(app: &App, a: &Access) -> i64 {
    let mut decks = Vec::with_capacity(DECKS);
    for n in 0..DECKS {
        decks.push(
            app.create_deck(a, &format!("Big::Deck {n}"), "", None)
                .await
                .unwrap()
                .id,
        );
    }
    let decks_json = serde_json::to_string(&decks).unwrap();
    // Every seventh card has lapsed, a few are due now, most are due later.
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i + 1 < ?)
         INSERT INTO cards (user_id, deck_id, front, back, state, stability, difficulty, due, last_review,
             reps, lapses, position, created_at, updated_at)
         SELECT ?, json_extract(?, '$[' || (i % ?) || ']'), 'front number ' || i, 'back', 2, 20.0, 5.0,
             ? + (i % 30 - 3) * 86400, ? - 86400, 5, CASE WHEN i % 7 = 0 THEN 2 + i % 5 ELSE 0 END, i, 0, 0
         FROM n",
    )
    .bind(CARDS)
    .bind(a.user_id())
    .bind(&decks_json)
    .bind(i64::try_from(DECKS).unwrap())
    .bind(now())
    .bind(now())
    .execute(&app.db)
    .await
    .unwrap();
    // Answers spread evenly over the last year, one in ten forgotten.
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i + 1 < ?)
         INSERT INTO review_log (user_id, card_id, deck_id, rating, reviewed_at, state_before, elapsed_days,
             scheduled_secs, duration_ms, source)
         SELECT ?, c.id, c.deck_id, CASE WHEN i % 10 = 0 THEN 1 ELSE 3 END, ? - i * (365 * 86400 / ?), 2, 5,
             432000, 6000, 'web'
         FROM n JOIN cards c ON c.id = (SELECT min(id) FROM cards WHERE user_id = ?) + i % ?",
    )
    .bind(REVIEWS)
    .bind(a.user_id())
    .bind(now() - 60)
    .bind(REVIEWS)
    .bind(a.user_id())
    .bind(CARDS)
    .execute(&app.db)
    .await
    .unwrap();
    // The server gathers planner statistics at startup; so does this test.
    sqlx::query("PRAGMA optimize=0x10002").execute(&app.db).await.unwrap();
    decks.first().copied().unwrap()
}

#[tokio::test]
#[ignore = "slow: seeds 150,000 answers; run in release mode"]
async fn pages_stay_fast_for_a_heavy_user() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = seed(&app, &a).await;
    let cookie = login_cookie(&app, "kolja").await;
    // Read before and after the pages, so a busy moment on either side
    // can't make the machine look slower than it is.
    let before = yardstick(&app.db).await;
    let mut medians = Vec::with_capacity(BUDGETS.len());
    for (page, budget) in BUDGETS {
        let path = page.replace("DECK", &deck.to_string());
        let mut times = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let req = Request::get(&path)
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap();
            let t = std::time::Instant::now();
            let res = send(&app, req).await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
            axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        medians.push((path, budget, median(&mut times[1..])));
    }
    let stick = before.min(yardstick(&app.db).await);
    println!("yardstick {stick:.1} ms");
    let mut over = Vec::new();
    for (path, budget, ms) in medians {
        let (sticks, ok) = judge(ms, stick, budget);
        println!(
            "{path:<32} {ms:>6.1} ms = {sticks:>5.2} yardsticks (budget {budget})"
        );
        if !ok {
            over.push(format!(
                "{path} took {sticks:.2} yardsticks ({ms:.0} ms), budget {budget}"
            ));
        }
    }
    if cfg!(debug_assertions) {
        println!("debug build: budgets not checked");
        return;
    }
    assert!(over.is_empty(), "over budget:\n{}", over.join("\n"));
}
