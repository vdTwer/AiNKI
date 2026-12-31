//! Tags on the website: a question, open question, doc or import carries
//! the tags written with it, and a question's own page changes them.

use super::*;

fn get(path: &str, cookie: &str) -> Request<Body> {
    Request::get(path)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn questions_docs_and_imports_carry_the_tags_written_with_them() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;

    // Add has a tags field and nothing about namespaces.
    let add = text(send(&app, get("/cards/new", &cookie)).await).await;
    assert!(add.contains(r#"name="tags""#), "{add}");
    assert!(!add.contains("amespace"), "{add}");

    let res = submit_multipart(
        &app,
        &cookie,
        "/cards/new",
        &[
            ("tags", "Languages/Spanish verbs"),
            ("front", "el perro"),
            ("back", "the dog"),
        ],
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(flash(&res), "Question added.");
    let (cards, _) = app.list_cards(&a, &CardFilter::default()).await.unwrap();
    assert_eq!(cards[0].tags, ["languages/spanish", "verbs"]);
    // The next question starts with no tags.
    let add = text(send(&app, get(location(&res), &cookie)).await).await;
    assert!(add.contains(r#"name="tags" value="""#), "{add}");
    // Its tags are offered for completion.
    assert!(add.contains(r#"<option value="languages/spanish">"#), "{add}");

    // An open question keeps its tags too.
    let res = submit_multipart(
        &app,
        &cookie,
        "/cards/new",
        &[("tags", "verbs"), ("front", "¿Qué es ser?"), ("back", "")],
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let offers = app.offers(&a).await.unwrap();
    assert_eq!(offers.len(), 1);
    assert_eq!(offers[0].question.tags, ["verbs"]);

    // A tag that can't be one is said, and nothing is added.
    let res = submit_multipart(
        &app,
        &cookie,
        "/cards/new",
        &[("tags", &"x".repeat(201)), ("front", "f"), ("back", "b")],
    )
    .await;
    assert_ne!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        app.list_cards(&a, &CardFilter::default()).await.unwrap().0.len(),
        1
    );

    // A CSV import tags every question.
    let res = submit_multipart(
        &app,
        &cookie,
        "/import",
        &[("kind", "csv"), ("tags", "chemistry"), ("text", "H2O,water")],
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let (chem, _) = app
        .list_cards(
            &a,
            &CardFilter { tag: Some("chemistry".into()), ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(chem.len(), 1);

    // The tag page lists what carries it, and the tags nested under it.
    let page = text(send(&app, get("/tags/languages", &cookie)).await).await;
    assert!(page.contains("el perro"), "{page}");
    assert!(page.contains("/tags/languages/spanish"), "{page}");
}

#[tokio::test]
async fn a_question_page_sets_its_own_tags() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let card = app
        .create_card(&a, NewCard::new("el gato", "the cat").tagged("spanish"))
        .await
        .unwrap();

    let page =
        text(send(&app, get(&format!("/cards/{}", card.id), &cookie)).await)
            .await;
    assert!(
        page.contains(&format!(r#"action="/cards/{}/tags""#, card.id)),
        "{page}"
    );
    let res = submit(
        &app,
        &cookie,
        &format!("/cards/{}/tags", card.id),
        "tags=animals+spanish",
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(flash(&res), "Tags saved.");
    assert_eq!(
        app.card_tags(&a, card.id).await.unwrap(),
        ["animals", "spanish"]
    );
    // Empty takes them all off.
    submit(&app, &cookie, &format!("/cards/{}/tags", card.id), "tags=").await;
    assert_eq!(app.card_tags(&a, card.id).await.unwrap(), Vec::<String>::new());

    // Someone else can't tag it.
    user(&app, "mira").await;
    let other = login_cookie(&app, "mira").await;
    let res =
        submit(&app, &other, &format!("/cards/{}/tags", card.id), "tags=mine")
            .await;
    assert!(
        app.card_tags(&a, card.id).await.unwrap().is_empty(),
        "{:?}",
        res.status()
    );
}

#[tokio::test]
async fn a_tag_page_pauses_renames_and_removes_its_tag() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let card = app
        .create_card(&a, NewCard::new("el gato", "the cat").tagged("spanish"))
        .await
        .unwrap();

    let res = submit(&app, &cookie, "/tag/pause", "tag=spanish").await;
    assert_eq!(location(&res), "/tags/spanish");
    assert_eq!(app.paused_tags(&a).await.unwrap(), ["spanish"]);
    submit(&app, &cookie, "/tag/resume", "tag=spanish").await;
    assert_eq!(app.paused_tags(&a).await.unwrap(), Vec::<String>::new());

    let res = submit(
        &app,
        &cookie,
        "/tag/rename",
        "tag=spanish&to=languages%2Fspanish",
    )
    .await;
    assert_eq!(location(&res), "/tags/languages/spanish");
    assert_eq!(
        app.card_tags(&a, card.id).await.unwrap(),
        ["languages/spanish"]
    );

    let res =
        submit(&app, &cookie, "/tag/remove", "tag=languages%2Fspanish").await;
    assert_eq!(flash(&res), "Tag removed from 1 item.");
    assert_eq!(app.card_tags(&a, card.id).await.unwrap(), Vec::<String>::new());
    // Removing a tag never deletes the question.
    app.card(&a, card.id).await.unwrap();
}

#[tokio::test]
async fn a_tag_page_shows_and_saves_its_description() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    app.create_card(&a, NewCard::new("el gato", "the cat").tagged("spanish"))
        .await
        .unwrap();
    let res = submit(
        &app,
        &cookie,
        "/tag/describe",
        "tag=spanish&description=Golden+questions%3A%0A-+How+do+I+order+food%3F",
    )
    .await;
    assert_eq!(location(&res), "/tags/spanish");
    assert_eq!(flash(&res), "Description saved.");
    let page = text(send(&app, get("/tags/spanish", &cookie)).await).await;
    assert!(page.contains("<li>How do I order food?</li>"), "{page}");
    assert!(
        page.contains(">Golden questions:\n- How do I order food?</textarea>"),
        "{page}"
    );
    // Too long goes back with the reason.
    let long = format!("tag=spanish&description={}", "x".repeat(2_001));
    let res = submit(&app, &cookie, "/tag/describe", &long).await;
    assert_eq!(location(&res), "/tags/spanish#more");
}
