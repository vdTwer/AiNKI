//! Namespaces by path: nobody makes one on its own; it comes into being
//! where a question, an open question, a doc or an import is written.

use super::*;
use crate::service::namespace_path;

fn get(path: &str, cookie: &str) -> Request<Body> {
    Request::get(path)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

#[test]
fn a_path_is_stored_tidy() {
    assert_eq!(namespace_path(" Science :: Biology:: "), "Science::Biology");
    assert_eq!(namespace_path("::"), "");
    assert_eq!(namespace_path("Spanish"), "Spanish");
}

#[tokio::test]
async fn a_path_makes_its_namespace_once() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let (made, new) = app.namespace(&a, "Science :: Biology").await.unwrap();
    assert!(new);
    assert_eq!(made.name, "Science::Biology");
    // Any spelling of the same path finds it again.
    let (again, new) = app.namespace(&a, "science::biology").await.unwrap();
    assert!(!new);
    assert_eq!(again.id, made.id);
    // No path is the top level: a namespace with no name, made once.
    let (top, new) = app.namespace(&a, " :: ").await.unwrap();
    assert!(new);
    assert_eq!(top.name, "");
    let (again, new) = app.namespace(&a, "").await.unwrap();
    assert!(!new);
    assert_eq!(again.id, top.id);
    assert_eq!(app.decks(&a).await.unwrap().len(), 2);
}

#[tokio::test]
async fn questions_docs_and_imports_go_where_their_path_says() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;

    // Add has no namespace tab, and nothing links to making one.
    let add = text(send(&app, get("/cards/new", &cookie)).await).await;
    assert!(!add.contains("/decks/new"), "{add}");
    assert!(add.contains(r#"name="namespace""#), "{add}");
    let res = send(&app, get("/decks/new", &cookie)).await;
    assert_ne!(res.status(), StatusCode::OK);

    // A question with a new path makes the namespace.
    let res = submit_multipart(
        &app,
        &cookie,
        "/cards/new",
        &[
            ("namespace", "Languages::Spanish"),
            ("front", "el perro"),
            ("back", "the dog"),
        ],
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        flash(&res),
        "Question added to the new namespace Languages › Spanish."
    );
    let spanish =
        app.deck_by_name(&a, "Languages::Spanish").await.unwrap().unwrap();
    // The next question starts in it.
    let add = text(send(&app, get(location(&res), &cookie)).await).await;
    assert!(add.contains(r#"value="Languages::Spanish""#), "{add}");
    // No path is the top level, which needs no name.
    let res = submit_multipart(
        &app,
        &cookie,
        "/cards/new",
        &[("namespace", " "), ("front", "el gato"), ("back", "the cat")],
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(flash(&res), "Question added.");
    let top = app.deck_by_name(&a, "").await.unwrap().unwrap();
    let home = text(send(&app, get("/", &cookie)).await).await;
    assert!(home.contains("No namespace"), "{home}");
    app.delete_deck(&a, top.id).await.unwrap();

    // Editing the path moves the question; the emptied namespace drops out
    // of the lists.
    let (cards, _) = app.list_cards(&a, &CardFilter::default()).await.unwrap();
    assert_eq!(cards.len(), 1);
    let id = cards[0].id;
    let res = submit_multipart(
        &app,
        &cookie,
        &format!("/cards/{id}"),
        &[
            ("namespace", "Languages::Spanish::Animals"),
            ("front", "el perro"),
            ("back", "the dog"),
        ],
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let animals = app.card(&a, id).await.unwrap().deck_id;
    assert_ne!(animals, spanish.id);
    let names: Vec<String> =
        app.namespaces(&a).await.unwrap().into_iter().map(|d| d.name).collect();
    assert_eq!(names, ["Languages::Spanish::Animals"]);
    let home = text(send(&app, get("/", &cookie)).await).await;
    assert!(!home.contains(&format!("/decks/{}\"", spanish.id)), "{home}");

    // A doc and a CSV import make theirs too.
    let res =
        submit(&app, &cookie, "/docs/new", "namespace=Biology&title=Cells")
            .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let biology = app.deck_by_name(&a, "Biology").await.unwrap().unwrap();
    assert_eq!(app.doc_index(&a).await.unwrap()[0].deck_id, biology.id);
    let res = submit_multipart(
        &app,
        &cookie,
        "/import",
        &[("kind", "csv"), ("namespace", "Chemistry"), ("text", "H2O,water")],
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let chemistry = app.deck_by_name(&a, "Chemistry").await.unwrap().unwrap();
    let (in_chem, _) = app
        .list_cards(
            &a,
            &CardFilter { deck_id: Some(chemistry.id), ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(in_chem.len(), 1);
    // An empty import makes no namespace.
    let res = submit_multipart(
        &app,
        &cookie,
        "/import",
        &[("kind", "csv"), ("namespace", "Physics"), ("text", "")],
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert!(app.deck_by_name(&a, "Physics").await.unwrap().is_none());
}
