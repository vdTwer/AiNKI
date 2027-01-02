//! A small REST API: list tags, create and read questions (cards), upload
//! images for new ones, and add, read, finish and skip tasks. Nothing else.
//!
//! It takes the same API tokens as the MCP server (Settings → Connected apps)
//! and calls the same service functions, so a token sees only its user's
//! questions within its tags and may write only if it was given write
//! access.

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, FromRequestParts, Path, Query, State},
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    AppState,
    auth::Access,
    cloze::Split,
    error::AppError,
    mcp::{AddTaskParams, task_json},
    service::{CardFilter, NewCard, NewTask, Outcome},
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/tags", get(list_tags))
        .route("/api/v1/cards", get(list_cards).post(create_card))
        .route("/api/v1/cards/{id}", get(get_card))
        .route("/api/v1/tasks", get(list_tasks).post(create_task))
        .route("/api/v1/tasks/{id}", get(get_task))
        .route("/api/v1/tasks/{id}/done", post(task_done))
        .route("/api/v1/tasks/{id}/skip", post(task_skip))
        // Decks became tags: an old client is told so, not just "not found".
        .route("/api/v1/decks", axum::routing::any(decks_gone))
        .route("/api/v1/decks/{*rest}", axum::routing::any(decks_gone))
        .route(
            "/api/v1/images",
            post(upload_image).layer(DefaultBodyLimit::max(
                crate::media::MAX_UPLOAD_BYTES + 64 * 1024,
            )),
        )
}

/// An [`AppError`] as a status and `{ "error": message }`.
pub struct ApiError(AppError);

impl From<AppError> for ApiError {
    fn from(e: AppError) -> Self {
        Self(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            AppError::NotFound => StatusCode::NOT_FOUND,
            AppError::Unauthorized => StatusCode::UNAUTHORIZED,
            AppError::Forbidden(_) => StatusCode::FORBIDDEN,
            AppError::BadRequest(_) => StatusCode::BAD_REQUEST,
            AppError::Conflict(_) => StatusCode::CONFLICT,
            AppError::Internal(e) => {
                tracing::error!("API request failed: {e:?}");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        let msg = match self.0 {
            AppError::Internal(_) => "internal server error".to_string(),
            AppError::Unauthorized => {
                "missing or invalid token: send Authorization: Bearer <token>"
                    .to_string()
            }
            e => e.to_string(),
        };
        (status, Json(json!({ "error": msg }))).into_response()
    }
}

type ApiResult<T = Json<Value>> = Result<T, ApiError>;

/// The caller, from the Bearer token.
pub struct Caller(Access);

impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        app: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token =
            crate::mcp::bearer(&parts.headers).ok_or(AppError::Unauthorized)?;
        app.token_access(token)
            .await
            .map(Self)
            .map_err(|_| AppError::Unauthorized.into())
    }
}

fn to_json(v: impl serde::Serialize) -> ApiResult {
    Ok(Json(serde_json::to_value(v).map_err(|e| AppError::Internal(e.into()))?))
}

async fn decks_gone() -> Response {
    (
        StatusCode::GONE,
        Json(json!({
            "error": "decks are gone: questions carry tags now. Use /api/v1/tags and /api/v1/cards, and update the AiNKI extension."
        })),
    )
        .into_response()
}

/// Every tag in reach, with how many questions, open questions, docs and
/// tasks carry it.
async fn list_tags(
    State(app): State<AppState>,
    Caller(a): Caller,
) -> ApiResult {
    to_json(app.tags(&a).await?)
}

#[derive(Deserialize)]
struct CardPage {
    /// Only questions with this tag, or a tag nested under it.
    tag: Option<String>,
    query: Option<String>,
    state: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn list_cards(
    State(app): State<AppState>,
    Caller(a): Caller,
    Query(p): Query<CardPage>,
) -> ApiResult {
    let filter = CardFilter {
        tag: p.tag,
        query: p.query,
        state: p.state,
        limit: p.limit,
        offset: p.offset,
        ..CardFilter::default()
    };
    Ok(Json(app.cards_json(&a, &filter).await?))
}

async fn get_card(
    State(app): State<AppState>,
    Caller(a): Caller,
    Path(id): Path<i64>,
) -> ApiResult {
    let card = app.card(&a, id).await?;
    Ok(Json(app.card_json(&a, &card, false).await?))
}

#[derive(Deserialize)]
struct NewCardBody {
    front: String,
    #[serde(default)]
    back: String,
    /// Its tags; none is fine.
    #[serde(default)]
    tags: Vec<String>,
    /// Older way to make a cloze: marked, list, sections or parts. A
    /// list, sections or parts are marked on the back.
    multi: Option<Split>,
    /// From `POST /api/v1/images`.
    front_image_id: Option<String>,
    back_image_id: Option<String>,
}

async fn create_card(
    State(app): State<AppState>,
    Caller(a): Caller,
    Json(c): Json<NewCardBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let back = match c.multi {
        Some(how) => crate::cloze::as_cloze(&c.back, how)?,
        None => c.back,
    };
    let new = NewCard {
        front_image: c.front_image_id,
        back_image: c.back_image_id,
        tags: c.tags,
        ..NewCard::new(&c.front, &back)
    };
    let card = app.create_card(&a, new).await?;
    Ok((StatusCode::CREATED, Json(app.card_json(&a, &card, false).await?)))
}

/// The request body is the image itself (PNG, JPEG, GIF or WebP); it is
/// stored as a PNG of at most 1200 px a side.
async fn upload_image(
    State(app): State<AppState>,
    Caller(a): Caller,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let m = app.store_image(&a, body.to_vec()).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "image_id": m.id, "width": m.width, "height": m.height })),
    ))
}

#[derive(Deserialize)]
struct TaskPage {
    /// Only the tasks open today.
    #[serde(default)]
    open: bool,
}

/// Tasks in reach, with their schedules and next days.
async fn list_tasks(
    State(app): State<AppState>,
    Caller(a): Caller,
    Query(p): Query<TaskPage>,
) -> ApiResult {
    let tasks =
        if p.open { app.open_tasks(&a).await? } else { app.tasks(&a).await? };
    let clock = a.user.clock();
    Ok(Json(Value::Array(tasks.iter().map(|t| task_json(t, &clock)).collect())))
}

async fn get_task(
    State(app): State<AppState>,
    Caller(a): Caller,
    Path(id): Path<i64>,
) -> ApiResult {
    Ok(Json(task_json(&app.task(&a, id).await?, &a.user.clock())))
}

/// A new task: `{ "title", "notes"?, "tags"?, "schedule": { "rule" | "after_days", "starts_on"? } }`.
async fn create_task(
    State(app): State<AppState>,
    Caller(a): Caller,
    Json(p): Json<AddTaskParams>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let clock = a.user.clock();
    let schedule = crate::mcp::schedule_of(&p.schedule, clock.today())
        .map_err(AppError::bad)?;
    let tags = ainki_core::tag::set(&p.tags.unwrap_or_default().join(" "))
        .map_err(AppError::bad)?;
    let new = NewTask {
        title: p.title,
        notes: p.notes.unwrap_or_default(),
        schedule,
        tags,
    };
    let t = app.add_task(&a, new).await?;
    Ok((StatusCode::CREATED, Json(task_json(&t, &clock))))
}

async fn task_done(
    State(app): State<AppState>,
    Caller(a): Caller,
    Path(id): Path<i64>,
) -> ApiResult {
    Ok(Json(task_json(
        &app.finish_task(&a, id, Outcome::Done).await?,
        &a.user.clock(),
    )))
}

#[derive(Deserialize)]
struct SkipBody {
    reason: String,
}

/// Skipping takes a reason: `{ "reason": "..." }`.
async fn task_skip(
    State(app): State<AppState>,
    Caller(a): Caller,
    Path(id): Path<i64>,
    Json(b): Json<SkipBody>,
) -> ApiResult {
    Ok(Json(task_json(
        &app.finish_task(&a, id, Outcome::Skipped(b.reason)).await?,
        &a.user.clock(),
    )))
}
