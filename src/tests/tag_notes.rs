//! A tag's description: what its questions should teach, kept beside the
//! tag and following it through renames.

use super::{app, user};
use crate::{
    auth::{Access, Actor},
    error::AppError,
    service::NewCard,
};

fn described(tags: &[crate::service::TagCount]) -> Vec<(&str, &str)> {
    tags.iter().map(|t| (t.tag.as_str(), t.description.as_str())).collect()
}

#[tokio::test]
async fn a_tag_keeps_its_description_through_a_rename() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    for tag in ["net/tcp", "net/udp"] {
        app.create_card(&a, NewCard::new("q", "a").tagged(tag)).await.unwrap();
    }
    let golden =
        "Golden questions:\n- How does TCP keep a connection reliable?";
    app.set_tag_description(&a, "#Net/TCP", golden).await.unwrap();
    assert_eq!(
        described(&app.tags(&a).await.unwrap()),
        [("net/tcp", golden), ("net/udp", "")]
    );

    // Renaming the parent carries it along.
    app.rename_tag(&a, "net", "networking").await.unwrap();
    assert_eq!(
        described(&app.tags(&a).await.unwrap()),
        [("networking/tcp", golden), ("networking/udp", "")]
    );
    // Joining a tag that has its own keeps that one.
    app.set_tag_description(&a, "networking/udp", "UDP").await.unwrap();
    app.rename_tag(&a, "networking/tcp", "networking/udp").await.unwrap();
    assert_eq!(
        described(&app.tags(&a).await.unwrap()),
        [("networking/udp", "UDP")]
    );

    // Empty clears it; too long is refused.
    app.set_tag_description(&a, "networking/udp", "  ").await.unwrap();
    assert_eq!(
        described(&app.tags(&a).await.unwrap()),
        [("networking/udp", "")]
    );
    let long = "x".repeat(2_001);
    assert!(matches!(
        app.set_tag_description(&a, "networking/udp", &long).await,
        Err(AppError::BadRequest(_))
    ));
    assert!(matches!(
        app.set_tag_description(&a, "not a tag!", "x").await,
        Err(AppError::BadRequest(_))
    ));
}

#[tokio::test]
async fn removing_a_tag_drops_its_description() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    app.create_card(&a, NewCard::new("q", "a").tagged("bio")).await.unwrap();
    app.set_tag_description(&a, "bio", "Cells").await.unwrap();
    app.remove_tag(&a, "bio").await.unwrap();
    app.create_card(&a, NewCard::new("q2", "a").tagged("bio")).await.unwrap();
    assert_eq!(described(&app.tags(&a).await.unwrap()), [("bio", "")]);
}

#[tokio::test]
async fn a_token_describes_only_tags_in_its_reach() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let agent = |write: bool, tags: Option<Vec<String>>| Access {
        user: a.user.clone(),
        actor: Actor::Agent {
            token_id: 1,
            can_write: write,
            can_review: true,
            tags,
        },
    };
    let bio = Some(vec!["bio".to_string()]);
    app.set_tag_description(&agent(true, bio.clone()), "bio/cells", "Cells")
        .await
        .unwrap();
    assert!(matches!(
        app.set_tag_description(&agent(true, bio), "chem", "x").await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        app.set_tag_description(&agent(false, None), "bio", "x").await,
        Err(AppError::Forbidden(_))
    ));
}

#[tokio::test]
async fn a_share_brings_the_description_when_the_friend_has_none() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    let b = user(&app, "friend").await;
    app.create_card(&a, NewCard::new("q", "a").tagged("spanish"))
        .await
        .unwrap();
    app.set_tag_description(&a, "spanish", "Order food in Spanish")
        .await
        .unwrap();
    let share = app.share_tag(&a, "spanish", &b.user.handle()).await.unwrap();
    app.accept_share(&b, share.id).await.unwrap();
    assert_eq!(
        described(&app.tags(&b).await.unwrap()),
        [("spanish", "Order food in Spanish")]
    );
}

#[tokio::test]
async fn found_descriptions_come_back_to_their_tags() {
    let app = app().await;
    let a = user(&app, "kolja").await;
    for tag in ["networking/tcp", "spanish", "history"] {
        app.create_card(&a, NewCard::new("q", "a").tagged(tag)).await.unwrap();
    }
    app.set_tag_description(&a, "history", "Mine").await.unwrap();
    let u = a.user_id();
    let lines = format!(
        r#"{{"user_id": {u}, "name": "Networking::TCP", "description": "Golden questions:\n- How?", "source": "ainki.db@1"}}
{{"user_id": {u}, "name": "Networking::TCP", "description": "Golden questions:\n- How?", "source": "ainki.db@2"}}
{{"user_id": {u}, "name": "History", "description": "Old", "source": "ainki.db@3"}}
{{"user_id": {u}, "name": "Spanish", "description": "One", "source": "ainki.db@4"}}
{{"user_id": {u}, "name": "Spanish", "description": "Two", "source": "ainki.db@5"}}
{{"user_id": {u}, "name": "Empty", "description": " ", "source": "ainki.db@6"}}
{{"user_id": 999, "name": "Ghost", "description": "Boo", "source": "ainki.db@7"}}

"#
    );
    let done =
        crate::tags::restore_descriptions(&app.db, &lines).await.unwrap();
    assert_eq!(
        done,
        crate::tags::Restored {
            written: 1,
            kept: 1,
            skipped: 2,
            conflicts: vec![(
                u,
                "spanish".into(),
                vec!["One".into(), "Two".into()]
            )],
        }
    );
    assert_eq!(
        described(&app.tags(&a).await.unwrap()),
        [
            ("history", "Mine"),
            ("networking/tcp", "Golden questions:\n- How?"),
            ("spanish", "")
        ]
    );
    let bad = crate::tags::restore_descriptions(&app.db, "{}\n").await;
    assert!(
        matches!(bad, Err(AppError::BadRequest(m)) if m.starts_with("line 1:"))
    );
}
