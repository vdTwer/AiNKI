//! MCP server for AI agents (Streamable HTTP, stateless, Bearer token auth).
//!
//! Every tool calls the same service functions as the website, so an agent
//! can do anything a person can, limited by the token's permissions.
//!
//! Agents read the app's words: question, open question, doc, tag. The
//! service and the REST API still say card, so every answer passes
//! through [`spoken`]. What agents are taught (instructions, guide,
//! prompts) is in `guide`.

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
    recur::{Repeat, Schedule},
    scheduler::Clock,
    scheduler::Rating,
    service::{
        CardFilter, CardInput, DocEdit, DocFilter, ExamChange, NewTask,
        Outcome, Patch, QuestionSettings, Questions, Task, TaskEdit,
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

/// Tags `get_overview` lists at most; `list_tags` has them all.
const MAX_OVERVIEW_TAGS: usize = 40;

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

/// A key in the app's words: card is question.
fn spoken_key(k: &str) -> String {
    k.replace("card", "question")
}

/// An answer in the app's words: keys that say card say question. Values,
/// the text people wrote among them, stay as they are.
fn spoken(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter().map(|(k, v)| (spoken_key(&k), spoken(v))).collect(),
        ),
        Value::Array(a) => Value::Array(a.into_iter().map(spoken).collect()),
        v => v,
    }
}

/// An answer in the app's words (see [`spoken`]).
fn out(v: impl Serialize) -> ToolResult {
    let v = serde_json::to_value(v).map_err(|e| e.to_string())?;
    text(spoken(v))
}

/// Tags as an agent gives them, checked: a list of words.
fn tags_of(tags: &[String]) -> Result<Vec<String>, String> {
    ainki_core::tag::set(&tags.join(" "))
}

/// An optional tag to filter by: empty is none.
fn tag_filter(tag: Option<&str>) -> Option<&str> {
    tag.map(|t| t.trim().trim_start_matches('#')).filter(|t| !t.is_empty())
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
        common: &[String],
        q: NewQuestion,
        made: &mut Vec<i64>,
        open: &mut Vec<i64>,
    ) -> Result<(), String> {
        let tags = tags_of(&[common, q.tags.as_slice()].concat())?;
        if q.back.trim().is_empty() && q.back_image_id.is_none() {
            if q.settings.is_given() {
                return Err(
                    "an open question takes settings once it is answered"
                        .into(),
                );
            }
            let o = self
                .app
                .add_open_question(a, &q.front, &tags)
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
                crate::service::NewCard {
                    front_image: q.front_image_id.clone(),
                    back_image: q.back_image_id.clone(),
                    tags,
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
                json!(
                    backlinks
                        .iter()
                        .map(|e| json!({ "id": e.id, "title": e.title }))
                        .collect::<Vec<_>>()
                ),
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
pub struct OptionalTagParam {
    /// Only what carries this tag, or a tag nested under it (`science`
    /// takes in `science/biology`). Omit for all.
    pub tag: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct RenameTagParams {
    /// The tag now.
    pub tag: String,
    /// Its new name. Tags nested under it move along; where the new name is
    /// in use already, the two become one.
    pub to: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct DescribeTagParams {
    pub tag: String,
    /// What its questions should teach, such as the questions a learner
    /// should be able to answer in the end. Empty clears it.
    pub description: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct PauseTagParams {
    pub tag: String,
    /// true: none of its questions are studied until it is resumed. false
    /// wakes them again; questions suspended one by one stay so.
    pub paused: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct RemoveTagParams {
    pub tag: String,
    /// Must be true. Takes the tag (and the tags under it) off every
    /// question, open question and doc; they stay, without it.
    pub confirm: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct TagQuestionsParams {
    /// These questions; or give `doc_id` or `tag` instead.
    pub question_ids: Option<Vec<i64>>,
    /// The questions written in this doc (the doc's own tags are not
    /// passed on to them).
    pub doc_id: Option<i64>,
    /// The questions carrying this tag or one under it.
    pub tag: Option<String>,
    /// Tags to add.
    #[serde(default)]
    pub add: Vec<String>,
    /// Tags to take off.
    #[serde(default)]
    pub remove: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListQuestionsParams {
    /// Only questions with this tag, or a tag nested under it.
    pub tag: Option<String>,
    /// Only questions with no tag at all. Default false.
    #[serde(default)]
    pub untagged: bool,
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
    /// Its own tags, besides the call's `tags`.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Only what differs from the account's defaults; most questions need
    /// none. Not for an open question.
    #[serde(flatten)]
    pub settings: SettingsFields,
}

#[derive(Deserialize, JsonSchema)]
pub struct AddQuestionsParams {
    /// Tags for every question of this call, such as `biology`. None is
    /// fine. A token limited to some tags adds its first one when none of
    /// its tags is given.
    #[serde(default)]
    pub tags: Vec<String>,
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
    /// The whole new tag set; [] removes all.
    pub tags: Option<Vec<String>>,
    #[serde(flatten)]
    pub settings: SettingsFields,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetSettingsParams {
    /// These questions; or give `doc_id` or `tag` instead.
    pub question_ids: Option<Vec<i64>>,
    /// The questions written in this doc.
    pub doc_id: Option<i64>,
    /// The questions carrying this tag or one nested under it.
    pub tag: Option<String>,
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
    /// Only open questions with this tag, or a tag nested under it.
    pub tag: Option<String>,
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

/// When a task comes up: a calendar rule, or some days after it is done.
#[derive(Deserialize, JsonSchema)]
pub struct ScheduleParams {
    /// An iCalendar RRULE (RFC 5545) without DTSTART, by days only, counted
    /// from `starts_on`. Examples: `FREQ=DAILY`; `FREQ=WEEKLY;INTERVAL=2;BYDAY=WE`
    /// (every other Wednesday); `FREQ=MONTHLY;BYDAY=-1FR` (the last Friday);
    /// `FREQ=MONTHLY;BYMONTHDAY=15`; `FREQ=YEARLY` (every year on the day of
    /// `starts_on`, for a birthday); `FREQ=DAILY;COUNT=1` (once). `COUNT` and
    /// `UNTIL` end it. Give this or `after_days`.
    pub rule: Option<String>,
    /// Instead of a rule: due again this many days after it is done or
    /// skipped.
    pub after_days: Option<u32>,
    /// The first day, YYYY-MM-DD. Default: today.
    pub starts_on: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AddTaskParams {
    pub title: String,
    /// Markdown: anything to remember while doing it.
    pub notes: Option<String>,
    pub tags: Option<Vec<String>>,
    pub schedule: ScheduleParams,
}

#[derive(Deserialize, JsonSchema)]
pub struct UpdateTaskParams {
    pub task_id: i64,
    pub title: Option<String>,
    pub notes: Option<String>,
    /// The whole new set of tags.
    pub tags: Option<Vec<String>>,
    /// A new schedule starts from today: a day missed under the old one no
    /// longer counts.
    pub schedule: Option<ScheduleParams>,
}

#[derive(Deserialize, JsonSchema)]
pub struct TaskIdParam {
    pub task_id: i64,
}

#[derive(Deserialize, JsonSchema)]
pub struct SkipTaskParams {
    pub task_id: i64,
    /// Why the user can't do it, in their words. Required: a task is never
    /// skipped without one.
    pub reason: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct PauseTaskParams {
    pub task_id: i64,
    /// true to pause, false to resume.
    pub paused: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListTasksParams {
    /// Only the tasks open today. Default false.
    #[serde(default)]
    pub open_only: bool,
}

/// The schedule an agent gave, checked.
pub(crate) fn schedule_of(
    p: &ScheduleParams,
    today: chrono::NaiveDate,
) -> Result<Schedule, String> {
    let starts_on =
        match p.starts_on.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .map_err(|_| {
                    format!("starts_on must be YYYY-MM-DD, not “{s}”")
                })?,
            None => today,
        };
    let repeat = match (&p.rule, p.after_days) {
        (Some(rule), None) => Repeat::Rule(rule.clone()),
        (None, Some(days)) => Repeat::AfterDone(days),
        _ => return Err("give the schedule either a rule or after_days".into()),
    };
    Schedule::new(repeat, starts_on)
}

/// A task as agents see it: its schedule in words and as set, its day,
/// and its next days.
pub(crate) fn task_json(t: &Task, clock: &Clock) -> Value {
    let s = t.schedule();
    let today = clock.today();
    json!({
        "task_id": t.id,
        "title": t.title,
        "notes": t.notes,
        "tags": t.tags,
        "schedule": {
            "words": s.describe(),
            "rule": t.rule,
            "after_days": t.after_days,
            "starts_on": t.starts_on,
        },
        "due_on": t.due_on,
        "open_today": t.open_on(today),
        "waiting_since": t.due().filter(|d| t.open_on(today) && *d < today).map(|d| d.to_string()),
        "paused": t.paused,
        "resting_by_tag": t.tag_paused,
        "next_days": s.upcoming(t.due().map_or(today, |d| d.max(today)), 5)
            .iter().map(ToString::to_string).collect::<Vec<_>>(),
    })
}

#[derive(Deserialize, JsonSchema)]
pub struct ListDocsParams {
    /// Only docs with this tag, or a tag nested under it.
    pub tag: Option<String>,
    /// Only docs with no tag at all. Default false.
    #[serde(default)]
    pub untagged: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct GetDocParams {
    pub doc_id: Option<i64>,
    /// Instead of `doc_id`: its title, as a [[link]] names it. Titles are
    /// unique, in any case.
    pub title: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CreateDocParams {
    /// One line, at most 120 characters, none of [ ] | # ^ / \. No other
    /// doc of the user may have it.
    pub title: String,
    /// Markdown; > [!question] callouts in it become questions.
    #[serde(default)]
    pub body: String,
    /// The doc's own tags, such as "bio" or "lang/es". Its questions get
    /// none of them; give theirs with `tag_questions`.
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
    /// The doc's whole new tag set; [] removes all.
    pub tags: Option<Vec<String>>,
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
    /// Tags for every imported question. None is fine.
    #[serde(default)]
    pub tags: Vec<String>,
    /// CSV/TSV text, one question per line: front,back, and optionally a
    /// third column of tags split by spaces.
    pub csv: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct ImportApkgParams {
    /// The .apkg file as base64.
    pub data_base64: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct ShareParams {
    /// The tag whose questions, open questions and docs are offered.
    pub tag: String,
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
    /// A tag to work within.
    pub tag: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CaptureArgs {
    /// What to learn from: pasted text, a link, a file name, a topic.
    pub source: Option<String>,
    /// A tag for what is written.
    pub tag: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AskArgs {
    /// The question to keep for later.
    pub question: Option<String>,
    /// A tag for it.
    pub tag: Option<String>,
}

// ----- tools ------------------------------------------------------------------

#[tool_router]
impl AinkiMcp {
    #[tool(
        description = "Start here. Who the user is, what this token may do, what is due, the tags in use, open questions ready to answer, questions needing attention, and the next steps worth taking."
    )]
    async fn get_overview(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let summary = self.app.summary(&a, None).await.map_err(err)?;
        let (due, total) = (summary.due_total(), summary.total);
        let (can_write, can_review, reach) = match &a.actor {
            Actor::Agent { can_write, can_review, tags, .. } => {
                (*can_write, *can_review, tags.clone())
            }
            Actor::Web => (true, true, None),
        };
        let mut tags = self.app.tags(&a).await.map_err(err)?;
        let tags_total = tags.len();
        // The most used first, so a long list from an import stays short.
        tags.sort_by_key(|t| {
            std::cmp::Reverse(t.questions + t.open_questions + t.docs)
        });
        tags.truncate(MAX_OVERVIEW_TAGS);
        tags.sort_by(|x, y| x.tag.cmp(&y.tag));
        let offers = self.app.offers(&a).await.map_err(err)?;
        let open = offers.len();
        let ready = offers.iter().filter(|o| o.readiness.is_ready()).count();
        let docs =
            self.app.docs(&a, &DocFilter::default()).await.map_err(err)?;
        let attention = self.app.attention(&a, None).await.map_err(err)?.len();
        let quiet = crate::study::quiet_until(&a.user, crate::now()).is_some();
        let tasks_open = self.app.open_tasks(&a).await.map_err(err)?.len();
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
        if tasks_open > 0 && !quiet {
            next.push(format!("{tasks_open} tasks are open today. They come after the questions: ask about each one, then complete_task, or skip_task with the user's reason (list_tasks with open_only)."));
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
        out(json!({
            "user": a.user.handle(),
            "timezone": a.user.timezone,
            "today": clock.today().to_string(),
            "permissions": {
                "can_write": can_write,
                "can_review": can_review,
                "sees": reach.map_or_else(
                    || json!("everything"),
                    |t| json!({ "only_tags": t }),
                ),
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
            "tasks_open_today": tasks_open,
            "tags": tags,
            "tags_total": tags_total,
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
        }))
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
        description = "List the tags in use, each with how many questions, open questions, docs and tasks carry it, whether it is paused, and its description (what its questions should teach; empty if none). Tags nest with / (science/biology is under science); a filter by a tag takes in the tags under it."
    )]
    async fn list_tags(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        out(self.app.tags(&a).await.map_err(err)?)
    }

    #[tool(
        description = "Rename a tag on every question, open question and doc; the tags under it move along. Where the new name is in use already, the two become one. Needs a token that sees everything."
    )]
    async fn rename_tag(
        &self,
        Parameters(p): Parameters<RenameTagParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        self.app.rename_tag(&a, &p.tag, &p.to).await.map_err(err)?;
        text(json!({ "renamed": true, "tag": p.to.trim() }))
    }

    #[tool(
        description = "Write what a tag's questions should teach, shown under the tag's name; an empty description clears it. Markdown, at most 2,000 characters."
    )]
    async fn describe_tag(
        &self,
        Parameters(p): Parameters<DescribeTagParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        self.app
            .set_tag_description(&a, &p.tag, &p.description)
            .await
            .map_err(err)?;
        text(
            json!({ "tag": p.tag.trim(), "description": p.description.trim() }),
        )
    }

    #[tool(
        description = "Pause a tag (none of its questions are studied) or resume it. Only when the user asks."
    )]
    async fn set_tag_paused(
        &self,
        Parameters(p): Parameters<PauseTagParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        self.app.set_tag_paused(&a, &p.tag, p.paused).await.map_err(err)?;
        text(json!({ "tag": p.tag.trim(), "paused": p.paused }))
    }

    #[tool(
        description = "Take a tag (and the tags under it) off everything. The questions, open questions and docs stay. Confirm with the user first."
    )]
    async fn remove_tag(
        &self,
        Parameters(p): Parameters<RemoveTagParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        if !p.confirm {
            return Err("set confirm to true to take the tag off".into());
        }
        let n = self.app.remove_tag(&a, &p.tag).await.map_err(err)?;
        text(json!({ "removed": true, "taken_off": n }))
    }

    #[tool(
        description = "Add tags to many questions at once, or take tags off: some by id, those written in a doc, or those carrying a tag. A question in a doc has its own tags; it does not get the doc's."
    )]
    async fn tag_questions(
        &self,
        Parameters(p): Parameters<TagQuestionsParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let which =
            match (p.question_ids, p.doc_id, tag_filter(p.tag.as_deref())) {
                (Some(ids), None, None) => Questions::These(ids),
                (None, Some(doc), None) => Questions::Doc(doc),
                (None, None, Some(t)) => Questions::Tag(t.to_string()),
                _ => {
                    return Err(
                        "give exactly one of question_ids, doc_id or tag"
                            .into(),
                    );
                }
            };
        let (add, remove) = (tags_of(&p.add)?, tags_of(&p.remove)?);
        if add.is_empty() && remove.is_empty() {
            return Err("give tags to add or to remove".into());
        }
        let n = self
            .app
            .retag_questions(&a, &which, &add, &remove)
            .await
            .map_err(err)?;
        text(json!({ "questions": n, "added": add, "removed": remove }))
    }

    #[tool(
        description = "List or search questions. Filter by tag (or untagged), text and state (new, learning, review, relearning, due, suspended)."
    )]
    async fn list_questions(
        &self,
        Parameters(p): Parameters<ListQuestionsParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let filter = CardFilter {
            tag: tag_filter(p.tag.as_deref()).map(str::to_string),
            untagged: p.untagged,
            query: p.query,
            state: p.state,
            limit: p.limit,
            offset: p.offset,
            ..CardFilter::default()
        };
        out(self.app.cards_json(&a, &filter).await.map_err(err)?)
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
        out(v)
    }

    #[tool(
        description = "Add questions, each with tags if you like (the call's tags plus its own). Front and back are Markdown; a back with {{marked}} parts is a cloze; no back makes an open question. Images are optional ids from upload_image. Read guide('writing') first."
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
        let common = tags_of(&p.tags)?;
        let mut made = Vec::new();
        let mut open = Vec::new();
        let mut errors = Vec::new();
        for (i, q) in p.questions.into_iter().enumerate() {
            if let Err(e) =
                self.add_one(&a, &common, q, &mut made, &mut open).await
            {
                errors.push(json!({ "index": i, "error": e }));
            }
        }
        out(json!({
            "tags": common,
            "added": made.len(),
            "question_ids": made,
            "open_question_ids": open,
            "errors": errors,
        }))
    }

    #[tool(
        description = "Edit a question's text, images, tags or settings. Its memory is kept, and a question from a doc is changed there too (its tags are its own, not the doc's)."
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
        // Settings and tags are checked before anything changes.
        let settings = p.settings.settings()?;
        let tags = p.tags.as_deref().map(tags_of).transpose()?;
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
        if let Some(tags) = tags
            && tags != card.tags
        {
            card = self
                .app
                .set_card_tags(&a, card.id, &tags)
                .await
                .map_err(err)?;
        }
        let v = self.question_json(&a, &card, false).await?;
        out(v)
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
        out(json!({ "deleted": p.question_ids.len() }))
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
        out(
            json!({ "updated": p.question_ids.len(), "suspended": p.suspended }),
        )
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
        out(json!({ "reset": p.question_ids.len() }))
    }

    #[tool(
        description = "Split a question into several smaller ones, one thing each, with its tags. Only when the user agrees. The original is deleted unless keep_original is true."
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
        out(
            json!({ "question_ids": made.iter().map(|c| c.id).collect::<Vec<_>>() }),
        )
    }

    #[tool(
        description = "Set the aim, exam date, time limit or typed answers of many questions at once: some by id, those of a doc, or those carrying a tag. Only what is given changes. Only when the user asks."
    )]
    async fn set_question_settings(
        &self,
        Parameters(p): Parameters<SetSettingsParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let which =
            match (p.question_ids, p.doc_id, tag_filter(p.tag.as_deref())) {
                (Some(ids), None, None) => Questions::These(ids),
                (None, Some(doc), None) => Questions::Doc(doc),
                (None, None, Some(t)) => Questions::Tag(t.to_string()),
                _ => {
                    return Err(
                        "give exactly one of question_ids, doc_id or tag"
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
        let tag = tag_filter(p.tag.as_deref());
        let list: Vec<Value> = self
            .app
            .offers(&a)
            .await
            .map_err(err)?
            .into_iter()
            .filter(|o| {
                tag.is_none_or(|t| {
                    o.question
                        .tags
                        .iter()
                        .any(|q| ainki_core::tag::covers(t, q))
                })
            })
            .filter(|o| !p.ready_only || o.readiness.is_ready())
            .map(|o| {
                let mut v = json!(o.question);
                if let Some(m) = v.as_object_mut() {
                    m.insert("readiness".into(), json!(o.readiness));
                }
                v
            })
            .collect();
        out(list)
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
        out(v)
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
        out(json!({ "dropped": true }))
    }

    #[tool(
        description = "List docs, newest change first, by tag (or untagged), with how many questions and open questions each holds."
    )]
    async fn list_docs(
        &self,
        Parameters(p): Parameters<ListDocsParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let filter = DocFilter {
            tag: tag_filter(p.tag.as_deref()).map(str::to_string),
            untagged: p.untagged,
            limit: None,
        };
        let docs = self.app.docs(&a, &filter).await.map_err(err)?;
        let counts = self.app.library_counts(&a).await.map_err(err)?;
        let list: Vec<Value> = docs
            .iter()
            .map(|d| {
                let c = counts.docs.get(&d.id).copied().unwrap_or_default();
                json!({
                    "id": d.id,
                    "title": d.title,
                    "tags": d.tags,
                    "updated_at": d.updated_at,
                    "questions": c.questions,
                    "open_questions": c.open,
                })
            })
            .collect();
        out(list)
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
                let index = self.app.doc_index(&a).await.map_err(err)?;
                ainki_core::doc::resolve(&index, title)
                    .map(|e| e.id)
                    .ok_or_else(|| {
                        format!("no doc is called '{title}' (see list_docs)")
                    })?
            }
            (None, None) => return Err("give doc_id or title".into()),
        };
        let v = self.doc_json(&a, id).await?;
        out(v)
    }

    #[tool(
        description = "Write a new doc with a title no other doc has, and its own tags. Its > [!question] callouts become questions, those without an answer open questions. Read guide('docs') first."
    )]
    async fn create_doc(
        &self,
        Parameters(p): Parameters<CreateDocParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        a.require_write().map_err(err)?;
        let tags = tags_of(&p.tags)?;
        let doc = self
            .app
            .create_doc(&a, &p.title, &p.body, &tags)
            .await
            .map_err(err)?;
        let v = self.doc_json(&a, doc.id).await?;
        out(v)
    }

    #[tool(
        description = "Change a doc: a new title, the whole text (body), text added at the end (append), or its whole tag set. Links to it keep working; its questions follow the text."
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
            Some(t) => Patch::Set(tags_of(&t)?),
            None => Patch::Keep,
        };
        let edit = DocEdit {
            title: p.title.map_or(Patch::Keep, Patch::Set),
            body: body.map_or(Patch::Keep, Patch::Set),
            tags,
        };
        self.app.update_doc(&a, p.doc_id, edit).await.map_err(err)?;
        let v = self.doc_json(&a, p.doc_id).await?;
        out(v)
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
        out(json!({ "deleted": true }))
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
        Parameters(p): Parameters<OptionalTagParam>,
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
        let tag = tag_filter(p.tag.as_deref());
        match self.app.next_card(&a, tag).await.map_err(err)? {
            None => {
                let offers = self
                    .app
                    .offer_open_questions(&a, tag, 3)
                    .await
                    .map_err(err)?;
                let ready: Vec<Value> = offers
                    .iter()
                    .map(|o| json!({ "open_question_id": o.question.id, "front": o.question.front, "tags": o.question.tags, "doc_id": o.question.doc_id }))
                    .collect();
                let message = if ready.is_empty() {
                    "Nothing is due right now."
                } else {
                    "Nothing is due right now. These open questions are ready to answer: offer them."
                };
                out(
                    json!({ "done": true, "message": message, "open_questions_ready": ready }),
                )
            }
            Some(sc) => {
                let previews: Map<String, Value> = sc
                    .previews
                    .iter()
                    .map(|(r, s)| (format!("{r:?}").to_lowercase(), json!(s)))
                    .collect();
                let q = self.question_json(&a, &sc.card, true).await?;
                out(json!({
                    "done": false,
                    "question": q,
                    "next_interval_if": previews,
                    "questions_left_today": sc.remaining,
                }))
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
                        return out(json!({
                            "question_id": card.id,
                            "seen": true,
                            "message": "First look recorded, nothing rated. The question comes back later for its first test.",
                        }));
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
        out(v)
    }

    #[tool(
        description = "List the user's tasks: things to do on a schedule (every day, every other Wednesday, every year on a birthday), never recalled. Each with its schedule in words, its day, and its next days. Open ones come after the questions."
    )]
    async fn list_tasks(
        &self,
        Parameters(p): Parameters<ListTasksParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let clock = a.user.clock();
        let tasks = if p.open_only {
            self.app.open_tasks(&a).await
        } else {
            self.app.tasks(&a).await
        }
        .map_err(err)?;
        out(tasks.iter().map(|t| task_json(t, &clock)).collect::<Vec<_>>())
    }

    #[tool(
        description = "One task, with the times it was done or skipped (newest first, with each skip's reason)."
    )]
    async fn get_task(
        &self,
        Parameters(p): Parameters<TaskIdParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let t = self.app.task(&a, p.task_id).await.map_err(err)?;
        let log = self.app.task_log(&a, p.task_id, 50).await.map_err(err)?;
        let mut v = task_json(&t, &a.user.clock());
        if let Some(m) = v.as_object_mut() {
            m.insert("history".into(), json!(log));
        }
        out(v)
    }

    #[tool(
        description = "Add a task on a schedule. Draft it for the user first unless they asked you to add it. It is first due on its first day from today on."
    )]
    async fn add_task(
        &self,
        Parameters(p): Parameters<AddTaskParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let clock = a.user.clock();
        let schedule = schedule_of(&p.schedule, clock.today())?;
        let new = NewTask {
            title: p.title,
            notes: p.notes.unwrap_or_default(),
            schedule,
            tags: tags_of(&p.tags.unwrap_or_default())?,
        };
        let t = self.app.add_task(&a, new).await.map_err(err)?;
        out(task_json(&t, &clock))
    }

    #[tool(
        description = "Change a task's title, notes, tags or schedule; what is left out stays."
    )]
    async fn update_task(
        &self,
        Parameters(p): Parameters<UpdateTaskParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let clock = a.user.clock();
        let edit = TaskEdit {
            title: p.title.map_or(Patch::Keep, Patch::Set),
            notes: p.notes.map_or(Patch::Keep, Patch::Set),
            tags: match p.tags {
                Some(t) => Patch::Set(tags_of(&t)?),
                None => Patch::Keep,
            },
            schedule: match p.schedule {
                Some(s) => Patch::Set(schedule_of(&s, clock.today())?),
                None => Patch::Keep,
            },
        };
        let t = self.app.update_task(&a, p.task_id, edit).await.map_err(err)?;
        out(task_json(&t, &clock))
    }

    #[tool(
        description = "Mark a task open today as done, only when the user says they did it. It moves to its next day after today."
    )]
    async fn complete_task(
        &self,
        Parameters(p): Parameters<TaskIdParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let t = self
            .app
            .finish_task(&a, p.task_id, Outcome::Done)
            .await
            .map_err(err)?;
        out(task_json(&t, &a.user.clock()))
    }

    #[tool(
        description = "Skip a task open today, with the user's reason why they can't do it (required, kept with the task). It moves to its next day after today."
    )]
    async fn skip_task(
        &self,
        Parameters(p): Parameters<SkipTaskParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let t = self
            .app
            .finish_task(&a, p.task_id, Outcome::Skipped(p.reason))
            .await
            .map_err(err)?;
        out(task_json(&t, &a.user.clock()))
    }

    #[tool(
        description = "Take back today's done or skip of a task: it is open again on the day it waited on."
    )]
    async fn undo_task(
        &self,
        Parameters(p): Parameters<TaskIdParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let t = self.app.undo_task(&a, p.task_id).await.map_err(err)?;
        out(task_json(&t, &a.user.clock()))
    }

    #[tool(
        description = "Pause a task, or resume it. A paused task doesn't come up; resumed, a day it missed while paused no longer counts."
    )]
    async fn set_task_paused(
        &self,
        Parameters(p): Parameters<PauseTaskParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let t = self
            .app
            .set_task_paused(&a, p.task_id, p.paused)
            .await
            .map_err(err)?;
        out(task_json(&t, &a.user.clock()))
    }

    #[tool(
        description = "Delete a task and its history. Ask the user first: it can't be taken back."
    )]
    async fn delete_task(
        &self,
        Parameters(p): Parameters<TaskIdParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        self.app.delete_task(&a, p.task_id).await.map_err(err)?;
        out(json!({ "deleted": true }))
    }

    #[tool(description = "Undo the most recent answer made through an agent.")]
    async fn undo_last_answer(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        match self.app.undo_last(&a).await.map_err(err)? {
            Some(card) => {
                out(json!({ "undone": true, "question_id": card.id }))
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
        Parameters(p): Parameters<OptionalTagParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let tag = tag_filter(p.tag.as_deref());
        out(self.app.stats(&a, tag).await.map_err(err)?)
    }

    #[tool(
        description = "How the user is doing: the last seven days (reviews, days studied, recall against the aim, one tip), recall per tag over 30 days against what its questions aim for, how well FSRS predicts their memory, and how often they were right when they felt sure."
    )]
    async fn get_insights(
        &self,
        Parameters(p): Parameters<OptionalTagParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let tag = tag_filter(p.tag.as_deref());
        let retention: Vec<_> = self
            .app
            .tag_retention(&a)
            .await
            .map_err(err)?
            .into_iter()
            .filter(|d| tag.is_none_or(|t| ainki_core::tag::covers(t, &d.tag)))
            .collect();
        out(json!({
            "week": self.app.week(&a).await.map_err(err)?,
            "recall_by_tag": retention,
            "calibration": self.app.calibration(&a, tag).await.map_err(err)?,
            "confidence": self.app.confidence(&a, tag).await.map_err(err)?,
        }))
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
        out(json!({ "advice": notes }))
    }

    #[tool(
        description = "Questions the rule-based coach flagged: 'leech' (keeps being forgotten), 'split' (asks a lot at once: a long list that keeps failing, or slow, often missed answers) and 'duplicate' (looks like another question). Each flag has a reason. Suggest fixes to the user; change questions only when they agree."
    )]
    async fn list_questions_needing_attention(
        &self,
        Parameters(p): Parameters<OptionalTagParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let tag = tag_filter(p.tag.as_deref());
        let list = self.app.attention(&a, tag).await.map_err(err)?;
        let flagged: Vec<Value> = list
            .iter()
            .map(|at| {
                json!({
                    "question_id": at.card.id,
                    "tags": at.card.tags,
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
        out(json!({ "questions": flagged }))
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
        out(json!({ "days": days, "options": options }))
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
        out(r)
    }

    #[tool(
        description = "Import questions from CSV text: front,back per line, and optionally a third column of tags. tags go on every question."
    )]
    async fn import_csv(
        &self,
        Parameters(p): Parameters<ImportCsvParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        a.require_write().map_err(err)?;
        let tags = tags_of(&p.tags)?;
        let r = self.app.import_csv(&a, &p.csv, &tags).await.map_err(err)?;
        out(r)
    }

    #[tool(
        description = "Import an Anki .apkg package (base64) with its review history. Where each question sat in Anki (Spanish::Verbs becomes spanish/verbs) and its note tags become its tags."
    )]
    async fn import_apkg(
        &self,
        Parameters(p): Parameters<ImportApkgParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let data = decode_b64(&p.data_base64)?;
        let r = self.app.import_apkg(&a, data).await.map_err(err)?;
        out(r)
    }

    #[tool(
        description = "Export questions as CSV text (front,back,tags): those with a tag, or all."
    )]
    async fn export_csv(
        &self,
        Parameters(p): Parameters<OptionalTagParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        self.app.export_csv(&a, tag_filter(p.tag.as_deref())).await.map_err(err)
    }

    #[tool(
        description = "Offer a copy of what carries a tag (questions, open questions, docs) to another AiNKI user. They get their own copy with fresh progress once they accept. Only do this when the user explicitly asks to share with that person."
    )]
    async fn share_tag(
        &self,
        Parameters(p): Parameters<ShareParams>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let s = self.app.share_tag(&a, &p.tag, &p.user).await.map_err(err)?;
        out(s)
    }

    #[tool(
        description = "Tags other users offered to this user (incoming), and pending offers this user made for a tag (outgoing, needs tag)."
    )]
    async fn list_shares(
        &self,
        Parameters(p): Parameters<OptionalTagParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let incoming = self.app.incoming_shares(&a).await.map_err(err)?;
        let outgoing = match tag_filter(p.tag.as_deref()) {
            Some(t) => self.app.outgoing_shares(&a, t).await.map_err(err)?,
            None => vec![],
        };
        out(json!({ "incoming": incoming, "outgoing": outgoing }))
    }

    #[tool(
        description = "Accept an incoming share: copies its questions, open questions and docs into the user's own, under its tag."
    )]
    async fn accept_share(
        &self,
        Parameters(p): Parameters<ShareIdParam>,
        Extension(parts): Extension<Parts>,
    ) -> ToolResult {
        let a = access(&parts)?;
        let tag = self.app.accept_share(&a, p.share_id).await.map_err(err)?;
        text(json!({ "accepted": true, "tag": tag }))
    }

    #[tool(description = "Decline an incoming share.")]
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
        let tag = self.app.cancel_share(&a, p.share_id).await.map_err(err)?;
        text(json!({ "cancelled": true, "tag": tag }))
    }
}

// ----- prompts ----------------------------------------------------------------

/// A prompt's text as the user's message.
fn said(name: &str, tag: Option<&str>, more: Option<&str>) -> GetPromptResult {
    let text = guide::prompt(name, tag, more).unwrap_or_default();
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
        said("study", p.tag.as_deref(), None)
    }

    #[prompt(
        name = "capture",
        description = "Turn a source into a doc with questions, drafted for you to approve."
    )]
    async fn capture_prompt(
        &self,
        Parameters(p): Parameters<CaptureArgs>,
    ) -> GetPromptResult {
        said("capture", p.tag.as_deref(), p.source.as_deref())
    }

    #[prompt(
        name = "ask",
        description = "Keep a question you can't answer yet, to answer once you are ready."
    )]
    async fn ask_prompt(
        &self,
        Parameters(p): Parameters<AskArgs>,
    ) -> GetPromptResult {
        said("ask", p.tag.as_deref(), p.question.as_deref())
    }

    #[prompt(
        name = "grow",
        description = "Answer the open questions that are ready, building on what you know."
    )]
    async fn grow_prompt(
        &self,
        Parameters(p): Parameters<PromptArgs>,
    ) -> GetPromptResult {
        said("grow", p.tag.as_deref(), None)
    }

    #[prompt(
        name = "checkup",
        description = "See how your learning is going and what would help most."
    )]
    async fn checkup_prompt(
        &self,
        Parameters(p): Parameters<PromptArgs>,
    ) -> GetPromptResult {
        said("checkup", p.tag.as_deref(), None)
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
    fn answers_say_question() {
        let v = spoken(json!({
            "cards_imported": 2,
            "card": { "id": 1, "tags": ["biology"], "front": "What is a card?" },
            "list": [{ "card_id": 9 }],
        }));
        assert_eq!(
            v,
            json!({
                "questions_imported": 2,
                "question": { "id": 1, "tags": ["biology"], "front": "What is a card?" },
                "list": [{ "question_id": 9 }],
            })
        );
    }
}
