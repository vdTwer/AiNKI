//! Docs over HTTP: making one, saving as the editor does and as a plain
//! form does, and who may see them.

use super::*;

fn get(path: &str, cookie: &str) -> Request<Body> {
    Request::get(path)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

/// A save as the editor sends it.
async fn autosave(
    app: &Arc<App>,
    cookie: &str,
    id: i64,
    body: &str,
) -> axum::response::Response {
    let req = form(&format!("/docs/{id}"), "")
        .header(header::ORIGIN, "https://cards.example.com")
        .header(header::COOKIE, cookie)
        .header("x-ainki-autosave", "1")
        .body(Body::from(body.to_string()))
        .unwrap();
    send(app, req).await
}

#[tokio::test]
async fn a_doc_is_made_written_and_saved() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let cookie = login_cookie(&app, "kolja").await;

    let res = submit(
        &app,
        &cookie,
        "/docs/new",
        &format!("deck_id={}&title=Cells", deck.id),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let at = location(&res).to_string();
    let id: i64 = at.trim_start_matches("/docs/").parse().unwrap();

    // The editor saves as you write: 204, nothing else to send.
    let body = format!(
        "title=Cells&deck_id={}&body={}",
        deck.id,
        urlencode("# Cells\n\nMade of [[Proteins]]. #bio")
    );
    let res = autosave(&app, &cookie, id, &body).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let page = text(send(&app, get(&at, &cookie)).await).await;
    assert!(page.contains(r#"<h1 id="h-cells">Cells</h1>"#), "{page}");
    assert!(page.contains(r#"class="doc-link new""#), "{page}");
    assert!(page.contains("/docs/new?deck="), "{page}");
    assert!(page.contains(r#"src="/editor.js?v="#), "{page}");
    assert!(page.contains(r#"id="doc-index""#), "{page}");

    // A link to a doc not made yet offers to make it; once made, it goes
    // there.
    let res = send(
        &app,
        get(&format!("/docs/new?deck={}&title=Proteins", deck.id), &cookie),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let made = app.create_doc(&a, deck.id, "Proteins", "").await.unwrap();
    let res = send(
        &app,
        get(&format!("/docs/new?deck={}&title=proteins", deck.id), &cookie),
    )
    .await;
    assert_eq!(location(&res), format!("/docs/{}", made.id));

    // A title the deck already has: the editor gets the reason as text.
    let res = autosave(
        &app,
        &cookie,
        made.id,
        &format!("title=cells&deck_id={}&body=", deck.id),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert!(text(res).await.contains("already has a doc"));

    // Without JavaScript the form saves and comes back to the doc; Windows
    // line breaks from the text box become plain ones.
    let res = submit(
        &app,
        &cookie,
        &at,
        &format!("title=Cells&deck_id={}&body=a%0D%0Ab", deck.id),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(flash(&res), "Saved.");
    assert_eq!(app.doc(&a, id).await.unwrap().body, "a\nb");

    // Lists by tag and the deck page show it.
    let tagged =
        format!("title=Cells&deck_id={}&body=b&tags=Bio+%23cells", deck.id);
    autosave(&app, &cookie, id, &tagged).await;
    assert_eq!(app.doc(&a, id).await.unwrap().tags, ["bio", "cells"]);
    let bad = format!("title=Cells&deck_id={}&body=b&tags=a%23b", deck.id);
    let res = autosave(&app, &cookie, id, &bad).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(text(res).await.contains("“a#b” isn't a tag"));
    let list = text(send(&app, get("/docs?tag=bio", &cookie)).await).await;
    assert!(list.contains(&format!("href=\"/docs/{id}\"")), "{list}");
    assert!(!list.contains(&format!("href=\"/docs/{}\"", made.id)), "{list}");
    let deck_page =
        text(send(&app, get(&format!("/decks/{}", deck.id), &cookie)).await)
            .await;
    assert!(deck_page.contains(&format!("href=\"/docs/{id}\"")));

    // The quick find knows docs by title and by tag.
    for q in ["cells", "bio"] {
        let found =
            text(send(&app, get(&format!("/find?q={q}"), &cookie)).await).await;
        assert!(
            found.contains(&format!("href=\"/docs/{id}\"")),
            "{q}: {found}"
        );
    }

    let res = submit(&app, &cookie, &format!("/docs/{id}/delete"), "").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert!(matches!(app.doc(&a, id).await, Err(AppError::NotFound)));
}

#[tokio::test]
async fn other_peoples_docs_stay_out_of_reach() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    user(&app, "mallory").await;
    let deck = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app.create_doc(&a, deck.id, "Secret", "mine").await.unwrap();
    let theirs = login_cookie(&app, "mallory").await;
    let res = send(&app, get(&format!("/docs/{}", doc.id), &theirs)).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res = autosave(
        &app,
        &theirs,
        doc.id,
        &format!("title=Stolen&deck_id={}&body=x", deck.id),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res =
        submit(&app, &theirs, &format!("/docs/{}/delete", doc.id), "").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    // Nor can a doc be made in someone else's deck.
    let res = submit(
        &app,
        &theirs,
        "/docs/new",
        &format!("deck_id={}&title=Mine", deck.id),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(app.doc(&a, doc.id).await.unwrap().body, "mine");
    let list = text(send(&app, get("/docs", &theirs)).await).await;
    assert!(!list.contains("Secret"));
}

#[tokio::test]
async fn the_editor_module_loads_under_the_policy() {
    let app = app().await;
    user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let res = send(&app, get("/docs", &cookie)).await;
    let csp = res.headers()["content-security-policy"].to_str().unwrap();
    assert!(csp.contains("script-src 'self' 'wasm-unsafe-eval';"), "{csp}");
    let res = send(&app, get("/core.wasm", &cookie)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CONTENT_TYPE], "application/wasm");
    let bytes =
        axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    assert_eq!(bytes.get(..4), Some(&b"\0asm"[..]));
}
