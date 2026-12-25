//! Every page of the website as a browser would ask for it: what loads,
//! what stays private, and what the server answers for nothing.

use super::*;

fn get(path: &str, cookie: &str) -> Request<Body> {
    Request::get(path)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

/// The visible text of a page's `<main>`, tags and scripts left out.
fn main_text(html: &str) -> String {
    let main = html
        .split_once("<main")
        .and_then(|(_, rest)| rest.split_once("</main>"))
        .map_or("", |(inside, _)| inside);
    let mut text = String::new();
    let mut rest = main;
    while let Some((before, after)) = rest.split_once('<') {
        text += before;
        text.push(' ');
        let skip = ["script", "style"]
            .into_iter()
            .find(|t| after.starts_with(t))
            .map_or_else(|| ">".to_string(), |t| format!("</{t}>"));
        rest = after.split_once(skip.as_str()).map_or("", |(_, r)| r);
    }
    text + rest
}

/// Same-site links on a page, without their #fragments.
fn links(html: &str) -> Vec<String> {
    html.split("href=\"")
        .skip(1)
        .filter_map(|s| s.split_once('"').map(|(h, _)| h))
        .filter(|h| h.starts_with('/') && !h.starts_with("//"))
        .map(|h| h.split('#').next().unwrap_or_default().replace("&amp;", "&"))
        .filter(|h| !h.is_empty())
        .collect()
}

/// A tag with history, a cloze, a leech and a second tag.
async fn well_used(app: &App, a: &Access) -> (&'static str, Vec<i64>) {
    let deck = "languages/spanish";
    let mut ids = vec![];
    for (f, b) in [
        ("el perro", "the dog"),
        ("el gato", "the cat"),
        ("la casa", "the house"),
        ("Three verbs", "- {{ser}}\n- {{estar}}\n- {{ir}}"),
    ] {
        ids.push(
            app.create_card(a, NewCard::new(f, b).tagged(deck))
                .await
                .unwrap()
                .id,
        );
    }
    let other = "history";
    app.create_card(a, NewCard::new("Hastings", "1066").tagged(other))
        .await
        .unwrap();
    // Docs that link each other, to one not made yet, and tagged.
    app.create_doc(a, "Verbs", "---\ntags: [grammar]\n---\n# Ser\n\nSee [[1066]], [[Nouns]] and [[#Ser]]. #spanish", &tags(deck))
        .await
        .unwrap();
    app.create_doc(a, "1066", "Back to [[Verbs]].", &tags(other))
        .await
        .unwrap();
    for (i, id) in ids.iter().take(3).enumerate() {
        let mut d = 40;
        while d > 0 {
            sqlx::query(
                "INSERT INTO review_log (user_id, card_id, rating, reviewed_at, state_before,
                   elapsed_days, scheduled_secs, source) VALUES (?, ?, ?, ?, 2, 3, 259200, 'web')",
            )
            .bind(a.user_id())
            .bind(id)
            .bind(if d % 4 == 0 { 1 } else { 3 })
            .bind(now() - d * 86_400)
            .execute(&app.db)
            .await
            .unwrap();
            d -= 3 + i64::try_from(i).unwrap();
        }
    }
    sqlx::query(
        "UPDATE cards SET state = 2, stability = 3, difficulty = 8, lapses = 6, reps = 12,
           last_review = ?, due = ? WHERE id = ?",
    )
    .bind(now() - 86_400)
    .bind(now() + 86_400)
    .bind(ids[0])
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE users SET created_at = created_at - 30 * 86400 WHERE id = ?",
    )
    .bind(a.user_id())
    .execute(&app.db)
    .await
    .unwrap();
    (deck, ids)
}

/// Walk the pages from `start`, following links, and list what is wrong.
async fn walk(
    app: &Arc<App>,
    cookie: &str,
    start: &[String],
) -> (usize, Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    let mut queue: std::collections::VecDeque<String> =
        start.iter().cloned().collect();
    let mut problems = vec![];
    while let Some(path) = queue.pop_front() {
        if !seen.insert(path.clone()) || path.starts_with("/logout") {
            continue;
        }
        let res = send(app, get(&path, cookie)).await;
        let status = res.status();
        if status.is_client_error() || status.is_server_error() {
            problems.push(format!("{path}: {status}"));
            continue;
        }
        let html = res.headers().get(header::CONTENT_TYPE).is_some_and(|t| {
            t.to_str().unwrap_or_default().starts_with("text/html")
        });
        if !html || status != StatusCode::OK {
            continue;
        }
        let page = text(res).await;
        let shown = main_text(&page);
        for bad in ["NaN", "undefined", "Infinity", "[object Object]", "::"] {
            if shown.contains(bad) {
                problems.push(format!("{path}: shows \"{bad}\""));
            }
        }
        if seen.len() + queue.len() < 150 {
            queue
                .extend(links(&page).into_iter().filter(|l| !seen.contains(l)));
        }
    }
    (seen.len(), problems)
}

#[tokio::test]
async fn every_page_of_a_well_used_account_answers() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let (tag, ids) = well_used(&app, &a).await;
    let cookie = login_cookie(&app, "kolja").await;
    let start: Vec<String> = [
        "/".into(),
        "/study".into(),
        format!("/tags/{tag}"),
        "/tags/languages".into(),
        format!("/study?tag={}", crate::web::urlenc(tag)),
        "/library".into(),
        "/library/open".into(),
        format!("/cards/{}", ids[1]),
        format!("/cards/{}", ids[3]),
        format!("/cards/{}/split", ids[3]),
        format!("/stats?tag={}", crate::web::urlenc(tag)),
        "/cards/new".into(),
        "/docs/new".into(),
        "/import".into(),
        "/stats".into(),
        "/settings".into(),
        "/attention".into(),
        "/invites".into(),
        "/access".into(),
        "/find".into(),
    ]
    .into();
    let (walked, problems) = walk(&app, &cookie, &start).await;
    assert_eq!(problems, Vec::<String>::new());
    assert!(walked > start.len(), "links lead further than the start");
}

#[tokio::test]
async fn a_brand_new_account_has_nothing_to_divide_by_zero() {
    let app = app().await;
    user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let start = ["/", "/stats", "/settings", "/study"].map(String::from);
    let (_, problems) = walk(&app, &cookie, &start).await;
    assert_eq!(problems, Vec::<String>::new());
}

#[tokio::test]
async fn other_peoples_tags_and_questions_stay_out_of_reach() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "private";
    let card = app
        .create_card(&a, NewCard::new("secret", "diary").tagged(deck))
        .await
        .unwrap();
    user(&app, "intruder").await;
    let intruder = login_cookie(&app, "intruder").await;
    for path in
        [format!("/cards/{}", card.id), format!("/cards/{}?edit=1", card.id)]
    {
        let res = send(&app, get(&path, &intruder)).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        assert!(!text(res).await.contains("diary"), "{path}");
    }
    // A tag is only a word: the same one shows the intruder only their own.
    for path in [
        format!("/tags/{deck}"),
        format!("/tag/export.csv?tag={deck}"),
        format!("/study?tag={deck}"),
        format!("/stats?tag={deck}"),
    ] {
        let res = send(&app, get(&path, &intruder)).await;
        assert!(!text(res).await.contains("diary"), "{path}");
    }
    for path in [
        format!("/cards/{}/delete", card.id),
        format!("/cards/{}/suspend", card.id),
        format!("/cards/{}/tags", card.id),
    ] {
        let res = submit(&app, &intruder, &path, "").await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let card = app.card(&a, card.id).await.unwrap();
    assert!(!card.suspended);
}

#[tokio::test]
async fn an_answer_sent_twice_counts_once() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "spanish";
    let card = app
        .create_card(&a, NewCard::new("el perro", "the dog").tagged(deck))
        .await
        .unwrap();
    app.look_card(&a, card.id, None).await.unwrap();
    let cookie = login_cookie(&app, "kolja").await;
    // Two tabs showed the same card; both send their answer.
    let body = format!("card={}&reps=0&rating=3", card.id);
    for _ in 0..2 {
        let res = submit(&app, &cookie, "/study/answer", &body).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&res), "/study");
    }
    let n: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM review_log WHERE card_id = ?")
            .bind(card.id)
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn static_files_are_cached_for_good_and_versioned_by_content() {
    let app = app().await;
    user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let page = text(send(&app, get("/", &cookie)).await).await;
    let assets: Vec<String> = page
        .split(['"', '\''])
        .filter(|s| s.starts_with('/') && s.contains("?v="))
        .map(|s| s.replace("&amp;", "&"))
        .collect();
    assert_eq!(assets.len(), 3, "{assets:?}");
    for asset in assets {
        let hash = asset.split_once("?v=").map_or("", |(_, v)| v);
        assert!(
            hash.len() >= 6 && hash.chars().all(|c| c.is_ascii_hexdigit()),
            "{asset}"
        );
        let res =
            send(&app, Request::get(&asset).body(Body::empty()).unwrap()).await;
        assert_eq!(res.status(), StatusCode::OK, "{asset}");
        assert!(
            res.headers()[header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .contains("immutable"),
            "{asset}"
        );
    }
}

#[tokio::test]
async fn an_unknown_address_gets_a_plain_404_page() {
    let app = app().await;
    user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let res = send(&app, get("/no-such-page", &cookie)).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let page = text(res).await;
    assert!(page.contains("Nothing here."));
    assert!(page.contains(r#"href="/""#));
}
