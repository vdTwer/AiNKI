//! The forms that set how questions are asked: on the question, on a
//! namespace, on a doc, and the aim and steps new questions start with in
//! Settings.

use super::*;

fn get(path: &str, cookie: &str) -> Request<Body> {
    Request::get(path)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn a_question_page_sets_how_it_is_asked() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let deck = app.create_deck(&a, "Facts", "").await.unwrap();
    let c = app.create_card(&a, deck.id, NewCard::new("q", "a")).await.unwrap();
    let page =
        text(send(&app, get(&format!("/cards/{}", c.id), &cookie)).await).await;
    assert!(
        page.contains("How it&#39;s asked") || page.contains("How it's asked")
    );
    assert!(page.contains(&format!("action=\"/cards/{}/settings\"", c.id)));

    let path = format!("/cards/{}/settings", c.id);
    let res = submit(
        &app,
        &cookie,
        &path,
        "aim=95&exam_date=2030-01-31&time_limit=30&typed_answers=1",
    )
    .await;
    assert_eq!(location(&res), format!("/cards/{}", c.id));
    assert_eq!(flash(&res), "Saved.");
    let got = app.card(&a, c.id).await.unwrap();
    assert!((got.desired_retention - 0.95).abs() < 1e-9);
    assert_eq!(
        got.exam_date.map(|d| d.to_string()).as_deref(),
        Some("2030-01-31")
    );
    assert_eq!((got.time_limit, got.typed_answers), (30, true));

    // For one question, an empty exam date clears it.
    submit(
        &app,
        &cookie,
        &path,
        "aim=95&exam_date=&time_limit=30&typed_answers=1",
    )
    .await;
    assert_eq!(app.card(&a, c.id).await.unwrap().exam_date, None);

    // A broken value goes back with the reason, and nothing changes.
    let res = submit(&app, &cookie, &path, "aim=40").await;
    assert_eq!(location(&res), format!("/cards/{}", c.id));
    assert!(flash(&res).contains("between 70% and 99%"), "{}", flash(&res));
    let res = submit(&app, &cookie, &path, "exam_date=soon").await;
    assert!(flash(&res).contains("2026-12-31"), "{}", flash(&res));
    let got = app.card(&a, c.id).await.unwrap();
    assert!((got.desired_retention - 0.95).abs() < 1e-9);
}

#[tokio::test]
async fn a_namespace_sets_all_its_questions_and_keeps_what_is_left_alone() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let deck = app.create_deck(&a, "Spanish", "").await.unwrap();
    let mut ids = vec![];
    for f in ["uno", "dos"] {
        ids.push(
            app.create_card(&a, deck.id, NewCard::new(f, "x"))
                .await
                .unwrap()
                .id,
        );
    }
    app.set_question_settings(
        &a,
        &Questions::These(vec![ids[0]]),
        &QuestionSettings { time_limit: Some(20), ..Default::default() },
    )
    .await
    .unwrap();
    let edit = text(
        send(&app, get(&format!("/decks/{}/edit", deck.id), &cookie)).await,
    )
    .await;
    assert!(edit.contains("Set for all 2 questions"), "{edit}");

    // "As each is" sends nothing: the time limit stays each question's.
    let res = submit(
        &app,
        &cookie,
        &format!("/decks/{}/settings", deck.id),
        "aim=85&exam_date=2030-06-01&time_limit=&typed_answers=",
    )
    .await;
    assert_eq!(location(&res), format!("/decks/{}/edit#settings", deck.id));
    assert_eq!(flash(&res), "Saved for 2 questions.");
    let one = app.card(&a, ids[0]).await.unwrap();
    let two = app.card(&a, ids[1]).await.unwrap();
    assert_eq!((one.time_limit, two.time_limit), (20, 0));
    for c in [&one, &two] {
        assert!((c.desired_retention - 0.85).abs() < 1e-9);
        assert!(c.exam_date.is_some());
    }

    // An empty exam date keeps each one's; "No exam date" clears them.
    submit(
        &app,
        &cookie,
        &format!("/decks/{}/settings", deck.id),
        "exam_date=",
    )
    .await;
    assert!(app.card(&a, ids[0]).await.unwrap().exam_date.is_some());
    submit(&app, &cookie, &format!("/decks/{}/settings", deck.id), "no_exam=1")
        .await;
    assert!(app.card(&a, ids[0]).await.unwrap().exam_date.is_none());
}

#[tokio::test]
async fn a_doc_sets_the_questions_written_in_it() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let deck = app.create_deck(&a, "Biology", "").await.unwrap();
    let doc = app
        .create_doc(
            &a,
            deck.id,
            "Leaves",
            "> [!question] Green?\n> Chlorophyll.",
        )
        .await
        .unwrap();
    let page =
        text(send(&app, get(&format!("/docs/{}", doc.id), &cookie)).await)
            .await;
    assert!(page.contains(&format!("action=\"/docs/{}/settings\"", doc.id)));
    let res = submit(
        &app,
        &cookie,
        &format!("/docs/{}/settings", doc.id),
        "typed_answers=1",
    )
    .await;
    assert_eq!(location(&res), format!("/docs/{}", doc.id));
    assert_eq!(flash(&res), "Saved.");
    let typed: Vec<bool> =
        sqlx::query_scalar("SELECT typed_answers FROM cards WHERE doc_id = ?")
            .bind(doc.id)
            .fetch_all(&app.db)
            .await
            .unwrap();
    assert_eq!(typed, [true]);
}

#[tokio::test]
async fn settings_set_the_aim_and_steps_new_questions_start_with() {
    let app = app().await;
    user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let page = text(send(&app, get("/settings", &cookie)).await).await;
    assert!(page.contains("Recall aim for new questions"));
    assert!(page.contains("href=\"/settings/costs\""));
    for days in ["", "?days=90", "?days=365"] {
        let res =
            send(&app, get(&format!("/settings/costs{days}"), &cookie)).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(text(res).await.contains("aria-label=\"What each aim costs\""));
    }
    assert!(!page.contains("/presets"), "presets are gone");

    let res = submit(
        &app,
        &cookie,
        "/settings/learning",
        "aim=85&learning_steps=5m+20m&relearning_steps=15m",
    )
    .await;
    assert_eq!(location(&res), "/settings#remembering");
    assert_eq!(flash(&res), "Settings saved.");
    let u = app.find_user("kolja").await.unwrap();
    assert!((u.desired_retention - 0.85).abs() < 1e-9);
    assert_eq!(
        (u.learning_steps.as_str(), u.relearning_steps.as_str()),
        ("5m 20m", "15m")
    );

    let res = submit(
        &app,
        &cookie,
        "/settings/learning",
        "aim=85&learning_steps=soon&relearning_steps=15m",
    )
    .await;
    assert_eq!(location(&res), "/settings#remembering");
    assert_ne!(flash(&res), "Settings saved.");
    assert_eq!(app.find_user("kolja").await.unwrap().learning_steps, "5m 20m");

    // The old presets pages are gone.
    let res = send(&app, get("/presets", &cookie)).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}
