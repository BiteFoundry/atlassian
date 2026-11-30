use std::time::Duration;

use anyhow::{Context, Result};

/// Primary Atlassian extra CA bundle environment variable (file path or inline PEM).
pub(crate) const EXTRA_CA_ENV: &str = "ATLASSIAN_EXTRA_CA_PEM";
const USER_AGENT: &str = concat!("atlassian-cli/", env!("CARGO_PKG_VERSION"));

pub(crate) fn extra_ca_config() -> bitefoundry_runtime::tls::ExtraCaConfig {
    bitefoundry_runtime::tls::ExtraCaConfig::new(EXTRA_CA_ENV).with_user_agent(USER_AGENT)
}

/// One extra-CA source and what loading it produced. Never carries certificate contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtraCaSource {
    pub env: String,
    /// File path, or "<inline PEM>" when the variable holds the PEM text itself.
    pub path: String,
    pub certificates: usize,
    pub error: Option<String>,
}

impl From<bitefoundry_runtime::tls::CaReport> for ExtraCaSource {
    fn from(report: bitefoundry_runtime::tls::CaReport) -> Self {
        let path = if report.source == "inline PEM" {
            "<inline PEM>".to_string()
        } else {
            report.source
        };
        let error = if report.loaded_certs == 0 && !report.warnings.is_empty() {
            Some(report.warnings.join("; "))
        } else {
            None
        };
        Self {
            env: report.env_var,
            path,
            certificates: report.loaded_certs,
            error,
        }
    }
}

/// Extra-CA sources from the process environment (for "atlassian doctor"), backed by
/// [`bitefoundry_runtime::tls`].
pub(crate) fn extra_ca_sources() -> Vec<ExtraCaSource> {
    match bitefoundry_runtime::tls::inspect_extra_cas(&extra_ca_config()) {
        Ok(reports) => reports.into_iter().map(ExtraCaSource::from).collect(),
        Err(err) => vec![ExtraCaSource {
            env: EXTRA_CA_ENV.to_string(),
            path: std::env::var(EXTRA_CA_ENV).unwrap_or_default(),
            certificates: 0,
            error: Some(format!("{err:#}")),
        }],
    }
}

pub(super) fn base_http_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(15))
        .tcp_nodelay(true)
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_keepalive(Duration::from_secs(60))
}

/// Builds a `reqwest::Client` trusting OS roots, bundled Mozilla roots, and extra corporate
/// root CAs configured via `ATLASSIAN_EXTRA_CA_PEM`, `SSL_CERT_FILE`, and `NODE_EXTRA_CA_CERTS`.
pub(crate) fn build_http_client(
    customize: impl Fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
) -> Result<reqwest::Client> {
    let builder = bitefoundry_runtime::tls::apply_extra_ca_to_builder(
        base_http_client_builder(),
        &extra_ca_config(),
    )?;
    customize(builder)
        .build()
        .context("Failed to initialize HTTP client")
}

pub(super) fn build_shared_http_client() -> Result<reqwest::Client> {
    build_http_client(|builder| builder)
}

/// Recovery hint when `err` failed because the server certificate's issuer is unknown.
pub(crate) fn tls_trust_hint(err: &(dyn std::error::Error + 'static)) -> Option<String> {
    bitefoundry_runtime::tls::is_unknown_issuer(err)
        .then(|| bitefoundry_runtime::tls::tls_trust_hint(EXTRA_CA_ENV))
}

/// Wraps a transport error, adding the TLS recovery hint when the chain shows a trust failure.
pub(super) fn send_error(err: reqwest::Error) -> anyhow::Error {
    let hint = tls_trust_hint(&err);
    let err = anyhow::Error::new(err);
    match hint {
        Some(hint) => err.context(format!("Failed to send Atlassian API request: {hint}")),
        None => err.context("Failed to send Atlassian API request"),
    }
}
