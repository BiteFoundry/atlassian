use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use rand::Rng;
use reqwest::StatusCode;

use crate::atlassian::client::HttpStatusError;

use super::DEFAULT_SITE_ID;

pub(super) const AUTH_EXPIRY_PAUSE_SECS: u64 = 60;
pub(super) const FORBIDDEN_COOLDOWN_SECS: u64 = 300;
const NOT_FOUND_COOLDOWN_SECS: u64 = 300;
const RATE_LIMIT_BASE_COOLDOWN_SECS: u64 = 30;
const TRANSIENT_BASE_BACKOFF_MS: u64 = 15_000;
const MAX_ERROR_BACKOFF_MS: u64 = 300_000;
const MIN_RETRY_AFTER_SECS: u64 = 5;
pub(super) const MAX_RETRY_AFTER_SECS: u64 = 300;

/// Synced API domains tracked by independent circuit breakers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyncEndpoint {
    JiraProjects,
    JiraAgileBoards,
    JiraIssues,
    ConfluenceSpaces,
    ConfluencePages,
}

impl SyncEndpoint {
    pub fn label(self) -> &'static str {
        match self {
            Self::JiraProjects => "Jira projects",
            Self::JiraAgileBoards => "Jira Agile boards",
            Self::JiraIssues => "Jira issues",
            Self::ConfluenceSpaces => "Confluence spaces",
            Self::ConfluencePages => "Confluence pages",
        }
    }
}

/// Classification of sync failures for circuit breaker and retry policy routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncErrorKind {
    Unauthorized401,
    Forbidden403,
    NotFound404,
    RateLimited429 { retry_after_secs: Option<u64> },
    Server5xx,
    Transient,
}

impl SyncErrorKind {
    pub fn is_quiet_transient(self) -> bool {
        matches!(
            self,
            Self::RateLimited429 { .. } | Self::Server5xx | Self::Transient
        )
    }
}

/// Reason why a circuit breaker opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitOpenReason {
    Unauthorized401,
    Forbidden403,
    NotFound404,
    RateLimited429,
    TransientBackoff,
}

/// Observable circuit breaker state at a given point in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open {
        reason: CircuitOpenReason,
        cooldown_until: Instant,
    },
    HalfOpen,
}

/// Result returned when recording a failure against an endpoint circuit breaker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircuitTripResult {
    pub newly_opened: bool,
    pub cooldown: Duration,
    pub reason: CircuitOpenReason,
}

/// Parses an optional `Retry-After` duration in seconds from an error message string.
pub fn parse_retry_after_secs(text: &str) -> Option<u64> {
    let lower = text.to_ascii_lowercase();
    for needle in ["retry-after:", "retry-after=", "retry after "] {
        if let Some(idx) = lower.find(needle) {
            let rest = lower[idx + needle.len()..].trim_start();
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(secs) = digits.parse::<u64>() {
                return Some(secs);
            }
        }
    }
    None
}

/// Classifies an `anyhow::Error` from `AtlassianClient` into a structured `SyncErrorKind`.
pub fn classify_sync_error(err: &anyhow::Error) -> SyncErrorKind {
    let full_msg = format!("{err:#}");
    let retry_after = parse_retry_after_secs(&full_msg);

    if let Some(http_err) = err.downcast_ref::<HttpStatusError>() {
        return match http_err.status {
            StatusCode::UNAUTHORIZED => SyncErrorKind::Unauthorized401,
            StatusCode::FORBIDDEN => SyncErrorKind::Forbidden403,
            StatusCode::NOT_FOUND => SyncErrorKind::NotFound404,
            StatusCode::TOO_MANY_REQUESTS => SyncErrorKind::RateLimited429 {
                retry_after_secs: retry_after,
            },
            s if s.is_server_error() => SyncErrorKind::Server5xx,
            _ => SyncErrorKind::Transient,
        };
    }

    let lower = full_msg.to_ascii_lowercase();
    if lower.contains("http 401")
        || lower.contains("401 unauthorized")
        || lower.contains("unauthorized")
        || lower.contains("token expired")
    {
        return SyncErrorKind::Unauthorized401;
    }
    if lower.contains("http 403")
        || lower.contains("403 forbidden")
        || lower.contains("forbidden")
        || lower.contains("access denied")
        || lower.contains("insufficient")
    {
        return SyncErrorKind::Forbidden403;
    }
    if lower.contains("http 404") || lower.contains("404 not found") {
        return SyncErrorKind::NotFound404;
    }
    if lower.contains("http 429")
        || lower.contains("429 too many requests")
        || lower.contains("too many requests")
        || lower.contains("rate limit")
    {
        return SyncErrorKind::RateLimited429 {
            retry_after_secs: retry_after,
        };
    }
    if lower.contains("http 500")
        || lower.contains("http 502")
        || lower.contains("http 503")
        || lower.contains("http 504")
        || lower.contains("bad gateway")
        || lower.contains("service unavailable")
        || lower.contains("gateway timeout")
    {
        return SyncErrorKind::Server5xx;
    }

    SyncErrorKind::Transient
}

/// Computes exponential backoff in milliseconds with bounded jitter.
pub fn compute_backoff_ms(base_ms: u64, failures: u32, jitter_factor: f64) -> u64 {
    let shift = failures.saturating_sub(1).min(6);
    let raw_ms = base_ms
        .max(1)
        .saturating_mul(1u64 << shift)
        .min(MAX_ERROR_BACKOFF_MS);
    let jittered = (raw_ms as f64 * jitter_factor).round() as u64;
    jittered.clamp(1, MAX_ERROR_BACKOFF_MS)
}

/// Per-endpoint circuit breaker with cooldown timers and half-open probe transitions.
#[derive(Debug, Clone)]
pub struct EndpointCircuitBreaker {
    endpoint: SyncEndpoint,
    consecutive_failures: u32,
    open_reason: Option<CircuitOpenReason>,
    cooldown_until: Option<Instant>,
    half_open_probe_active: bool,
}

impl EndpointCircuitBreaker {
    pub fn new(endpoint: SyncEndpoint) -> Self {
        Self {
            endpoint,
            consecutive_failures: 0,
            open_reason: None,
            cooldown_until: None,
            half_open_probe_active: false,
        }
    }

    pub fn endpoint(&self) -> SyncEndpoint {
        self.endpoint
    }

    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

    /// Evaluates the current circuit state at `now` without mutating internal state.
    pub fn state_at(&self, now: Instant) -> CircuitState {
        match (self.open_reason, self.cooldown_until) {
            (Some(reason), Some(until)) if now < until => CircuitState::Open {
                reason,
                cooldown_until: until,
            },
            (Some(_), Some(_)) => CircuitState::HalfOpen,
            _ => CircuitState::Closed,
        }
    }

    /// Returns remaining cooldown duration if the breaker is currently open at `now`.
    pub fn remaining_cooldown(&self, now: Instant) -> Option<Duration> {
        match self.state_at(now) {
            CircuitState::Open { cooldown_until, .. } => {
                Some(cooldown_until.saturating_duration_since(now))
            }
            _ => None,
        }
    }

    /// Checks whether a request is allowed at `now`.
    /// When cooldown expires, transitions into a single half-open probe attempt.
    pub fn should_allow(&mut self, now: Instant) -> bool {
        match self.state_at(now) {
            CircuitState::Closed => true,
            CircuitState::Open { .. } => false,
            CircuitState::HalfOpen => {
                self.half_open_probe_active = true;
                true
            }
        }
    }

    /// Records a successful call, closing the circuit and clearing failure counters.
    /// Returns `true` if the circuit recovered from an open/half-open/failing state.
    pub fn record_success(&mut self) -> bool {
        let was_tripped = self.open_reason.is_some() || self.consecutive_failures > 0;
        self.consecutive_failures = 0;
        self.open_reason = None;
        self.cooldown_until = None;
        self.half_open_probe_active = false;
        was_tripped
    }

    /// Records a failure and trips or extends the circuit cooldown according to `kind`.
    pub fn record_failure(&mut self, kind: SyncErrorKind, now: Instant) -> CircuitTripResult {
        let jitter = rand::thread_rng().gen_range(0.85_f64..=1.15_f64);
        self.record_failure_with_jitter(kind, now, jitter)
    }

    /// Deterministic failure recorder for tests and callers providing explicit jitter.
    pub fn record_failure_with_jitter(
        &mut self,
        kind: SyncErrorKind,
        now: Instant,
        jitter_factor: f64,
    ) -> CircuitTripResult {
        let was_open = matches!(self.state_at(now), CircuitState::Open { .. });
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        self.half_open_probe_active = false;

        let (reason, cooldown) = match kind {
            SyncErrorKind::Unauthorized401 => (
                CircuitOpenReason::Unauthorized401,
                Duration::from_secs(AUTH_EXPIRY_PAUSE_SECS),
            ),
            SyncErrorKind::Forbidden403 => (
                CircuitOpenReason::Forbidden403,
                Duration::from_secs(FORBIDDEN_COOLDOWN_SECS),
            ),
            SyncErrorKind::NotFound404 => (
                CircuitOpenReason::NotFound404,
                Duration::from_secs(NOT_FOUND_COOLDOWN_SECS),
            ),
            SyncErrorKind::RateLimited429 { retry_after_secs } => {
                let cooldown = if let Some(secs) = retry_after_secs {
                    Duration::from_secs(secs.clamp(MIN_RETRY_AFTER_SECS, MAX_RETRY_AFTER_SECS))
                } else {
                    let ms = compute_backoff_ms(
                        RATE_LIMIT_BASE_COOLDOWN_SECS * 1000,
                        self.consecutive_failures,
                        jitter_factor,
                    );
                    Duration::from_millis(ms)
                };
                (CircuitOpenReason::RateLimited429, cooldown)
            }
            SyncErrorKind::Server5xx | SyncErrorKind::Transient => {
                let ms = compute_backoff_ms(
                    TRANSIENT_BASE_BACKOFF_MS,
                    self.consecutive_failures,
                    jitter_factor,
                );
                (
                    CircuitOpenReason::TransientBackoff,
                    Duration::from_millis(ms),
                )
            }
        };

        self.open_reason = Some(reason);
        self.cooldown_until = Some(now + cooldown);

        CircuitTripResult {
            newly_opened: !was_open,
            cooldown,
            reason,
        }
    }

    /// Resets the breaker immediately (e.g., on explicit user-triggered refresh).
    pub fn reset(&mut self) {
        self.consecutive_failures = 0;
        self.open_reason = None;
        self.cooldown_until = None;
        self.half_open_probe_active = false;
    }
}

pub(super) fn normalize_site_id(site_id: &str) -> String {
    let trimmed = site_id.trim();
    if trimmed.is_empty() {
        DEFAULT_SITE_ID.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Composite circuit breaker key scoping endpoint health to a specific Atlassian site.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SiteEndpointKey {
    pub site_id: String,
    pub endpoint: SyncEndpoint,
}

impl SiteEndpointKey {
    pub fn new(site_id: impl Into<String>, endpoint: SyncEndpoint) -> Self {
        Self {
            site_id: normalize_site_id(&site_id.into()),
            endpoint,
        }
    }
}

/// Manages per-site, per-endpoint circuit breakers and per-site auth-expiry cooldown state.
#[derive(Debug, Default, Clone)]
pub struct CircuitBreakerRegistry {
    state: Arc<Mutex<CircuitBreakerState>>,
}

#[derive(Debug, Default)]
struct CircuitBreakerState {
    breakers: HashMap<SiteEndpointKey, EndpointCircuitBreaker>,
    auth_pause_until: HashMap<String, Instant>,
    degraded: HashMap<String, bool>,
}

/// Type alias for multi-site circuit breaker tracking keyed by `(site_id, endpoint)`.
pub type CircuitBreakerMap = CircuitBreakerRegistry;

impl CircuitBreakerState {
    fn breaker_mut_key(&mut self, key: SiteEndpointKey) -> &mut EndpointCircuitBreaker {
        let endpoint = key.endpoint;
        self.breakers
            .entry(key)
            .or_insert_with(|| EndpointCircuitBreaker::new(endpoint))
    }

    fn is_auth_paused(&self, site: &str, now: Instant) -> bool {
        self.auth_pause_until
            .get(site)
            .is_some_and(|until| now < *until)
    }
}

impl CircuitBreakerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, CircuitBreakerState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_auth_paused_for_site(&self, site_id: &str, now: Instant) -> bool {
        let site = normalize_site_id(site_id);
        self.state().is_auth_paused(&site, now)
    }

    pub fn is_auth_paused(&self, now: Instant) -> bool {
        self.is_auth_paused_for_site(DEFAULT_SITE_ID, now)
    }

    pub fn is_degraded_for_site(&self, site_id: &str) -> bool {
        let site = normalize_site_id(site_id);
        self.state().degraded.get(&site).copied().unwrap_or(false)
    }

    pub fn mark_degraded_for_site(&mut self, site_id: &str) -> bool {
        let site = normalize_site_id(site_id);
        let mut state = self.state();
        let entry = state.degraded.entry(site).or_insert(false);
        if !*entry {
            *entry = true;
            true
        } else {
            false
        }
    }

    pub fn mark_degraded(&mut self) -> bool {
        self.mark_degraded_for_site(DEFAULT_SITE_ID)
    }

    pub fn clear_degraded_for_site(&mut self, site_id: &str) -> bool {
        let site = normalize_site_id(site_id);
        if let Some(flag) = self.state().degraded.get_mut(&site) {
            if *flag {
                *flag = false;
                return true;
            }
        }
        false
    }

    pub fn clear_degraded(&mut self) -> bool {
        self.clear_degraded_for_site(DEFAULT_SITE_ID)
    }

    pub fn state_at_key(&self, key: &SiteEndpointKey, now: Instant) -> CircuitState {
        let site = normalize_site_id(&key.site_id);
        let state = self.state();
        if let Some(&until) = state.auth_pause_until.get(&site) {
            if now < until {
                return CircuitState::Open {
                    reason: CircuitOpenReason::Unauthorized401,
                    cooldown_until: until,
                };
            }
        }
        let normalized_key = SiteEndpointKey {
            site_id: site,
            endpoint: key.endpoint,
        };
        state
            .breakers
            .get(&normalized_key)
            .map(|b| b.state_at(now))
            .unwrap_or(CircuitState::Closed)
    }

    pub fn state_at_site(
        &self,
        site_id: &str,
        endpoint: SyncEndpoint,
        now: Instant,
    ) -> CircuitState {
        let key = SiteEndpointKey::new(site_id, endpoint);
        self.state_at_key(&key, now)
    }

    pub fn state_at(&self, endpoint: SyncEndpoint, now: Instant) -> CircuitState {
        self.state_at_site(DEFAULT_SITE_ID, endpoint, now)
    }

    pub fn should_allow_key(&mut self, key: &SiteEndpointKey, now: Instant) -> bool {
        let normalized = SiteEndpointKey::new(&key.site_id, key.endpoint);
        let mut state = self.state();
        if state.is_auth_paused(&normalized.site_id, now) {
            return false;
        }
        state.breaker_mut_key(normalized).should_allow(now)
    }

    pub fn should_allow_site(
        &mut self,
        site_id: &str,
        endpoint: SyncEndpoint,
        now: Instant,
    ) -> bool {
        let key = SiteEndpointKey::new(site_id, endpoint);
        self.should_allow_key(&key, now)
    }

    pub fn should_allow(&mut self, endpoint: SyncEndpoint, now: Instant) -> bool {
        self.should_allow_site(DEFAULT_SITE_ID, endpoint, now)
    }

    pub fn record_success_key(&mut self, key: &SiteEndpointKey) -> bool {
        let normalized = SiteEndpointKey::new(&key.site_id, key.endpoint);
        let mut state = self.state();
        let now = Instant::now();
        // A request admitted earlier can complete after a concurrent auth failure or 429.
        if state.is_auth_paused(&normalized.site_id, now) {
            return false;
        }
        state.auth_pause_until.remove(&normalized.site_id);
        let breaker = state.breaker_mut_key(normalized);
        if matches!(breaker.state_at(now), CircuitState::Open { .. }) {
            return false;
        }
        breaker.record_success()
    }

    pub fn record_success_site(&mut self, site_id: &str, endpoint: SyncEndpoint) -> bool {
        let key = SiteEndpointKey::new(site_id, endpoint);
        self.record_success_key(&key)
    }

    pub fn record_success(&mut self, endpoint: SyncEndpoint) -> bool {
        self.record_success_site(DEFAULT_SITE_ID, endpoint)
    }

    pub fn record_failure_key(
        &mut self,
        key: &SiteEndpointKey,
        err: &anyhow::Error,
        now: Instant,
    ) -> (SyncErrorKind, CircuitTripResult) {
        let kind = classify_sync_error(err);
        let trip = self.record_failure_kind_key(key, kind, now);
        (kind, trip)
    }

    pub fn record_failure_site(
        &mut self,
        site_id: &str,
        endpoint: SyncEndpoint,
        err: &anyhow::Error,
        now: Instant,
    ) -> (SyncErrorKind, CircuitTripResult) {
        let key = SiteEndpointKey::new(site_id, endpoint);
        self.record_failure_key(&key, err, now)
    }

    pub fn record_failure(
        &mut self,
        endpoint: SyncEndpoint,
        err: &anyhow::Error,
        now: Instant,
    ) -> (SyncErrorKind, CircuitTripResult) {
        self.record_failure_site(DEFAULT_SITE_ID, endpoint, err, now)
    }

    pub fn record_failure_kind_key(
        &mut self,
        key: &SiteEndpointKey,
        kind: SyncErrorKind,
        now: Instant,
    ) -> CircuitTripResult {
        let normalized = SiteEndpointKey::new(&key.site_id, key.endpoint);
        let site_id = normalized.site_id.clone();
        let mut state = self.state();
        let trip = state.breaker_mut_key(normalized).record_failure(kind, now);
        if kind == SyncErrorKind::Unauthorized401 {
            state.auth_pause_until.insert(site_id, now + trip.cooldown);
        }
        trip
    }

    pub fn record_failure_kind_site(
        &mut self,
        site_id: &str,
        endpoint: SyncEndpoint,
        kind: SyncErrorKind,
        now: Instant,
    ) -> CircuitTripResult {
        let key = SiteEndpointKey::new(site_id, endpoint);
        self.record_failure_kind_key(&key, kind, now)
    }

    pub fn record_failure_kind(
        &mut self,
        endpoint: SyncEndpoint,
        kind: SyncErrorKind,
        now: Instant,
    ) -> CircuitTripResult {
        self.record_failure_kind_site(DEFAULT_SITE_ID, endpoint, kind, now)
    }

    pub fn reset_site_endpoint(&mut self, site_id: &str, endpoint: SyncEndpoint) {
        let key = SiteEndpointKey::new(site_id, endpoint);
        let mut state = self.state();
        state.auth_pause_until.remove(&key.site_id);
        if let Some(breaker) = state.breakers.get_mut(&key) {
            breaker.reset();
        }
    }

    pub fn reset_site(&mut self, site_id: &str) {
        let site = normalize_site_id(site_id);
        let mut state = self.state();
        state.auth_pause_until.remove(&site);
        state.degraded.remove(&site);
        for (key, breaker) in &mut state.breakers {
            if key.site_id == site {
                breaker.reset();
            }
        }
    }

    pub fn reset_all(&mut self) {
        let mut state = self.state();
        state.auth_pause_until.clear();
        state.degraded.clear();
        for breaker in state.breakers.values_mut() {
            breaker.reset();
        }
    }

    pub fn open_count_for_site(&self, site_id: &str, now: Instant) -> usize {
        let site = normalize_site_id(site_id);
        self.state()
            .breakers
            .iter()
            .filter(|(k, b)| {
                k.site_id == site && matches!(b.state_at(now), CircuitState::Open { .. })
            })
            .count()
    }

    pub fn has_open_circuit_for_site(&self, site_id: &str, now: Instant) -> bool {
        self.is_auth_paused_for_site(site_id, now) || self.open_count_for_site(site_id, now) > 0
    }

    pub fn open_count(&self, now: Instant) -> usize {
        self.state()
            .breakers
            .values()
            .filter(|b| matches!(b.state_at(now), CircuitState::Open { .. }))
            .count()
    }
}
