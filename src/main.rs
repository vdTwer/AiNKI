use std::{path::PathBuf, str::FromStr, sync::Arc};

use anyhow::Context;
use sqlx::{
    SqlitePool,
    sqlite::{
        SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions,
        SqliteSynchronous,
    },
};
use tracing_subscriber::EnvFilter;

mod advice;
mod api;
mod auth;
mod breaks;
mod cloze;
mod coach;
mod error;
mod format;
mod fuzzy;
mod import;
mod insight;
mod invites;
use ainki_core::markdown;
mod mcp;
mod media;
mod num;
mod oauth;
mod outlook;
mod scheduler;
mod security;
mod service;
mod share;
mod study;
mod tags;
#[cfg(test)]
mod tests;
mod tuning;
mod web;

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    pub bind: String,
    /// Open registration. Otherwise signing up takes an invite link; the
    /// very first account can always sign up.
    pub allow_signup: bool,
    pub secure_cookies: bool,
    pub default_timezone: String,
    /// e.g. `https://cards.example.com`: the OAuth issuer and MCP URL.
    /// Derived from the request when unset.
    pub public_url: Option<String>,
}

impl Config {
    /// Served over HTTPS: cookies get the Secure flag and HSTS is sent.
    #[must_use]
    pub fn secure(&self) -> bool {
        self.secure_cookies
            || self
                .public_url
                .as_deref()
                .is_some_and(|u| u.starts_with("https://"))
    }

    /// `__Host-` cookies are only accepted over HTTPS, for this exact host,
    /// with Path=/ — so a subdomain can't plant or overwrite them.
    #[must_use]
    pub fn session_cookie_name(&self) -> &'static str {
        if self.secure() { "__Host-ainki_session" } else { "ainki_session" }
    }
}

/// Accept only a bare origin like `https://cards.example.com`.
fn parse_public_url(raw: &str) -> anyhow::Result<String> {
    let url = raw.trim().trim_end_matches('/');
    let (scheme, host) = url.split_once("://").ok_or_else(|| {
        anyhow::anyhow!("AINKI_PUBLIC_URL must start with https:// or http://")
    })?;
    anyhow::ensure!(
        matches!(scheme, "https" | "http"),
        "AINKI_PUBLIC_URL must start with https:// or http://"
    );
    anyhow::ensure!(
        !host.is_empty() && !host.contains(['/', '?', '#', '@', ' ']),
        "AINKI_PUBLIC_URL must be just scheme and host, like https://cards.example.com"
    );
    Ok(format!("{scheme}://{}", host.to_ascii_lowercase()))
}

impl Config {
    fn from_env() -> anyhow::Result<Self> {
        let env =
            |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let flag = |k: &str, default: bool| {
            env(k).map_or(default, |v| {
                matches!(
                    v.to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
        };
        let tz = env("AINKI_TIMEZONE")
            .or_else(|| env("TZ"))
            .filter(|t| t.parse::<chrono_tz::Tz>().is_ok())
            .unwrap_or_else(|| "UTC".into());
        Ok(Self {
            data_dir: env("AINKI_DATA_DIR")
                .unwrap_or_else(|| "./data".into())
                .into(),
            bind: env("AINKI_BIND").unwrap_or_else(|| "0.0.0.0:8080".into()),
            allow_signup: flag("AINKI_ALLOW_SIGNUP", false),
            secure_cookies: flag("AINKI_SECURE_COOKIES", false),
            default_timezone: tz,
            public_url: env("AINKI_PUBLIC_URL")
                .map(|u| parse_public_url(&u))
                .transpose()?,
        })
    }
}

pub struct App {
    pub db: SqlitePool,
    pub config: Config,
    pub limiter: security::RateLimiter,
}

impl App {
    #[must_use]
    pub fn new(db: SqlitePool, config: Config) -> Self {
        Self { db, config, limiter: security::RateLimiter::default() }
    }

    /// Whether the signup page is open right now.
    pub async fn signup_open(&self) -> bool {
        if self.config.allow_signup {
            return true;
        }
        let users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(&self.db)
            .await
            .unwrap_or(1);
        users == 0
    }

    /// Delete expired sessions, codes, tokens and leftover import files.
    ///
    /// # Errors
    ///
    /// An error if the database or the data folder fails; the caller logs it and tries again on the next round.
    pub async fn cleanup(&self) -> anyhow::Result<()> {
        let t = now();
        sqlx::query("DELETE FROM sessions WHERE expires_at < ?")
            .bind(t)
            .execute(&self.db)
            .await?;
        sqlx::query("DELETE FROM oauth_codes WHERE expires_at < ?")
            .bind(t)
            .execute(&self.db)
            .await?;
        sqlx::query("DELETE FROM oauth_tokens WHERE expires_at < ?")
            .bind(t)
            .execute(&self.db)
            .await?;
        self.delete_unused_images(t - 86_400).await?;
        self.auto_optimize().await?;
        if let Ok(mut dir) =
            tokio::fs::read_dir(self.config.data_dir.join("tmp")).await
        {
            while let Ok(Some(entry)) = dir.next_entry().await {
                let old = entry
                    .metadata()
                    .await
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|m| m.elapsed().ok())
                    .is_some_and(|age| age.as_secs() > 3600);
                if old {
                    let _ = tokio::fs::remove_file(entry.path()).await;
                }
            }
        }
        Ok(())
    }
}

pub type AppState = Arc<App>;

#[must_use]
pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

async fn open_db(config: &Config) -> anyhow::Result<SqlitePool> {
    std::fs::create_dir_all(&config.data_dir).with_context(|| {
        format!("creating data dir {}", config.data_dir.display())
    })?;
    let path = config.data_dir.join("ainki.db");
    let opts = SqliteConnectOptions::from_str(&format!(
        "sqlite://{}",
        path.display()
    ))?
    .create_if_missing(true)
    .journal_mode(SqliteJournalMode::Wal)
    // What SQLite recommends with WAL: no disk sync on every commit,
    // only at checkpoints. A crash can't corrupt the database; at worst
    // the last moment of writes is lost on a power cut.
    .synchronous(SqliteSynchronous::Normal)
    .foreign_keys(true)
    // Keeps the planner's statistics fresh as collections grow (see below).
    .optimize_on_close(true, None)
    .busy_timeout(std::time::Duration::from_secs(10));
    let pool =
        SqlitePoolOptions::new().max_connections(8).connect_with(opts).await?;
    migrate(&pool).await?;
    // Table statistics for the query planner. Deck filters bind their ids
    // as one JSON array, whose size the planner can't guess; without
    // statistics it walks all of a user's cards instead of the queue index.
    // Cheap: SQLite only analyzes tables that changed a lot.
    sqlx::query("PRAGMA optimize=0x10002").execute(&pool).await?;
    Ok(pool)
}

/// The last migration before namespaces go: the tag tables are there for
/// `tags::from_namespaces` to fill.
const BEFORE_NO_NAMESPACES: i64 = 35;

/// Every migration, with the steps that need Rust in between: the
/// migrations up to clozes, then every multicard written as a cloze; the
/// migrations up to tags, then namespaces made tags; then the rest (which
/// drop what clozes and tags replaced).
pub(crate) async fn migrate(pool: &sqlx::SqlitePool) -> anyhow::Result<()> {
    let up_to = |last: i64| sqlx::migrate::Migrator {
        migrations: sqlx::migrate!("./migrations")
            .migrations
            .iter()
            .filter(|m| m.version <= last)
            .cloned()
            .collect(),
        // A database further along has applied what this one lacks.
        ignore_missing: true,
        ..sqlx::migrate!("./migrations")
    };
    up_to(cloze::BEFORE_CLOZES).run(pool).await?;
    cloze::write_multicards_as_clozes(pool).await?;
    up_to(BEFORE_NO_NAMESPACES).run(pool).await?;
    tags::from_namespaces(pool).await?;
    sqlx::migrate!("./migrations").run(pool).await?;
    Ok(())
}

/// Gives tags the namespace descriptions found by
/// `tools/recover_descriptions.py` in `path`, and says what it did.
async fn restore_tag_descriptions(app: &App, path: &str) -> anyhow::Result<()> {
    let lines = std::fs::read_to_string(path)
        .with_context(|| format!("reading {path}"))?;
    let done = tags::restore_descriptions(&app.db, &lines)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    println!(
        "{} written, {} kept (the tag has one), {} skipped",
        done.written, done.kept, done.skipped
    );
    for (user_id, tag, found) in &done.conflicts {
        println!(
            "user {user_id}, tag {tag}: {} different descriptions, none written; \
             keep the right one in the file and run again:",
            found.len()
        );
        for d in found {
            println!("  - {d:?}");
        }
    }
    Ok(())
}

/// Used by the Docker HEALTHCHECK; the slim image has no curl.
fn healthcheck(config: &Config) -> anyhow::Result<()> {
    use std::io::{Read, Write};
    let port = config.bind.rsplit(':').next().unwrap_or("8080");
    let mut s = std::net::TcpStream::connect(format!("127.0.0.1:{port}"))?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
    s.write_all(b"GET /healthz HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
    let mut buf = String::new();
    s.read_to_string(&mut buf)?;
    anyhow::ensure!(
        buf.starts_with("HTTP/1.0 200") || buf.starts_with("HTTP/1.1 200"),
        "unhealthy"
    );
    Ok(())
}

const USAGE: &str = "usage:
  ainki                                  run the server
  ainki create-user <name> <password>    create an account
  ainki create-admin <name> <password>   create the admin account (admin panel only)
  ainki reset-password <name#tag> <new>  set a user's password
  ainki list-users                       list all accounts
  ainki healthcheck                      exit 0 if the server answers";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn")),
        )
        .init();
    let config = Config::from_env()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("healthcheck") {
        return healthcheck(&config);
    }
    let db = open_db(&config).await?;
    let app = Arc::new(App::new(db, config));
    app.resync_clozes().await?;

    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] | ["serve"] => serve(app).await,
        ["create-user", name, password] => {
            let user = app
                .create_user(
                    name,
                    password,
                    &app.config.default_timezone.clone(),
                )
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("created {}", user.handle());
            Ok(())
        }
        ["create-admin", name, password] => {
            let user = app
                .create_account(
                    name,
                    password,
                    &app.config.default_timezone.clone(),
                    None,
                    true,
                )
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!(
                "created admin {}; log in to see the admin panel",
                user.handle()
            );
            Ok(())
        }
        ["reset-password", handle, password] => {
            let user = app
                .find_user(handle)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            app.set_password(user.id, password)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            sqlx::query("DELETE FROM sessions WHERE user_id = ?")
                .bind(user.id)
                .execute(&app.db)
                .await?;
            println!("password updated for {}", user.handle());
            Ok(())
        }
        ["restore-tag-descriptions", path] => {
            restore_tag_descriptions(&app, path).await
        }
        ["list-users"] => {
            let users: Vec<auth::User> =
                sqlx::query_as("SELECT * FROM users ORDER BY id")
                    .fetch_all(&app.db)
                    .await?;
            for u in users {
                println!(
                    "{}{}",
                    u.handle(),
                    if u.is_admin { " (admin)" } else { "" }
                );
            }
            Ok(())
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}

/// Runs the website, with an hourly cleanup beside it.
async fn serve(app: Arc<App>) -> anyhow::Result<()> {
    if app.config.public_url.is_none() {
        tracing::warn!(
            "AINKI_PUBLIC_URL is not set; the public address is taken from request headers. \
             Set it (e.g. https://cards.example.com) before exposing AiNKI or connecting Claude."
        );
    }
    let cleaner = app.clone();
    tokio::spawn(async move {
        loop {
            if let Err(e) = cleaner.cleanup().await {
                tracing::warn!("cleanup failed: {e}");
            }
            tokio::time::sleep(std::time::Duration::from_hours(1)).await;
        }
    });
    web::serve(app).await
}
