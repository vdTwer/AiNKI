//! Tasks on the website: the form sets a schedule and previews it, Today
//! lists the open ones, and they come after the questions one after
//! another, done or skipped with a reason.

use super::*;
use crate::service::NewCard;

fn get(path: &str, cookie: &str) -> Request<Body> {
    Request::get(path)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn a_task_is_set_previewed_and_done_after_the_questions() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let today = a.user.clock().today();

    let form = text(send(&app, get("/tasks/new", &cookie)).await).await;
    assert!(form.contains(r#"name="repeat""#), "{form}");
    assert!(form.contains("Every day."), "{form}");

    // The preview says the schedule in words and lists its next days.
    let res = submit(
        &app,
        &cookie,
        "/tasks/preview",
        "starts_on=2027-01-06&repeat=week&every=2&weekdays=we&ends=never",
    )
    .await;
    let preview = text(res).await;
    assert!(preview.contains("Every other week on Wednesday."), "{preview}");
    assert!(preview.contains("Wednesday, 20 January 2027"), "{preview}");
    let res = submit(
        &app,
        &cookie,
        "/tasks/preview",
        "starts_on=2027-01-06&repeat=rule&rule=FREQ%3DHOURLY",
    )
    .await;
    assert!(text(res).await.contains("not hours"));

    // A problem keeps what was typed.
    let res = submit(
        &app,
        &cookie,
        "/tasks/new",
        "title=Stretch&starts_on=&repeat=day&every=1",
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let page = text(res).await;
    assert!(page.contains("Pick the day it starts"), "{page}");
    assert!(page.contains(r#"value="Stretch""#), "{page}");

    let body = format!(
        "title=Stretch&notes=Ten+minutes&tags=health&starts_on={today}&repeat=day&every=1&ends=never"
    );
    let res = submit(&app, &cookie, "/tasks/new", &body).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let id = app.tasks(&a).await.unwrap()[0].id;
    assert_eq!(location(&res), format!("/tasks/{id}"));
    let page = text(send(&app, get(location(&res), &cookie)).await).await;
    assert!(page.contains("Every day. Open today."), "{page}");

    // Today counts it apart from the questions.
    // One question due for review: answered Good, it is gone for days.
    let card = app.create_card(&a, NewCard::new("2 + 2", "4")).await.unwrap();
    sqlx::query("UPDATE cards SET state = 2, stability = 30, difficulty = 5, reps = 3, due = ?, last_review = ? WHERE id = ?")
        .bind(crate::now() - 60)
        .bind(crate::now() - 30 * 86_400)
        .bind(card.id)
        .execute(&app.db)
        .await
        .unwrap();
    let home = text(send(&app, get("/", &cookie)).await).await;
    assert!(home.contains("Tasks · 1 open"), "{home}");
    assert!(home.contains("1 question</span> today."), "{home}");

    // Studying asks the question first, then the task.
    let study = text(send(&app, get("/study", &cookie)).await).await;
    assert!(study.contains("2 + 2"), "{study}");
    app.answer_card(&a, card.id, crate::scheduler::Rating::Good, None, None)
        .await
        .unwrap();
    let study = text(send(&app, get("/study", &cookie)).await).await;
    assert!(
        study.contains("task-run")
            && study.contains("Stretch")
            && study.contains("Completed"),
        "{study}"
    );

    // A skip needs a reason.
    let res = submit(
        &app,
        &cookie,
        &format!("/tasks/{id}/skip"),
        "reason=+&back=%2Fstudy",
    )
    .await;
    assert_eq!(location(&res), "/study");
    assert_eq!(flash(&res), "Say why you can't do it");
    let res =
        submit(&app, &cookie, &format!("/tasks/{id}/done"), "back=%2Fstudy")
            .await;
    // In a run the next task is answer enough: no message.
    assert_eq!((location(&res), flash(&res).as_str()), ("/study", ""));
    let end = text(send(&app, get("/study", &cookie)).await).await;
    assert!(end.contains("One task done."), "{end}");
    let home = text(send(&app, get("/", &cookie)).await).await;
    assert!(
        home.contains("Tasks · all done today") && home.contains("Undo"),
        "{home}"
    );

    // Taken back, it is open again; skipped, its reason is kept.
    submit(&app, &cookie, &format!("/tasks/{id}/undo"), "back=%2F").await;
    let res = submit(
        &app,
        &cookie,
        &format!("/tasks/{id}/skip"),
        "reason=Sore+back&back=%2Ftasks%2Frun",
    )
    .await;
    assert_eq!(location(&res), "/tasks/run");
    let page =
        text(send(&app, get(&format!("/tasks/{id}"), &cookie)).await).await;
    assert!(page.contains("Sore back"), "{page}");
    // Nothing left: the run goes home.
    let res = send(&app, get("/tasks/run", &cookie)).await;
    assert_eq!(location(&res), "/");
}

#[tokio::test]
async fn the_form_edits_a_schedule_and_deletes_a_task() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let cookie = login_cookie(&app, "kolja").await;
    let res = submit(&app, &cookie, "/tasks/new", "title=Bathroom&starts_on=2027-01-06&repeat=month&every=1&month_by=weekday&month_nth=-1&month_weekday=fr&ends=times&times=3").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let t = app.tasks(&a).await.unwrap().remove(0);
    assert_eq!(t.rule.as_deref(), Some("FREQ=MONTHLY;BYDAY=-1FR;COUNT=3"));
    let page =
        text(send(&app, get(&format!("/tasks/{}", t.id), &cookie)).await).await;
    assert!(
        page.contains("Every month on the last Friday, three times."),
        "{page}"
    );
    assert!(page.contains(r#"<option value="weekday" selected>"#), "{page}");

    let res = submit(
        &app,
        &cookie,
        &format!("/tasks/{}", t.id),
        "title=Bathroom&starts_on=2027-01-06&repeat=after&after_days=10",
    )
    .await;
    assert_eq!(flash(&res), "Saved.");
    assert_eq!(app.task(&a, t.id).await.unwrap().after_days, Some(10));
    let list = text(send(&app, get("/tasks", &cookie)).await).await;
    assert!(list.contains("Ten days after it is done"), "{list}");

    let res =
        submit(&app, &cookie, &format!("/tasks/{}/delete", t.id), "").await;
    assert_eq!(location(&res), "/tasks");
    assert_eq!(app.tasks(&a).await.unwrap().len(), 0);
}
