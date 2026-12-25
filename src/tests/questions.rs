//! Questions in docs: cards and open questions kept in step with the text,
//! both ways.

use super::*;
use crate::{
    merge::MergeInput,
    service::{CardFilter, CardInput, DocEdit, Patch, PresetInput},
};

async fn write(app: &App, a: &Access, id: i64, body: &str) {
    let edit = DocEdit { body: Patch::Set(body.into()), ..DocEdit::default() };
    app.update_doc(a, id, edit).await.unwrap();
}

/// (front, back) of a doc's cards, and the fronts of its open questions.
async fn held(
    app: &App,
    a: &Access,
    id: i64,
) -> (Vec<(String, String)>, Vec<String>) {
    let cards = app.doc_cards(a, id).await.unwrap();
    let open = app.doc_open_questions(a, id).await.unwrap();
    (
        cards.into_iter().map(|c| (c.front, c.back)).collect(),
        open.into_iter().map(|o| o.front).collect(),
    )
}

fn pairs(p: &[(&str, &str)]) -> Vec<(String, String)> {
    p.iter().map(|(f, b)| ((*f).to_string(), (*b).to_string())).collect()
}

#[tokio::test]
async fn a_docs_questions_become_cards_and_open_questions() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app
        .create_doc(
            &a,
            bio.id,
            "Leaves",
            "Text.\n\n> [!question] Why are leaves green?\n> Chlorophyll.\n\n> [!question] Why red in autumn?",
        )
        .await
        .unwrap();
    assert_eq!(
        held(&app, &a, doc.id).await,
        (
            pairs(&[("Why are leaves green?", "Chlorophyll.")]),
            vec!["Why red in autumn?".into()]
        )
    );
    let card = &app.doc_cards(&a, doc.id).await.unwrap()[0];
    assert_eq!(card.deck_id, bio.id);
    // Written by the learner: no first look, tested from tomorrow.
    assert!(card.first_look_at.is_some());
    assert!(card.due > now() + 80_000);

    // In step already, nothing changes.
    app.sync_questions(&a, doc.id).await.unwrap();
    let again = &app.doc_cards(&a, doc.id).await.unwrap()[0];
    assert_eq!(again.id, card.id);
    assert_eq!(again.updated_at, card.updated_at);
}

#[tokio::test]
async fn rewording_keeps_the_card_and_its_memory() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app
        .create_doc(
            &a,
            bio.id,
            "Leaves",
            "> [!question] A?\n> 1\n\n> [!question] B?\n> 2",
        )
        .await
        .unwrap();
    let ids: Vec<i64> =
        app.doc_cards(&a, doc.id).await.unwrap().iter().map(|c| c.id).collect();

    // A new answer to A, a new question for B: each stays its card.
    write(
        &app,
        &a,
        doc.id,
        "> [!question] A?\n> one\n\n> [!question] Bee?\n> 2",
    )
    .await;
    let cards = app.doc_cards(&a, doc.id).await.unwrap();
    assert_eq!(cards.iter().map(|c| c.id).collect::<Vec<_>>(), ids);
    assert_eq!(
        held(&app, &a, doc.id).await.0,
        pairs(&[("A?", "one"), ("Bee?", "2")])
    );

    // Both changed at once, in place: still the same card. Swapped: they
    // follow their questions.
    write(
        &app,
        &a,
        doc.id,
        "> [!question] Bee?\n> 2\n\n> [!question] Ah?\n> uno",
    )
    .await;
    let cards = app.doc_cards(&a, doc.id).await.unwrap();
    assert_eq!(
        cards.iter().map(|c| c.id).collect::<Vec<_>>(),
        [ids[1], ids[0]]
    );
}

#[tokio::test]
async fn an_answered_open_question_becomes_a_card() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app
        .create_doc(&a, bio.id, "Cells", "> [!question] Why divide?")
        .await
        .unwrap();
    assert_eq!(held(&app, &a, doc.id).await.1, ["Why divide?"]);
    write(
        &app,
        &a,
        doc.id,
        "> [!question] Why divide?\n> Volume outgrows surface.",
    )
    .await;
    assert_eq!(
        held(&app, &a, doc.id).await,
        (pairs(&[("Why divide?", "Volume outgrows surface.")]), vec![])
    );
    // A reworded open question stays the same one.
    write(
        &app,
        &a,
        doc.id,
        "> [!question] Why divide?\n> V.\n\n> [!question] Why die?",
    )
    .await;
    let o = app.doc_open_questions(&a, doc.id).await.unwrap();
    write(
        &app,
        &a,
        doc.id,
        "> [!question] Why divide?\n> V.\n\n> [!question] Why do cells die?",
    )
    .await;
    let o2 = app.doc_open_questions(&a, doc.id).await.unwrap();
    assert_eq!(
        (o2[0].id, o2[0].front.as_str()),
        (o[0].id, "Why do cells die?")
    );
    // Gone from the text, gone.
    write(&app, &a, doc.id, "> [!question] Why divide?\n> V.").await;
    assert_eq!(held(&app, &a, doc.id).await.1, [] as [String; 0]);
}

#[tokio::test]
async fn an_answer_rewritten_while_saving_keeps_its_card() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app
        .create_doc(&a, bio.id, "Cells", "> [!question] Q?\n> > answer")
        .await
        .unwrap();
    let card = app.doc_cards(&a, doc.id).await.unwrap().remove(0);
    // The answer cleared to write it again, saved on its own in between:
    // still the card, no open question, nothing left behind.
    write(&app, &a, doc.id, "> [!question] Q?\n> ").await;
    assert_eq!(
        held(&app, &a, doc.id).await,
        (pairs(&[("Q?", "> answer")]), vec![])
    );
    write(&app, &a, doc.id, "> [!question] Q?\n> answer").await;
    let cards = app.doc_cards(&a, doc.id).await.unwrap();
    assert_eq!(
        cards.iter().map(|c| (c.id, c.back.as_str())).collect::<Vec<_>>(),
        [(card.id, "answer")]
    );
    let (_, total) = app.list_cards(&a, &CardFilter::default()).await.unwrap();
    assert_eq!(total, 1);
}

#[tokio::test]
async fn a_card_without_its_answer_in_the_doc_writes_back_in_place() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app
        .create_doc(
            &a,
            bio.id,
            "Cells",
            "> [!question] Q?\n> A\n\n> [!question] R?\n> B",
        )
        .await
        .unwrap();
    let q = app.doc_cards(&a, doc.id).await.unwrap().remove(0);
    write(&app, &a, doc.id, "> [!question] Q?\n\n> [!question] R?\n> B").await;
    // Edited in the app, it lands on its own question, not on R.
    let input =
        CardInput { back: Some("A again".into()), ..CardInput::default() };
    app.update_card(&a, q.id, input).await.unwrap();
    assert_eq!(
        app.doc(&a, doc.id).await.unwrap().body,
        "> [!question] Q?\n> A again\n\n> [!question] R?\n> B"
    );
}

#[tokio::test]
async fn a_question_taken_out_leaves_its_card() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app
        .create_doc(&a, bio.id, "Cells", "> [!question] Q?\n> A")
        .await
        .unwrap();
    let card = app.doc_cards(&a, doc.id).await.unwrap().remove(0);
    write(&app, &a, doc.id, "Nothing to ask.").await;
    let left = app.card(&a, card.id).await.unwrap();
    assert_eq!((left.doc_id, left.front.as_str()), (None, "Q?"));
    // Written in again, it is a new question.
    write(&app, &a, doc.id, "> [!question] Q?\n> A").await;
    assert_ne!(app.doc_cards(&a, doc.id).await.unwrap()[0].id, card.id);
    // Deleting the doc keeps its cards.
    app.delete_doc(&a, doc.id).await.unwrap();
    assert!(app.card(&a, card.id).await.is_ok());
}

#[tokio::test]
async fn card_edits_write_into_the_doc() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let chem = app.create_deck(&a, "Chemistry", "", None).await.unwrap();
    let doc = app
        .create_doc(
            &a,
            bio.id,
            "Cells",
            "Intro.\n\n> [!question] Q?\n> A\n\n> [!question] R?\n> B\n\nEnd.",
        )
        .await
        .unwrap();
    let cards = app.doc_cards(&a, doc.id).await.unwrap();
    let input = CardInput {
        front: Some("Q, better?".into()),
        back: Some("A\n\n- more".into()),
        ..CardInput::default()
    };
    app.update_card(&a, cards[0].id, input).await.unwrap();
    assert_eq!(
        app.doc(&a, doc.id).await.unwrap().body,
        "Intro.\n\n> [!question] Q, better?\n> A\n>\n> - more\n\n> [!question] R?\n> B\n\nEnd."
    );
    assert_eq!(app.doc_cards(&a, doc.id).await.unwrap()[0].id, cards[0].id);

    // Moved to another deck, it leaves the doc.
    app.move_card(&a, cards[1].id, chem.id).await.unwrap();
    assert_eq!(
        app.doc(&a, doc.id).await.unwrap().body,
        "Intro.\n\n> [!question] Q, better?\n> A\n>\n> - more\n\nEnd."
    );
    assert_eq!(app.card(&a, cards[1].id).await.unwrap().doc_id, None);

    // Deleted, it goes from the doc.
    app.delete_card(&a, cards[0].id).await.unwrap();
    assert_eq!(app.doc(&a, doc.id).await.unwrap().body, "Intro.\n\nEnd.");
    assert_eq!(held(&app, &a, doc.id).await, (vec![], vec![]));
}

#[tokio::test]
async fn questions_go_where_their_doc_goes() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let chem = app.create_deck(&a, "Chemistry", "", None).await.unwrap();
    let doc = app
        .create_doc(
            &a,
            bio.id,
            "ATP",
            "> [!question] Q?\n> A\n\n> [!question] Open?",
        )
        .await
        .unwrap();
    let edit = DocEdit { deck_id: Patch::Set(chem.id), ..DocEdit::default() };
    app.update_doc(&a, doc.id, edit).await.unwrap();
    assert_eq!(app.doc_cards(&a, doc.id).await.unwrap()[0].deck_id, chem.id);
    assert_eq!(
        app.doc_open_questions(&a, doc.id).await.unwrap()[0].deck_id,
        chem.id
    );
}

#[tokio::test]
async fn merging_decks_keeps_questions_in_their_docs() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let es = app.create_deck(&a, "Spanish", "", None).await.unwrap();
    let fr = app.create_deck(&a, "French", "", None).await.unwrap();
    let doc = app
        .create_doc(
            &a,
            es.id,
            "Verbs",
            "> [!question] Ser?\n> To be\n\n> [!question] Estar?",
        )
        .await
        .unwrap();
    let card = app.doc_cards(&a, doc.id).await.unwrap().remove(0);
    let input = MergeInput {
        sources: vec![es.id, fr.id],
        name: "Languages".into(),
        description: String::new(),
        preset_id: None,
        keep_progress: true,
        delete_sources: true,
    };
    let deck = app.merge_decks(&a, input).await.unwrap().deck;
    let cards = app.doc_cards(&a, doc.id).await.unwrap();
    assert_eq!(cards.iter().map(|c| c.id).collect::<Vec<_>>(), [card.id]);
    assert_eq!(cards[0].deck_id, deck.id);
    assert_eq!(
        app.doc_open_questions(&a, doc.id).await.unwrap()[0].deck_id,
        deck.id
    );
}

#[tokio::test]
async fn a_question_written_today_leaves_the_day_as_it_was() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let preset = app
        .create_preset(
            &a,
            Some("standard"),
            PresetInput { new_per_day: Some(1), ..Default::default() },
        )
        .await
        .unwrap();
    let bio =
        app.create_deck(&a, "Biology", "", Some(preset.id)).await.unwrap();
    let plain = app
        .create_card(&a, bio.id, NewCard::new("Plain?", "Yes"))
        .await
        .unwrap();
    let doc = app
        .create_doc(&a, bio.id, "Cells", "> [!question] Q?\n> A")
        .await
        .unwrap();
    let open = app.add_open_question(&a, bio.id, "Why?").await.unwrap();
    app.answer_open_question(&a, open.id, "Because.").await.unwrap();
    // Written by the learner, so no first look; not a new one introduced
    // today either: the day's new question and the count stay.
    let s = &app.deck_summaries(&a).await.unwrap()[0];
    assert_eq!((s.new_today, s.due_total()), (1, 1));
    assert_eq!(app.session_progress(&a, None).await.unwrap(), (0, 1));
    let next = app.next_card(&a, None).await.unwrap().unwrap();
    assert_eq!((next.card.id, next.remaining), (plain.id, 1));
    // Tested from tomorrow, like any card being learned.
    let doc_card = app.doc_cards(&a, doc.id).await.unwrap().remove(0);
    assert!(!doc_card.first_look());
    assert!(doc_card.due > now() + 80_000);
}

#[tokio::test]
async fn questions_written_before_leave_today_as_well() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let bio = app.create_deck(&a, "Biology", "", None).await.unwrap();
    let doc = app
        .create_doc(&a, bio.id, "Cells", "> [!question] Q?\n> A")
        .await
        .unwrap();
    let written = app.doc_cards(&a, doc.id).await.unwrap().remove(0);
    let looked =
        app.create_card(&a, bio.id, NewCard::new("L?", "x")).await.unwrap();
    app.look_card(&a, looked.id, None).await.unwrap();
    // As the old code marked a written question: looked at when made.
    sqlx::query(
        "UPDATE cards SET first_look_at = created_at, due = created_at + 86400 WHERE id = ?",
    )
    .bind(written.id)
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("../../migrations/0031_written_questions.sql"))
        .execute(&app.db)
        .await
        .unwrap();
    let w = app.card(&a, written.id).await.unwrap();
    assert_eq!(w.first_look_at, Some(0));
    assert_eq!(w.due, w.created_at + 86_400);
    // A first look in studying stays as it was.
    let l = app.card(&a, looked.id).await.unwrap();
    assert!(l.first_look_at.is_some_and(|t| t > 0));
}
