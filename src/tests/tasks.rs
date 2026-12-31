//! Tasks: on their day they wait to be done, or skipped with a reason; a
//! missed day waits as one and keeps the calendar.

use chrono::Duration;

use super::{app, user};
use crate::{
    App,
    auth::{Access, Actor},
    error::AppError,
    recur::{Repeat, Schedule},
    service::{NewTask, Outcome, Patch, TaskEdit},
};

fn rule(r: &str, a: &Access, days_from_today: i64) -> Schedule {
    let start = a.user.clock().today() + Duration::days(days_from_today);
    Schedule::new(Repeat::Rule(r.into()), start).unwrap()
}

fn new(title: &str, schedule: Schedule) -> NewTask {
    NewTask {
        title: title.into(),
        notes: String::new(),
        schedule,
        tags: vec![],
    }
}

/// Moves a task's day back, as if days had passed.
async fn due_days_ago(app: &App, a: &Access, id: i64, days: i64) {
    let day = a.user.clock().today() - Duration::days(days);
    sqlx::query("UPDATE tasks SET due_on = ? WHERE id = ?")
        .bind(day.to_string())
        .bind(id)
        .execute(&app.db)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_daily_task_is_done_and_comes_back_tomorrow() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let today = a.user.clock().today();
    let t = app
        .add_task(&a, new("Stretch", rule("FREQ=DAILY", &a, 0)))
        .await
        .unwrap();
    assert_eq!(t.due(), Some(today));
    assert_eq!(app.open_tasks(&a).await.unwrap().len(), 1);

    let t = app.finish_task(&a, t.id, Outcome::Done).await.unwrap();
    assert_eq!(t.due(), Some(today + Duration::days(1)));
    assert_eq!(app.open_tasks(&a).await.unwrap().len(), 0);
    // A second click finds nothing open.
    assert!(matches!(
        app.finish_task(&a, t.id, Outcome::Done).await,
        Err(AppError::BadRequest(_))
    ));

    let done = app.tasks_finished_today(&a).await.unwrap();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].1.reason, None);

    // Undo puts it back on today.
    let t = app.undo_task(&a, t.id).await.unwrap();
    assert_eq!(t.due(), Some(today));
    assert_eq!(app.task_log(&a, t.id, 10).await.unwrap().len(), 0);
    assert!(matches!(
        app.undo_task(&a, t.id).await,
        Err(AppError::BadRequest(_))
    ));
}

#[tokio::test]
async fn skipping_needs_a_reason_and_keeps_it() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = app
        .add_task(&a, new("Clean the bathroom", rule("FREQ=DAILY", &a, 0)))
        .await
        .unwrap();
    for empty in ["", "   "] {
        assert!(matches!(
            app.finish_task(&a, t.id, Outcome::Skipped(empty.into())).await,
            Err(AppError::BadRequest(_))
        ));
    }
    app.finish_task(
        &a,
        t.id,
        Outcome::Skipped("  The plumber is here. ".into()),
    )
    .await
    .unwrap();
    let log = app.task_log(&a, t.id, 10).await.unwrap();
    assert_eq!(log[0].reason.as_deref(), Some("The plumber is here."));
}

#[tokio::test]
async fn a_missed_task_waits_as_one_and_keeps_its_calendar() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let today = a.user.clock().today();
    let t = app
        .add_task(&a, new("Stretch", rule("FREQ=DAILY", &a, -30)))
        .await
        .unwrap();
    due_days_ago(&app, &a, t.id, 4).await;
    // Four missed days are one open task.
    assert_eq!(app.open_tasks(&a).await.unwrap().len(), 1);
    let t = app.finish_task(&a, t.id, Outcome::Done).await.unwrap();
    assert_eq!(t.due(), Some(today + Duration::days(1)));
    assert_eq!(
        app.task_log(&a, t.id, 1).await.unwrap()[0].due_on,
        (today - Duration::days(4)).to_string()
    );
}

#[tokio::test]
async fn a_task_not_due_yet_cant_be_done() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = app
        .add_task(&a, new("Later", rule("FREQ=DAILY", &a, 3)))
        .await
        .unwrap();
    assert_eq!(app.open_tasks(&a).await.unwrap().len(), 0);
    assert!(matches!(
        app.finish_task(&a, t.id, Outcome::Done).await,
        Err(AppError::BadRequest(_))
    ));
}

#[tokio::test]
async fn a_once_task_is_over_when_done() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let t = app
        .add_task(&a, new("Renew passport", rule("FREQ=DAILY;COUNT=1", &a, 0)))
        .await
        .unwrap();
    let t = app.finish_task(&a, t.id, Outcome::Done).await.unwrap();
    assert_eq!(t.due(), None);
    // A schedule that is over before today isn't added.
    let past = Schedule::new(
        Repeat::Rule("FREQ=DAILY;COUNT=1".into()),
        a.user.clock().today() - Duration::days(3),
    )
    .unwrap();
    assert!(matches!(
        app.add_task(&a, new("Gone", past)).await,
        Err(AppError::BadRequest(_))
    ));
}

#[tokio::test]
async fn a_new_schedule_starts_from_today() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let today = a.user.clock().today();
    let t = app
        .add_task(&a, new("Stretch", rule("FREQ=DAILY", &a, -30)))
        .await
        .unwrap();
    due_days_ago(&app, &a, t.id, 5).await;
    // A new title keeps the missed day.
    let t = app
        .update_task(
            &a,
            t.id,
            TaskEdit {
                title: Patch::Set("Stretch well".into()),
                ..TaskEdit::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(t.due(), Some(today - Duration::days(5)));
    // A new schedule doesn't.
    let every_three =
        Schedule::new(Repeat::AfterDone(3), today - Duration::days(30))
            .unwrap();
    let t = app
        .update_task(
            &a,
            t.id,
            TaskEdit {
                schedule: Patch::Set(every_three),
                ..TaskEdit::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(t.due(), Some(today));
    let t = app.finish_task(&a, t.id, Outcome::Done).await.unwrap();
    assert_eq!(t.due(), Some(today + Duration::days(3)));
}

#[tokio::test]
async fn paused_tasks_and_tags_rest_and_wake_without_a_missed_day() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let today = a.user.clock().today();
    let mut task = new("Clean the kitchen", rule("FREQ=DAILY", &a, -30));
    task.tags = vec!["home/cleaning".into()];
    let t = app.add_task(&a, task).await.unwrap();
    assert_eq!(t.tags, ["home/cleaning"]);

    app.set_task_paused(&a, t.id, true).await.unwrap();
    assert_eq!(app.open_tasks(&a).await.unwrap().len(), 0);
    due_days_ago(&app, &a, t.id, 6).await;
    let t = app.set_task_paused(&a, t.id, false).await.unwrap();
    assert_eq!(t.due(), Some(today));

    app.set_tag_paused(&a, "home", true).await.unwrap();
    assert!(app.task(&a, t.id).await.unwrap().tag_paused);
    assert_eq!(app.open_tasks(&a).await.unwrap().len(), 0);
    due_days_ago(&app, &a, t.id, 2).await;
    app.set_tag_paused(&a, "home", false).await.unwrap();
    assert_eq!(app.task(&a, t.id).await.unwrap().due(), Some(today));

    // Tags count tasks, follow renames and come off.
    let tags = app.tags(&a).await.unwrap();
    assert_eq!((tags[0].tag.as_str(), tags[0].tasks), ("home/cleaning", 1));
    app.rename_tag(&a, "home", "house").await.unwrap();
    assert_eq!(app.task(&a, t.id).await.unwrap().tags, ["house/cleaning"]);
    app.remove_tag(&a, "house/cleaning").await.unwrap();
    assert_eq!(app.task(&a, t.id).await.unwrap().tags.len(), 0);
}

#[tokio::test]
async fn tokens_see_their_tags_and_read_only_ones_change_nothing() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let mut home = new("Water the plants", rule("FREQ=DAILY", &a, 0));
    home.tags = vec!["home".into()];
    let home = app.add_task(&a, home).await.unwrap();
    let other = app
        .add_task(&a, new("Call grandma", rule("FREQ=WEEKLY", &a, 0)))
        .await
        .unwrap();
    let limited = Access {
        user: a.user.clone(),
        actor: Actor::Agent {
            token_id: 1,
            can_write: false,
            can_review: false,
            tags: Some(vec!["home".into()]),
        },
    };
    let seen: Vec<i64> =
        app.tasks(&limited).await.unwrap().iter().map(|t| t.id).collect();
    assert_eq!(seen, [home.id]);
    assert!(matches!(
        app.task(&limited, other.id).await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        app.finish_task(&limited, home.id, Outcome::Done).await,
        Err(AppError::Forbidden(_))
    ));
    // Someone else's task isn't there at all.
    let b = user(&app, "someone").await;
    assert!(matches!(app.task(&b, home.id).await, Err(AppError::NotFound)));
    assert!(matches!(
        app.delete_task(&b, home.id).await,
        Err(AppError::NotFound)
    ));
    app.delete_task(&a, home.id).await.unwrap();
    assert_eq!(app.tasks(&a).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_task_needs_a_title() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    assert!(matches!(
        app.add_task(&a, new("  ", rule("FREQ=DAILY", &a, 0))).await,
        Err(AppError::BadRequest(_))
    ));
}
