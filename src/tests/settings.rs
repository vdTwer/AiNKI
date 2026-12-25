//! Each question carries how it is scheduled and asked: its recall aim,
//! exam date, time limit and typed answer. Set on one question, or on all
//! of a doc's or a namespace's at once.

use super::*;
use crate::service::ExamChange;
use chrono::NaiveDate;

fn aim(a: f64) -> QuestionSettings {
    QuestionSettings { desired_retention: Some(a), ..Default::default() }
}

#[tokio::test]
async fn a_new_question_starts_with_the_accounts_aim() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "facts";
    let first = app
        .create_card(&a, NewCard::new("q1", "a").tagged(deck))
        .await
        .unwrap();
    assert!((first.desired_retention - 0.9).abs() < 1e-9);
    assert_eq!(
        (first.exam_date, first.time_limit, first.typed_answers),
        (None, 0, false)
    );

    app.set_learning(a.user_id(), 0.85, "5m", "15m").await.unwrap();
    let a = reload(&app, "kolja").await;
    assert_eq!(
        (a.user.learning_steps.as_str(), a.user.relearning_steps.as_str()),
        ("5m", "15m")
    );
    let second = app
        .create_card(&a, NewCard::new("q2", "a").tagged(deck))
        .await
        .unwrap();
    assert!((second.desired_retention - 0.85).abs() < 1e-9);
    // The question already there keeps its own.
    let first = app.card(&a, first.id).await.unwrap();
    assert!((first.desired_retention - 0.9).abs() < 1e-9);
}

#[tokio::test]
async fn the_account_refuses_odd_aims_and_steps() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    for (aim, steps) in [(0.5, "1m"), (1.0, "1m"), (0.9, "5x"), (0.9, "1d 2x")]
    {
        assert!(
            matches!(
                app.set_learning(a.user_id(), aim, steps, "10m").await,
                Err(AppError::BadRequest(_))
            ),
            "{aim} {steps}"
        );
    }
}

#[tokio::test]
async fn a_higher_aim_brings_a_question_back_sooner() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "facts";
    let mut due = vec![];
    for target in [0.80, 0.95] {
        let c = app
            .create_card(
                &a,
                NewCard::new(&format!("{target}"), "a").tagged(deck),
            )
            .await
            .unwrap();
        app.set_question_settings(
            &a,
            &Questions::These(vec![c.id]),
            &aim(target),
        )
        .await
        .unwrap();
        make_review(&app, c.id, 20.0, 20, 0).await;
        let r =
            app.answer_card(&a, c.id, Rating::Good, None, None).await.unwrap();
        due.push(r.card.due);
    }
    assert!(due[1] < due[0], "{due:?}");
}

#[tokio::test]
async fn settings_go_to_a_namespace_and_those_under_it() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let lang = "languages";
    let es = "languages/spanish";
    // A tag that only starts the same is no tag under it.
    let other = "languages2";
    let mut ids = vec![];
    for t in [lang, es, other] {
        ids.push(
            app.create_card(&a, NewCard::new(t, "a").tagged(t))
                .await
                .unwrap()
                .id,
        );
    }
    let exam = NaiveDate::from_ymd_opt(2030, 1, 31).unwrap();
    let n = app
        .set_question_settings(
            &a,
            &Questions::Tag(lang.into()),
            &QuestionSettings {
                exam_date: Some(ExamChange::Set(exam)),
                time_limit: Some(30),
                typed_answers: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(n, 2);
    for (id, set) in ids.iter().zip([true, true, false]) {
        let c = app.card(&a, *id).await.unwrap();
        assert_eq!(c.exam_date == Some(exam), set, "{}", c.front);
        assert_eq!(c.time_limit == 30 && c.typed_answers, set, "{}", c.front);
        // What wasn't set stays as it was.
        assert!((c.desired_retention - 0.9).abs() < 1e-9);
    }

    // Clearing the exam date leaves the rest.
    let clear = QuestionSettings {
        exam_date: Some(ExamChange::Clear),
        ..Default::default()
    };
    app.set_question_settings(&a, &Questions::Tag(es.into()), &clear)
        .await
        .unwrap();
    let c = app.card(&a, ids[1]).await.unwrap();
    assert_eq!((c.exam_date, c.time_limit), (None, 30));
    assert_eq!(app.card(&a, ids[0]).await.unwrap().exam_date, Some(exam));
}

#[tokio::test]
async fn settings_go_to_the_questions_written_in_a_doc() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let deck = "biology";
    let doc = app
        .create_doc(&a, "Leaves", "> [!question] Why are leaves green?\n> Chlorophyll.\n\n> [!question] Why red in autumn?\n> Anthocyanins.", &tags(deck))
        .await
        .unwrap();
    let loose = app
        .create_card(&a, NewCard::new("Loose?", "a").tagged(deck))
        .await
        .unwrap();
    let n = app
        .set_question_settings(&a, &Questions::Doc(doc.id), &aim(0.95))
        .await
        .unwrap();
    assert_eq!(n, 2);
    let aims: Vec<f64> = sqlx::query_scalar(
        "SELECT desired_retention FROM cards WHERE doc_id = ?",
    )
    .bind(doc.id)
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert!(aims.iter().all(|a| (a - 0.95).abs() < 1e-9), "{aims:?}");
    let loose = app.card(&a, loose.id).await.unwrap();
    assert!((loose.desired_retention - 0.9).abs() < 1e-9);
}

#[tokio::test]
async fn settings_out_of_range_or_of_someone_else_are_refused() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let b = user(&app, "anna").await;
    let deck = "facts";
    let c =
        app.create_card(&a, NewCard::new("q", "a").tagged(deck)).await.unwrap();
    let mine = Questions::These(vec![c.id]);
    for bad in [
        aim(0.5),
        aim(1.0),
        QuestionSettings { time_limit: Some(601), ..Default::default() },
        QuestionSettings { time_limit: Some(-1), ..Default::default() },
    ] {
        assert!(matches!(
            app.set_question_settings(&a, &mine, &bad).await,
            Err(AppError::BadRequest(_))
        ));
    }
    assert!(matches!(
        app.set_question_settings(&b, &mine, &aim(0.8)).await,
        Err(AppError::NotFound)
    ));
    // Someone else's tag holds nothing of theirs.
    assert_eq!(
        app.set_question_settings(&b, &Questions::Tag(deck.into()), &aim(0.8))
            .await
            .unwrap(),
        0
    );
    let c = app.card(&a, c.id).await.unwrap();
    assert!((c.desired_retention - 0.9).abs() < 1e-9);
    // Nothing to set changes nothing.
    assert_eq!(
        app.set_question_settings(
            &a,
            &Questions::Tag(deck.into()),
            &QuestionSettings::default()
        )
        .await
        .unwrap(),
        0
    );
}
