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
    let cookie = login_cookie(&app, "kolja").await;

    let res = submit(&app, &cookie, "/docs/new", "title=Cells").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let made_at = location(&res).to_string();
    let id: i64 = made_at
        .trim_start_matches("/docs/")
        .trim_end_matches("?new=1")
        .parse()
        .unwrap();
    let at = format!("/docs/{id}");
    let made = app.doc(&a, id).await.unwrap();
    assert_eq!((made.title.as_str(), made.tags.len()), ("Cells", 0));

    // The editor saves as you write: 204, nothing else to send.
    let body = format!(
        "title=Cells&body={}",
        urlencode("# Cells\n\nMade of [[Proteins]]. #bio")
    );
    let res = autosave(&app, &cookie, id, &body).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let page = text(send(&app, get(&at, &cookie)).await).await;
    assert!(page.contains(r#"<h1 id="h-cells">Cells</h1>"#), "{page}");
    assert!(page.contains(r#"class="doc-link new""#), "{page}");
    assert!(page.contains("/docs/new?title=Proteins"), "{page}");
    assert!(page.contains(r#"src="/editor.js?v="#), "{page}");
    assert!(page.contains(r#"id="doc-index""#), "{page}");
    assert!(page.contains(r#"value="Cells""#), "{page}");

    // A link to a doc not made yet makes it when clicked on this site;
    // from anywhere else it asks first. Once made, the link goes there.
    let proteins = "/docs/new?title=Proteins";
    let res = send(&app, get(proteins, &cookie)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let ask = text(res).await;
    assert!(
        ask.contains("Make this doc?") && ask.contains("Proteins"),
        "{ask}"
    );
    assert_eq!(app.doc_index(&a).await.unwrap().len(), 1);
    let ours = |path: &str| {
        Request::get(path)
            .header(header::COOKIE, &cookie)
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .unwrap()
    };
    let res = send(&app, ours(proteins)).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let index = app.doc_index(&a).await.unwrap();
    let made = index.iter().find(|e| e.title == "Proteins").unwrap().clone();
    assert_eq!(location(&res), format!("/docs/{}?new=1", made.id));
    // A made doc starts without tags: a link doesn't pass its doc's on.
    assert_eq!(app.doc(&a, made.id).await.unwrap().tags, Vec::<String>::new());
    // New doc alone: "Untitled", then "Untitled 2".
    send(&app, ours("/docs/new")).await;
    send(&app, ours("/docs/new")).await;
    let index = app.doc_index(&a).await.unwrap();
    let untitled: Vec<&str> = index
        .iter()
        .filter(|e| e.title.starts_with("Untitled"))
        .map(|e| e.title.as_str())
        .collect();
    assert_eq!(untitled, ["Untitled", "Untitled 2"]);
    // Any spelling of a title that exists opens it.
    let res = send(&app, get("/docs/new?title=proteins", &cookie)).await;
    assert_eq!(location(&res), format!("/docs/{}", made.id));

    // A title taken already: the editor gets the reason as text.
    let res = autosave(&app, &cookie, made.id, "title=cells&body=").await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(
        text(res).await,
        "You already have a doc called “Cells”; try “Cells 2”"
    );

    // Without JavaScript the form saves and comes back to the doc; Windows
    // line breaks from the text box become plain ones.
    let res = submit(&app, &cookie, &at, "title=Cells&body=a%0D%0Ab").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(flash(&res), "Saved.");
    assert_eq!(app.doc(&a, id).await.unwrap().body, "a\nb");

    // Lists by tag and the tag page show it.
    let tagged = "title=Cells&body=b&tags=Bio+%23cells";
    autosave(&app, &cookie, id, tagged).await;
    assert_eq!(app.doc(&a, id).await.unwrap().tags, ["bio", "cells"]);
    let bad = "title=Cells&body=b&tags=a%23b";
    let res = autosave(&app, &cookie, id, bad).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(text(res).await.contains("“a#b” isn't a tag"));
    // The old address of the list leads to Library.
    let moved = send(&app, get("/docs?tag=bio", &cookie)).await;
    assert_eq!(location(&moved), "/library?tag=bio");
    let list = text(send(&app, get("/library?tag=bio", &cookie)).await).await;
    assert!(list.contains(&format!("href=\"/docs/{id}\"")), "{list}");
    assert!(!list.contains(&format!("href=\"/docs/{}\"", made.id)), "{list}");
    let tag_page = text(send(&app, get("/tags/bio", &cookie)).await).await;
    assert!(tag_page.contains(&format!("href=\"/docs/{id}\"")), "{tag_page}");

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
    assert_eq!(location(&res), "/library");
    assert!(matches!(app.doc(&a, id).await, Err(AppError::NotFound)));
}

#[tokio::test]
async fn retagging_a_docs_questions_leaves_the_doc_alone() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let doc = app
        .create_doc(
            &a,
            "Leaves",
            "> [!question] Green?\n> Chlorophyll.\n\n> [!question] Red?\n> Anthocyanins.",
            &tags("biology"),
        )
        .await
        .unwrap();
    let cards = app.doc_cards(&a, doc.id).await.unwrap();
    // Its questions don't take the doc's tags.
    assert!(cards.iter().all(|c| c.tags.is_empty()));
    let res = submit(
        &app,
        &cookie,
        &format!("/docs/{}/retag", doc.id),
        "tags=plants+exam&how=add",
    )
    .await;
    assert_eq!(flash(&res), "Added to 2 questions.");
    for c in app.doc_cards(&a, doc.id).await.unwrap() {
        assert_eq!(c.tags, ["exam", "plants"]);
    }
    assert_eq!(app.doc(&a, doc.id).await.unwrap().tags, ["biology"]);
    let res = submit(
        &app,
        &cookie,
        &format!("/docs/{}/retag", doc.id),
        "tags=exam&how=remove",
    )
    .await;
    assert_eq!(flash(&res), "Taken off 2 questions.");
    for c in app.doc_cards(&a, doc.id).await.unwrap() {
        assert_eq!(c.tags, ["plants"]);
    }
}

#[tokio::test]
async fn questions_keep_their_markup_on_the_doc_page() {
    let app = app().await;
    user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let res = submit(&app, &cookie, "/docs/new", "title=Leaves").await;
    let at = location(&res).trim_end_matches("?new=1").to_string();
    let id: i64 = at.trim_start_matches("/docs/").parse().unwrap();
    let body = format!(
        "title=Leaves&body={}",
        urlencode(
            "> [!question] Green?\n> Chlorophyll.\n>\n> More.\n\n> [!question]- Red?\n> Anthocyanins.\n\n> [!question] Why?"
        )
    );
    autosave(&app, &cookie, id, &body).await;
    let page = text(send(&app, get(&at, &cookie)).await).await;
    // Without JavaScript too: a question folds, an open one says so.
    assert!(page.contains(r#"<details class="doc-q" open=""><summary class="doc-q-front"><span class="doc-q-fold"></span><p>Green?</p>"#), "{page}");
    assert!(
        page.contains(
            r#"</summary><div class="doc-q-back"><p>Chlorophyll.</p>"#
        ),
        "{page}"
    );
    assert!(page.contains(r#"<details class="doc-q"><summary class="doc-q-front"><span class="doc-q-fold"></span><p>Red?</p>"#), "{page}");
    assert!(
        page.contains(
            r#"<div class="doc-q open"><div class="doc-q-front"><p>Why?</p>"#
        ),
        "{page}"
    );
    assert!(
        page.contains(
            r#"</div><p class="doc-q-none">No answer yet.</p></div>"#
        ),
        "{page}"
    );
}

#[tokio::test]
async fn other_peoples_docs_stay_out_of_reach() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let m = user(&app, "mallory").await;
    let doc =
        app.create_doc(&a, "Secret", "mine", &tags("biology")).await.unwrap();
    let theirs = login_cookie(&app, "mallory").await;
    let res = send(&app, get(&format!("/docs/{}", doc.id), &theirs)).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res = autosave(&app, &theirs, doc.id, "title=Stolen&body=x").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res =
        submit(&app, &theirs, &format!("/docs/{}/delete", doc.id), "").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res = submit(
        &app,
        &theirs,
        &format!("/docs/{}/retag", doc.id),
        "tags=x&how=add",
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    // The same title and tag are theirs to use, apart from Kolja's.
    assert!(app.tags(&m).await.unwrap().is_empty());
    let res = submit(&app, &theirs, "/docs/new", "title=Secret").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let mine = app.doc_index(&m).await.unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].title, "Secret");
    assert_ne!(mine[0].id, doc.id);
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

#[tokio::test]
async fn an_answerless_card_is_an_open_question_answered_in_library() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;

    // Add with no answer: an open question, not a card.
    let res = submit_multipart(
        &app,
        &cookie,
        "/cards/new",
        &[("tags", "biology"), ("front", "What is a stoma?"), ("back", " ")],
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        flash(&res),
        "Open question added. It waits in Library until it has an answer."
    );
    assert_eq!(app.list_cards(&a, &CardFilter::default()).await.unwrap().1, 0);
    // Asked from Library too.
    let res =
        submit(&app, &cookie, "/library/open", "tags=biology&front=Why+red%3F")
            .await;
    assert_eq!(location(&res), "/library/open");
    let offers = app.offers(&a).await.unwrap();
    assert_eq!(offers.len(), 2);
    assert!(offers.iter().all(|o| o.question.tags == ["biology"]));

    let open = text(send(&app, get("/library/open", &cookie)).await).await;
    assert!(open.contains("What is a stoma?"), "{open}");
    assert!(open.contains("put it in a doc"), "{open}");
    let all = text(send(&app, get("/library", &cookie)).await).await;
    assert!(all.contains("2 open questions</a> in no doc."), "{all}");
    // Questions and docs are made from the top of Library, and from Add.
    assert!(
        all.contains(r#"<a href="/cards/new">New question</a><a href="/docs/new">New doc</a>"#),
        "{all}"
    );
    assert!(!all.contains("amespace"), "{all}");
    let add = text(send(&app, get("/cards/new", &cookie)).await).await;
    assert!(add.contains(r#"<a href="/docs/new">Doc</a>"#), "{add}");

    // Answered in place: a card; dropped: gone.
    let (stoma, red) = (offers[0].question.id, offers[1].question.id);
    let res = submit(
        &app,
        &cookie,
        &format!("/open/{stoma}/answer"),
        "back=A+pore.&back_to=%2Flibrary%2Fopen",
    )
    .await;
    assert_eq!(location(&res), "/library/open");
    assert_eq!(app.list_cards(&a, &CardFilter::default()).await.unwrap().1, 1);
    let res =
        submit(&app, &cookie, &format!("/open/{red}/answer"), "back=").await;
    assert_eq!(location(&res), format!("/library/open#q{red}"));
    assert_eq!(flash(&res), "Write the answer");
    // Elsewhere than this site, never.
    let res = submit(
        &app,
        &cookie,
        &format!("/open/{red}/drop"),
        "back=&back_to=%2F%2Fevil.example",
    )
    .await;
    assert_eq!(location(&res), "/library/open");
    assert_eq!(app.offers(&a).await.unwrap().len(), 0);
}

#[tokio::test]
async fn a_miss_shows_its_passage_and_the_way_into_the_doc() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "biology";
    let cookie = login_cookie(&app, "kolja").await;
    let doc = app
        .create_doc(&a, "Leaves", "## Color\n\nChlorophyll reflects green light.\n\n> [!question] Why are leaves green?\n> Chlorophyll.", &tags(deck))
        .await
        .unwrap();
    let card = app.doc_cards(&a, doc.id).await.unwrap().remove(0);
    // Due now, for its first test.
    sqlx::query("UPDATE cards SET due = 0 WHERE id = ?")
        .bind(card.id)
        .execute(&app.db)
        .await
        .unwrap();
    let body = format!("card={}&reps=0&t={}&rating=1", card.id, now() - 3);
    let res = submit(&app, &cookie, "/study/answer", &body).await;
    let at = location(&res).to_string();
    assert_eq!(at, format!("/study?missed={}", card.id));
    let page = text(send(&app, get(&at, &cookie)).await).await;
    assert!(page.contains("From Leaves / Color"), "{page}");
    assert!(page.contains("Chlorophyll reflects green light."), "{page}");
    let fix = format!("/docs/{}?card={}&amp;study=1", doc.id, card.id);
    assert!(page.contains(&fix), "{page}");
    assert!(page.contains("Back in 10 minutes"), "{page}");

    // The doc opens at the question's block, with the way back.
    let page = text(
        send(
            &app,
            get(&format!("/docs/{}?card={}&study=1", doc.id, card.id), &cookie),
        )
        .await,
    )
    .await;
    let end = app.doc(&a, doc.id).await.unwrap().body.encode_utf16().count();
    assert!(page.contains(&format!(r#"data-at="{end}""#)), "{page}");
    assert!(page.contains(r#"data-back="/study""#), "{page}");
    assert!(page.contains("Back to studying"), "{page}");

    // A good answer goes straight on.
    sqlx::query("UPDATE cards SET due = 0 WHERE id = ?")
        .bind(card.id)
        .execute(&app.db)
        .await
        .unwrap();
    let reps = app.card(&a, card.id).await.unwrap().reps;
    let body = format!("card={}&reps={reps}&t={}&rating=3", card.id, now() - 3);
    let res = submit(&app, &cookie, "/study/answer", &body).await;
    assert_eq!(location(&res), "/study");
}

#[tokio::test]
async fn all_done_offers_ready_open_questions() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "biology";
    let cookie = login_cookie(&app, "kolja").await;
    app.create_doc(&a, "Leaves", "> [!question] Green?\n> Chlorophyll.\n\n> [!question] Why red in autumn?", &tags(deck))
    .await
    .unwrap();
    sqlx::query(
        "UPDATE open_questions SET created_at = created_at - 3 * 86400",
    )
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query("UPDATE cards SET stability = 30.0")
        .execute(&app.db)
        .await
        .unwrap();
    let page = text(send(&app, get("/study", &cookie)).await).await;
    assert!(page.contains("All done."), "{page}");
    assert!(page.contains("Ready to answer"), "{page}");
    assert!(page.contains("Why red in autumn?"), "{page}");
    assert!(page.contains(r#"name="back_to" value="/study""#), "{page}");
}

#[tokio::test]
async fn a_docs_more_shows_what_you_remember() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "biology";
    let cookie = login_cookie(&app, "kolja").await;
    let doc = app
        .create_doc(&a, "Leaves", "> [!question] Green?\n> Chlorophyll.\n\n> [!question] Where?\n> In leaves.\n\n> [!question] Why red?", &tags(deck))
        .await
        .unwrap();
    let ids: Vec<i64> =
        app.doc_cards(&a, doc.id).await.unwrap().iter().map(|c| c.id).collect();
    sqlx::query(
        "UPDATE cards SET state = 2, stability = 40.0, difficulty = 5.0,
         last_review = ? WHERE id = ?",
    )
    .bind(now() - 86_400)
    .bind(ids[0])
    .execute(&app.db)
    .await
    .unwrap();
    let page =
        text(send(&app, get(&format!("/docs/{}", doc.id), &cookie)).await)
            .await;
    assert!(page.contains("What you remember"), "{page}");
    assert!(page.contains("One of two questions is solid."), "{page}");
    assert!(page.contains("solid, 40 days"), "{page}");
    assert!(page.contains("not tested yet"), "{page}");
    assert!(page.contains("Why red?"), "{page}");
}
