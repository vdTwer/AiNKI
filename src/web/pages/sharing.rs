//! Accepting, declining or cancelling an offer of a tag's questions and
//! docs. Offering one is on the tag's page.

#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;

pub(crate) async fn share_action(
    State(app): State<AppState>,
    user: WebUser,
    Path((id, action)): Path<(i64, String)>,
) -> WebResult {
    let access = user.access();
    or_back(
        "/",
        async {
            match action.as_str() {
                "accept" => {
                    let tag = app.accept_share(&access, id).await?;
                    Ok(redirect_msg(
                        tag_href(&tag),
                        &format!("Added to your library, tagged {tag}."),
                    ))
                }
                "decline" => {
                    app.decline_share(&access, id).await?;
                    Ok(redirect_msg("/", "Share declined."))
                }
                "cancel" => {
                    let tag = app.cancel_share(&access, id).await?;
                    Ok(redirect_msg(
                        format!("{}#share", tag_href(&tag)),
                        "Share cancelled.",
                    ))
                }
                _ => Err(AppError::bad("unknown action")),
            }
        }
        .await,
    )
}
