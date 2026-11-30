use anyhow::{anyhow, bail, Result};
use reqwest::{header::HeaderMap, StatusCode};
use serde_json::{json, Value};
use thiserror::Error;
use url::Url;

use crate::{atlassian::body::BodyEditError, models::UserSummary};

#[derive(Debug, Error)]
#[error("{message}")]
pub(crate) struct HttpStatusError {
    pub status: StatusCode,
    pub message: String,
    pub body: String,
}

#[derive(Debug, Error)]
#[error("{message}")]
pub(crate) struct CodedError {
    pub code: &'static str,
    pub message: String,
    pub details: Option<Value>,
}

impl CodedError {
    pub(crate) fn not_authenticated(message: impl Into<String>) -> Self {
        Self {
            code: "not_authenticated",
            message: message.into(),
            details: None,
        }
    }
}

/// Builds the structured error object: `{"code","message","http_status"?,"details"?}`.
pub(crate) fn error_payload(err: &anyhow::Error) -> Value {
    let message = format!("{err:#}");
    if let Some(coded) = err.downcast_ref::<CodedError>() {
        let mut obj = serde_json::Map::new();
        obj.insert("code".to_string(), json!(coded.code));
        obj.insert("message".to_string(), json!(message));
        if let Some(details) = &coded.details {
            obj.insert("details".to_string(), details.clone());
        }
        return Value::Object(obj);
    }
    if let Some(http) = err.downcast_ref::<HttpStatusError>() {
        let code = match http.status {
            StatusCode::BAD_REQUEST => "bad_request",
            StatusCode::UNAUTHORIZED => "unauthorized",
            StatusCode::FORBIDDEN => "forbidden",
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::CONFLICT => "conflict",
            StatusCode::TOO_MANY_REQUESTS => "rate_limited",
            _ => "http_error",
        };
        let mut obj = serde_json::Map::new();
        obj.insert("code".to_string(), json!(code));
        obj.insert("message".to_string(), json!(message));
        obj.insert("http_status".to_string(), json!(http.status.as_u16()));
        if let Some(field_errors) = serde_json::from_str::<Value>(&http.body)
            .ok()
            .and_then(|v| v.get("errors").and_then(|e| e.as_object()).cloned())
            .filter(|map| !map.is_empty())
        {
            obj.insert(
                "details".to_string(),
                json!({ "field_errors": Value::Object(field_errors) }),
            );
        }
        return Value::Object(obj);
    }
    if err.downcast_ref::<BodyEditError>().is_some() {
        return json!({
            "code": "invalid_input",
            "message": message,
        });
    }
    json!({
        "code": "error",
        "message": message,
    })
}

pub(crate) fn http_status_code(err: &anyhow::Error) -> Option<StatusCode> {
    err.downcast_ref::<HttpStatusError>().map(|e| e.status)
}

pub(crate) fn is_not_found_error(err: &anyhow::Error) -> bool {
    http_status_code(err) == Some(StatusCode::NOT_FOUND)
}

/// Evidence that a 2xx response was served to an anonymous session although the request
/// carried a credential (Data Center answers 200 instead of 401 when anonymous access is
/// enabled or an SSO filter intercepts the request).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AnonymousSignal {
    /// "X-AUSERNAME: anonymous".
    HeaderAnonymous,
    /// "X-Seraph-LoginReason" reporting a failed or denied login (value kept).
    SeraphLoginFailed(String),
    /// An HTML page (SSO / login form) answered a JSON REST request.
    HtmlLoginPage,
    /// The identity endpoint returned an anonymous or empty user.
    AnonymousPayload,
}

impl AnonymousSignal {
    pub(super) fn evidence(&self) -> String {
        match self {
            Self::HeaderAnonymous => "X-AUSERNAME: anonymous".to_string(),
            Self::SeraphLoginFailed(value) => format!("X-Seraph-LoginReason: {value}"),
            Self::HtmlLoginPage => "an HTML login page instead of JSON".to_string(),
            Self::AnonymousPayload => "anonymous user in the identity response".to_string(),
        }
    }
}

/// Marker stored in [HttpStatusError::body] for a 200-but-anonymous response.
const ANONYMOUS_BODY_MARKER: &str = "\"anonymous_signal\"";

/// Detects a 200-but-anonymous response from its headers (names are case-insensitive).
/// Pass "content_type" only for JSON REST requests: an HTML answer to those is a login page.
pub(crate) fn detect_anonymous_response(
    headers: &HeaderMap,
    content_type: Option<&str>,
) -> Option<AnonymousSignal> {
    let values = |name: &str| -> Vec<String> {
        headers
            .get_all(name)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .map(|v| v.trim().to_string())
            .collect()
    };
    if values("x-ausername")
        .iter()
        .any(|v| v.eq_ignore_ascii_case("anonymous"))
    {
        return Some(AnonymousSignal::HeaderAnonymous);
    }
    for value in values("x-seraph-loginreason") {
        let upper = value.to_ascii_uppercase();
        // "OK" is success and "OUT" (logged out before this request) is not a verdict.
        if [
            "AUTHENTICATED_FAILED",
            "AUTHENTICATION_DENIED",
            "AUTHORISATION_FAILED",
        ]
        .iter()
        .any(|reason| upper.contains(reason))
        {
            return Some(AnonymousSignal::SeraphLoginFailed(value));
        }
    }
    if content_type
        .map(|ct| ct.trim().to_ascii_lowercase())
        .is_some_and(|ct| ct.starts_with("text/html"))
    {
        return Some(AnonymousSignal::HtmlLoginPage);
    }
    None
}

/// True when the error reports a 200-but-anonymous response (see [AnonymousSignal]).
pub(crate) fn is_anonymous_error(err: &anyhow::Error) -> bool {
    err.downcast_ref::<HttpStatusError>().is_some_and(|e| {
        e.status == StatusCode::UNAUTHORIZED && e.body.contains(ANONYMOUS_BODY_MARKER)
    })
}

pub(super) fn is_json_rest_path(url: &str) -> bool {
    let path = Url::parse(url)
        .map(|u| u.path().to_string())
        .unwrap_or_else(|_| url.to_string());
    path.contains("/rest/") || path.contains("/api/")
}

/// Why one product's identity probe failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeFailure {
    /// HTTP status when the server answered (a 200-but-anonymous answer is reported as 401).
    pub status: Option<u16>,
    /// The server answered, but as an anonymous user.
    pub anonymous: bool,
    pub message: String,
}

impl ProbeFailure {
    pub fn from_error(err: &anyhow::Error) -> Self {
        Self {
            status: http_status_code(err).map(|s| s.as_u16()),
            anonymous: is_anonymous_error(err),
            message: format!("{err:#}"),
        }
    }

    pub fn is_not_found(&self) -> bool {
        self.status == Some(404)
    }

    /// Rebuilds an error that keeps the HTTP status, so the JSON error code survives.
    pub fn to_error(&self) -> anyhow::Error {
        match self.status.and_then(|s| StatusCode::from_u16(s).ok()) {
            Some(status) => HttpStatusError {
                status,
                message: self.message.clone(),
                body: if self.anonymous {
                    json!({ "anonymous_signal": "probe" }).to_string()
                } else {
                    String::new()
                },
            }
            .into(),
            None => anyhow!("{}", self.message),
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        self.anonymous || matches!(self.status, Some(401) | Some(403))
    }

    /// "anonymous", "unauthorized", "not_found" or "error".
    pub fn label(&self) -> &'static str {
        if self.anonymous {
            "anonymous"
        } else if matches!(self.status, Some(401) | Some(403)) {
            "unauthorized"
        } else if self.is_not_found() {
            "not_found"
        } else {
            "error"
        }
    }
}

/// Result of asking each product who the credential belongs to. "None" = not probed
/// (no URL configured for that product).
#[derive(Debug, Clone, Default)]
pub struct IdentityProbe {
    pub jira: Option<Result<UserSummary, ProbeFailure>>,
    pub confluence: Option<Result<UserSummary, ProbeFailure>>,
}

impl IdentityProbe {
    pub fn jira_user(&self) -> Option<&UserSummary> {
        self.jira.as_ref().and_then(|r| r.as_ref().ok())
    }

    pub fn confluence_user(&self) -> Option<&UserSummary> {
        self.confluence.as_ref().and_then(|r| r.as_ref().ok())
    }

    /// The user a login belongs to. The "confluence" persona, a Jira 404 (a Confluence-only
    /// host) or a missing Jira URL require the Confluence probe to succeed; otherwise the
    /// Jira probe must succeed and a Confluence failure is not fatal.
    pub fn login_user(&self, persona: crate::config::Persona) -> Result<UserSummary> {
        let jira_not_found = matches!(&self.jira, Some(Err(failure)) if failure.is_not_found());
        let confluence_decides =
            persona == crate::config::Persona::Confluence || jira_not_found || self.jira.is_none();
        if confluence_decides {
            match (&self.confluence, &self.jira) {
                (Some(Ok(user)), _) => return Ok(user.clone()),
                // Neither product lives at this URL: report the Jira 404 as before.
                (Some(Err(failure)), Some(Err(jira)))
                    if failure.is_not_found() && jira.is_not_found() =>
                {
                    return Err(jira.to_error())
                }
                (Some(Err(failure)), _) => return Err(failure.to_error()),
                (None, None) => {
                    bail!("No site URL is configured, so the credential could not be verified.")
                }
                (None, Some(_)) => {}
            }
        }
        match &self.jira {
            Some(Ok(user)) => Ok(user.clone()),
            Some(Err(failure)) => Err(failure.to_error()),
            None => bail!("No site URL is configured, so the credential could not be verified."),
        }
    }

    /// "ok", "skipped", or the failure label, per product.
    pub fn status_labels(&self) -> (&'static str, &'static str) {
        fn label(side: &Option<Result<UserSummary, ProbeFailure>>) -> &'static str {
            match side {
                None => "skipped",
                Some(Ok(_)) => "ok",
                Some(Err(failure)) => failure.label(),
            }
        }
        (label(&self.jira), label(&self.confluence))
    }
}

pub(crate) fn extract_atlassian_error(status: StatusCode, body: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        if let Some(arr) = val.get("errorMessages").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    parts.push(s.to_string());
                }
            }
        }
        if let Some(errors) = val.get("errors") {
            if let Some(obj) = errors.as_object() {
                for (k, v) in obj {
                    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        parts.push(format!("{k}: {s}"));
                    }
                }
            } else if let Some(arr) = errors.as_array() {
                for item in arr {
                    if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        parts.push(s.to_string());
                    } else {
                        let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
                        let detail = item.get("detail").and_then(|v| v.as_str()).unwrap_or("");
                        let combined = match (title.trim(), detail.trim()) {
                            ("", "") => String::new(),
                            (t, "") => t.to_string(),
                            ("", d) => d.to_string(),
                            (t, d) => format!("{t}: {d}"),
                        };
                        if !combined.is_empty() {
                            parts.push(combined);
                        }
                    }
                }
            }
        }
        if let Some(msg) = val
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !parts.iter().any(|p| p == msg) {
                parts.push(msg.to_string());
            }
        }
        if let Some(err) = val
            .get("error")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !parts.iter().any(|p| p == err) {
                parts.push(err.to_string());
            }
        }
    }

    if parts.is_empty() {
        let trimmed = body.trim();
        if trimmed.is_empty() {
            format!("Atlassian API request failed (HTTP {status})")
        } else {
            let preview: String = trimmed.chars().take(300).collect();
            format!("Atlassian API request failed (HTTP {status}): {preview}")
        }
    } else {
        format!(
            "Atlassian API request failed (HTTP {status}): {}",
            parts.join(" | ")
        )
    }
}
