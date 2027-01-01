// SPDX-License-Identifier: MIT OR Apache-2.0
//! OAuth 2.0 PKCE, device authorization, token refresh/revocation and
//! single-flight refresh coordination.
//!
//! The module owns the security-sensitive pure logic and a transport seam so
//! the daemon can plug in its HTTP client while tests use a deterministic fake
//! server. Tokens are [`Secret`] values with redacted Debug; errors never quote
//! a token, authorization code, body or device code.

use core::fmt;
use std::sync::Mutex;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use zeroize::Zeroize;

use crate::replen_secrets::secret::Secret;

/// Why an OAuth exchange failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthError {
    /// The OS random source failed while generating a verifier or state.
    Random(String),
    /// The authorization callback did not carry the expected state.
    StateMismatch,
    /// The authorization callback or protocol reply was malformed.
    Protocol(String),
    /// The endpoint returned HTTP 429.
    RateLimited {
        /// `Retry-After` in seconds, when the server sent one.
        retry_after_seconds: Option<u64>,
    },
    /// A network or transport failure before a usable reply.
    Transport(String),
}

impl OAuthError {
    /// Stable code for CLI and audit output.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Random(_) | Self::Protocol(_) | Self::Transport(_) => "auth.failed",
            Self::StateMismatch => "auth.state_mismatch",
            Self::RateLimited { .. } => "auth.rate_limited",
        }
    }
}

impl fmt::Display for OAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Random(reason) => write!(f, "cannot generate OAuth randomness: {reason}"),
            Self::StateMismatch => f.write_str("OAuth state did not match the request"),
            Self::Protocol(reason) => write!(f, "OAuth protocol error: {reason}"),
            Self::RateLimited {
                retry_after_seconds,
            } => match retry_after_seconds {
                Some(seconds) => write!(
                    f,
                    "OAuth endpoint rate limited the request; retry after {seconds}s"
                ),
                None => f.write_str("OAuth endpoint rate limited the request"),
            },
            Self::Transport(reason) => write!(f, "OAuth transport error: {reason}"),
        }
    }
}

impl std::error::Error for OAuthError {}

/// One PKCE verifier/challenge pair using the S256 method.
pub struct PkcePair {
    verifier: String,
    challenge: String,
}

impl PkcePair {
    /// Generate a 48-byte random verifier and its S256 challenge.
    ///
    /// # Errors
    ///
    /// Returns [`OAuthError::Random`] when the OS random source fails.
    pub fn generate() -> Result<Self, OAuthError> {
        let mut bytes = [0_u8; 48];
        getrandom::fill(&mut bytes).map_err(|error| OAuthError::Random(error.to_string()))?;
        let verifier = URL_SAFE_NO_PAD.encode(bytes);
        bytes.zeroize();
        Ok(Self {
            challenge: pkce_challenge(&verifier),
            verifier,
        })
    }

    /// Build a pair from an existing verifier (for deterministic tests).
    #[must_use]
    pub fn from_verifier(verifier: impl Into<String>) -> Self {
        let verifier = verifier.into();
        Self {
            challenge: pkce_challenge(&verifier),
            verifier,
        }
    }

    /// The verifier sent on token exchange.
    #[must_use]
    pub fn verifier(&self) -> &str {
        &self.verifier
    }

    /// The S256 challenge sent on authorization.
    #[must_use]
    pub fn challenge(&self) -> &str {
        &self.challenge
    }

    /// The PKCE method name.
    #[must_use]
    pub const fn method(&self) -> &'static str {
        "S256"
    }
}

impl fmt::Debug for PkcePair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkcePair")
            .field("verifier", &"[REDACTED]")
            .field("challenge", &self.challenge)
            .finish()
    }
}

/// S256 challenge: base64url(SHA-256(verifier)) without padding.
#[must_use]
pub fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

/// Percent-encode one form/query component.
#[must_use]
pub fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(char::from(byte));
            }
            _ => {
                use core::fmt::Write as _;
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
    }
    encoded
}

/// Decode one percent-encoded component; invalid UTF-8 is refused.
///
/// # Errors
///
/// Returns [`OAuthError::Protocol`] for invalid escapes or non-UTF-8.
pub fn percent_decode(value: &str) -> Result<String, OAuthError> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0_usize;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                if index + 2 >= bytes.len() {
                    return Err(OAuthError::Protocol("truncated percent escape".to_owned()));
                }
                let high = hex(bytes[index + 1])?;
                let low = hex(bytes[index + 2])?;
                decoded.push((high << 4) | low);
                index += 3;
            }
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded)
        .map_err(|_| OAuthError::Protocol("percent-decoded value is not UTF-8".to_owned()))
}

fn hex(byte: u8) -> Result<u8, OAuthError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(OAuthError::Protocol("invalid percent escape".to_owned())),
    }
}

fn form_encode(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(name, value)| format!("{}={}", percent_encode(name), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// One configured OAuth provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthConfig {
    /// OAuth client identifier.
    pub client_id: String,
    /// Authorization endpoint the browser visits.
    pub authorization_endpoint: String,
    /// Token exchange/refresh endpoint.
    pub token_endpoint: String,
    /// Optional RFC 7009 revocation endpoint.
    pub revocation_endpoint: Option<String>,
    /// Optional RFC 8628 device authorization endpoint.
    pub device_authorization_endpoint: Option<String>,
    /// Local callback URI registered with the provider.
    pub redirect_uri: String,
    /// Requested scopes.
    pub scopes: Vec<String>,
}

/// A generated authorization URL plus the values the callback must match.
pub struct AuthorizationRequest {
    /// The browser URL with `client_id`, `redirect_uri`, state, PKCE and scopes.
    pub url: String,
    /// Opaque state that must come back on the callback.
    pub state: String,
    /// PKCE verifier/challenge pair.
    pub pkce: PkcePair,
}

impl fmt::Debug for AuthorizationRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizationRequest")
            .field("url", &self.url)
            .field("state", &"[REDACTED]")
            .field("pkce", &self.pkce)
            .finish()
    }
}

impl AuthorizationRequest {
    /// Build a fresh authorization request with random state and PKCE.
    ///
    /// # Errors
    ///
    /// Returns [`OAuthError::Random`] when randomness is unavailable.
    pub fn generate(config: &OAuthConfig) -> Result<Self, OAuthError> {
        let mut state_bytes = [0_u8; 32];
        getrandom::fill(&mut state_bytes).map_err(|error| OAuthError::Random(error.to_string()))?;
        let state = URL_SAFE_NO_PAD.encode(state_bytes);
        state_bytes.zeroize();
        let pkce = PkcePair::generate()?;
        let url = authorization_url(config, &state, &pkce);
        Ok(Self { url, state, pkce })
    }
}

/// Build an authorization URL from explicit state and PKCE values.
#[must_use]
pub fn authorization_url(config: &OAuthConfig, state: &str, pkce: &PkcePair) -> String {
    let scopes = config.scopes.join(" ");
    let query = form_encode(&[
        ("response_type", "code"),
        ("client_id", &config.client_id),
        ("redirect_uri", &config.redirect_uri),
        ("scope", &scopes),
        ("state", state),
        ("code_challenge", pkce.challenge()),
        ("code_challenge_method", pkce.method()),
    ]);
    let separator = if config.authorization_endpoint.contains('?') {
        '&'
    } else {
        '?'
    };
    format!("{}{separator}{query}", config.authorization_endpoint)
}

/// Validate the callback state and extract the authorization code.
///
/// # Errors
///
/// Returns [`OAuthError::StateMismatch`] when state differs,
/// [`OAuthError::Protocol`] when the callback carries an error or no code.
pub fn parse_callback(expected_state: &str, query: &str) -> Result<String, OAuthError> {
    let mut state: Option<String> = None;
    let mut code: Option<String> = None;
    let mut error: Option<String> = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = percent_decode(value)?;
        match percent_decode(name)?.as_str() {
            "state" => state = Some(value),
            "code" => code = Some(value),
            "error" => error = Some(value),
            _ => {}
        }
    }
    if let Some(error) = error {
        return Err(OAuthError::Protocol(format!(
            "authorization endpoint refused the request: {}",
            error.split_whitespace().next().unwrap_or("error")
        )));
    }
    if state.as_deref() != Some(expected_state) {
        return Err(OAuthError::StateMismatch);
    }
    code.filter(|code| !code.is_empty())
        .ok_or_else(|| OAuthError::Protocol("callback carried no authorization code".to_owned()))
}

/// One HTTP form-POST reply returned by a [`FormPoster`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpReply {
    /// HTTP status code.
    pub status: u16,
    /// Parsed `Retry-After` in seconds, when present.
    pub retry_after_seconds: Option<u64>,
    /// Raw response body bytes (may contain tokens; never log it).
    pub body: Vec<u8>,
}

/// The HTTP seam for OAuth form posts.
///
/// Implementations must POST `application/x-www-form-urlencoded` and must not
/// log the form body or reply body: both can carry authorization codes, refresh
/// tokens and access tokens.
pub trait FormPoster: Send + Sync {
    /// POST one form body and return status, retry hint and body.
    ///
    /// # Errors
    ///
    /// Returns [`OAuthError::Transport`] when the request could not be sent.
    fn post_form(&self, url: &str, form: &str) -> Result<HttpReply, OAuthError>;
}

/// A token response with redacted Debug and explicit exposure accessors.
pub struct TokenSet {
    access_token: Secret,
    refresh_token: Option<Secret>,
    token_type: String,
    scope: Option<String>,
    expires_at: Option<u64>,
}

impl TokenSet {
    /// Parse a token endpoint JSON body.
    ///
    /// # Errors
    ///
    /// Returns [`OAuthError::Protocol`] when required fields are missing or
    /// malformed.
    pub fn from_json(body: &[u8], now_unix: u64) -> Result<Self, OAuthError> {
        let value: Value = serde_json::from_slice(body)
            .map_err(|_| OAuthError::Protocol("token endpoint returned invalid JSON".to_owned()))?;
        let access = value
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .ok_or_else(|| OAuthError::Protocol("token response has no access_token".to_owned()))?;
        let refresh = value
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(Secret::new);
        let token_type = value
            .get("token_type")
            .and_then(Value::as_str)
            .filter(|kind| !kind.is_empty())
            .unwrap_or("Bearer")
            .to_owned();
        let scope = value
            .get("scope")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let expires_at = value
            .get("expires_in")
            .and_then(Value::as_u64)
            .filter(|seconds| *seconds > 0)
            .map(|seconds| now_unix.saturating_add(seconds));
        Ok(Self {
            access_token: Secret::new(access),
            refresh_token: refresh,
            token_type,
            scope,
            expires_at,
        })
    }

    /// Access token value for an Authorization header.
    #[must_use]
    pub fn access_token(&self) -> &str {
        self.access_token.expose()
    }

    /// Refresh token value, when the provider issued one.
    #[must_use]
    pub const fn refresh_token(&self) -> Option<&Secret> {
        self.refresh_token.as_ref()
    }

    /// Token type, usually `Bearer`.
    #[must_use]
    pub fn token_type(&self) -> &str {
        &self.token_type
    }

    /// Granted scopes, when reported.
    #[must_use]
    pub fn scope(&self) -> Option<&str> {
        self.scope.as_deref()
    }

    /// Absolute expiry time in Unix seconds, when reported.
    #[must_use]
    pub const fn expires_at(&self) -> Option<u64> {
        self.expires_at
    }

    /// Whether the token is expired or expires within `skew_seconds`.
    #[must_use]
    pub fn is_expired(&self, now_unix: u64, skew_seconds: u64) -> bool {
        self.expires_at
            .is_some_and(|expiry| now_unix.saturating_add(skew_seconds) >= expiry)
    }
}

impl fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenSet")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("token_type", &self.token_type)
            .field("scope", &self.scope)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// RFC 8628 device authorization response.
pub struct DeviceAuthorization {
    device_code: Secret,
    user_code: String,
    verification_uri: String,
    verification_uri_complete: Option<String>,
    expires_in: u64,
    interval: u64,
}

impl DeviceAuthorization {
    /// Device code for polling (kept secret and redacted from Debug).
    #[must_use]
    pub fn device_code(&self) -> &str {
        self.device_code.expose()
    }

    /// Short code the user enters.
    #[must_use]
    pub fn user_code(&self) -> &str {
        &self.user_code
    }

    /// Verification URL to show the user.
    #[must_use]
    pub fn verification_uri(&self) -> &str {
        &self.verification_uri
    }

    /// Complete verification URL, when the provider supplies one.
    #[must_use]
    pub fn verification_uri_complete(&self) -> Option<&str> {
        self.verification_uri_complete.as_deref()
    }

    /// Lifetime of the device code in seconds.
    #[must_use]
    pub const fn expires_in(&self) -> u64 {
        self.expires_in
    }

    /// Polling interval in seconds.
    #[must_use]
    pub const fn interval(&self) -> u64 {
        self.interval
    }
}

impl fmt::Debug for DeviceAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceAuthorization")
            .field("device_code", &"[REDACTED]")
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .field("verification_uri_complete", &self.verification_uri_complete)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish()
    }
}

/// Result of one device-token poll.
#[derive(Debug)]
pub enum DevicePollOutcome {
    /// Authorization completed and tokens were issued.
    Token(TokenSet),
    /// User has not finished authorizing yet.
    Pending,
    /// The server asked to slow polling.
    SlowDown {
        /// New interval in seconds.
        interval_seconds: u64,
    },
    /// Device code expired.
    Expired,
    /// User denied the authorization.
    Denied,
}

fn safe_error_code(value: &Value) -> Option<String> {
    value
        .get("error")
        .and_then(Value::as_str)
        .filter(|code| {
            !code.is_empty()
                && code.len() <= 64
                && code
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        })
        .map(str::to_owned)
}

fn parse_reply(reply: &HttpReply) -> Result<Value, OAuthError> {
    if reply.status == 429 {
        return Err(OAuthError::RateLimited {
            retry_after_seconds: reply.retry_after_seconds,
        });
    }
    let value: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    if (200..300).contains(&reply.status) {
        if value.is_null() {
            return Err(OAuthError::Protocol(
                "OAuth endpoint returned invalid JSON".to_owned(),
            ));
        }
        return Ok(value);
    }
    let suffix = safe_error_code(&value).map_or_else(String::new, |code| format!(" ({code})"));
    Err(OAuthError::Protocol(format!(
        "OAuth endpoint returned HTTP {}{suffix}",
        reply.status
    )))
}

/// Exchange an authorization code with its PKCE verifier.
///
/// # Errors
///
/// Returns rate-limit, transport or protocol refusals; errors never contain
/// the code, verifier or token values.
pub fn exchange_authorization_code(
    config: &OAuthConfig,
    http: &dyn FormPoster,
    code: &str,
    verifier: &str,
    now_unix: u64,
) -> Result<TokenSet, OAuthError> {
    let form = form_encode(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", &config.redirect_uri),
        ("client_id", &config.client_id),
        ("code_verifier", verifier),
    ]);
    let reply = http.post_form(&config.token_endpoint, &form)?;
    let value = parse_reply(&reply)?;
    let body = serde_json::to_vec(&value)
        .map_err(|_| OAuthError::Protocol("token response cannot be encoded".to_owned()))?;
    let tokens = TokenSet::from_json(&body, now_unix)?;
    Ok(tokens)
}

/// Refresh an access token using a refresh token.
///
/// # Errors
///
/// Returns rate-limit, transport or protocol refusals; errors never contain
/// the refresh token or response body.
pub fn refresh_access_token(
    config: &OAuthConfig,
    http: &dyn FormPoster,
    refresh_token: &Secret,
    now_unix: u64,
) -> Result<TokenSet, OAuthError> {
    let form = form_encode(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token.expose()),
        ("client_id", &config.client_id),
    ]);
    let reply = http.post_form(&config.token_endpoint, &form)?;
    let value = parse_reply(&reply)?;
    let body = serde_json::to_vec(&value)
        .map_err(|_| OAuthError::Protocol("token response cannot be encoded".to_owned()))?;
    TokenSet::from_json(&body, now_unix)
}

/// Revoke a token at the configured RFC 7009 endpoint.
///
/// # Errors
///
/// Returns [`OAuthError::Protocol`] when no revocation endpoint is configured
/// or the endpoint refuses, and transport/rate-limit errors.
pub fn revoke_token(
    config: &OAuthConfig,
    http: &dyn FormPoster,
    token: &Secret,
    hint: &str,
) -> Result<(), OAuthError> {
    let endpoint = config
        .revocation_endpoint
        .as_deref()
        .ok_or_else(|| OAuthError::Protocol("provider has no revocation endpoint".to_owned()))?;
    let form = form_encode(&[
        ("token", token.expose()),
        ("token_type_hint", hint),
        ("client_id", &config.client_id),
    ]);
    let reply = http.post_form(endpoint, &form)?;
    if reply.status == 429 {
        return Err(OAuthError::RateLimited {
            retry_after_seconds: reply.retry_after_seconds,
        });
    }
    if (200..300).contains(&reply.status) {
        Ok(())
    } else {
        let value: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
        let suffix = safe_error_code(&value).map_or_else(String::new, |code| format!(" ({code})"));
        Err(OAuthError::Protocol(format!(
            "revocation endpoint returned HTTP {}{suffix}",
            reply.status
        )))
    }
}

/// Request a device code and user code (RFC 8628).
///
/// # Errors
///
/// Returns protocol/transport errors when no device endpoint is configured or
/// the reply is malformed.
pub fn request_device_authorization(
    config: &OAuthConfig,
    http: &dyn FormPoster,
) -> Result<DeviceAuthorization, OAuthError> {
    let endpoint = config
        .device_authorization_endpoint
        .as_deref()
        .ok_or_else(|| {
            OAuthError::Protocol("provider has no device authorization endpoint".to_owned())
        })?;
    let scope = config.scopes.join(" ");
    let form = form_encode(&[("client_id", &config.client_id), ("scope", &scope)]);
    let reply = http.post_form(endpoint, &form)?;
    let value = parse_reply(&reply)?;
    let device_code = value
        .get("device_code")
        .and_then(Value::as_str)
        .filter(|code| !code.is_empty())
        .ok_or_else(|| OAuthError::Protocol("device response has no device_code".to_owned()))?;
    let user_code = value
        .get("user_code")
        .and_then(Value::as_str)
        .filter(|code| !code.is_empty())
        .ok_or_else(|| OAuthError::Protocol("device response has no user_code".to_owned()))?;
    let verification_uri = value
        .get("verification_uri")
        .and_then(Value::as_str)
        .filter(|uri| !uri.is_empty())
        .ok_or_else(|| {
            OAuthError::Protocol("device response has no verification_uri".to_owned())
        })?;
    let verification_uri_complete = value
        .get("verification_uri_complete")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let expires_in = value
        .get("expires_in")
        .and_then(Value::as_u64)
        .filter(|seconds| *seconds > 0)
        .ok_or_else(|| OAuthError::Protocol("device response has no expires_in".to_owned()))?;
    let interval = value
        .get("interval")
        .and_then(Value::as_u64)
        .filter(|seconds| *seconds > 0)
        .unwrap_or(5);
    Ok(DeviceAuthorization {
        device_code: Secret::new(device_code),
        user_code: user_code.to_owned(),
        verification_uri: verification_uri.to_owned(),
        verification_uri_complete,
        expires_in,
        interval,
    })
}

/// Poll once for a device token.
///
/// # Errors
///
/// Returns rate-limit, transport or non-pending protocol errors. Pending,
/// slow-down, expiry and denial are normal outcomes.
pub fn poll_device_token(
    config: &OAuthConfig,
    http: &dyn FormPoster,
    device_code: &str,
    now_unix: u64,
) -> Result<DevicePollOutcome, OAuthError> {
    let form = form_encode(&[
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ("device_code", device_code),
        ("client_id", &config.client_id),
    ]);
    let reply = http.post_form(&config.token_endpoint, &form)?;
    if reply.status == 429 {
        return Ok(DevicePollOutcome::SlowDown {
            interval_seconds: reply.retry_after_seconds.unwrap_or(5),
        });
    }
    let value: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    let error = safe_error_code(&value);
    match error.as_deref() {
        Some("authorization_pending") => return Ok(DevicePollOutcome::Pending),
        Some("slow_down") => {
            return Ok(DevicePollOutcome::SlowDown {
                interval_seconds: reply.retry_after_seconds.unwrap_or(5),
            });
        }
        Some("expired_token") => return Ok(DevicePollOutcome::Expired),
        Some("access_denied") => return Ok(DevicePollOutcome::Denied),
        _ => {}
    }
    if (200..300).contains(&reply.status) {
        if value.is_null() {
            return Err(OAuthError::Protocol(
                "token endpoint returned invalid JSON".to_owned(),
            ));
        }
        let body = serde_json::to_vec(&value)
            .map_err(|_| OAuthError::Protocol("token response cannot be encoded".to_owned()))?;
        return Ok(DevicePollOutcome::Token(TokenSet::from_json(
            &body, now_unix,
        )?));
    }
    let suffix = error.map_or_else(String::new, |code| format!(" ({code})"));
    Err(OAuthError::Protocol(format!(
        "device token endpoint returned HTTP {}{suffix}",
        reply.status
    )))
}

/// Holds the active token set and refreshes it under one lock.
///
/// Concurrent callers that observe an expired token serialize on the mutex:
/// the first refreshes; the rest re-check expiry after acquiring the lock and
/// return without issuing a second refresh (single-flight).
pub struct TokenManager {
    tokens: Mutex<TokenSet>,
}

impl TokenManager {
    /// Wrap an initial token set.
    #[must_use]
    pub const fn new(tokens: TokenSet) -> Self {
        Self {
            tokens: Mutex::new(tokens),
        }
    }

    /// Run a closure with the current token set; never expose it in output.
    pub fn with_tokens<R>(&self, f: impl FnOnce(&TokenSet) -> R) -> R {
        let guard = self
            .tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&guard)
    }

    /// Refresh the access token if it is expired or within `skew_seconds`.
    ///
    /// Returns whether a refresh was performed. If no refresh token is held,
    /// returns `Ok(false)` and the caller decides how to re-authenticate.
    ///
    /// # Errors
    ///
    /// Propagates the refresh closure error; on failure the existing tokens are
    /// preserved unchanged.
    pub fn refresh_if_needed<F>(
        &self,
        now_unix: u64,
        skew_seconds: u64,
        refresh: F,
    ) -> Result<bool, OAuthError>
    where
        F: FnOnce(&Secret) -> Result<TokenSet, OAuthError>,
    {
        let mut guard = self
            .tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.is_expired(now_unix, skew_seconds) {
            return Ok(false);
        }
        let Some(refresh_token) = guard.refresh_token.as_ref() else {
            return Ok(false);
        };
        let mut refreshed = refresh(refresh_token)?;
        if refreshed.refresh_token.is_none() {
            refreshed.refresh_token = guard.refresh_token.take();
        }
        *guard = refreshed;
        drop(guard);
        Ok(true)
    }
}

impl fmt::Debug for TokenManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenManager([REDACTED])")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::time::Duration;

    struct FakePoster {
        replies: Mutex<VecDeque<HttpReply>>,
        forms: Mutex<Vec<(String, String)>>,
    }

    impl FakePoster {
        fn new(replies: Vec<HttpReply>) -> Self {
            Self {
                replies: Mutex::new(replies.into()),
                forms: Mutex::new(Vec::new()),
            }
        }
    }

    impl FormPoster for FakePoster {
        fn post_form(&self, url: &str, form: &str) -> Result<HttpReply, OAuthError> {
            self.forms
                .lock()
                .unwrap_or_else(|error| panic!("{}: {error:?}", "forms lock"))
                .push((url.to_owned(), form.to_owned()));
            self.replies
                .lock()
                .unwrap_or_else(|error| panic!("{}: {error:?}", "replies lock"))
                .pop_front()
                .ok_or_else(|| OAuthError::Transport("no scripted reply".to_owned()))
        }
    }

    fn config() -> OAuthConfig {
        OAuthConfig {
            client_id: "client-1".to_owned(),
            authorization_endpoint: "https://auth.example.test/authorize".to_owned(),
            token_endpoint: "https://auth.example.test/token".to_owned(),
            revocation_endpoint: Some("https://auth.example.test/revoke".to_owned()),
            device_authorization_endpoint: Some("https://auth.example.test/device".to_owned()),
            redirect_uri: "http://127.0.0.1:53682/callback".to_owned(),
            scopes: vec!["openid".to_owned(), "offline_access".to_owned()],
        }
    }

    fn reply(status: u16, body: &str) -> HttpReply {
        HttpReply {
            status,
            retry_after_seconds: None,
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn pkce_matches_rfc7636_vector_and_url_round_trips() {
        let pkce = PkcePair::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        assert_eq!(
            pkce.challenge(),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(pkce.method(), "S256");
        assert_eq!(
            pkce.verifier(),
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
        );
        let request = AuthorizationRequest::generate(&config())
            .unwrap_or_else(|error| panic!("{}: {error:?}", "request"));
        assert!(request.url.contains("code_challenge="), "{}", request.url);
        assert!(request.url.contains("code_challenge_method=S256"));
        assert!(request.url.contains("state="));
        assert!(!format!("{request:?}").contains(request.pkce.verifier()));
        assert!(!format!("{:?}", request.pkce).contains(request.pkce.verifier()));
    }

    #[test]
    fn callback_validates_state_and_refuses_errors() {
        let code = parse_callback("state-1", "code=abc%2Fdef&state=state-1")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "code"));
        assert_eq!(code, "abc/def");
        assert_eq!(
            parse_callback("state-1", "code=abc&state=other"),
            Err(OAuthError::StateMismatch)
        );
        let error = parse_callback("state-1", "error=access_denied&state=state-1")
            .err()
            .unwrap_or_else(|| panic!("{}", "error callback"));
        assert!(error.to_string().contains("access_denied"), "{error}");
        assert!(!error.to_string().contains("secret"));
        assert_eq!(percent_encode("a b/c"), "a%20b%2Fc");
        assert_eq!(
            percent_decode("a%20b%2Fc").unwrap_or_else(|error| panic!("{}: {error:?}", "decode")),
            "a b/c"
        );
    }

    #[test]
    fn exchange_refresh_revoke_and_rate_limit_cover_protocol() {
        let http = FakePoster::new(vec![
            reply(
                200,
                "{\"access_token\":\"access-1\",\"refresh_token\":\"refresh-1\",\"expires_in\":3600,\"token_type\":\"Bearer\",\"scope\":\"openid\"}",
            ),
            reply(200, "{\"access_token\":\"access-2\",\"expires_in\":3600}"),
            reply(200, "{}"),
            HttpReply {
                status: 429,
                retry_after_seconds: Some(7),
                body: Vec::new(),
            },
        ]);
        let config = config();
        let tokens = exchange_authorization_code(&config, &http, "code-1", "verifier-1", 100)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "exchange"));
        assert_eq!(tokens.access_token(), "access-1");
        assert_eq!(tokens.expires_at(), Some(3700));
        assert!(tokens.refresh_token().is_some());
        assert!(!tokens.is_expired(200, 60));
        assert!(tokens.is_expired(3641, 60));
        let rendered = format!("{tokens:?}");
        assert!(!rendered.contains("access-1") && !rendered.contains("refresh-1"));
        let forms = http
            .forms
            .lock()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "forms"));
        assert_eq!(
            forms[0].1,
            "grant_type=authorization_code&code=code-1&redirect_uri=http%3A%2F%2F127.0.0.1%3A53682%2Fcallback&client_id=client-1&code_verifier=verifier-1"
        );
        drop(forms);

        let refresh = Secret::new("refresh-1");
        let refreshed = refresh_access_token(&config, &http, &refresh, 2000)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "refresh"));
        assert_eq!(refreshed.access_token(), "access-2");
        assert!(refreshed.refresh_token().is_none());

        let token = Secret::new("access-2");
        revoke_token(&config, &http, &token, "access_token")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "revoke"));

        let limited = exchange_authorization_code(&config, &http, "code-2", "verifier-2", 100)
            .err()
            .unwrap_or_else(|| panic!("{}", "rate limited"));
        assert_eq!(limited.code(), "auth.rate_limited");
        assert_eq!(
            limited,
            OAuthError::RateLimited {
                retry_after_seconds: Some(7)
            }
        );
        assert!(!limited.to_string().contains("access"));
    }

    #[test]
    fn device_authorization_poll_outcomes() {
        let http = FakePoster::new(vec![
            reply(
                200,
                "{\"device_code\":\"dev-secret\",\"user_code\":\"ABCD-1234\",\"verification_uri\":\"https://auth.example.test/device\",\"expires_in\":600,\"interval\":5}",
            ),
            reply(400, "{\"error\":\"authorization_pending\"}"),
            HttpReply {
                status: 429,
                retry_after_seconds: Some(8),
                body: Vec::new(),
            },
            reply(400, "{\"error\":\"expired_token\"}"),
            reply(400, "{\"error\":\"access_denied\"}"),
            reply(
                200,
                "{\"access_token\":\"device-access\",\"refresh_token\":\"device-refresh\",\"expires_in\":120}",
            ),
        ]);
        let config = config();
        let device = request_device_authorization(&config, &http)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "device"));
        assert_eq!(device.user_code(), "ABCD-1234");
        assert_eq!(device.interval(), 5);
        assert!(!format!("{device:?}").contains("dev-secret"));
        match poll_device_token(&config, &http, device.device_code(), 10)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "pending"))
        {
            DevicePollOutcome::Pending => {}
            other => panic!("expected pending, got {other:?}"),
        }
        match poll_device_token(&config, &http, device.device_code(), 10)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "slow down"))
        {
            DevicePollOutcome::SlowDown { interval_seconds } => assert_eq!(interval_seconds, 8),
            other => panic!("expected slow down, got {other:?}"),
        }
        assert!(matches!(
            poll_device_token(&config, &http, device.device_code(), 10)
                .unwrap_or_else(|error| panic!("{}: {error:?}", "expired")),
            DevicePollOutcome::Expired
        ));
        assert!(matches!(
            poll_device_token(&config, &http, device.device_code(), 10)
                .unwrap_or_else(|error| panic!("{}: {error:?}", "denied")),
            DevicePollOutcome::Denied
        ));
        match poll_device_token(&config, &http, device.device_code(), 10)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "token"))
        {
            DevicePollOutcome::Token(tokens) => {
                assert_eq!(tokens.access_token(), "device-access");
                assert_eq!(tokens.expires_at(), Some(130));
            }
            other => panic!("expected token, got {other:?}"),
        }
    }

    #[test]
    fn token_manager_preserves_tokens_on_refresh_failure() {
        let initial = TokenSet::from_json(
            b"{\"access_token\":\"old\",\"refresh_token\":\"refresh-old\",\"expires_in\":10}",
            0,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "initial tokens"));
        let manager = TokenManager::new(initial);
        let error = manager
            .refresh_if_needed(100, 5, |_| {
                Err(OAuthError::RateLimited {
                    retry_after_seconds: Some(3),
                })
            })
            .err()
            .unwrap_or_else(|| panic!("{}", "refresh must fail"));
        assert_eq!(error.code(), "auth.rate_limited");
        manager.with_tokens(|tokens| {
            assert_eq!(tokens.access_token(), "old");
            assert_eq!(
                tokens.refresh_token().map(Secret::expose),
                Some("refresh-old")
            );
        });
    }

    #[test]
    fn token_manager_refreshes_single_flight() {
        let initial = TokenSet::from_json(
            b"{\"access_token\":\"old\",\"refresh_token\":\"refresh-old\",\"expires_in\":10}",
            0,
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "initial tokens"));
        let manager = Arc::new(TokenManager::new(initial));
        let barrier = Arc::new(Barrier::new(4));
        let refreshes = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let manager = Arc::clone(&manager);
            let barrier = Arc::clone(&barrier);
            let refreshes = Arc::clone(&refreshes);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                manager
                    .refresh_if_needed(100, 5, |refresh| {
                        assert_eq!(refresh.expose(), "refresh-old");
                        refreshes.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(20));
                        TokenSet::from_json(b"{\"access_token\":\"new\",\"expires_in\":3600}", 100)
                    })
                    .unwrap_or_else(|error| panic!("{}: {error:?}", "refresh"))
            }));
        }
        let mut performed = 0;
        for handle in handles {
            if handle
                .join()
                .unwrap_or_else(|error| panic!("{}: {error:?}", "thread"))
            {
                performed += 1;
            }
        }
        assert_eq!(performed, 1);
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
        manager.with_tokens(|tokens| {
            assert_eq!(tokens.access_token(), "new");
            assert_eq!(
                tokens.refresh_token().map(Secret::expose),
                Some("refresh-old"),
                "refresh token is preserved when the server omits a new one"
            );
        });
    }
}
