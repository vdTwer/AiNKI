//! MCP server for AI agents (Streamable HTTP, stateless, Bearer token auth).
//!
//! Every tool calls the same service functions as the website, so an agent
//! can do anything a person can, limited by the token's permissions.
//!
//! Agents read the app's words: question, open question, doc, namespace.
//! The service and the REST API still say card and deck, so every answer
//! passes through [`spoken`], and namespaces are named by their path.
//! What agents are taught (instructions, guide, prompts) is in `guide`.

use std::collections::HashMap;

use axum::{
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::Engine;
use http::request::Parts;
use rmcp::{
    ServerHandler,
    handler::server::{
        router::{prompt::PromptRouter, tool::ToolRouter},
        tool::Extension,
        wrapper::Parameters,
    },
    model::{
        CallToolResult, ContentBlock, GetPromptResult, Implementation,
        PromptMessage, Role, ServerCapabilities, ServerConfig,
    },
    prompt, prompt_handler, prompt_router, tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService,
        session::never::NeverSessionManager,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{
    AppState,
    auth::{Access, Actor},
    error::AppError,
    import, num,
    scheduler::Rating,
    service::namespace_path as path,
    service::{
        CardFilter, CardInput, Deck, DeckStatus, DocEdit, DocFilter,
        ExamChange, Patch, QuestionSettings, Questions,
    },
};

mod guide;

pub fn service(
    app: AppState,
) -> StreamableHttpService<AinkiMcp, NeverSessionManager> {
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        // Requests must carry a Bearer token, so DNS rebinding is not a risk;
        // self-hosters run this behind arbitrary hostnames.
        .disable_allowed_hosts()
        .with_max_request_body_bytes(
            import::MAX_IMPORT_BYTES * 4 / 3 + 1024 * 1024,
        );
    StreamableHttpService::new(
        move || Ok(AinkiMcp::new(app.clone())),
        std::sync::Arc::default(),
        config,
    )
}

/// The Bearer token of a request, if it carries one.
pub fn bearer(headers: &http::HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(
        |v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")),
    )
}

/// Resolve the Bearer token into an [`Access`] for the tools.
pub async fn auth(
    State(app): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let token = bearer(req.headers()).map(str::to_string);
    let access = match token {
        Some(t) => app.token_access(&t).await.ok(),
        None => None,
    };
    if let Some(a) = access {
        req.extensions_mut().insert(a);
        next.run(req).await
    } else {
        // Tells MCP clients where to start the OAuth flow (RFC 9728).
        let base = crate::oauth::base_url(&app, req.headers());
        let challenge = format!(
            "Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\""
        );
        (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, challenge)],
            "missing or invalid access token: connect through OAuth, or create a token in AiNKI under Settings → Connected apps",
        )
            .into_response()
    }
}

#[derive(Clone)]
pub struct AinkiMcp {
    app: AppState,
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
    #[allow(dead_code)]
    prompt_router: PromptRouter<Self>,
}

type ToolResult = Result<String, String>;

fn access(parts: &Parts) -> Result<Access, String> {
    parts
        .extensions
        .get::<Access>()
        .cloned()
        .ok_or_else(|| "not authenticated".to_string())
}

/// A service error in the app's words.
fn err(e: AppError) -> String {
    match e {
        AppError::Internal(e) => {
            tracing::error!("MCP tool failed: {e:?}");
            "internal server error".into()
        }
        e => crate::web::spoken(&e.to_string()),
    }
}

/// Namespace paths by id, as [`spoken`] needs them.
type Names = HashMap<i64, String>;

/// A key in the app's words: card is question, deck is namespace.
fn spoken_key(k: &str) -> String {
    k.replace("card", "question").replace("deck", "namespace")
}

/// An answer in the app's words. Keys that say card or deck say question
/// or namespace; a namespace id becomes its path (`namespace`), and a
/// nested namespace object becomes its path too. Values, the text people
/// wrote among them, stay as they are.
fn spoken(v: Value, names: &Names) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, v) in m {
                let (k, v) = match (k.as_str(), v) {
                    ("deck_id", Value::Number(n)) => {
                        let Some(name) =
                            n.as_i64().and_then(|id| names.get(&id))
                        else {
                            continue;
                        };
                        ("namespace".to_string(), json!(name))
                    }
                    ("deck", Value::Object(d)) => (
                        "namespace".to_string(),
                        d.get("name").cloned().unwrap_or(Value::Null),
                    ),
                    (_, v) => (spoken_key(&k), spoken(v, names)),
                };
                out.entry(k).or_insert(v);
            }
            Value::Object(out)
        }
        Value::Array(a) => {
            Value::Array(a.into_iter().map(|v| spoken(v, names)).collect())
        }
        v => v,
    }
}

/// A namespace as agents see it: its path first, no id.
fn namespace_json(v: impl Serialize) -> Result<Value, String> {
    let Value::Object(mut m) =
        serde_json::to_value(v).map_err(|e| e.to_string())?
    else {
        return Err("a namespace is an object".into());
    };
    m.remove("id");
    let mut out = Map::new();
    out.insert("namespace".into(), m.remove("name").unwrap_or_default());
    out.extend(m);
    Ok(Value::Object(out))
}

fn text(v: impl Serialize) -> ToolResult {
    serde_json::to_string_pretty(&v).map_err(|e| e.to_string())
}

fn decode_b64(data: &str) -> Result<Vec<u8>, String> {
    // Accept data URLs too.
    let data = data.split_once("base64,").map_or(data, |(_, d)| d);
    let cleaned: String = data.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .map_err(|e| format!("invalid base64: {e}"))
}

/// An image id from the agent: absent keeps the image, empty clears it.
fn image_patch(s: Option<String>) -> Patch<Option<String>> {
    s.map_or(Patch::Keep, |v| {
        Patch::Set(Some(v).filter(|v| !v.trim().is_empty()))
    })
}

/// A question's own settings, as agents see and set them.
fn settings_json(card: &crate::service::Card) -> Value {
    json!({
        "aim": card.desired_retention,
        "exam_date": card.exam_date.map(|d| d.to_string()),
        "time_limit": card.time_limit,
        "typed_answers": card.typed_answers,
    })
}

/// Settings a question can carry; each is optional and only what is given
/// changes.
#[derive(Deserialize, JsonSchema, Default)]
pub struct SettingsFields {
    /// The chance of recall the question is scheduled for, 0.70-0.99 (the
    /// account's aim, usually 0.9, unless set). Higher costs more reviews.
    pub aim: Option<f64>,
    /// Exam date as YYYY-MM-DD: nothing is scheduled past it. An empty
    /// string clears it.
    pub exam_date: Option<String>,
    /// Seconds to answer on the website once seen before, 0-600; 0 for no
    /// limit. A timeout counts as a miss.
    pub time_limit: Option<i64>,
    /// Ask for a typed answer on the website before the answer is shown.
    pub typed_answers: Option<bool>,
}

impl SettingsFields {
    fn settings(&self) -> Result<QuestionSettings, String> {
        let exam_date = match self.exam_date.as_deref().map(str::trim) {
            None => None,
            Some("") => Some(ExamChange::Clear),
            Some(d) => Some(ExamChange::Set(
                chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").map_err(
                    |_| format!("the exam date '{d}' is not YYYY-MM-DD"),
                )?,
            )),
        };
        let s = QuestionSettings {
            desired_retention: self.aim,
            exam_date,
            time_limit: self.time_limit,
            typed_answers: self.typed_answers,
        };
        s.check().map_err(err)?;
        Ok(s)
    }

    const fn is_given(&self) -> bool {
        self.aim.is_some()
            || self.exam_date.is_some()
            || self.time_limit.is_some()
            || self.typed_answers.is_some()
    }
}

impl AinkiMcp {
    fn new(app: AppState) -> Self {
        Self {
            app,
            tool_router: Self::tool_router(),
            prompt_router: Self::prompt_router(),
        }
    }

    async fn names(&self, a: &Access) -> Result<Names, String> {
        Ok(self
            .app
            .decks(a)
            .await
            .map_err(err)?
            .into_iter()
            .map(|d| (d.id, path(&d.name)))
            .collect())
    }

    /// An answer in the app's words (see [`spoken`]).
    async fn out(&self, a: &Access, v: impl Serialize) -> ToolResult {
        let v = serde_json::to_value(v).map_err(|e| e.to_string())?;
        text(spoken(v, &self.names(a).await?))
    }

    /// The namespace at a path, if the token sees one there. Paths are
    /// compared tidied and in any case, so older names with spaces around
    /// `::` are found too.
    async fn find(&self, a: &Access, at: &str) -> Result<Option<Deck>, String> {
        let want = path(at).to_lowercase();
        Ok(self
            .app
            .decks(a)
            .await
            .map_err(err)?
            .into_iter()
            .find(|d| path(&d.name).to_lowercase() == want))
    }

    /// The ids of the namespaces that hold something: empty ones are not
    /// shown, as on the website.
    async fn shown(&self, a: &Access) -> Result<Vec<i64>, String> {
        Ok(self
            .app
            .namespaces(a)
            .await
            .map_err(err)?
            .into_iter()
            .map(|d| d.id)
            .collect())
    }

    /// The namespace at a path, which must exist.
    async fn namespace(&self, a: &Access, at: &str) -> Result<Deck, String> {
        self.find(a, at).await?.ok_or_else(|| {
            format!(
                "there is no namespace '{}' (see list_namespaces)",
                path(at)
            )
        })
    }

    /// The namespace at a path, made when nothing is there yet.
    async fn namespace_to_write(
        &self,
        a: &Access,
        at: &str,
    ) -> Result<Deck, String> {
        if let Some(d) = self.find(a, at).await? {
            return Ok(d);
        }
        self.app
            .namespace(a, at)
            .await
            .map(|(d, _)| d)
            .map_err(|e| format!("can't write into '{}': {}", path(at), err(e)))
    }

    /// An optional namespace path as an id.
    async fn namespace_id(
        &self,
        a: &Access,
        at: Option<&str>,
    ) -> Result<Option<i64>, String> {
        match at {
            Some(at) => Ok(Some(self.namespace(a, at).await?.id)),
            None => Ok(None),
        }
    }

    async fn question_json(
        &self,
        a: &Access,
        card: &crate::service::Card,
        studying: bool,
    ) -> Result<Value, String> {
        let mut v = self.app.card_json(a, card, studying).await.map_err(err)?;
        if let Some(o) = v.as_object_mut() {
            o.insert("settings".into(), settings_json(card));
        }
        Ok(v)
    }

    /// Adds one question, or an open question when it has no back. Its
    /// settings are checked before it is written.
    async fn add_one(
        &self,
        a: &Access,
        ns: i64,
        q: NewQuestion,
        made: &mut Vec<i64>,
        open: &mut Vec<i64>,
    ) -> Result<(), String> {
        if q.back.trim().is_empty() && q.back_image_id.is_none() {
            if q.settings.is_given() {
                return Err(
                    "an open question takes settings once it is answered"
                        .into(),
                );
            }
            let o = self
                .app
                .add_open_question(a, ns, &q.front)
                .await
                .map_err(err)?;
            open.push(o.id);
            return Ok(());
        }
        let settings = q.settings.settings()?;
        let c = self
            .app
            .create_card(
                a,
                ns,
                crate::service::NewCard {
                    front_image: q.front_image_id.clone(),
                    back_image: q.back_image_id.clone(),
                    ..crate::service::NewCard::new(&q.front, &q.back)
                },
            )
            .await
            .map_err(err)?;
        made.push(c.id);
        if !settings.is_empty() {
            self.app
                .set_question_settings(
                    a,
                    &Questions::These(vec![c.id]),
                    &settings,
                )
                .await
                .map_err(err)?;
        }
        Ok(())
    }

    /// A doc with what an agent needs to work on it: its text and tags,
    /// the docs linking to it, its questions with how well each is
    /// remembered, and its open questions.
    async fn doc_json(&self, a: &Access, id: i64) -> Result<Value, String> {
        let doc = self.app.doc(a, id).await.map_err(err)?;
        let backlinks = self.app.backlinks(a, id).await.map_err(err)?;
        let memory = self.app.doc_memory(a, id).await.map_err(err)?;
        let open = self.app.doc_open_questions(a, id).await.map_err(err)?;
        let mut v = serde_json::to_value(&doc).map_err(|e| e.to_string())?;
        if let Some(o) = v.as_object_mut() {
            o.insert(
                "backlinks".into(),
                json!(backlinks.iter().map(|e| json!({ "id": e.id, "title": e.title, "deck_id": e.deck_id })).collect::<Vec<_>>()),
            );
            o.insert(
                "questions".into(),
                json!(memory.iter().map(|(c, m)| json!({ "question_id": c.id, "front": c.front, "memory": m })).collect::<Vec<_>>()),
            );
            o.insert(
                "open_questions".into(),
                json!(
                    open.iter()
                        .map(|q| json!({ "id": q.id, "front": q.front }))
                        .collect::<Vec<_>>()
                ),
            );
        }
        Ok(v)
    }

    /// After a miss: the passage of the doc the question comes from, to
    /// reread now. `None` when it has no doc, or nothing but questions
    /// around it.
    async fn repair(
        &self,
        a: &Access,
        card: &crate::service::Card,
    ) -> Result<Option<Value>, String> {
        let Some((doc, q)) = self.app.card_doc(a, card).await.map_err(err)?
        else {
            return Ok(None);
        };
        Ok(ainki_core::doc::passage(&doc.body, q.range.start).map(|p| {
            json!({
                "doc_id": doc.id,
                "doc_title": doc.title,
                "heading": p.heading,
                "passage": p.text,
                "say": "Show this passage now, before the next question: it explains the answer.",
            })
        }))
    }
}

// ----- parameter types ------------------------------------------------------

#[derive(Deserialize, JsonSchema)]
pub struct GuideParams {
    /// flow, writing, docs, studying or improving.
    pub topic: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct NamespaceParam {
    /// Namespace path, such as `Biology::Cells` (see `list_namespaces`).
    pub namespace: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct OptionalNamespaceParam {
    /// Limit to this namespace path. Omit for all.
    pub namespace: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct UpdateNamespaceParams {
    /// The namespace's path now.
    pub namespace: String,
    /// A new path. Docs that link into it keep working.
    pub rename_to: Option<String>,
    /// What its questions should teach in the end.
    pub description: Option<String>,
    /// active, paused or archived. A paused namespace stays listed but none
    /// of its questions are studied; archived also puts it away. Back to
    /// active wakes the questions the pause suspended; questions suspended
    /// one by one stay so.
    pub status: Option<NamespaceStatus>,
}

/// Whether a namespace is studied.
#[derive(Deserialize, JsonSchema, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum NamespaceStatus {
    Active,
    Paused,
    Archived,
}

impl From<NamespaceStatus> for DeckStatus {
    fn from(s: NamespaceStatus) -> Self {
        match s {
            NamespaceStatus::Active => Self::Active,
            NamespaceStatus::Paused => Self::Paused,
            NamespaceStatus::Archived => Self::Archived,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct MergeParams {
    /// Two or more namespace paths. Their questions go into the new one in
    /// this order.
    pub namespaces: Vec<String>,
    /// Path of the new namespace; nothing may be there yet.
    pub into: String,
    pub description: Option<String>,
    /// Copy each question's review progress, so known ones stay known (one
    /// may then come due in both places). Default false: the copies are new.
    #[serde(default)]
    pub keep_progress: bool,
    /// Delete the old namespaces: their questions and docs move into the
    /// new one (with their history) instead of being copied. Irreversible;
    /// confirm with the user first. Default false.
    #[serde(default)]
    pub delete_old: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct DeleteNamespaceParams {
    pub namespace: String,
    /// Must be true. Deletes the namespace with every question and doc in it.
    pub confirm: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListQuestionsParams {
    pub namespace: Option<String>,
    /// Case-insensitive text search in front and back.
    pub query: Option<String>,
    /// One of: new, learning, review, relearning, due, suspended. Omit for
    /// all.
    pub state: Option<String>,
    /// Max results (1-500, default 50).
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct GetQuestionParams {
    pub question_id: i64,
    /// Include the review history.
    #[serde(default)]
    pub include_history: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct NewQuestion {
    /// The question, in Markdown.
    pub front: String,
    /// The answer, in Markdown. Leave it out or empty for an open question.
    #[serde(default)]
    pub back: String,
    /// Image id from `upload_image` to show with the question.
    pub front_image_id: Option<String>,
    /// Image id from `upload_image` to show with the answer.
    pub back_image_id: Option<String>,
    /// Only what differs from the account's defaults; most questions need
    /// none. Not for an open question.
    #[serde(flatten)]
    pub settings: SettingsFields,
}

#[derive(Deserialize, JsonSchema)]
pub struct AddQuestionsParams {
    /// Namespace path, such as `Biology::Cells`. A new path comes into
    /// being (needs a token for all namespaces).
    pub namespace: String,
    /// Up to 500.
    pub questions: Vec<NewQuestion>,
}

#[derive(Deserialize, JsonSchema)]
pub struct UpdateQuestionParams {
    pub question_id: i64,
    pub front: Option<String>,
    pub back: Option<String>,
    /// New image id; empty string removes the image.
    pub front_image_id: Option<String>,
    /// New image id; empty string removes the image.
    pub back_image_id: Option<String>,
    /// Move it to this namespace path (made if new).
    pub namespace: Option<String>,
    #[serde(flatten)]
    pub settings: SettingsFields,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetSettingsParams {
    /// These questions; or give `doc_id` or `namespace` instead.
    pub question_ids: Option<Vec<i64>>,
    /// The questions written in this doc.
    pub doc_id: Option<i64>,
    /// The questions in this namespace path and the ones under it.
    pub namespace: Option<String>,
    /// At least one setting.
    #[serde(flatten)]
    pub settings: SettingsFields,
}

#[derive(Deserialize, JsonSchema)]
pub struct QuestionIdsParams {
    pub question_ids: Vec<i64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SuspendParams {
    pub question_ids: Vec<i64>,
    /// true to suspend (keep out of study), false to unsuspend.
    pub suspended: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct SplitPart {
    pub front: String,
    pub back: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct SplitParams {
    pub question_id: i64,
    /// The new questions, at least two.
    pub questions: Vec<SplitPart>,
    /// Keep the original too. Default false.
    pub keep_original: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListOpenParams {
    pub namespace: Option<String>,
    /// Only those ready to answer now. Default false.
    #[serde(default)]
    pub ready_only: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct AnswerOpenParams {
    pub open_question_id: i64,
    /// The answer, in Markdown. In a doc it is written there too.
    pub answer: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct OpenIdParam {
    pub open_question_id: i64,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListDocsParams {
    pub namespace: Option<String>,
    /// Only docs with this tag.
    pub tag: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct GetDocParams {
    pub doc_id: Option<i64>,
    /// Instead of `doc_id`: a title as a link names it ("Cells", or
    /// "Science/Biology/Cells" for another namespace).
    pub title: Option<String>,
    /// Where a title is looked up first.
    pub namespace: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CreateDocParams {
    /// Namespace path (made if new).
    pub namespace: String,
    /// One line, at most 120 characters, none of [ ] | # ^ / \.
    pub title: String,
    /// Markdown; > [!question] callouts in it become questions.
    #[serde(default)]
    pub body: String,
    /// Tags such as "bio" or "lang/es".
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct UpdateDocParams {
    pub doc_id: i64,
    pub title: Option<String>,
    /// The whole new text.
    pub body: Option<String>,
    /// Text to add at the end, after a blank line (with or instead of body).
    pub append: Option<String>,
    /// The whole new tag set; [] removes all.
    pub tags: Option<Vec<String>>,
    /// Move it to this namespace path (made if new).
    pub namespace: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DeleteDocParams {
    pub doc_id: i64,
    /// Must be true. Its questions stay, without the doc; its open
    /// questions go.
    pub confirm: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct UploadImageParams {
    /// Image bytes as base64 (PNG, JPEG, GIF, WebP or BMP; a data: URL also
    /// works). It is converted to a grayscale PNG for e-ink displays.
    pub data_base64: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct ImageIdParam {
    pub image_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RatingParam {
    Again,
    Hard,
    Good,
    Easy,
    /// A new question's first look: the user has read front and back.
    /// Rates nothing.
    Seen,
}

#[derive(Deserialize, JsonSchema)]
pub struct AnswerParams {
    pub question_id: i64,
    /// 'good' if the user recalled the answer, 'again' if not; 'seen' after
    /// a first look. Leave out for clozes when giving missed.
    pub rating: Option<RatingParam>,
    /// Clozes only: numbers of the asked parts the user missed (as in
    /// items). [] means all recalled.
    pub missed: Option<Vec<i64>>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DismissFlagParams {
    pub question_id: i64,
    /// leech, split or duplicate
    pub kind: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct WorkloadParams {
    /// 30, 90 or 365. Default 30.
    pub days: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ImportCsvParams {
    /// Namespace path (made if new).
    pub namespace: String,
    /// CSV/TSV text, one question per line: front,back.
    pub csv: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct ImportApkgParams {
    /// The .apkg file as base64.
    pub data_base64: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct ShareParams {
    pub namespace: String,
    /// The other user's handle, e.g. "anna#0420".
    pub user: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct ShareIdParam {
    /// Id from `list_shares`.
    pub share_id: i64,
}

#[derive(Deserialize, JsonSchema)]
pub struct PromptArgs {
    /// A namespace path to work in.
    pub namespace: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CaptureArgs {
    /// What to learn from: pasted text, a link, a file name, a topic.
    pub source: Option<String>,
    /// A namespace path to write into.
    pub namespace: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AskArgs {
    /// The question to keep for later.
    pub question: Option<String>,
    /// A namespace path to keep it in.
    pub namespace: Option<String>,
}

// ----- tools ------------------------------------------------------------------

#[tool_router]
impl AinkiMcp {
    #[tool(
        description = "Start here. Who the user is, what this token may do, every namespace with what is due, open questions ready to answer, questions needing attention, and the next steps worth taking."
    )]
    async fn get_overview(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let shown = self.shown(&a).await?;
        let spaces: Vec<_> = self
            .app
            .deck_summaries(&a)
            .await
            .map_err(err)?
            .into_iter()
            .filter(|s| shown.contains(&s.deck.id))
            .collect();
        let due: i64 =
            spaces.iter().map(super::service::DeckSummary::due_total).sum();
        let total: i64 = spaces.iter().map(|s| s.total).sum();
        let (can_write, can_review, all) = match &a.actor {
            Actor::Agent { can_write, can_review, decks, .. } => {
                (*can_write, *can_review, decks.is_none())
            }
            Actor::Web => (true, true, true),
        };
        let offers = self.app.offers(&a).await.map_err(err)?;
        let open = offers.len();
        let ready = offers.iter().filter(|o| o.readiness.is_ready()).count();
        let docs =
            self.app.docs(&a, &DocFilter::default()).await.map_err(err)?;
        let attention = self.app.attention(&a, None).await.map_err(err)?.len();
        let quiet = crate::study::quiet_until(&a.user, crate::now()).is_some();
        let mut next = Vec::new();
        if total == 0 && open == 0 && docs.is_empty() {
            next.push("The account is empty. Read guide('flow'), explain the learning loop in plain words, and ask what the user wants to learn first.".to_string());
        }
        if quiet {
            next.push(
                "It is quiet hours: the user asked not to be quizzed now."
                    .to_string(),
            );
        } else if due > 0 && can_review {
            next.push(format!("{due} questions are due: offer a study session (read guide('studying')). Missed doc questions come with their passage."));
        }
        if ready > 0 {
            next.push(format!("{ready} open questions are ready to answer (list_open_questions with ready_only)."));
        }
        if attention > 0 {
            next.push(format!("{attention} questions need attention: they keep slipping, ask too much, or look like another (list_questions_needing_attention)."));
        }
        if next.is_empty() {
            next.push("Nothing is due. A good moment to capture something new, ask an open question, or improve a doc.".to_string());
        }
        let clock = a.user.clock();
        let spaces: Vec<Value> =
            spaces.iter().map(namespace_json).collect::<Result<_, _>>()?;
        self.out(
            &a,
            json!({
                "user": a.user.handle(),
                "timezone": a.user.timezone,
                "today": clock.today().to_string(),
                "permissions": {
                    "can_write": can_write,
                    "can_review": can_review,
                    "all_namespaces": all,
                },
                "questions_due_now": due,
                "plan": {
                    "new_per_day": a.user.new_per_day,
                    "aim": a.user.desired_retention,
                    "learning_steps": a.user.learning_steps,
                    "relearning_steps": a.user.relearning_steps,
                    "set_in": "the website's Settings; agents can't change it",
                },
                "questions": total,
                "open_questions": open,
                "open_questions_ready": ready,
                "docs": docs.len(),
                "namespaces": spaces,
                "next_steps": next,
                "fsrs": {
                    "parameters": if a.user.params().is_empty() { "FSRS-6 defaults" } else { "optimized for this user" },
                    "reviews_available_for_optimizing": self.app.optimizable_reviews(&a).await.map_err(err)?,
                },
                "studying": {
                    "quiet_hours": match (a.user.quiet_from, a.user.quiet_to) {
                        (Some(f), Some(t)) => json!({ "from": format!("{f}:00"), "to": format!("{t}:00") }),
                        _ => Value::Null,
                    },
                    "quiet_now": quiet,
                    "catch_up_mode": a.user.catch_up,
                    "questions_needing_attention": attention,
                },
            }),
        )
        .await
    }

    #[tool(
        description = "How to work with AiNKI, by topic: flow (the learning loop: ask, understand, capture, recall, repair, grow), writing (good questions and clozes), docs (links, tags, question callouts), studying (quizzing the user), improving (flags, insights, coach). Read the topic before you act on it."
    )]
    async fn guide(
        &self,
        Parameters(p): Parameters<GuideParams>,
    ) -> ToolResult {
        guide::topic(&p.topic).map(str::to_string).ok_or_else(|| {
            let names: Vec<&str> =
                guide::TOPICS.iter().map(|(n, _)| *n).collect();
            format!("no topic '{}': pick one of {}", p.topic, names.join(", "))
        })
    }

    #[tool(
        description = "List namespaces (paths such as Biology::Cells) with their counts: questions, new ones still allowed today, learning and review ones due now, open questions, docs."
    )]
    async fn list_namespaces(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let shown = self.shown(&a).await?;
        let spaces = self.app.deck_summaries(&a).await.map_err(err)?;
        let spaces = spaces.iter().filter(|s| shown.contains(&s.deck.id));
        let counts = self.app.library_counts(&a).await.map_err(err)?;
        let docs =
            self.app.docs(&a, &DocFilter::default()).await.map_err(err)?;
        let mut list = Vec::new();
        for s in spaces {
            let id = s.deck.id;
            let in_docs = docs.iter().filter(|d| d.deck_id == id);
            let open = counts.loose.get(&id).map_or(0, |c| c.open)
                + in_docs
                    .clone()
                    .map(|d| counts.docs.get(&d.id).map_or(0, |c| c.open))
                    .sum::<i64>();
            let mut v = namespace_json(s)?;
            if let Some(o) = v.as_object_mut() {
                o.insert("open_questions".into(), json!(open));
                o.insert("docs".into(), json!(in_docs.count()));
            }
            list.push(v);
        }
        self.out(&a, list).await
    }

    #[tool(
        description = "Rename a namespace (a new path), change its description, or pause, archive or resume it."
    )]
    async fn update_namespace(
        &self,
        Parameters(p): Parameters<UpdateNamespaceParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let ns = self.namespace(&a, &p.namespace).await?;
        let rename = p.rename_to.as_deref().map(path);
        let mut deck = self
            .app
            .update_deck(&a, ns.id, rename.as_deref(), p.description.as_deref())
            .await
            .map_err(err)?;
        if let Some(status) = p.status.map(DeckStatus::from)
            && status != deck.status
        {
            deck = self
                .app
                .set_deck_status(&a, ns.id, status)
                .await
                .map_err(err)?;
        }
        self.out(&a, namespace_json(deck)?).await
    }

    #[tool(
        description = "Make a new namespace from copies of the questions and docs of two or more. The old ones stay as they are, unless delete_old is set. Identical questions are copied once; review history stays with the originals."
    )]
    async fn merge_namespaces(
        &self,
        Parameters(p): Parameters<MergeParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let mut sources = Vec::new();
        for at in &p.namespaces {
            sources.push(self.namespace(&a, at).await?.id);
        }
        let input = crate::merge::MergeInput {
            sources,
            name: path(&p.into),
            description: p.description.unwrap_or_default(),
            keep_progress: p.keep_progress,
            delete_sources: p.delete_old,
        };
        let m = self.app.merge_decks(&a, input).await.map_err(err)?;
        self.out(
            &a,
            json!({
                "namespace": path(&m.deck.name),
                "questions": m.cards,
                "duplicates": m.duplicates,
                "deleted_namespaces": m.deleted_decks,
            }),
        )
        .await
    }

    #[tool(
        description = "Delete a namespace with every question and doc in it. Irreversible; confirm with the user first."
    )]
    async fn delete_namespace(
        &self,
        Parameters(p): Parameters<DeleteNamespaceParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        if !p.confirm {
            return Err("set confirm to true to delete the namespace".into());
        }
        let ns = self.namespace(&a, &p.namespace).await?;
        let n = self.app.delete_deck(&a, ns.id).await.map_err(err)?;
        self.out(&a, json!({ "deleted": true, "questions_deleted": n })).await
    }

    #[tool(
        description = "List or search questions. Filter by namespace, text and state (new, learning, review, relearning, due, suspended)."
    )]
    async fn list_questions(
        &self,
        Parameters(p): Parameters<ListQuestionsParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let filter = CardFilter {
            deck_id: self.namespace_id(&a, p.namespace.as_deref()).await?,
            query: p.query,
            state: p.state,
            limit: p.limit,
            offset: p.offset,
        };
        self.out(&a, self.app.cards_json(&a, &filter).await.map_err(err)?).await
    }

    #[tool(
        description = "Get one question with its memory (stability, difficulty, recall probability), the doc it comes from, and optionally its review history."
    )]
    async fn get_question(
        &self,
        Parameters(p): Parameters<GetQuestionParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let card = self.app.card(&a, p.question_id).await.map_err(err)?;
        let mut v = self.question_json(&a, &card, false).await?;
        let doc = self.app.card_doc(&a, &card).await.map_err(err)?;
        if let Some(o) = v.as_object_mut() {
            o.insert(
                "doc".into(),
                doc.map_or(
                    Value::Null,
                    |(d, _)| json!({ "id": d.id, "title": d.title }),
                ),
            );
            if p.include_history {
                let history = self
                    .app
                    .card_history(&a, p.question_id)
                    .await
                    .map_err(err)?;
                o.insert("history".into(), json!(history));
            }
        }
        self.out(&a, v).await
    }

    #[tool(
        description = "Add questions to a namespace path; a new path comes into being. Front and back are Markdown; a back with {{marked}} parts is a cloze; no back makes an open question. Images are optional ids from upload_image. Read guide('writing') first."
    )]
    async fn add_questions(
        &self,
        Parameters(p): Parameters<AddQuestionsParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        a.require_write().map_err(err)?;
        if p.questions.is_empty() {
            return Err("no questions given".into());
        }
        if p.questions.len() > 500 {
            return Err("at most 500 questions per call".into());
        }
        let ns = self.namespace_to_write(&a, &p.namespace).await?;
        let mut made = Vec::new();
        let mut open = Vec::new();
        let mut errors = Vec::new();
        for (i, q) in p.questions.into_iter().enumerate() {
            if let Err(e) =
                self.add_one(&a, ns.id, q, &mut made, &mut open).await
            {
                errors.push(json!({ "index": i, "error": e }));
            }
        }
        self.out(
            &a,
            json!({
                "namespace": path(&ns.name),
                "added": made.len(),
                "question_ids": made,
                "open_question_ids": open,
                "errors": errors,
            }),
        )
        .await
    }

    #[tool(
        description = "Edit a question's text or images, or move it to another namespace path. Its memory is kept, and a question from a doc is changed there too."
    )]
    async fn update_question(
        &self,
        Parameters(p): Parameters<UpdateQuestionParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let input = CardInput {
            front: p.front,
            back: p.back,
            front_image: image_patch(p.front_image_id),
            back_image: image_patch(p.back_image_id),
        };
        // Settings are checked before anything changes.
        let settings = p.settings.settings()?;
        let mut card = self
            .app
            .update_card(&a, p.question_id, input)
            .await
            .map_err(err)?;
        if !settings.is_empty() {
            self.app
                .set_question_settings(
                    &a,
                    &Questions::These(vec![card.id]),
                    &settings,
                )
                .await
                .map_err(err)?;
            card = self.app.card(&a, card.id).await.map_err(err)?;
        }
        if let Some(at) = p.namespace.as_deref() {
            let ns = self.namespace_to_write(&a, at).await?;
            if ns.id != card.deck_id {
                card = self
                    .app
                    .move_card(&a, p.question_id, ns.id)
                    .await
                    .map_err(err)?;
            }
        }
        let v = self.question_json(&a, &card, false).await?;
        self.out(&a, v).await
    }

    #[tool(
        description = "Delete questions for good, with their review history; a question from a doc goes from the doc too. Confirm with the user first."
    )]
    async fn delete_questions(
        &self,
        Parameters(p): Parameters<QuestionIdsParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        for id in &p.question_ids {
            self.app.delete_card(&a, *id).await.map_err(err)?;
        }
        self.out(&a, json!({ "deleted": p.question_ids.len() })).await
    }

    #[tool(
        description = "Suspend questions (keep them out of study) or unsuspend them."
    )]
    async fn set_questions_suspended(
        &self,
        Parameters(p): Parameters<SuspendParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        for id in &p.question_ids {
            self.app.set_suspended(&a, *id, p.suspended).await.map_err(err)?;
        }
        self.out(
            &a,
            json!({ "updated": p.question_ids.len(), "suspended": p.suspended }),
        )
        .await
    }

    #[tool(
        description = "Forget questions: make them new again, as if never studied. History is kept but ignored by the optimizer. Confirm with the user first."
    )]
    async fn reset_questions(
        &self,
        Parameters(p): Parameters<QuestionIdsParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        for id in &p.question_ids {
            self.app.reset_card(&a, *id).await.map_err(err)?;
        }
        self.out(&a, json!({ "reset": p.question_ids.len() })).await
    }

    #[tool(
        description = "Split a question into several smaller ones, one thing each, in the same namespace. Only when the user agrees. The original is deleted unless keep_original is true."
    )]
    async fn split_question(
        &self,
        Parameters(p): Parameters<SplitParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let parts_: Vec<(String, String)> =
            p.questions.into_iter().map(|c| (c.front, c.back)).collect();
        let made = self
            .app
            .split_card(
                &a,
                p.question_id,
                parts_,
                p.keep_original.unwrap_or(false),
            )
            .await
            .map_err(err)?;
        self.out(
            &a,
            json!({ "question_ids": made.iter().map(|c| c.id).collect::<Vec<_>>() }),
        )
        .await
    }

    #[tool(
        description = "Set the aim, exam date, time limit or typed answers of many questions at once: some by id, those of a doc, or those of a namespace and the ones under it. Only what is given changes. Only when the user asks."
    )]
    async fn set_question_settings(
        &self,
        Parameters(p): Parameters<SetSettingsParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let which = match (p.question_ids, p.doc_id, p.namespace.as_deref()) {
            (Some(ids), None, None) => Questions::These(ids),
            (None, Some(doc), None) => Questions::Doc(doc),
            (None, None, Some(at)) => {
                Questions::Namespace(self.namespace(&a, at).await?.id)
            }
            _ => {
                return Err(
                    "give exactly one of question_ids, doc_id or namespace"
                        .into(),
                );
            }
        };
        if !p.settings.is_given() {
            return Err("give at least one setting: aim, exam_date, time_limit or typed_answers".into());
        }
        let settings = p.settings.settings()?;
        let n = self
            .app
            .set_question_settings(&a, &which, &settings)
            .await
            .map_err(err)?;
        text(json!({ "updated": n }))
    }

    #[tool(
        description = "Open questions (asked, no answer yet), best to answer first, each with its readiness: ready (enough near it is solid), waiting (left 30 days, comes first anyway), not_yet, or alone (nothing near it: link its doc to others)."
    )]
    async fn list_open_questions(
        &self,
        Parameters(p): Parameters<ListOpenParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let ns = self.namespace_id(&a, p.namespace.as_deref()).await?;
        let list: Vec<Value> = self
            .app
            .offers(&a)
            .await
            .map_err(err)?
            .into_iter()
            .filter(|o| ns.is_none_or(|id| id == o.question.deck_id))
            .filter(|o| !p.ready_only || o.readiness.is_ready())
            .map(|o| {
                let mut v = json!(o.question);
                if let Some(m) = v.as_object_mut() {
                    m.insert("readiness".into(), json!(o.readiness));
                }
                v
            })
            .collect();
        self.out(&a, list).await
    }

    #[tool(
        description = "Answer an open question: it becomes a question that is studied. In a doc, the answer is written there too."
    )]
    async fn answer_open_question(
        &self,
        Parameters(p): Parameters<AnswerOpenParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let card = self
            .app
            .answer_open_question(&a, p.open_question_id, &p.answer)
            .await
            .map_err(err)?;
        let v = self.question_json(&a, &card, false).await?;
        self.out(&a, v).await
    }

    #[tool(
        description = "Drop an open question the user no longer wants answered; in a doc it goes from the doc too."
    )]
    async fn drop_open_question(
        &self,
        Parameters(p): Parameters<OpenIdParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        self.app
            .drop_open_question(&a, p.open_question_id)
            .await
            .map_err(err)?;
        self.out(&a, json!({ "dropped": true })).await
    }

    #[tool(
        description = "List docs, newest change first, by namespace or tag, with how many questions and open questions each holds."
    )]
    async fn list_docs(
        &self,
        Parameters(p): Parameters<ListDocsParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let filter = DocFilter {
            deck_id: self.namespace_id(&a, p.namespace.as_deref()).await?,
            tag: p.tag.map(|t| t.trim().trim_start_matches('#').to_string()),
        };
        let docs = self.app.docs(&a, &filter).await.map_err(err)?;
        let counts = self.app.library_counts(&a).await.map_err(err)?;
        let list: Vec<Value> = docs
            .iter()
            .map(|d| {
                let c = counts.docs.get(&d.id).copied().unwrap_or_default();
                json!({
                    "id": d.id,
                    "deck_id": d.deck_id,
                    "title": d.title,
                    "tags": d.tags,
                    "updated_at": d.updated_at,
                    "questions": c.questions,
                    "open_questions": c.open,
                })
            })
            .collect();
        self.out(&a, list).await
    }

    #[tool(
        description = "Get a doc by id or by title: its Markdown text, tags, the docs linking to it, its questions with how well each is remembered, and its open questions."
    )]
    async fn get_doc(
        &self,
        Parameters(p): Parameters<GetDocParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let id = match (p.doc_id, p.title.as_deref()) {
            (Some(id), _) => id,
            (None, Some(title)) => {
                let from = self
                    .namespace_id(&a, p.namespace.as_deref())
                    .await?
                    .unwrap_or_default();
                let index = self.app.doc_index(&a).await.map_err(err)?;
                ainki_core::doc::resolve(&index, from, title)
                    .map(|e| e.id)
                    .ok_or_else(|| {
                        format!("no doc is called '{title}' (see list_docs)")
                    })?
            }
            (None, None) => return Err("give doc_id or title".into()),
        };
        let v = self.doc_json(&a, id).await?;
        self.out(&a, v).await
    }

    #[tool(
        description = "Write a new doc in a namespace path (made if new). Its > [!question] callouts become questions, those without an answer open questions. Read guide('docs') first."
    )]
    async fn create_doc(
        &self,
        Parameters(p): Parameters<CreateDocParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        a.require_write().map_err(err)?;
        let tags = ainki_core::doc::tag_set(&p.tags.join(" "))?;
        let ns = self.namespace_to_write(&a, &p.namespace).await?;
        let doc = self
            .app
            .create_doc(&a, ns.id, &p.title, &p.body)
            .await
            .map_err(err)?;
        if !tags.is_empty() {
            let edit = DocEdit { tags: Patch::Set(tags), ..DocEdit::default() };
            self.app.update_doc(&a, doc.id, edit).await.map_err(err)?;
        }
        let v = self.doc_json(&a, doc.id).await?;
        self.out(&a, v).await
    }

    #[tool(
        description = "Change a doc: a new title, the whole text (body), text added at the end (append), the whole tag set, or another namespace path. Links to it keep working; its questions follow the text."
    )]
    async fn update_doc(
        &self,
        Parameters(p): Parameters<UpdateDocParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        a.require_write().map_err(err)?;
        let body = match (p.body, p.append) {
            (body, None) => body,
            (body, Some(more)) => {
                let base = match body {
                    Some(b) => b,
                    None => self.app.doc(&a, p.doc_id).await.map_err(err)?.body,
                };
                let base = base.trim_end();
                Some(if base.is_empty() {
                    more.trim().to_string()
                } else {
                    format!("{base}\n\n{}", more.trim())
                })
            }
        };
        let tags = match p.tags {
            Some(t) => Patch::Set(ainki_core::doc::tag_set(&t.join(" "))?),
            None => Patch::Keep,
        };
        let deck_id = match p.namespace.as_deref() {
            Some(at) => Patch::Set(self.namespace_to_write(&a, at).await?.id),
            None => Patch::Keep,
        };
        let edit = DocEdit {
            title: p.title.map_or(Patch::Keep, Patch::Set),
            deck_id,
            body: body.map_or(Patch::Keep, Patch::Set),
            tags,
        };
        self.app.update_doc(&a, p.doc_id, edit).await.map_err(err)?;
        let v = self.doc_json(&a, p.doc_id).await?;
        self.out(&a, v).await
    }

    #[tool(
        description = "Delete a doc. Its questions stay, without the doc; its open questions go. Confirm with the user first."
    )]
    async fn delete_doc(
        &self,
        Parameters(p): Parameters<DeleteDocParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        if !p.confirm {
            return Err("set confirm to true to delete the doc".into());
        }
        self.app.delete_doc(&a, p.doc_id).await.map_err(err)?;
        self.out(&a, json!({ "deleted": true })).await
    }

    #[tool(
        description = "Upload an image (base64). Returns an image_id to use as front_image_id or back_image_id. Images are converted to dithered grayscale."
    )]
    async fn upload_image(
        &self,
        Parameters(p): Parameters<UploadImageParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let data = decode_b64(&p.data_base64)?;
        let m = self.app.store_image(&a, data).await.map_err(err)?;
        text(json!({ "image_id": m.id, "width": m.width, "height": m.height }))
    }

    #[tool(
        description = "Fetch an image by id, to look at a question's picture."
    )]
    async fn get_image(
        &self,
        Parameters(p): Parameters<ImageIdParam>,
        Extension(parts): Extension<Parts>,
    ) -> Result<CallToolResult, String> {
        let a = access(&parts)?;
        let (m, bytes) =
            self.app.media_for(&a, &p.image_id).await.map_err(err)?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        Ok(CallToolResult::success(vec![ContentBlock::image(b64, m.mime)]))
    }

    #[tool(
        description = "The next question to study (new ones within the daily count). Returns front AND back: show only the front until the user has answered; a first_look one is shown whole. When nothing is left, offers up to three open questions ready to answer. Read guide('studying') first."
    )]
    async fn get_next_question(
        &self,
        Parameters(p): Parameters<OptionalNamespaceParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        if let Some(until) = crate::study::quiet_until(&a.user, crate::now()) {
            let when = crate::format::when(&a.user.clock(), until);
            return text(json!({
                "done": true,
                "quiet_hours": true,
                "message": format!("Quiet hours until {when}. The user asked not to be quizzed now; don't start a quiz."),
            }));
        }
        let ns = self.namespace_id(&a, p.namespace.as_deref()).await?;
        match self.app.next_card(&a, ns).await.map_err(err)? {
            None => {
                let offers = self
                    .app
                    .offer_open_questions(&a, ns, 3)
                    .await
                    .map_err(err)?;
                let ready: Vec<Value> = offers
                    .iter()
                    .map(|o| json!({ "open_question_id": o.question.id, "front": o.question.front, "deck_id": o.question.deck_id, "doc_id": o.question.doc_id }))
                    .collect();
                let message = if ready.is_empty() {
                    "Nothing is due right now."
                } else {
                    "Nothing is due right now. These open questions are ready to answer: offer them."
                };
                self.out(
                    &a,
                    json!({ "done": true, "message": message, "open_questions_ready": ready }),
                )
                .await
            }
            Some(sc) => {
                let previews: Map<String, Value> = sc
                    .previews
                    .iter()
                    .map(|(r, s)| (format!("{r:?}").to_lowercase(), json!(s)))
                    .collect();
                let q = self.question_json(&a, &sc.card, true).await?;
                self.out(
                    &a,
                    json!({
                        "done": false,
                        "question": q,
                        "next_interval_if": previews,
                        "questions_left_today": sc.remaining,
                    }),
                )
                .await
            }
        }
    }

    #[tool(
        description = "Record the user's answer: 'good' (recalled) or 'again' (missed); 'seen' after a first look. For a cloze, give missed: the numbers of the asked parts the user did not recall. After a miss on a doc question, the answer carries repair: the passage to show now."
    )]
    async fn answer_question(
        &self,
        Parameters(p): Parameters<AnswerParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let (r, missed) = match (p.missed, p.rating) {
            (Some(missed), _) => {
                let mut positions = Vec::new();
                for n in missed {
                    if n < 1 {
                        return Err(format!(
                            "part numbers start at 1, got {n}"
                        ));
                    }
                    positions.push(num::i64_usize(n - 1));
                }
                let any = !positions.is_empty();
                let r = self
                    .app
                    .answer_list(&a, p.question_id, positions, None, None)
                    .await
                    .map_err(err)?;
                (r, any)
            }
            (None, Some(rating)) => {
                let rating = match rating {
                    RatingParam::Again => Rating::Again,
                    RatingParam::Hard => Rating::Hard,
                    RatingParam::Good => Rating::Good,
                    RatingParam::Easy => Rating::Easy,
                    RatingParam::Seen => {
                        let card = self
                            .app
                            .look_card(&a, p.question_id, None)
                            .await
                            .map_err(err)?;
                        return self.out(&a, json!({
                            "question_id": card.id,
                            "seen": true,
                            "message": "First look recorded, nothing rated. The question comes back later for its first test.",
                        })).await;
                    }
                };
                let r = self
                    .app
                    .answer_card(&a, p.question_id, rating, None, None)
                    .await
                    .map_err(err)?;
                (r, rating == Rating::Again)
            }
            (None, None) => {
                return Err(
                    "give a rating, or for a cloze the missed parts".into()
                );
            }
        };
        let mut v = json!({
            "question_id": r.card.id,
            "next_review_in": r.interval,
            "question": self.question_json(&a, &r.card, false).await?,
        });
        if missed
            && let Some(repair) = self.repair(&a, &r.card).await?
            && let Some(o) = v.as_object_mut()
        {
            o.insert("repair".into(), repair);
        }
        self.out(&a, v).await
    }

    #[tool(description = "Undo the most recent answer made through an agent.")]
    async fn undo_last_answer(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        match self.app.undo_last(&a).await.map_err(err)? {
            Some(card) => {
                self.out(&a, json!({ "undone": true, "question_id": card.id }))
                    .await
            }
            None => {
                text(json!({ "undone": false, "message": "nothing to undo" }))
            }
        }
    }

    #[tool(
        description = "Study statistics: counts, today's reviews, 30-day recall, streak, 14-day forecast of what comes due."
    )]
    async fn get_stats(
        &self,
        Parameters(p): Parameters<OptionalNamespaceParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let ns = self.namespace_id(&a, p.namespace.as_deref()).await?;
        self.out(&a, self.app.stats(&a, ns).await.map_err(err)?).await
    }

    #[tool(
        description = "How the user is doing: the last seven days (reviews, days studied, recall against the aim, one tip), recall per namespace over 30 days against what its questions aim for, how well FSRS predicts their memory, and how often they were right when they felt sure."
    )]
    async fn get_insights(
        &self,
        Parameters(p): Parameters<OptionalNamespaceParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let ns = self.namespace_id(&a, p.namespace.as_deref()).await?;
        let retention: Vec<_> = self
            .app
            .deck_retention(&a)
            .await
            .map_err(err)?
            .into_iter()
            .filter(|d| ns.is_none_or(|id| id == d.deck_id))
            .collect();
        self.out(
            &a,
            json!({
                "week": self.app.week(&a).await.map_err(err)?,
                "recall_by_namespace": retention,
                "calibration": self.app.calibration(&a, ns).await.map_err(err)?,
                "confidence": self.app.confidence(&a, ns).await.map_err(err)?,
            }),
        )
        .await
    }

    #[tool(
        description = "What the rule-based coach would tell the user about their studying, most important first: an exam close, a pile of due questions, recall below the aim, too many new ones, the load ahead, habits, settings that work against them. Each note has a rule id, a sentence or two with the real numbers, and a link on the website. Pass the first one or two on in your own words when it fits; it is advice, so never change settings unless the user asks."
    )]
    async fn get_coach_advice(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let notes = self.app.advice(&a).await.map_err(err)?;
        self.out(&a, json!({ "advice": notes })).await
    }

    #[tool(
        description = "Questions the rule-based coach flagged: 'leech' (keeps being forgotten), 'split' (asks a lot at once: a long list that keeps failing, or slow, often missed answers) and 'duplicate' (looks like another question). Each flag has a reason. Suggest fixes to the user; change questions only when they agree."
    )]
    async fn list_questions_needing_attention(
        &self,
        Parameters(p): Parameters<OptionalNamespaceParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let ns = self.namespace_id(&a, p.namespace.as_deref()).await?;
        let list = self.app.attention(&a, ns).await.map_err(err)?;
        let flagged: Vec<Value> = list
            .iter()
            .map(|at| {
                json!({
                    "question_id": at.card.id,
                    "deck_id": at.card.deck_id,
                    "front": at.card.front,
                    "back": at.card.back,
                    "lapses": at.card.lapses,
                    "flags": at.flags.iter().map(|f| json!({
                        "kind": f.kind.as_str(),
                        "label": f.kind.label(),
                        "reason": f.reason,
                        "item": f.item,
                        "other_question_id": f.other_card,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        self.out(&a, json!({ "questions": flagged })).await
    }

    #[tool(
        description = "Dismiss a coach flag on a question when the user decides it is fine as it is. A leech flag comes back if it keeps slipping."
    )]
    async fn dismiss_question_flag(
        &self,
        Parameters(p): Parameters<DismissFlagParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let kind = crate::coach::Kind::parse(&p.kind)
            .ok_or("kind must be leech, split or duplicate")?;
        self.app.dismiss_flag(&a, p.question_id, kind).await.map_err(err)?;
        text(json!({ "dismissed": true }))
    }

    #[tool(
        description = "What a recall aim would cost: simulated minutes and reviews per day, and how much is remembered, with all questions at several aims over the next 30, 90 or 365 days, using the user's own memory and speed. 'current' marks the aim new questions start with."
    )]
    async fn get_workload(
        &self,
        Parameters(p): Parameters<WorkloadParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let days = match p.days.unwrap_or(30) {
            d @ (30 | 90 | 365) => num::i64_usize(d),
            _ => return Err("days must be 30, 90 or 365".into()),
        };
        let options = self.app.workload(&a, days).await.map_err(err)?;
        self.out(&a, json!({ "days": days, "options": options })).await
    }

    #[tool(
        description = "Fit FSRS parameters to the user's review history. Worth doing after about 1000 reviews and then monthly. Can take a while."
    )]
    async fn optimize_fsrs(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let r = self.app.optimize_parameters(&a).await.map_err(err)?;
        self.out(&a, r).await
    }

    #[tool(
        description = "Import questions from CSV text (front,back per line) into a namespace path (made if new)."
    )]
    async fn import_csv(
        &self,
        Parameters(p): Parameters<ImportCsvParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        a.require_write().map_err(err)?;
        let ns = self.namespace_to_write(&a, &p.namespace).await?;
        let r = self.app.import_csv(&a, ns.id, &p.csv).await.map_err(err)?;
        self.out(&a, r).await
    }

    #[tool(
        description = "Import an Anki .apkg package (base64), with its review history, into namespaces named as in Anki."
    )]
    async fn import_apkg(
        &self,
        Parameters(p): Parameters<ImportApkgParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let data = decode_b64(&p.data_base64)?;
        let r = self.app.import_apkg(&a, data).await.map_err(err)?;
        self.out(&a, r).await
    }

    #[tool(
        description = "Export a namespace's questions as CSV text (front,back)."
    )]
    async fn export_namespace_csv(
        &self,
        Parameters(p): Parameters<NamespaceParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let ns = self.namespace(&a, &p.namespace).await?;
        self.app.export_csv(&a, ns.id).await.map_err(err)
    }

    #[tool(
        description = "Offer a copy of a namespace to another AiNKI user. They get their own copy with fresh progress once they accept. Only do this when the user explicitly asks to share with that person."
    )]
    async fn share_namespace(
        &self,
        Parameters(p): Parameters<ShareParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let ns = self.namespace(&a, &p.namespace).await?;
        let s = self.app.share_deck(&a, ns.id, &p.user).await.map_err(err)?;
        self.out(&a, s).await
    }

    #[tool(
        description = "Namespaces other users offered to this user (incoming), and pending offers this user made for a namespace (outgoing, needs namespace)."
    )]
    async fn list_shares(
        &self,
        Parameters(p): Parameters<OptionalNamespaceParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let incoming = self.app.incoming_shares(&a).await.map_err(err)?;
        let outgoing = match p.namespace.as_deref() {
            Some(at) => {
                let ns = self.namespace(&a, at).await?;
                self.app.outgoing_shares(&a, ns.id).await.map_err(err)?
            }
            None => vec![],
        };
        self.out(&a, json!({ "incoming": incoming, "outgoing": outgoing }))
            .await
    }

    #[tool(
        description = "Accept an incoming shared namespace: copies it into the user's own."
    )]
    async fn accept_share(
        &self,
        Parameters(p): Parameters<ShareIdParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let deck = self.app.accept_share(&a, p.share_id).await.map_err(err)?;
        self.out(&a, namespace_json(deck)?).await
    }

    #[tool(description = "Decline an incoming shared namespace.")]
    async fn decline_share(
        &self,
        Parameters(p): Parameters<ShareIdParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        self.app.decline_share(&a, p.share_id).await.map_err(err)?;
        text(json!({ "declined": true }))
    }

    #[tool(
        description = "Withdraw an offer the user sent that hasn't been accepted yet (outgoing in list_shares)."
    )]
    async fn cancel_share(
        &self,
        Parameters(p): Parameters<ShareIdParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let deck_id =
            self.app.cancel_share(&a, p.share_id).await.map_err(err)?;
        self.out(&a, json!({ "cancelled": true, "deck_id": deck_id })).await
    }
}

// ----- prompts ----------------------------------------------------------------

/// A prompt's text as the user's message.
fn said(
    name: &str,
    namespace: Option<&str>,
    more: Option<&str>,
) -> GetPromptResult {
    let text = guide::prompt(name, namespace, more).unwrap_or_default();
    GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
}

#[prompt_router]
impl AinkiMcp {
    #[prompt(
        name = "start",
        description = "Get to know AiNKI: what you have, and the one thing worth doing next."
    )]
    async fn start_prompt(&self) -> GetPromptResult {
        said("start", None, None)
    }

    #[prompt(
        name = "study",
        description = "Study what is due, one question at a time, with the passage after a miss."
    )]
    async fn study_prompt(
        &self,
        Parameters(p): Parameters<PromptArgs>,
    ) -> GetPromptResult {
        said("study", p.namespace.as_deref(), None)
    }

    #[prompt(
        name = "capture",
        description = "Turn a source into a doc with questions, drafted for you to approve."
    )]
    async fn capture_prompt(
        &self,
        Parameters(p): Parameters<CaptureArgs>,
    ) -> GetPromptResult {
        said("capture", p.namespace.as_deref(), p.source.as_deref())
    }

    #[prompt(
        name = "ask",
        description = "Keep a question you can't answer yet, to answer once you are ready."
    )]
    async fn ask_prompt(
        &self,
        Parameters(p): Parameters<AskArgs>,
    ) -> GetPromptResult {
        said("ask", p.namespace.as_deref(), p.question.as_deref())
    }

    #[prompt(
        name = "grow",
        description = "Answer the open questions that are ready, building on what you know."
    )]
    async fn grow_prompt(
        &self,
        Parameters(p): Parameters<PromptArgs>,
    ) -> GetPromptResult {
        said("grow", p.namespace.as_deref(), None)
    }

    #[prompt(
        name = "checkup",
        description = "See how your learning is going and what would help most."
    )]
    async fn checkup_prompt(
        &self,
        Parameters(p): Parameters<PromptArgs>,
    ) -> GetPromptResult {
        said("checkup", p.namespace.as_deref(), None)
    }
}

#[tool_handler]
#[prompt_handler]
#[allow(unknown_lints, reason = "the lint below is new in clippy 1.100")]
#[allow(
    clippy::unused_async_trait_impl,
    reason = "rmcp's macro writes the async handlers"
)]
impl ServerHandler for AinkiMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_prompts()
                .build(),
        )
        .with_server_info(Implementation::new(
            "ainki",
            env!("CARGO_PKG_VERSION"),
        ))
        .with_instructions(guide::INSTRUCTIONS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_say_question_and_namespace() {
        let names: Names = [(3, "Biology".to_string())].into();
        let v = spoken(
            json!({
                "cards_imported": 2,
                "card": { "id": 1, "deck_id": 3, "front": "What is a card?" },
                "deck": { "id": 3, "name": "Biology" },
                "list": [{ "deck_id": 9, "deck_name": "Theirs" }],
            }),
            &names,
        );
        assert_eq!(
            v,
            json!({
                "questions_imported": 2,
                "question": { "id": 1, "namespace": "Biology", "front": "What is a card?" },
                "namespace": "Biology",
                "list": [{ "namespace_name": "Theirs" }],
            })
        );
    }
}
