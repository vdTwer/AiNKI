//! Accounts, browser sessions, API tokens and per-request access control.

use std::collections::HashSet;

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{
    App,
    error::{AppError, Result},
    now, num,
};

pub const SESSION_DAYS: i64 = 90;

/// An IANA time zone such as `Europe/Berlin`, checked when the row loads:
/// a name that no longer parses fails the query instead of becoming UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Zone(pub chrono_tz::Tz);

impl TryFrom<String> for Zone {
    type Error = chrono_tz::ParseError;

    fn try_from(name: String) -> std::result::Result<Self, Self::Error> {
        name.parse().map(Self)
    }
}

impl std::fmt::Display for Zone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.name())
    }
}

impl Serialize for Zone {
    fn serialize<S: serde::Serializer>(
        &self,
        s: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(self.0.name())
    }
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one column per account setting"
)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub discriminator: i64,
    #[serde(skip)]
    pub password_hash: String,
    #[sqlx(try_from = "String")]
    pub timezone: Zone,
    pub rollover_hour: i64,
    pub four_buttons: bool,
    pub font_scale: i64,
    /// FSRS parameters as stored JSON; empty means the defaults.
    pub fsrs_params: sqlx::types::Json<Vec<f32>>,
    pub fsrs_params_updated_at: Option<i64>,
    pub optimize_include_agent: bool,
    pub created_at: i64,
    /// Re-optimize FSRS about once a month (see `tuning`).
    pub auto_optimize: bool,
    pub optimized_at: Option<i64>,
    /// Reviews there were at the last optimization.
    pub optimized_reviews: i64,
    /// What the last optimization did, in a sentence.
    pub optimize_note: Option<String>,
    /// Quiet hours, whole hours in the user's timezone (see `study`).
    pub quiet_from: Option<i64>,
    pub quiet_to: Option<i64>,
    pub quiet_lifted_until: Option<i64>,
    /// Suggest a break after this many minutes of studying; 0 for never,
    /// -1 for smart breaks (`study::SMART_BREAKS`).
    pub session_minutes: i64,
    pub break_skipped_at: Option<i64>,
    /// Smart breaks' learned rhythm (see `breaks::Rhythm`) and when a
    /// break was last suggested.
    pub break_work_min: f64,
    pub break_mult: f64,
    pub break_shown_at: Option<i64>,
    /// Catch-up mode: no new cards, at most `catch_up_reviews` a day.
    pub catch_up: bool,
    pub catch_up_reviews: i64,
    /// New questions a day, across all namespaces.
    pub new_per_day: i64,
    /// The chance of recall a new question is scheduled for.
    pub desired_retention: f64,
    /// Waits for a new question and for a missed one, such as "1m 10m".
    pub learning_steps: String,
    pub relearning_steps: String,
    /// Ask "sure or not?" before showing the answer.
    pub confidence_check: bool,
    /// The account whose invite link made this one, if any.
    pub invited_by: Option<i64>,
    /// The admin account: sees only the admin panel (see `invites`).
    pub is_admin: bool,
}

impl User {
    pub fn handle(&self) -> String {
        format!("{}#{:04}", self.username, self.discriminator)
    }

    pub fn params(&self) -> Vec<f32> {
        self.fsrs_params.0.clone()
    }

    pub const fn tz(&self) -> chrono_tz::Tz {
        self.timezone.0
    }

    pub fn clock(&self) -> crate::scheduler::Clock {
        crate::scheduler::Clock::new(
            now(),
            self.tz(),
            num::i64_u32(self.rollover_hour.clamp(0, 23)),
        )
    }
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct ApiToken {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    #[serde(skip)]
    pub token_hash: String,
    pub prefix: String,
    pub can_write: bool,
    pub can_review: bool,
    pub all_tags: bool,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub revoked_at: Option<i64>,
    /// Set for connections approved through OAuth.
    pub oauth_client_id: Option<String>,
}

/// Who is acting. The website acts with the user's full rights; agents act
/// through an API token with whatever rights the user granted it.
#[derive(Debug, Clone)]
pub enum Actor {
    Web,
    Agent {
        token_id: i64,
        can_write: bool,
        can_review: bool,
        /// `None` means everything; else what carries one of these tags
        /// (or a tag nested under one).
        tags: Option<Vec<String>>,
    },
}

#[derive(Debug, Clone)]
pub struct Access {
    pub user: User,
    pub actor: Actor,
}

impl Access {
    pub const fn web(user: User) -> Self {
        Self { user, actor: Actor::Web }
    }

    pub const fn user_id(&self) -> i64 {
        self.user.id
    }

    pub const fn source(&self) -> &'static str {
        match self.actor {
            Actor::Web => "web",
            Actor::Agent { .. } => "agent",
        }
    }

    pub fn require_write(&self) -> Result<()> {
        match &self.actor {
            Actor::Agent { can_write: false, .. } => {
                Err(AppError::forbidden("this token is read-only"))
            }
            _ => Ok(()),
        }
    }

    pub fn require_review(&self) -> Result<()> {
        match &self.actor {
            Actor::Agent { can_review: false, .. } => {
                Err(AppError::forbidden("this token may not submit reviews"))
            }
            _ => Ok(()),
        }
    }

    /// The tags a token is limited to; `None` for everything.
    pub fn scope(&self) -> Option<&[String]> {
        match &self.actor {
            Actor::Agent { tags: Some(t), .. } => Some(t),
            _ => None,
        }
    }

    /// The scope bound into SQL: a JSON array of tags, or NULL for
    /// everything (see `service::in_tags`).
    pub fn scope_json(&self) -> Option<sqlx::types::Json<&[String]>> {
        self.scope().map(sqlx::types::Json)
    }

    /// Whether something with these tags is in reach.
    pub fn sees(&self, tags: &[String]) -> bool {
        self.scope().is_none_or(|scope| {
            tags.iter()
                .any(|t| scope.iter().any(|s| ainki_core::tag::covers(s, t)))
        })
    }

    /// # Errors
    ///
    /// `NotFound` if something with these tags is out of reach.
    pub fn require_sees(&self, tags: &[String]) -> Result<()> {
        if self.sees(tags) { Ok(()) } else { Err(AppError::NotFound) }
    }

    /// The tags something written through this access carries: as given,
    /// and for a token limited to some tags, with its first tag added when
    /// none of them is there, so it can always see what it wrote.
    pub fn tags_to_write(&self, mut tags: Vec<String>) -> Vec<String> {
        if let Some(first) = self.scope().and_then(<[String]>::first)
            && !self.sees(&tags)
        {
            tags.push(first.clone());
            tags.sort();
            tags.dedup();
        }
        tags
    }

    /// Actions that affect the whole account (sharing, renaming a tag,
    /// optimizing parameters) need an unrestricted token.
    pub fn require_all_tags(&self) -> Result<()> {
        match &self.actor {
            Actor::Agent { tags: Some(_), .. } => {
                Err(AppError::forbidden("this token is limited to some tags"))
            }
            _ => Ok(()),
        }
    }
}

pub fn hash_password(password: &str) -> Result<String> {
    // argon2 draws a random 16-byte salt from the OS itself.
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| AppError::Internal(anyhow::anyhow!("hashing failed: {e}")))
}

fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| {
        Argon2::default().verify_password(password.as_bytes(), &h).is_ok()
    })
}

pub(crate) fn sha256_hex(s: &str) -> String {
    sha256_hex_bytes(s.as_bytes())
}

pub(crate) fn sha256_hex_bytes(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

pub(crate) fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::fill(&mut buf[..]);
    hex::encode(buf)
}

pub fn validate_username(name: &str) -> Result<()> {
    let ok_len = (2..=32).contains(&name.chars().count());
    // ASCII only, so nobody can pose as "kolja" with a look-alike letter.
    let ok_chars = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if ok_len && ok_chars {
        Ok(())
    } else {
        Err(AppError::bad("username must be 2–32 characters: a-z, 0-9, _ - ."))
    }
}

/// Longer passwords are refused so nobody can make Argon2 hash megabytes.
pub const MAX_PASSWORD_BYTES: usize = 1024;

pub fn validate_password(pw: &str) -> Result<()> {
    if pw.chars().count() < 8 {
        Err(AppError::bad("password must be at least 8 characters"))
    } else if pw.len() > MAX_PASSWORD_BYTES {
        Err(AppError::bad("password is too long"))
    } else {
        Ok(())
    }
}

/// A valid hash of a random password, verified against when the user doesn't
/// exist so both cases take the same time.
fn dummy_hash() -> &'static str {
    static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HASH.get_or_init(|| hash_password(&random_hex(16)).unwrap_or_default())
}

/// Split "name#1234" into its parts.
pub fn parse_handle(handle: &str) -> (String, Option<i64>) {
    let handle = handle.trim();
    match handle.rsplit_once('#') {
        Some((name, tag)) => match tag.parse::<i64>() {
            Ok(t) => (name.to_string(), Some(t)),
            Err(_) => (handle.to_string(), None),
        },
        None => (handle.to_string(), None),
    }
}

impl App {
    /// # Errors
    ///
    /// - `BadRequest` if the username or password breaks the rules (2–32 of a-z, 0-9, `_ - .`; a password of at
    ///   least 8 characters), or every tag of the username is taken.
    /// - `Internal` if the database fails.
    pub async fn create_user(
        &self,
        username: &str,
        password: &str,
        timezone: &str,
    ) -> Result<User> {
        self.create_account(username, password, timezone, None, false).await
    }

    /// A new account. With an invite token, the invite is used up in the
    /// same transaction, so one link can't make two accounts.
    ///
    /// # Errors
    ///
    /// - `BadRequest` if the username or password breaks the rules, every tag of the username is taken, or the
    ///   invite was used or has expired.
    /// - `Internal` if the database fails.
    pub async fn create_account(
        &self,
        username: &str,
        password: &str,
        timezone: &str,
        invite: Option<&str>,
        admin: bool,
    ) -> Result<User> {
        let username = username.trim();
        validate_username(username)?;
        validate_password(password)?;
        let tz = if timezone.parse::<chrono_tz::Tz>().is_ok() {
            timezone.to_string()
        } else {
            self.config.default_timezone.clone()
        };
        let pw = password.to_string();
        let hash = tokio::task::spawn_blocking(move || hash_password(&pw))
            .await
            .map_err(|e| AppError::Internal(e.into()))??;

        let discriminator = self.free_discriminator(username).await?;

        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        let claimed = match invite {
            Some(token) => Some(claim_invite(&mut tx, token).await?),
            None => None,
        };
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO users (username, discriminator, password_hash, timezone, created_at, invited_by, is_admin)
             VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(username)
        .bind(discriminator)
        .bind(&hash)
        .bind(&tz)
        .bind(now())
        .bind(claimed.map(|c| c.1))
        .bind(admin)
        .fetch_one(&mut *tx)
        .await?;
        if let Some((invite_id, _)) = claimed {
            sqlx::query("UPDATE invites SET used_by = ? WHERE id = ?")
                .bind(id)
                .bind(invite_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        self.user(id).await
    }

    /// A free number for `name#1234`: names are shared, the pair is unique.
    async fn free_discriminator(&self, username: &str) -> Result<i64> {
        let taken: Vec<i64> = sqlx::query_scalar(
            "SELECT discriminator FROM users WHERE username = ? COLLATE NOCASE",
        )
        .bind(username)
        .fetch_all(&self.db)
        .await?;
        if taken.len() >= 9999 {
            return Err(AppError::bad("that username is full, pick another"));
        }
        let taken: HashSet<i64> = taken.into_iter().collect();
        Ok(loop {
            let d = rand::random_range(1..=9999);
            if !taken.contains(&d) {
                break d;
            }
        })
    }

    /// # Errors
    ///
    /// - `NotFound` if there is no such user.
    /// - `Internal` if the database fails.
    pub async fn user(&self, id: i64) -> Result<User> {
        Ok(sqlx::query_as("SELECT * FROM users WHERE id = ?")
            .bind(id)
            .fetch_one(&self.db)
            .await?)
    }

    /// # Errors
    ///
    /// - `NotFound` if no user has that name.
    /// - `BadRequest` if several do and the handle has no `#tag`.
    /// - `Internal` if the database fails.
    pub async fn find_user(&self, handle: &str) -> Result<User> {
        let (name, tag) = parse_handle(handle);
        let users: Vec<User> = match tag {
            Some(t) => {
                sqlx::query_as("SELECT * FROM users WHERE username = ? COLLATE NOCASE AND discriminator = ?")
                    .bind(&name)
                    .bind(t)
                    .fetch_all(&self.db)
                    .await?
            }
            None => {
                sqlx::query_as("SELECT * FROM users WHERE username = ? COLLATE NOCASE")
                    .bind(&name)
                    .fetch_all(&self.db)
                    .await?
            }
        };
        let mut found = users.into_iter();
        match (found.next(), found.next()) {
            (Some(user), None) => Ok(user),
            (None, _) => Err(AppError::NotFound),
            (Some(_), Some(_)) => Err(AppError::bad(format!(
                "several users are called {name}; log in with your full name#tag"
            ))),
        }
    }

    /// # Errors
    ///
    /// - `BadRequest` ("wrong username or password") if either is wrong, the same message for both so names don't
    ///   leak.
    /// - `Internal` if the database fails.
    pub async fn authenticate(
        &self,
        handle: &str,
        password: &str,
    ) -> Result<User> {
        let wrong = || AppError::bad("wrong username or password");
        if password.len() > MAX_PASSWORD_BYTES {
            return Err(wrong());
        }
        let user = match self.find_user(handle).await {
            Ok(u) => u,
            Err(AppError::NotFound) => {
                let pw = password.to_string();
                let _ = tokio::task::spawn_blocking(move || {
                    verify_password(&pw, dummy_hash())
                })
                .await;
                return Err(wrong());
            }
            Err(e) => return Err(e),
        };
        let pw = password.to_string();
        let hash = user.password_hash.clone();
        let ok =
            tokio::task::spawn_blocking(move || verify_password(&pw, &hash))
                .await
                .unwrap_or(false);
        if ok {
            Ok(user)
        } else {
            Err(AppError::bad("wrong username or password"))
        }
    }

    /// # Errors
    ///
    /// - `BadRequest` if the password is shorter than 8 characters or too long.
    /// - `Internal` if the database fails.
    pub async fn set_password(
        &self,
        user_id: i64,
        password: &str,
    ) -> Result<()> {
        validate_password(password)?;
        let pw = password.to_string();
        let hash = tokio::task::spawn_blocking(move || hash_password(&pw))
            .await
            .map_err(|e| AppError::Internal(e.into()))??;
        sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
            .bind(hash)
            .bind(user_id)
            .execute(&self.db)
            .await?;
        Ok(())
    }

    /// # Errors
    ///
    /// - `BadRequest` if the current password is wrong or the new one breaks the rules.
    /// - `Internal` if the database fails.
    pub async fn change_password(
        &self,
        user: &User,
        current: &str,
        new: &str,
    ) -> Result<()> {
        // Argon2 takes tens of milliseconds: off the request threads, as at login.
        let (pw, hash) = (current.to_string(), user.password_hash.clone());
        let ok = current.len() <= MAX_PASSWORD_BYTES
            && tokio::task::spawn_blocking(move || verify_password(&pw, &hash))
                .await
                .unwrap_or(false);
        if !ok {
            return Err(AppError::bad("current password is wrong"));
        }
        self.set_password(user.id, new).await?;
        // Log out every other browser.
        sqlx::query("DELETE FROM sessions WHERE user_id = ?")
            .bind(user.id)
            .execute(&self.db)
            .await?;
        Ok(())
    }

    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn create_session(&self, user_id: i64) -> Result<String> {
        let token = random_hex(32);
        sqlx::query("INSERT INTO sessions (id, user_id, created_at, expires_at) VALUES (?, ?, ?, ?)")
            .bind(sha256_hex(&token))
            .bind(user_id)
            .bind(now())
            .bind(now() + SESSION_DAYS * 86_400)
            .execute(&self.db)
            .await?;
        Ok(token)
    }

    /// # Errors
    ///
    /// `Internal` if the database fails. An unknown or expired token is `Ok(None)`, not an error.
    pub async fn session_user(&self, token: &str) -> Result<Option<User>> {
        Ok(sqlx::query_as(
            "SELECT users.* FROM sessions JOIN users ON users.id = sessions.user_id
             WHERE sessions.id = ? AND sessions.expires_at > ?",
        )
        .bind(sha256_hex(token))
        .bind(now())
        .fetch_optional(&self.db)
        .await?)
    }

    /// Keep a session that is in use alive: its expiry moves back to
    /// `SESSION_DAYS` from now, at most once a day. True when it moved, so
    /// the cookie can be sent again with the new lifetime.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn renew_session(&self, token: &str) -> Result<bool> {
        let id = sha256_hex(token);
        let t = now();
        let expires: Option<i64> =
            sqlx::query_scalar("SELECT expires_at FROM sessions WHERE id = ?")
                .bind(&id)
                .fetch_optional(&self.db)
                .await?;
        let full = t + SESSION_DAYS * 86_400;
        match expires {
            Some(e) if e > t && e < full - 86_400 => {
                sqlx::query("UPDATE sessions SET expires_at = ? WHERE id = ?")
                    .bind(full)
                    .bind(&id)
                    .execute(&self.db)
                    .await?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn delete_session(&self, token: &str) -> Result<()> {
        sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(sha256_hex(token))
            .execute(&self.db)
            .await?;
        Ok(())
    }

    /// Returns the token record and the raw secret, which is shown only once.
    ///
    /// # Errors
    ///
    /// - `BadRequest` if the name is empty, or `tags` an empty list or one
    ///   with a word that isn't a tag.
    /// - `Internal` if the database fails.
    pub async fn create_token(
        &self,
        user_id: i64,
        name: &str,
        can_write: bool,
        can_review: bool,
        tags: Option<Vec<String>>,
    ) -> Result<(ApiToken, String)> {
        let raw = format!("ainki_{}", random_hex(24));
        let token = self
            .create_grant(
                user_id, name, can_write, can_review, tags, &raw, None,
            )
            .await?;
        Ok((token, raw))
    }

    /// Store an agent's permissions. For OAuth connections `secret` is never
    /// handed out; the client gets short-lived access tokens instead.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn create_grant(
        &self,
        user_id: i64,
        name: &str,
        can_write: bool,
        can_review: bool,
        tags: Option<Vec<String>>,
        secret: &str,
        oauth_client_id: Option<&str>,
    ) -> Result<ApiToken> {
        let name = name.trim();
        if name.is_empty() {
            return Err(AppError::bad("give the token a name"));
        }
        let name: String =
            name.chars().filter(|c| !c.is_control()).take(100).collect();
        let name = name.as_str();
        let prefix = if oauth_client_id.is_some() {
            "oauth".to_string()
        } else {
            secret[..12].to_string()
        };
        let tags = match tags {
            None => None,
            Some(t) => {
                let t = ainki_core::tag::set(&t.join(" "))
                    .map_err(AppError::bad)?;
                if t.is_empty() {
                    return Err(AppError::bad(
                        "pick at least one tag, or allow everything",
                    ));
                }
                Some(t)
            }
        };
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO api_tokens (user_id, name, token_hash, prefix, can_write, can_review, all_tags,
                created_at, oauth_client_id)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(user_id)
        .bind(name)
        .bind(sha256_hex(secret))
        .bind(&prefix)
        .bind(can_write)
        .bind(can_review)
        .bind(tags.is_none())
        .bind(now())
        .bind(oauth_client_id)
        .fetch_one(&mut *tx)
        .await?;
        if let Some(tags) = &tags {
            sqlx::query(
                "INSERT INTO api_token_tags (token_id, tag) SELECT ?, value FROM json_each(?)",
            )
            .bind(id)
            .bind(sqlx::types::Json(tags))
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(sqlx::query_as("SELECT * FROM api_tokens WHERE id = ?")
            .bind(id)
            .fetch_one(&self.db)
            .await?)
    }

    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn list_tokens(
        &self,
        user_id: i64,
    ) -> Result<Vec<(ApiToken, Vec<String>)>> {
        let tokens: Vec<ApiToken> = sqlx::query_as(
            "SELECT * FROM api_tokens WHERE user_id = ? AND revoked_at IS NULL ORDER BY created_at DESC",
        )
        .bind(user_id)
        .fetch_all(&self.db)
        .await?;
        let mut out = Vec::new();
        for t in tokens {
            let tags: Vec<String> = sqlx::query_scalar(
                "SELECT tag FROM api_token_tags WHERE token_id = ? ORDER BY tag",
            )
            .bind(t.id)
            .fetch_all(&self.db)
            .await?;
            out.push((t, tags));
        }
        Ok(out)
    }

    /// # Errors
    ///
    /// `Internal` if the database fails. Revoking an unknown token, or another user's, does nothing.
    pub async fn revoke_token(
        &self,
        user_id: i64,
        token_id: i64,
    ) -> Result<()> {
        let n = sqlx::query(
            "UPDATE api_tokens SET revoked_at = ? WHERE id = ? AND user_id = ?",
        )
        .bind(now())
        .bind(token_id)
        .bind(user_id)
        .execute(&self.db)
        .await?
        .rows_affected();
        if n > 0 {
            sqlx::query("DELETE FROM oauth_tokens WHERE api_token_id = ?")
                .bind(token_id)
                .execute(&self.db)
                .await?;
        }
        Ok(())
    }

    /// # Errors
    ///
    /// - `Unauthorized` if the token is unknown or revoked.
    /// - `Internal` if the database fails.
    pub async fn token_access(&self, raw: &str) -> Result<Access> {
        let hash = sha256_hex(raw.trim());
        // A manual token, or an OAuth access token pointing at its connection.
        let token: ApiToken = sqlx::query_as(
            "SELECT * FROM api_tokens WHERE revoked_at IS NULL AND (
                (token_hash = ? AND oauth_client_id IS NULL)
                OR id = (SELECT api_token_id FROM oauth_tokens
                         WHERE token_hash = ? AND kind = 'access' AND expires_at > ?))",
        )
        .bind(&hash)
        .bind(&hash)
        .bind(now())
        .fetch_optional(&self.db)
        .await?
        .ok_or(AppError::Unauthorized)?;
        // At most once a minute: a quiz through an agent calls on every
        // question, and each write would take the database's write lock.
        if token.last_used_at.is_none_or(|t| now() - t >= 60) {
            sqlx::query("UPDATE api_tokens SET last_used_at = ? WHERE id = ?")
                .bind(now())
                .bind(token.id)
                .execute(&self.db)
                .await?;
        }
        let tags = if token.all_tags {
            None
        } else {
            Some(
                sqlx::query_scalar(
                    "SELECT tag FROM api_token_tags WHERE token_id = ? ORDER BY tag",
                )
                .bind(token.id)
                .fetch_all(&self.db)
                .await?,
            )
        };
        Ok(Access {
            user: self.user(token.user_id).await?,
            actor: Actor::Agent {
                token_id: token.id,
                can_write: token.can_write,
                can_review: token.can_review,
                tags,
            },
        })
    }
}
/// Uses up an invite in the account's transaction, so one link can't make
/// two accounts. Returns (invite, who invited).
async fn claim_invite(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    token: &str,
) -> Result<(i64, i64)> {
    let row = sqlx::query_as(
        "UPDATE invites SET used_at = ? WHERE token = ? AND used_at IS NULL AND expires_at > ?
         RETURNING id, user_id",
    )
    .bind(now())
    .bind(token)
    .bind(now())
    .fetch_optional(&mut **tx)
    .await?;
    row.ok_or_else(|| AppError::bad("this invite has been used or has expired"))
}
