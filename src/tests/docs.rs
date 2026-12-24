//! Docs: titles per deck, links that follow renames, tags, backlinks.

use super::*;
use crate::{
    merge::MergeInput,
    service::{DocEdit, DocFilter, Patch},
};

#[tokio::test]
async fn titles_are_unique_per_deck_only() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let chem = app.create_deck(&a, "Chemistry", "", None).await.unwrap();
    let atp = app.create_doc(&a, bio.id, " ATP ", "Energy.").await.unwrap();
    assert_eq!(atp.title, "ATP");
    // Same title, other case: taken in Biology, free in Chemistry.
    let again = app.create_doc(&a, bio.id, "atp", "").await;
    assert!(matches!(again, Err(AppError::Conflict(_))), "{again:?}");
    app.create_doc(&a, chem.id, "ATP", "").await.unwrap();
    let bad = app.create_doc(&a, bio.id, "A|B", "").await;
    assert!(matches!(bad, Err(AppError::BadRequest(_))), "{bad:?}");
    // Someone else's deck doesn't exist for you.
    let b = user(&app, "other").await;
    let theirs = app.create_doc(&b, bio.id, "Mine", "").await;
    assert!(matches!(theirs, Err(AppError::NotFound)), "{theirs:?}");
    assert!(matches!(app.doc(&b, atp.id).await, Err(AppError::NotFound)));
}

fn tags(t: &[&str]) -> DocEdit {
    DocEdit {
        tags: Patch::Set(t.iter().map(|t| (*t).to_string()).collect()),
        ..DocEdit::default()
    }
}

#[tokio::test]
async fn backlinks_follow_the_text_and_tags_are_the_docs_own() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let cells = app.create_doc(&a, bio.id, "Cells", "").await.unwrap();
    let atp = app
        .create_doc(&a, bio.id, "ATP", "Made in [[Cells]]. #notatag")
        .await
        .unwrap();
    let linked = app.backlinks(&a, cells.id).await.unwrap();
    assert_eq!(linked.iter().map(|e| e.id).collect::<Vec<_>>(), [atp.id]);
    assert_eq!(
        app.backlinks(&a, atp.id).await.unwrap(),
        [] as [ainki_core::doc::Entry; 0]
    );
    // A #word in the text is no tag: tags are set on their own.
    assert_eq!(app.doc_tags(&a).await.unwrap(), []);
    app.update_doc(&a, cells.id, tags(&["bio"])).await.unwrap();
    let atp_now =
        app.update_doc(&a, atp.id, tags(&["Energy", "bio"])).await.unwrap();
    assert_eq!(atp_now.tags, ["bio", "energy"]);
    assert_eq!(
        app.doc_tags(&a).await.unwrap(),
        [("bio".to_string(), 2), ("energy".to_string(), 1)]
    );
    let tagged = app
        .docs(
            &a,
            &DocFilter { tag: Some("Energy".into()), ..DocFilter::default() },
        )
        .await
        .unwrap();
    assert_eq!(tagged.iter().map(|d| d.id).collect::<Vec<_>>(), [atp.id]);
    assert_eq!(tagged[0].tags, ["bio", "energy"]);
    let bad = app.update_doc(&a, atp.id, tags(&["a#b"])).await;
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
    app.update_doc(&a, atp.id, tags(&[])).await.unwrap();
    assert_eq!(app.doc_tags(&a).await.unwrap(), [("bio".to_string(), 1)]);
}

#[tokio::test]
async fn renaming_a_doc_rewrites_the_links_to_it() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let chem = app.create_deck(&a, "Chemistry", "", None).await.unwrap();
    let cells = app.create_doc(&a, bio.id, "Cells", "").await.unwrap();
    let atp = app
        .create_doc(
            &a,
            bio.id,
            "ATP",
            "In [[cells#Walls|cell walls]] and [[Cells]]; not [[Other]].",
        )
        .await
        .unwrap();
    let far = app
        .create_doc(&a, chem.id, "Far", "See [[Biology/Cells]].")
        .await
        .unwrap();
    let edit =
        DocEdit { title: Patch::Set("Cell".into()), ..DocEdit::default() };
    app.update_doc(&a, cells.id, edit).await.unwrap();
    assert_eq!(
        app.doc(&a, atp.id).await.unwrap().body,
        "In [[Cell#Walls|cell walls]] and [[Cell]]; not [[Other]]."
    );
    // From another deck the unique title is enough.
    assert_eq!(app.doc(&a, far.id).await.unwrap().body, "See [[Cell]].");

    // Moved to Chemistry while Physics has an "ATP" too: from Biology the
    // title alone would be ambiguous now, so the link names the deck.
    let physics = app.create_deck(&a, "Physics", "", None).await.unwrap();
    app.create_doc(&a, physics.id, "ATP", "").await.unwrap();
    let uses = app.create_doc(&a, bio.id, "Uses", "[[ATP]]").await.unwrap();
    let edit = DocEdit { deck_id: Patch::Set(chem.id), ..DocEdit::default() };
    app.update_doc(&a, atp.id, edit).await.unwrap();
    assert_eq!(app.doc(&a, uses.id).await.unwrap().body, "[[Chemistry/ATP]]");
    let links = app.backlinks(&a, atp.id).await.unwrap();
    assert_eq!(links.iter().map(|e| e.id).collect::<Vec<_>>(), [uses.id]);
    // A title the deck already has is refused.
    let taken = app
        .update_doc(
            &a,
            atp.id,
            DocEdit { title: Patch::Set("Far".into()), ..DocEdit::default() },
        )
        .await;
    assert!(matches!(taken, Err(AppError::Conflict(_))), "{taken:?}");
}

#[tokio::test]
async fn renaming_a_deck_rewrites_links_that_name_it() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let chem = app.create_deck(&a, "Chemistry", "", None).await.unwrap();
    app.create_doc(&a, bio.id, "ATP", "").await.unwrap();
    app.create_doc(&a, chem.id, "ATP", "").await.unwrap();
    let from = app
        .create_doc(&a, chem.id, "From", "[[Biology/ATP]] and [[ATP]]")
        .await
        .unwrap();
    app.update_deck(&a, bio.id, Some("Life::Biology"), None, None, None)
        .await
        .unwrap();
    assert_eq!(
        app.doc(&a, from.id).await.unwrap().body,
        "[[Life/Biology/ATP]] and [[ATP]]"
    );
}

#[tokio::test]
async fn merged_decks_keep_their_docs() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let es = app.create_deck(&a, "Spanish", "", None).await.unwrap();
    let fr = app.create_deck(&a, "French", "", None).await.unwrap();
    app.create_doc(&a, es.id, "Verbs", "Like [[Nouns]].").await.unwrap();
    let nouns = app.create_doc(&a, es.id, "Nouns", "").await.unwrap();
    app.create_doc(&a, fr.id, "Verbs", "").await.unwrap();
    let merged = app
        .merge_decks(
            &a,
            MergeInput {
                sources: vec![es.id, fr.id],
                name: "Languages".into(),
                description: String::new(),
                preset_id: None,
                keep_progress: true,
                delete_sources: true,
            },
        )
        .await
        .unwrap();
    let docs = app
        .docs(
            &a,
            &DocFilter {
                deck_id: Some(merged.deck.id),
                ..DocFilter::default()
            },
        )
        .await
        .unwrap();
    let mut titles: Vec<&str> = docs.iter().map(|d| d.title.as_str()).collect();
    titles.sort_unstable();
    assert_eq!(titles, ["Nouns", "Verbs", "Verbs (2)"]);
    assert_eq!(app.backlinks(&a, nouns.id).await.unwrap().len(), 1);
}

#[tokio::test]
async fn deleting_a_deck_deletes_its_docs() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app.create_doc(&a, bio.id, "Cells", "#bio").await.unwrap();
    app.delete_deck(&a, bio.id).await.unwrap();
    assert!(matches!(app.doc(&a, doc.id).await, Err(AppError::NotFound)));
    assert_eq!(
        app.doc_tags(&a).await.unwrap(),
        [] as [(std::string::String, i64); 0]
    );
}
