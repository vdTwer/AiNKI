//! Docs: titles unique per account, links that follow renames, their own
//! tags, backlinks.

use super::*;
use crate::service::{DocEdit, DocFilter, Patch};

#[tokio::test]
async fn titles_are_unique_per_account() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let atp =
        app.create_doc(&a, " ATP ", "Energy.", &tags("biology")).await.unwrap();
    assert_eq!(atp.title, "ATP");
    // Same title, other case, other tags: taken, with a free one named.
    let again = app.create_doc(&a, "atp", "", &tags("chemistry")).await;
    match again {
        Err(AppError::Conflict(m)) => assert!(m.contains("“ATP 2”"), "{m}"),
        other => panic!("{other:?}"),
    }
    let bad = app.create_doc(&a, "A|B", "", &[]).await;
    assert!(matches!(bad, Err(AppError::BadRequest(_))), "{bad:?}");
    let bad_tag = app.create_doc(&a, "Fine", "", &tags("not!a!tag")).await;
    assert!(matches!(bad_tag, Err(AppError::BadRequest(_))), "{bad_tag:?}");
    // Someone else may use the same title, and never sees yours.
    let b = user(&app, "other").await;
    app.create_doc(&b, "ATP", "", &[]).await.unwrap();
    assert!(matches!(app.doc(&b, atp.id).await, Err(AppError::NotFound)));
}

fn set_tags(t: &[&str]) -> DocEdit {
    DocEdit {
        tags: Patch::Set(t.iter().map(|t| (*t).to_string()).collect()),
        ..DocEdit::default()
    }
}

/// The docs each tag holds, as the tag list counts them.
async fn doc_counts(app: &App, a: &Access) -> Vec<(String, i64)> {
    app.tags(a)
        .await
        .unwrap()
        .into_iter()
        .filter(|t| t.docs > 0)
        .map(|t| (t.tag, t.docs))
        .collect()
}

#[tokio::test]
async fn backlinks_follow_the_text_and_tags_are_the_docs_own() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cells = app.create_doc(&a, "Cells", "", &[]).await.unwrap();
    let atp = app
        .create_doc(&a, "ATP", "Made in [[Cells]]. #notatag", &[])
        .await
        .unwrap();
    let linked = app.backlinks(&a, cells.id).await.unwrap();
    assert_eq!(linked.iter().map(|e| e.id).collect::<Vec<_>>(), [atp.id]);
    assert_eq!(
        app.backlinks(&a, atp.id).await.unwrap(),
        [] as [ainki_core::doc::Entry; 0]
    );
    // A #word in the text is no tag: tags are set on their own.
    assert_eq!(doc_counts(&app, &a).await, Vec::<(String, i64)>::new());
    app.update_doc(&a, cells.id, set_tags(&["bio"])).await.unwrap();
    let atp_now =
        app.update_doc(&a, atp.id, set_tags(&["Energy", "bio"])).await.unwrap();
    assert_eq!(atp_now.tags, ["bio", "energy"]);
    assert_eq!(
        doc_counts(&app, &a).await,
        [("bio".to_string(), 2), ("energy".to_string(), 1)]
    );
    let tagged = app
        .docs(
            &a,
            &DocFilter { tag: Some("energy".into()), ..DocFilter::default() },
        )
        .await
        .unwrap();
    assert_eq!(tagged.iter().map(|d| d.id).collect::<Vec<_>>(), [atp.id]);
    assert_eq!(tagged[0].tags, ["bio", "energy"]);
    let bad = app.update_doc(&a, atp.id, set_tags(&["a#b"])).await;
    assert!(matches!(bad, Err(AppError::BadRequest(_))), "{bad:?}");

    // New text, new links; the tags stay.
    let edit = DocEdit {
        body: Patch::Set("Nothing now.".into()),
        ..DocEdit::default()
    };
    let atp_now = app.update_doc(&a, atp.id, edit).await.unwrap();
    assert_eq!(
        app.backlinks(&a, cells.id).await.unwrap(),
        [] as [ainki_core::doc::Entry; 0]
    );
    assert_eq!(atp_now.tags, ["bio", "energy"]);
    app.update_doc(&a, atp.id, set_tags(&[])).await.unwrap();
    assert_eq!(doc_counts(&app, &a).await, [("bio".to_string(), 1)]);
}

#[tokio::test]
async fn a_doc_and_its_questions_keep_their_own_tags() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let doc = app
        .create_doc(
            &a,
            "Cells",
            "The unit of life.\n\n> [!question] What is the smallest unit of life?\n> The cell.",
            &tags("biology"),
        )
        .await
        .unwrap();
    let (cards, _) = app.list_cards(&a, &CardFilter::default()).await.unwrap();
    assert_eq!(cards.len(), 1);
    // The question gets none of the doc's tags.
    assert!(cards[0].tags.is_empty(), "{:?}", cards[0].tags);
    let n = app
        .retag_questions(&a, &Questions::Doc(doc.id), &tags("exam"), &[])
        .await
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(app.card(&a, cards[0].id).await.unwrap().tags, ["exam"]);
    assert_eq!(app.doc(&a, doc.id).await.unwrap().tags, ["biology"]);
    // Editing the doc keeps the question's tags.
    let edit = DocEdit {
        body: Patch::Set(
            "The unit of life.\n\n> [!question] What is the smallest unit of life?\n> The cell, always."
                .into(),
        ),
        ..DocEdit::default()
    };
    app.update_doc(&a, doc.id, edit).await.unwrap();
    assert_eq!(app.card(&a, cards[0].id).await.unwrap().tags, ["exam"]);
}

#[tokio::test]
async fn renaming_a_doc_rewrites_the_links_to_it() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cells =
        app.create_doc(&a, "Cells", "", &tags("biology")).await.unwrap();
    let atp = app
        .create_doc(
            &a,
            "ATP",
            "In [[cells#Walls|cell walls]] and [[Cells]]; not [[Other]].",
            &[],
        )
        .await
        .unwrap();
    let edit =
        DocEdit { title: Patch::Set("Cell".into()), ..DocEdit::default() };
    app.update_doc(&a, cells.id, edit).await.unwrap();
    assert_eq!(
        app.doc(&a, atp.id).await.unwrap().body,
        "In [[Cell#Walls|cell walls]] and [[Cell]]; not [[Other]]."
    );
    // A link to a doc still to write finds it once it is made.
    let other = app.create_doc(&a, "Other", "", &[]).await.unwrap();
    let links = app.backlinks(&a, other.id).await.unwrap();
    assert_eq!(links.iter().map(|e| e.id).collect::<Vec<_>>(), [atp.id]);
    // A title another doc has is refused.
    let taken = app
        .update_doc(
            &a,
            atp.id,
            DocEdit { title: Patch::Set("cell".into()), ..DocEdit::default() },
        )
        .await;
    assert!(matches!(taken, Err(AppError::Conflict(_))), "{taken:?}");
}

#[tokio::test]
async fn docs_are_found_by_tag_and_nested_tags_or_untagged() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cells = app
        .create_doc(&a, "Cells", "", &tags("science/biology"))
        .await
        .unwrap();
    let atoms =
        app.create_doc(&a, "Atoms", "", &tags("science")).await.unwrap();
    let loose = app.create_doc(&a, "Loose", "", &[]).await.unwrap();
    let ids = |f: DocFilter| {
        let (app, a) = (&app, &a);
        async move {
            let mut ids: Vec<i64> =
                app.docs(a, &f).await.unwrap().iter().map(|d| d.id).collect();
            ids.sort_unstable();
            ids
        }
    };
    let tagged =
        |t: &str| DocFilter { tag: Some(t.into()), ..DocFilter::default() };
    assert_eq!(ids(tagged("science")).await, [cells.id, atoms.id]);
    assert_eq!(ids(tagged("science/biology")).await, [cells.id]);
    // "sci" is no part of the tag "science".
    assert_eq!(ids(tagged("sci")).await, Vec::<i64>::new());
    let untagged = DocFilter { untagged: true, ..DocFilter::default() };
    assert_eq!(ids(untagged).await, [loose.id]);
    let two = DocFilter { limit: Some(2), ..DocFilter::default() };
    assert_eq!(ids(two).await.len(), 2);
}

#[tokio::test]
async fn a_token_for_some_tags_sees_only_their_docs() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app
        .create_doc(&a, "Cells", "See [[Secret]].", &tags("biology"))
        .await
        .unwrap();
    let secret =
        app.create_doc(&a, "Secret", "", &tags("private")).await.unwrap();
    let (_, raw) = app
        .create_token(a.user_id(), "bio", true, true, Some(tags("biology")))
        .await
        .unwrap();
    let t = app.token_access(&raw).await.unwrap();
    let seen: Vec<i64> = app
        .docs(&t, &DocFilter::default())
        .await
        .unwrap()
        .iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(seen, [bio.id]);
    assert!(matches!(app.doc(&t, secret.id).await, Err(AppError::NotFound)));
    let index = app.doc_index(&t).await.unwrap();
    assert_eq!(index.iter().map(|e| e.id).collect::<Vec<_>>(), [bio.id]);
    // What it writes carries its tag, so it can see it again.
    let made = app.create_doc(&t, "Tissue", "", &[]).await.unwrap();
    assert_eq!(made.tags, ["biology"]);
}

#[tokio::test]
async fn deleting_a_doc_keeps_its_questions_and_tags() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let doc = app
        .create_doc(
            &a,
            "Cells",
            "> [!question] Smallest unit of life?\n> The cell.",
            &tags("bio"),
        )
        .await
        .unwrap();
    let (cards, _) = app.list_cards(&a, &CardFilter::default()).await.unwrap();
    app.set_card_tags(&a, cards[0].id, &tags("exam")).await.unwrap();
    app.delete_doc(&a, doc.id).await.unwrap();
    assert!(matches!(app.doc(&a, doc.id).await, Err(AppError::NotFound)));
    let card = app.card(&a, cards[0].id).await.unwrap();
    assert_eq!((card.doc_id, card.tags), (None, vec!["exam".to_string()]));
    assert_eq!(doc_counts(&app, &a).await, Vec::<(String, i64)>::new());
}
