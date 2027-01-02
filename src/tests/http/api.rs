//! The REST API: create and read tagged questions with a Bearer token.

use super::*;
use serde_json::{Value, json};

/// Call the API. Returns the status and the JSON body (`Null` if empty).
async fn call(
    app: &Arc<App>,
    token: Option<&str>,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "cards.example.com");
    if let Some(t) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let req = match body {
        Some(b) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let res = send(app, req).await;
    let status = res.status();
    let body = text(res).await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

async fn token(app: &Arc<App>, a: &Access, write: bool) -> String {
    app.create_token(a.user_id(), "api", write, false, None).await.unwrap().1
}

#[tokio::test]
async fn create_and_read_tagged_questions() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = token(&app, &a, true).await;
    let t = Some(t.as_str());

    let (s, card) = call(
        &app,
        t,
        "POST",
        "/api/v1/cards",
        Some(json!({ "front": "Hund", "back": "dog", "tags": ["German/Animals"] })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{card}");
    assert_eq!(
        (card["front"].clone(), card["back"].clone(), card["tags"].clone()),
        (json!("Hund"), json!("dog"), json!(["german/animals"]))
    );
    let card_id = card["id"].as_i64().unwrap();

    let (s, multi) = call(
        &app,
        t,
        "POST",
        "/api/v1/cards",
        Some(
            json!({ "front": "Pets", "back": "- dog\n- cat", "multi": "list" }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    // The older way to ask for a multicard marks the list: a cloze.
    assert_eq!(multi["back"], "- {{dog}}\n- {{cat}}");
    assert_eq!(multi["cloze"], true);
    assert_eq!(multi["items"].as_array().unwrap().len(), 2);
    assert_eq!(multi["tags"], json!([]));

    let (s, tags) = call(&app, t, "GET", "/api/v1/tags", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(tags[0]["tag"], "german/animals");
    assert_eq!(tags[0]["questions"], 1);

    // A tag finds the questions nested under it too.
    let (s, list) =
        call(&app, t, "GET", "/api/v1/cards?tag=german&limit=5", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list["total"], 1);
    assert_eq!(list["cards"][0]["id"], card_id);
    let (_, all) = call(&app, t, "GET", "/api/v1/cards?limit=1", None).await;
    assert_eq!(all["total"], 2);
    assert_eq!(all["cards"].as_array().unwrap().len(), 1);

    let (s, got) =
        call(&app, t, "GET", &format!("/api/v1/cards/{card_id}"), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(got["back"], "dog");
}

#[tokio::test]
async fn decks_are_gone_and_say_where_to_go() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = token(&app, &a, true).await;
    for (method, path) in [
        ("GET", "/api/v1/decks"),
        ("POST", "/api/v1/decks"),
        ("GET", "/api/v1/decks/3"),
        ("POST", "/api/v1/decks/3/cards"),
    ] {
        let (s, e) = call(&app, Some(&t), method, path, None).await;
        assert_eq!(s, StatusCode::GONE, "{method} {path}");
        assert!(e["error"].as_str().unwrap().contains("/api/v1/tags"), "{e}");
    }
}

#[tokio::test]
async fn errors_map_to_statuses() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let b = user(&app, "anna").await;
    let card = app
        .create_card(&a, NewCard::new("Hund", "dog").tagged("german"))
        .await
        .unwrap();
    let w = token(&app, &a, true).await;
    let w = Some(w.as_str());
    let ro = token(&app, &a, false).await;
    let ro = Some(ro.as_str());
    let anna = token(&app, &b, true).await;
    let anna = Some(anna.as_str());

    // No or a wrong token.
    assert_eq!(
        call(&app, None, "GET", "/api/v1/tags", None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, Some("ainki_nope"), "GET", "/api/v1/tags", None).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Someone else's things don't exist.
    assert_eq!(
        call(&app, anna, "GET", "/api/v1/tags", None).await.1,
        json!([])
    );
    assert_eq!(
        call(&app, anna, "GET", "/api/v1/cards?tag=german", None).await.1["total"],
        0
    );
    assert_eq!(
        call(&app, anna, "GET", &format!("/api/v1/cards/{}", card.id), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    // A read-only token may look, not write.
    assert_eq!(
        call(&app, ro, "GET", "/api/v1/tags", None).await.0,
        StatusCode::OK
    );
    let (s, e) = call(
        &app,
        ro,
        "POST",
        "/api/v1/cards",
        Some(json!({ "front": "a", "back": "b" })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(e["error"].as_str().unwrap().contains("forbidden"), "{e}");

    // Bad input.
    let (s, _) =
        call(&app, w, "POST", "/api/v1/cards", Some(json!({ "back": "b" })))
            .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let (s, e) = call(
        &app,
        w,
        "POST",
        "/api/v1/cards",
        Some(json!({ "front": "a", "back": "b", "tags": ["x".repeat(201)] })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    assert_eq!(
        call(&app, w, "GET", "/api/v1/cards/nope", None).await.0,
        StatusCode::BAD_REQUEST
    );
}

/// Send raw bytes, as the browser extension does with a picture.
async fn upload(
    app: &Arc<App>,
    token: &str,
    bytes: Vec<u8>,
) -> (StatusCode, Value) {
    let req = Request::post("/api/v1/images")
        .header(header::HOST, "cards.example.com")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "image/png")
        .body(Body::from(bytes))
        .unwrap();
    let res = send(app, req).await;
    let status = res.status();
    (status, serde_json::from_str(&text(res).await).unwrap_or(Value::Null))
}

#[tokio::test]
async fn images_upload_and_go_on_new_cards() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let w = token(&app, &a, true).await;
    let ro = token(&app, &a, false).await;

    let (s, img) = upload(&app, &w, tiny_png()).await;
    assert_eq!(s, StatusCode::CREATED, "{img}");
    assert_eq!(
        (img["width"].clone(), img["height"].clone()),
        (json!(4), json!(4))
    );
    let id = img["image_id"].as_str().unwrap().to_string();

    let (s, card) = call(
        &app,
        Some(&w),
        "POST",
        "/api/v1/cards",
        Some(json!({ "front": "", "back": "Robin", "front_image_id": id })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{card}");
    assert_eq!(card["front_image"], json!(id));

    let (s, card) = call(
        &app,
        Some(&w),
        "POST",
        "/api/v1/cards",
        Some(json!({ "front": "Which bird?", "back_image_id": id })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{card}");
    assert_eq!(card["back_image"], json!(id));

    // Photos are bigger than the API's usual 256 KB body limit.
    let noise = image::RgbImage::from_fn(700, 700, |x, y| {
        let v = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503))
            .to_le_bytes();
        image::Rgb([v[0], v[1], v[2]])
    });
    let mut big = Vec::new();
    noise
        .write_to(&mut std::io::Cursor::new(&mut big), image::ImageFormat::Png)
        .unwrap();
    assert!(big.len() > 1024 * 1024, "{}", big.len());
    assert_eq!(upload(&app, &w, big).await.0, StatusCode::CREATED);

    // Read-only tokens can't upload; junk is refused; ids must be real.
    assert_eq!(upload(&app, &ro, tiny_png()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        upload(&app, &w, b"not an image".to_vec()).await.0,
        StatusCode::BAD_REQUEST
    );
    let (s, _) = call(
        &app,
        Some(&w),
        "POST",
        "/api/v1/cards",
        Some(json!({ "front": "x", "back_image_id": "0123456789abcdef0123456789abcdef" })),
    )
    .await;
    assert!(s == StatusCode::NOT_FOUND || s == StatusCode::BAD_REQUEST, "{s}");
}

#[tokio::test]
async fn tasks_are_added_finished_and_skipped_with_a_reason() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = token(&app, &a, true).await;
    let (status, made) = call(
        &app,
        Some(&t),
        "POST",
        "/api/v1/tasks",
        Some(json!({ "title": "Send birthday wishes to Ana", "schedule": { "rule": "FREQ=YEARLY", "starts_on": "2027-03-14" } })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(made["schedule"]["words"], "Every year on 14 March");
    let (_, made) = call(
        &app,
        Some(&t),
        "POST",
        "/api/v1/tasks",
        Some(
            json!({ "title": "Stretch", "schedule": { "rule": "FREQ=DAILY" } }),
        ),
    )
    .await;
    let id = made["task_id"].as_i64().unwrap();
    let (_, open) =
        call(&app, Some(&t), "GET", "/api/v1/tasks?open=true", None).await;
    assert_eq!(open.as_array().unwrap().len(), 1);
    let (status, _) = call(
        &app,
        Some(&t),
        "POST",
        &format!("/api/v1/tasks/{id}/skip"),
        Some(json!({ "reason": "" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, skipped) = call(
        &app,
        Some(&t),
        "POST",
        &format!("/api/v1/tasks/{id}/skip"),
        Some(json!({ "reason": "Travelling" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(skipped["open_today"], false);
    let (status, _) =
        call(&app, Some(&t), "POST", &format!("/api/v1/tasks/{id}/done"), None)
            .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, all) = call(&app, Some(&t), "GET", "/api/v1/tasks", None).await;
    assert_eq!(all.as_array().unwrap().len(), 2);
    let (_, one) =
        call(&app, Some(&t), "GET", &format!("/api/v1/tasks/{id}"), None).await;
    assert_eq!(one["title"], "Stretch");
    // A read-only token reads, and changes nothing.
    let read = token(&app, &a, false).await;
    let (status, _) = call(
        &app,
        Some(&read),
        "POST",
        "/api/v1/tasks",
        Some(json!({ "title": "x", "schedule": { "after_days": 2 } })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}
