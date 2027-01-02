//! The website: HTML rendered on the server with maud. Every page works
//! without JavaScript, in one plain look for every screen (style.css).
//! app.js studies without reloads; parts.js adds a few custom elements.
//!
//! This file holds the routes and the plumbing every page shares (layout,
//! the signed-in user, forms, redirects with a message). The pages live in
//! `pages/`, one file per area of the site.

use std::{collections::HashMap, time::Duration};

use axum::{
    Router,
    extract::{
        DefaultBodyLimit, FromRequestParts, Multipart, Path, Query, RawQuery,
        State,
    },
    http::{HeaderMap, HeaderValue, StatusCode, header, request::Parts},
    middleware,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use axum_extra::extract::{
    Form,
    cookie::{Cookie, CookieJar, SameSite},
};
use maud::{DOCTYPE, Markup, PreEscaped, html};
use serde::Deserialize;

use crate::{
    App, AppState,
    advice::{self, Advice},
    auth::{Access, User},
    cloze::{self, Piece, Split},
    coach,
    error::AppError,
    format::{self, count},
    fuzzy, import, insight, invites, markdown, mcp, media, now, num, oauth,
    outlook::Outlook,
    scheduler::{self, CardState, Rating},
    security::{self, ClientIp, Flash},
    service::{
        Card, CardFilter, CardInput, ExamChange, NewCard, Patch,
        QuestionSettings, Questions, Settings, Summary,
    },
    study,
};

/// One module per area of the site. Each sees everything here and in its
/// siblings, so moving a function between pages changes no imports.
mod pages {
    pub mod admin;
    pub mod auth;
    pub mod cards;
    pub mod coach;
    pub mod docs;
    pub mod find;
    pub mod home;
    pub mod import;
    pub mod invites;
    pub mod library;
    pub mod media;
    pub mod settings;
    pub mod sharing;
    pub mod stats;
    pub mod study;
    pub mod tags;
    pub mod tasks;
    pub mod tokens;
}
#[allow(
    clippy::wildcard_imports,
    reason = "the router and every page reach every handler by name"
)]
use pages::{
    admin::*, auth::*, cards::*, coach::*, docs::*, find::*, home::*,
    import::*, invites::*, library::*, media::*, settings::*, sharing::*,
    stats::*, study::*, tags::*, tasks::*, tokens::*,
};
// The consent page for OAuth clients asks for permissions the same way.
pub(crate) use pages::tokens::permission_fields;

const CSS: &str = include_str!("../style.css");
const APP_JS: &str = include_str!("../static/app.js");
const PARTS_JS: &str = include_str!("../static/parts.js");
/// The doc editor (`CodeMirror` and its setup, bundled) and the ainki-core
/// WebAssembly it renders with; both built in web/.
const EDITOR_JS: &str = include_str!("../static/editor.js");
const CORE_WASM: &[u8] = include_bytes!("../static/core.wasm");
/// Speculation rules (Chromium): a link the pointer rests on is fetched
/// before the click, so the page is there when it comes. Only pages that
/// are safe to fetch early: studying starts a card's clock, exports are
/// downloads, and agent consent pages are not for guessing.
pub(crate) const SPECULATION: &str = r#"{"prefetch":[{"where":{"and":[{"href_matches":"/*"},{"not":{"href_matches":["/study*","/*export*","/oauth/*","/find*"]}}]},"eagerness":"moderate"}]}"#;
// Two cards, Wild Orchid behind Terra Cotta, with the "done" tick.
const FAVICON_SVG: &str = include_str!("../static/favicon.svg");
const FONT_GEIST: &[u8] = include_bytes!("../static/fonts/geist.woff2");
const FONT_MONO: &[u8] = include_bytes!("../static/fonts/geist-mono.woff2");
const FONT_SERIF: &[u8] = include_bytes!("../static/fonts/newsreader.woff2");
const MARK_QUESTION: &[u8] = include_bytes!("../static/marks/question.svg");
const MARK_OPEN: &[u8] = include_bytes!("../static/marks/open-question.svg");
const MARK_DOC: &[u8] = include_bytes!("../static/marks/doc.svg");
const MARK_TASK: &[u8] = include_bytes!("../static/marks/task.svg");
const MARK_FLAME: &[u8] = include_bytes!("../static/marks/flame.svg");
const FAVICON_PNG: &[u8] = include_bytes!("../static/favicon-32.png");
const TOUCH_ICON_PNG: &[u8] = include_bytes!("../static/apple-touch-icon.png");

pub async fn serve(app: AppState) -> anyhow::Result<()> {
    let bind = app.config.bind.clone();
    let router = router(app);
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    tracing::info!("AiNKI listening on http://{bind}");
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    Ok(())
}

/// Ctrl-C locally, SIGTERM from `docker stop`.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(
            tokio::signal::unix::SignalKind::terminate(),
        ) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = term => {}
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "the route table reads best as one list"
)]
pub fn router(app: AppState) -> Router {
    let mcp_routes = Router::new()
        .nest_service("/mcp", mcp::service(app.clone()))
        // route_layer: only /mcp needs a token, not every unknown URL.
        .route_layer(middleware::from_fn_with_state(app.clone(), mcp::auth));
    // Endpoints MCP clients call directly. They use tokens, not cookies, so
    // cross-origin calls (browser-based clients) are safe to allow.
    let cors = tower_http::cors::CorsLayer::new()
        .allow_origin(tower_http::cors::Any)
        .allow_methods(tower_http::cors::Any)
        .allow_headers(tower_http::cors::Any)
        .expose_headers([
            header::WWW_AUTHENTICATE,
            header::HeaderName::from_static("mcp-session-id"),
        ]);
    let client_routes = Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth::protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(oauth::protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth::authorization_server),
        )
        .route(
            "/.well-known/openid-configuration",
            get(oauth::authorization_server),
        )
        .route("/oauth/register", post(oauth::register))
        .route("/oauth/token", post(oauth::token))
        .route("/oauth/revoke", post(oauth::revoke))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .merge(mcp_routes)
        .merge(crate::api::routes().layer(DefaultBodyLimit::max(256 * 1024)))
        .layer(cors);
    // Form posts are small; uploads get their own limits below.
    let small = DefaultBodyLimit::max(256 * 1024);
    let card_upload =
        DefaultBodyLimit::max(2 * media::MAX_UPLOAD_BYTES + 256 * 1024);
    let browser_routes = Router::new()
        .route("/", get(home))
        .route("/login", get(login_page).post(login))
        .route("/signup", get(signup_page).post(signup))
        .route("/logout", post(logout))
        .route("/invites", get(invites_page).post(invite_create))
        .route("/invites/{id}/cancel", post(invite_cancel))
        .route("/invite/{token}", get(invite_page).post(invite_accept))
        .route("/admin", get(admin_page))
        .route(
            "/oauth/authorize",
            get(oauth::authorize_page).post(oauth::authorize_submit),
        )
        .route("/study", get(study))
        .route("/study/answer", post(study_answer))
        .route("/study/undo", post(study_undo))
        .route("/study/anyway", post(study_anyway))
        .route("/study/keep-going", post(study_keep_going))
        // A tag's page; tags nest with `/`, so the rest of the path is
        // the tag. What it does goes to /tag/..., with the tag in the form.
        .route("/tags/{*tag}", get(tag_page))
        .route("/tag/export.csv", get(tag_export))
        .route("/tag/settings", post(tag_settings))
        .route("/tag/rename", post(tag_rename))
        .route("/tag/describe", post(tag_describe))
        .route("/tag/share", post(tag_share))
        .route("/tag/{action}", post(tag_action))
        // Namespaces became tags; their pages are gone.
        .route("/decks", get(|| async { Redirect::permanent("/library") }))
        .route(
            "/decks/{*rest}",
            get(|| async { Redirect::permanent("/library") }),
        )
        .route("/shares/{id}/{action}", post(share_action))
        .route("/cards/{id}/split", get(split_page).post(split_submit))
        .route("/cards/{id}/settings", post(card_settings))
        .route("/cards/{id}/tags", post(card_tags))
        .route("/cards/{id}/{action}", post(card_action))
        .route("/attention", get(attention_page))
        .route("/coach/not-now", post(coach_not_now))
        .route("/settings", get(settings_page).post(settings_update))
        .route("/settings/password", post(password_update))
        .route("/settings/optimize", post(optimize))
        .route("/settings/auto-optimize", post(auto_optimize))
        .route("/settings/study", post(study_settings_update))
        .route("/settings/learning", post(learning_update))
        .route("/settings/costs", get(costs_page))
        .route("/settings/catch-up", post(catch_up_update))
        .route("/settings/reset-params", post(reset_params))
        .route("/access", get(access_page))
        .route(
            "/access/new",
            get(|| async { Redirect::to("/access") }).post(token_create),
        )
        .route("/access/{id}/revoke", post(token_revoke))
        // The page used to be called Tokens.
        .route("/tokens", get(|| async { Redirect::permanent("/access") }))
        .route("/stats", get(stats_page))
        .route("/tasks", get(tasks_page))
        .route("/tasks/new", get(task_new_page).post(task_create))
        .route("/tasks/run", get(tasks_run))
        .route("/tasks/preview", post(task_preview))
        .route("/tasks/{id}", get(task_page).post(task_update))
        .route("/tasks/{id}/{action}", post(task_finish))
        .route("/media/{id}", get(media_file))
        .layer(small)
        .route("/cards/preview", post(card_preview_json))
        .route("/find", get(find_page))
        .route("/docs", get(docs_moved))
        .route("/library", get(library_page))
        .route("/library/open", get(library_open_page).post(library_ask))
        .route("/open/{id}/answer", post(open_answer))
        .route("/open/{id}/drop", post(open_drop))
        .route("/open/{id}/doc", post(open_into_doc))
        .route("/docs/new", get(doc_new_page).post(doc_create))
        .route("/docs/{id}/delete", post(doc_delete))
        .route("/docs/{id}/settings", post(doc_settings))
        .route("/docs/{id}/retag", post(doc_retag))
        .route(
            "/docs/{id}",
            get(doc_page).post(doc_save).layer(DefaultBodyLimit::max(
                4 * crate::service::MAX_DOC_TEXT + 64 * 1024,
            )),
        )
        .route(
            "/cards/new",
            get(card_new_page).post(card_create).layer(card_upload),
        )
        .route(
            "/cards/{id}",
            get(card_page).post(card_update).layer(card_upload),
        )
        .route(
            "/import",
            get(import_page).post(import_upload).layer(DefaultBodyLimit::max(
                import::MAX_IMPORT_BYTES + 1024 * 1024,
            )),
        )
        .layer(middleware::from_fn_with_state(
            app.clone(),
            security::check_origin,
        ))
        .layer(middleware::from_fn_with_state(app.clone(), renew_session));
    let static_routes = Router::new()
        .route(
            "/style.css",
            get(|q: RawQuery| async move {
                asset(q, "text/css; charset=utf-8", CSS)
            }),
        )
        .route(
            "/app.js",
            get(|q: RawQuery| async move {
                asset(q, "text/javascript; charset=utf-8", APP_JS)
            }),
        )
        .route(
            "/parts.js",
            get(|q: RawQuery| async move {
                asset(q, "text/javascript; charset=utf-8", PARTS_JS)
            }),
        )
        .route(
            "/editor.js",
            get(|q: RawQuery| async move {
                asset(q, "text/javascript; charset=utf-8", EDITOR_JS)
            }),
        )
        .route(
            "/core.wasm",
            get(|q: RawQuery| async move {
                let current = q.0.as_deref().and_then(|q| q.strip_prefix("v="))
                    == Some(asset_version());
                static_file("application/wasm", CORE_WASM, current)
            }),
        )
        .route(
            "/fonts/geist.woff2",
            get(|| async { static_file("font/woff2", FONT_GEIST, false) }),
        )
        .route(
            "/fonts/geist-mono.woff2",
            get(|| async { static_file("font/woff2", FONT_MONO, false) }),
        )
        .route(
            "/fonts/newsreader.woff2",
            get(|| async { static_file("font/woff2", FONT_SERIF, false) }),
        )
        .route(
            "/marks/question.svg",
            get(|| async {
                static_file("image/svg+xml", MARK_QUESTION, false)
            }),
        )
        .route(
            "/marks/open-question.svg",
            get(|| async { static_file("image/svg+xml", MARK_OPEN, false) }),
        )
        .route(
            "/marks/doc.svg",
            get(|| async { static_file("image/svg+xml", MARK_DOC, false) }),
        )
        .route(
            "/marks/task.svg",
            get(|| async { static_file("image/svg+xml", MARK_TASK, false) }),
        )
        .route(
            "/marks/flame.svg",
            get(|| async { static_file("image/svg+xml", MARK_FLAME, false) }),
        )
        .route(
            "/favicon.svg",
            get(|| async {
                static_file("image/svg+xml", FAVICON_SVG.as_bytes(), false)
            }),
        )
        // Browsers ask for /favicon.ico on their own; a PNG there works everywhere.
        .route(
            "/favicon.ico",
            get(|| async { static_file("image/png", FAVICON_PNG, false) }),
        )
        .route(
            "/apple-touch-icon.png",
            get(|| async { static_file("image/png", TOUCH_ICON_PNG, false) }),
        )
        .route(
            "/speculation.json",
            get(|q: RawQuery| async move {
                asset(q, "application/speculationrules+json", SPECULATION)
            }),
        )
        .route("/healthz", get(|| async { "ok" }));
    Router::new()
        .merge(browser_routes)
        .merge(static_routes)
        .merge(client_routes)
        .fallback(|| async {
            sorry(
                StatusCode::NOT_FOUND,
                "This page doesn't exist, or it isn't yours.",
            )
        })
        .layer(middleware::from_fn(security::flash))
        .layer(middleware::from_fn_with_state(app.clone(), security::headers))
        // Pages are text: gzip or Brotli shrinks them to a fifth.
        .layer(tower_http::compression::CompressionLayer::new())
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .with_state(app)
}

// ----- plumbing -----------------------------------------------------------

/// A logged-in browser user. Redirects to the login page otherwise.
pub struct WebUser(pub User);

impl WebUser {
    fn access(&self) -> Access {
        Access::web(self.0.clone())
    }
}

async fn session_from_parts(parts: &Parts, app: &AppState) -> Option<User> {
    let jar = CookieJar::from_headers(&parts.headers);
    app.session_user(jar.get(app.config.session_cookie_name())?.value())
        .await
        .ok()
        .flatten()
}

impl axum::extract::OptionalFromRequestParts<AppState> for WebUser {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        app: &AppState,
    ) -> Result<Option<Self>, Self::Rejection> {
        Ok(session_from_parts(parts, app).await.map(WebUser))
    }
}

/// Where the admin account may go: its panel and making invites.
fn admin_may(path: &str) -> bool {
    path == "/admin" || path == "/invites" || path.starts_with("/invites/")
}

/// The login page, coming back here afterwards when this was a page view.
fn login_url(parts: &Parts) -> String {
    let here =
        parts.uri.path_and_query().map_or("/", http::uri::PathAndQuery::as_str);
    match safe_next(Some(here)) {
        Some(next)
            if parts.method == axum::http::Method::GET && next != "/" =>
        {
            format!("/login?next={}", urlenc(next))
        }
        _ => "/login".into(),
    }
}

impl FromRequestParts<AppState> for WebUser {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        app: &AppState,
    ) -> Result<Self, Self::Rejection> {
        match session_from_parts(parts, app).await {
            // The admin account has no questions: it sees the admin panel only.
            Some(user) if user.is_admin && !admin_may(parts.uri.path()) => {
                Err(redirect("/admin"))
            }
            Some(user) => Ok(Self(user)),
            None => Err(Redirect::to(&login_url(parts)).into_response()),
        }
    }
}

pub struct WebError(pub AppError);

impl From<AppError> for WebError {
    fn from(e: AppError) -> Self {
        Self(e)
    }
}

impl From<sqlx::Error> for WebError {
    fn from(e: sqlx::Error) -> Self {
        Self(e.into())
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            AppError::NotFound => StatusCode::NOT_FOUND,
            AppError::Unauthorized => {
                return Redirect::to("/login").into_response();
            }
            AppError::Forbidden(_) => StatusCode::FORBIDDEN,
            AppError::BadRequest(_) => StatusCode::BAD_REQUEST,
            AppError::Conflict(_) => StatusCode::CONFLICT,
            AppError::Internal(e) => {
                tracing::error!("internal error: {e:?}");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        let msg = match &self.0 {
            AppError::Internal(_) => {
                "Something broke on the server. Try again in a moment."
                    .to_string()
            }
            AppError::NotFound => {
                "This page doesn't exist, or it isn't yours.".to_string()
            }
            e => capitalize(&spoken(&e.to_string())),
        };
        sorry(status, &msg)
    }
}

/// The page for anything that stops a request, so every refusal looks alike.
pub fn sorry(status: StatusCode, msg: &str) -> Response {
    let title = match status.as_u16() {
        404 => "Nothing here.",
        403 => "Not allowed.",
        500.. => "Something broke.",
        _ => "That didn't work.",
    };
    let body = layout(
        title,
        None,
        html! {
            section.sorry {
                p.kicker { (status.as_u16()) }
                h1 { (title) }
                p.muted { (msg) }
                p { a href="/" { "Back home" } }
            }
        },
    );
    (status, body).into_response()
}

type WebResult<T = Response> = Result<T, WebError>;

/// The words for a problem the person can fix by changing what they sent.
/// Anything else (not found, server trouble) gets the error page.
fn fixable(e: &AppError) -> Option<String> {
    match e {
        AppError::BadRequest(m)
        | AppError::Conflict(m)
        | AppError::Forbidden(m) => Some(capitalize(&spoken(m))),
        _ => None,
    }
}

/// The problem with a sent form, shown above it.
fn form_error(error: Option<&str>) -> Markup {
    html! { @if let Some(e) = error { p.notice role="alert" { (e) } } }
}

/// A form shown again with its problem: what was typed stays.
fn form_again(page: Markup) -> Response {
    (StatusCode::BAD_REQUEST, page).into_response()
}

/// For one-button actions: a problem the person can fix goes back to `to`
/// as a flash message; anything else is the error page.
fn or_back(
    to: impl AsRef<str>,
    result: Result<Response, AppError>,
) -> WebResult {
    match result {
        Ok(r) => Ok(r),
        Err(e) => match fixable(&e) {
            Some(msg) => Ok(redirect_msg(to, &msg)),
            None => Err(e.into()),
        },
    }
}

/// A service message in the words of the pages: the API says card, the
/// pages say question. Names in quotes stay as they are.
pub(crate) fn spoken(m: &str) -> String {
    fn swap(word: &str) -> &str {
        match word {
            "card" => "question",
            "cards" => "questions",
            "Card" => "Question",
            "Cards" => "Questions",
            other => other,
        }
    }
    let mut out = String::with_capacity(m.len() + 16);
    let mut word = String::new();
    let mut quoted = false;
    let mut chars = m.chars().peekable();
    let mut prev = ' ';
    while let Some(c) = chars.next() {
        if !quoted && c.is_alphabetic() {
            word.push(c);
        } else {
            out.push_str(swap(&word));
            word.clear();
            let next_alnum = chars.peek().is_some_and(|n| n.is_alphanumeric());
            if quoted {
                quoted = !(c == '\u{201d}' || (c == '\'' && !next_alnum));
            } else {
                quoted = c == '\u{201c}' || (c == '\'' && prev.is_whitespace());
            }
            out.push(c);
        }
        prev = c;
    }
    out.push_str(swap(&word));
    out
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn redirect(to: impl AsRef<str>) -> Response {
    Redirect::to(to.as_ref()).into_response()
}

fn flash_cookie(msg: &str) -> Cookie<'static> {
    // The cookie jar percent-encodes the value.
    Cookie::build((security::FLASH_COOKIE, msg.to_string()))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .max_age(time::Duration::seconds(60))
        .build()
}

/// Redirect and show `msg` on the next page.
fn redirect_msg(to: impl AsRef<str>, msg: &str) -> Response {
    (CookieJar::new().add(flash_cookie(msg)), Redirect::to(to.as_ref()))
        .into_response()
}

pub fn urlenc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Changes with every release that changes a stylesheet or script. Added to
/// their URLs so browsers never pair a new page with a cached old file.
fn asset_version() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| {
        let mut all = [CSS, APP_JS, PARTS_JS, EDITOR_JS].concat().into_bytes();
        all.extend_from_slice(CORE_WASM);
        crate::auth::sha256_hex_bytes(&all)[..10].to_string()
    })
}

/// A tag as a quiet mono label that leads to what carries it.
fn tag_link(tag: &str) -> Markup {
    html! { a.tag href=(format!("/library?tag={}", urlenc(tag))) { (tag) } }
}

/// The tags field of a form: one plain text field, tags split by spaces,
/// that works without JavaScript; `<ainki-tags>` makes it chips, with the
/// tags in use offered as you type.
pub(crate) fn tags_field(value: &[String], known: &[String]) -> Markup {
    html! {
        ainki-tags.tagset {
            input.tags type="text" name="tags" value=(value.join(" "))
                placeholder="Tags, split by spaces" list="tag-list" aria-label="Tags"
                autocomplete="off" autocapitalize="none" spellcheck="false";
            datalist #tag-list { @for t in known { option value=(t) {} } }
        }
    }
}

/// The menu entry a page belongs to; marked as the current one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Today,
    Study,
    Add,
    Library,
    Tasks,
    Stats,
    Settings,
}

/// A page outside the menu (login, errors).
pub fn layout(title: &str, user: Option<&User>, body: Markup) -> Markup {
    page(None, title, user, None, body)
}

/// A page under one of the menu entries.
pub fn layout_in(
    nav: Nav,
    title: &str,
    user: Option<&User>,
    body: Markup,
) -> Markup {
    page(Some(nav), title, user, None, body)
}

/// `page_kind` marks special pages for app.js.
#[expect(
    clippy::needless_pass_by_value,
    reason = "maud renders by reference; callers build the markup inline"
)]
fn page(
    nav: Option<Nav>,
    title: &str,
    user: Option<&User>,
    page_kind: Option<&str>,
    body: Markup,
) -> Markup {
    let scale = num::i64_f64(user.map_or(100, |u| u.font_scale)) / 100.0;
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="color-scheme" content="light dark";
                title { (title) " · AiNKI" }
                link rel="icon" href="/favicon.ico" sizes="32x32";
                link rel="icon" href="/favicon.svg" type="image/svg+xml";
                link rel="apple-touch-icon" href="/apple-touch-icon.png";
                link rel="stylesheet" href=(format!("/style.css?v={}", asset_version()));
                @if (scale - 1.0).abs() > f64::EPSILON {
                    style { (PreEscaped(format!(":root{{--scale:{scale}}}"))) }
                }
            }
            body data-user=[user.map(|u| u.id)] data-page=[page_kind] {
                @if user.is_some_and(|u| !u.is_admin) { (main_nav(nav)) }
                @if let Some(u) = user { (sleep_wall(u)) }
                // Under the quiet-hours wall the page can't be reached.
                main inert[user.is_some_and(|u| study::quiet_until(u, now()).is_some())] {
                    (body)
                    @if user.is_some_and(|u| !u.is_admin) {
                        p.keys-hint { "Press " button.link type="button" popovertarget="keys" { "?" } " for keys." }
                    }
                }
                @if user.is_some_and(|u| !u.is_admin) {
                    (key_sheet())
                    ainki-find { dialog aria-label="Find" { (find_form("")) div #find-results {} } }
                }
                script src=(format!("/app.js?v={}", asset_version())) defer {}
                script type="module" src=(format!("/parts.js?v={}", asset_version())) {}
            }
        }
    }
}

/// Every key, in one place, instead of key caps on the controls. A popover:
/// the ? hint opens it without JavaScript, the ? key with it (parts.js).
fn key_sheet() -> Markup {
    const KEYS: [(&str, &[(&str, &str)]); 7] = [
        (
            "Studying",
            &[
                ("Space", "Show the answer, then Good, or Done on a cloze"),
                ("Enter", "Show the answer, then Again"),
                ("1", "Again"),
                ("3", "Good"),
                ("←", "Undo the last answer"),
                ("2  4", "Hard and Easy, when shown"),
                ("+", "Ten more seconds on a timed question"),
                ("P", "Pause: the question waits, and the clock with it"),
                ("N", "Scratchpad: notes for this question, never saved"),
            ],
        ),
        (
            "Before the answer",
            &[
                ("S", "Sure"),
                ("U", "Not sure"),
                ("Enter", "Check a typed answer"),
            ],
        ),
        (
            "Clozes",
            &[
                ("H", "Show how many parts are asked"),
                ("1 – 9", "Mark a part as remembered"),
            ],
        ),
        ("After a miss", &[("Space", "Continue"), ("E", "Fix it in the doc")]),
        ("Tasks", &[("Space  Enter", "Completed")]),
        (
            "In a doc",
            &[
                ("Alt Q", "Make the line a question"),
                ("Ctrl K", "Make a link"),
                ("Esc", "Back to studying, when you came from there"),
            ],
        ),
        (
            "Anywhere",
            &[
                ("/", "Find anything"),
                ("?", "Show or hide this list"),
                ("Esc", "Close"),
            ],
        ),
    ];
    html! {
        div #keys .key-sheet popover {
            h2 { "Keys" }
            @for (group, keys) in KEYS {
                h3 { (group) }
                dl.kv { @for (k, what) in keys { dt { kbd { (k) } } dd { (what) } } }
            }
        }
    }
}

/// The menu: the name, then the pages, on one line.
fn main_nav(nav: Option<Nav>) -> Markup {
    let current = |n: Nav| (nav == Some(n)).then_some("page");
    html! {
        nav.top aria-label="Main" {
            a.brand href="/" data-label="AiNKI" { (logo(16)) "AiNKI" }
            a href="/" data-label="Today" aria-current=[current(Nav::Today)] { "Today" }
            a href="/cards/new" data-label="Add" aria-current=[current(Nav::Add)] { "Add" }
            a href="/library" data-label="Library" aria-current=[current(Nav::Library)] { "Library" }
            a href="/tasks" data-label="Tasks" aria-current=[current(Nav::Tasks)] { "Tasks" }
            a href="/stats" data-label="Stats" aria-current=[current(Nav::Stats)] { "Stats" }
            a href="/settings" data-label="Settings" aria-current=[current(Nav::Settings)] { "Settings" }
            a.find-key href="/find" aria-label="Find" title="Find (/)" { kbd { "/" } }
        }
    }
}

/// Quiet hours: one dark screen over everything. The
/// only way past is a faint "I really need to study now" at the bottom that asks twice.
/// Two folds, so it works without JavaScript.
fn sleep_wall(u: &User) -> Markup {
    html! {
        @if let Some(until) = study::quiet_until(u, now()) {
            div.sleep-wall role="dialog" aria-modal="true" aria-labelledby="sleep-title" {
                div.sleep-col {
                p.label { "Quiet hours" }
                h1 #sleep-title { "Rest until " (clock_time(&u.clock(), until)) "." }
                p.why { "Sleep keeps what you studied today. Agents won't quiz you now either." }
                details.sleep-anyway {
                    summary { "I really need to study now" }
                    p { "Sleep is when today's questions settle. Studying now costs more than it brings." }
                    details {
                        summary { "I know. Study anyway." }
                        form method="post" action="/study/anyway" {
                            button type="submit" { "Yes, open my questions until " (clock_time(&u.clock(), until)) }
                        }
                    }
                }
                }
            }
        }
    }
}

/// The mark: one stroke that hops further each time, as the gaps between
/// reviews grow, ending in a blue dot.
pub(crate) fn logo(size: u32) -> Markup {
    html! {
        svg.logo viewBox="0 0 24 24" width=(size) height=(size) aria-hidden="true" {
            path d="M2 18 Q 3.5 13 5 18 Q 8 10 11 18 Q 16 4 21 18" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" {}
            circle.dot cx="21" cy="18" r="2.3" {}
        }
    }
}

/// The "done" tick, drawn with straight strokes and square ends, like the
/// numbers beside it.
fn done_check(size: u32, class: &'static str) -> Markup {
    // 1.75 units at 14 px, thinner in units as the tick grows.
    let width = (24.5 / f64::from(size)).clamp(1.1, 1.75);
    html! {
        svg class=(class) viewBox="0 0 14 14" width=(size) height=(size) fill="none" stroke="currentColor" stroke-width=(format!("{width:.2}")) stroke-linecap="square" stroke-linejoin="miter" aria-hidden="true" {
            path d="M2 7.5 5.5 11 12 3" pathLength="1" {}
        }
    }
}

/// The page this one belongs to, as one quiet line above the heading:
/// "‹ Spanish".
fn parent(href: &str, label: &str) -> Markup {
    html! { p.crumb { a href=(href) { (label) } " /" } }
}

fn flash(msg: Option<&str>) -> Markup {
    html! {
        @if let Some(m) = msg.filter(|m| !m.is_empty()) {
            p.notice role="status" { (m) }
        }
    }
}

fn face(text: &str, image: Option<&str>) -> Markup {
    html! {
        @if let Some(img) = image {
            img src=(format!("/media/{img}")) alt="";
        }
        @if !text.is_empty() {
            div.md { (PreEscaped(markdown::render(text))) }
        }
    }
}

fn session_cookie(app: &AppState, token: String) -> Cookie<'static> {
    Cookie::build((app.config.session_cookie_name(), token))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .secure(app.config.secure())
        .max_age(time_days(crate::auth::SESSION_DAYS))
        .build()
}

/// Someone who keeps using `AiNKI` stays logged in: once a day their session
/// and its cookie get the full lifetime again.
async fn renew_session(
    State(app): State<AppState>,
    jar: CookieJar,
    req: axum::extract::Request,
    next: middleware::Next,
) -> Response {
    let mut res = next.run(req).await;
    if let Some(c) = jar.get(app.config.session_cookie_name())
        && app.renew_session(c.value()).await.unwrap_or(false)
        && let Ok(v) = HeaderValue::from_str(
            &session_cookie(&app, c.value().to_string()).to_string(),
        )
    {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    res
}

const fn time_days(days: i64) -> time::Duration {
    time::Duration::days(days)
}

/// Small static assets. They change only with a new release, so an hour of
/// caching is plenty.
/// Every built-in file goes out through here. Fonts never change under a
/// name and a stylesheet or script asked for with the current ?v= never
/// changes either, so both are cached for good; anything else revalidates.
fn static_file(
    content_type: &'static str,
    body: &'static [u8],
    forever: bool,
) -> Response {
    let cache = if forever {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        [(header::CONTENT_TYPE, content_type), (header::CACHE_CONTROL, cache)],
        body,
    )
        .into_response()
}

fn asset(
    RawQuery(q): RawQuery,
    content_type: &'static str,
    body: &'static str,
) -> Response {
    let current = q
        .and_then(|q| q.strip_prefix("v=").map(|v| v == asset_version()))
        .unwrap_or(false);
    static_file(content_type, body.as_bytes(), current)
}

#[cfg(test)]
mod tests {
    use super::spoken;

    #[test]
    fn service_words_become_page_words() {
        assert_eq!(
            spoken("every new card needs a front"),
            "every new question needs a front"
        );
        assert_eq!(spoken("Cards are many"), "Questions are many");
    }

    #[test]
    fn names_in_quotes_stay() {
        assert_eq!(
            spoken("you already have a doc called \u{201c}Card games\u{201d}"),
            "you already have a doc called \u{201c}Card games\u{201d}"
        );
        assert_eq!(spoken("carded out, discarded"), "carded out, discarded");
    }
}
