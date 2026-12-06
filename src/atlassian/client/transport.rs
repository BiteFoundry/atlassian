use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use reqwest::{
    header::{ACCEPT, AUTHORIZATION, LOCATION, RETRY_AFTER},
    multipart::{Form, Part},
    Method, StatusCode,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use url::Url;

use crate::auth::{AuthManager, StoredCredentials};

use super::{
    build_http_client,
    error::{extract_atlassian_error, CodedError, HttpStatusError},
    tls::send_error,
    AtlassianClient,
};

const MAX_RETRY_ATTEMPTS: usize = 3;
const MAX_RETRY_AFTER_SECS: u64 = 15;
const MAX_REDIRECT_HOPS: usize = 5;

impl AtlassianClient {
    pub(crate) async fn get_json<T: DeserializeOwned>(&self, url: &str) -> Result<T> {
        let target_url = self.resolve_api_url(url);
        let resp = self
            .send_with_retry(&target_url, |auth_header| {
                Ok(self
                    .http
                    .get(&target_url)
                    .header(AUTHORIZATION, auth_header)
                    .header(ACCEPT, "application/json"))
            })
            .await?;
        decode_json_response(resp, &target_url).await
    }

    pub(crate) async fn post_json<B: Serialize, T: DeserializeOwned>(
        &self,
        url: &str,
        body: &B,
    ) -> Result<T> {
        self.post_json_with_retry(url, body, RetryStatuses::RateLimit)
            .await
    }

    pub(crate) async fn post_json_once<B: Serialize, T: DeserializeOwned>(
        &self,
        url: &str,
        body: &B,
    ) -> Result<T> {
        self.post_json_with_retry(url, body, RetryStatuses::None)
            .await
    }

    pub(crate) async fn post_query_json<B: Serialize, T: DeserializeOwned>(
        &self,
        url: &str,
        body: &B,
    ) -> Result<T> {
        self.post_json_with_retry(url, body, RetryStatuses::Transient)
            .await
    }

    async fn post_json_with_retry<B: Serialize, T: DeserializeOwned>(
        &self,
        url: &str,
        body: &B,
        retry_statuses: RetryStatuses,
    ) -> Result<T> {
        let target_url = self.resolve_api_url(url);
        let resp = self
            .send_with_retry_policy(
                &target_url,
                |auth_header| {
                    Ok(self
                        .http
                        .post(&target_url)
                        .header(AUTHORIZATION, auth_header)
                        .header(ACCEPT, "application/json")
                        .json(body))
                },
                retry_statuses,
            )
            .await?;
        decode_json_response(resp, &target_url).await
    }

    pub(crate) async fn post_json_empty<B: Serialize>(&self, url: &str, body: &B) -> Result<()> {
        let target_url = self.resolve_api_url(url);
        let _ = self
            .send_with_retry_policy(
                &target_url,
                |auth_header| {
                    Ok(self
                        .http
                        .post(&target_url)
                        .header(AUTHORIZATION, auth_header)
                        .header(ACCEPT, "application/json")
                        .json(body))
                },
                RetryStatuses::RateLimit,
            )
            .await?;
        Ok(())
    }

    pub(crate) async fn put_json<B: Serialize, T: DeserializeOwned>(
        &self,
        url: &str,
        body: &B,
    ) -> Result<T> {
        let target_url = self.resolve_api_url(url);
        // Writes retry only 429: a 502/503/504 may already have applied the change.
        let resp = self
            .send_with_retry_policy(
                &target_url,
                |auth_header| {
                    Ok(self
                        .http
                        .put(&target_url)
                        .header(AUTHORIZATION, auth_header)
                        .header(ACCEPT, "application/json")
                        .json(body))
                },
                RetryStatuses::RateLimit,
            )
            .await?;
        decode_json_response(resp, &target_url).await
    }

    pub(crate) async fn put_json_empty<B: Serialize>(&self, url: &str, body: &B) -> Result<()> {
        let target_url = self.resolve_api_url(url);
        let _ = self
            .send_with_retry_policy(
                &target_url,
                |auth_header| {
                    Ok(self
                        .http
                        .put(&target_url)
                        .header(AUTHORIZATION, auth_header)
                        .header(ACCEPT, "application/json")
                        .json(body))
                },
                RetryStatuses::RateLimit,
            )
            .await?;
        Ok(())
    }

    pub(crate) async fn delete_req(&self, url: &str) -> Result<()> {
        let target_url = self.resolve_api_url(url);
        let _ = self
            .send_with_retry_policy(
                &target_url,
                |auth_header| {
                    Ok(self
                        .http
                        .delete(&target_url)
                        .header(AUTHORIZATION, auth_header)
                        .header(ACCEPT, "application/json"))
                },
                RetryStatuses::RateLimit,
            )
            .await?;
        Ok(())
    }

    pub(crate) async fn put_without_body(&self, url: &str) -> Result<()> {
        let target_url = self.resolve_api_url(url);
        self.send_with_retry_policy(
            &target_url,
            |auth_header| {
                Ok(self
                    .http
                    .put(&target_url)
                    .header(AUTHORIZATION, auth_header)
                    .header(ACCEPT, "application/json"))
            },
            RetryStatuses::RateLimit,
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn post_multipart(
        &self,
        url: &str,
        field_name: &str,
        file_name: &str,
        mime_type: &str,
        bytes: Vec<u8>,
        extra_text: Option<(&str, &str)>,
    ) -> Result<Value> {
        let target_url = self.resolve_api_url(url);
        let resp = self
            .send_with_retry_policy(
                &target_url,
                |auth_header| {
                    let part = Part::bytes(bytes.clone())
                        .file_name(file_name.to_string())
                        .mime_str(mime_type)
                        .unwrap_or_else(|_| {
                            Part::bytes(bytes.clone()).file_name(file_name.to_string())
                        });
                    let mut form = Form::new().part(field_name.to_string(), part);
                    if let Some((name, value)) = extra_text {
                        form = form.text(name.to_owned(), value.to_owned());
                    }
                    Ok(self
                        .http
                        .post(&target_url)
                        .header(AUTHORIZATION, auth_header)
                        .header(ACCEPT, "application/json")
                        .header("X-Atlassian-Token", "no-check")
                        .multipart(form))
                },
                RetryStatuses::RateLimit,
            )
            .await?;
        decode_json_response(resp, &target_url).await
    }

    /// Fetches binary bytes while preserving `Authorization` on same-origin redirects
    /// and stripping it on cross-origin redirects (e.g., signed Atlassian Media / S3 CDN URLs).
    pub(crate) async fn get_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let target_url = self.resolve_api_url(url);
        // Hop 0 picks the credential by target; cross-origin hops never receive it (below).
        let auth = self.auth_for_url(&target_url);
        let (mut auth_header, mut oauth_token) = self.resolve_auth_header(auth).await?;
        let initial_url = Url::parse(&target_url)
            .with_context(|| format!("Invalid attachment URL: {target_url}"))?;
        let no_redirect_client = self.download_http_client()?;

        let mut current_url = initial_url.clone();
        let mut refreshed_on_401 = false;
        for _hop in 0..=MAX_REDIRECT_HOPS {
            let send_auth = is_same_origin(&initial_url, &current_url);
            let resp = loop {
                let res = send_request_with_retry_client(&no_redirect_client, || {
                    let mut req = no_redirect_client
                        .request(Method::GET, current_url.clone())
                        .header(ACCEPT, "*/*");
                    if send_auth {
                        req = req.header(AUTHORIZATION, auth_header.as_str());
                    }
                    Ok(req)
                })
                .await;

                match res {
                    Ok(r) => break r,
                    Err(err) => {
                        let is_401 = err
                            .downcast_ref::<HttpStatusError>()
                            .is_some_and(|e| e.status == StatusCode::UNAUTHORIZED);
                        if is_401 && send_auth && oauth_token.is_some() && !refreshed_on_401 {
                            let refreshed = auth
                                .force_refresh_credentials(
                                    &self.http,
                                    &self.oauth_auth_base,
                                    oauth_token.as_deref(),
                                )
                                .await?;
                            auth_header = refreshed.authorization_header();
                            oauth_token = refreshed.oauth_access_token().map(str::to_string);
                            refreshed_on_401 = true;
                            continue;
                        }
                        return Err(err);
                    }
                }
            };

            let status = resp.status();
            if status.is_redirection() {
                let loc = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| {
                        anyhow!("Redirect response ({status}) is missing Location header")
                    })?;
                current_url = current_url
                    .join(loc)
                    .with_context(|| format!("Failed to resolve redirect URL: {loc}"))?;
                continue;
            }

            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                let message = extract_atlassian_error(status, &body);
                return Err(HttpStatusError {
                    status,
                    message,
                    body,
                }
                .into());
            }

            let bytes = resp
                .bytes()
                .await
                .context("Failed to read attachment response bytes")?;
            return Ok(bytes.to_vec());
        }

        bail!("Attachment download exceeded max redirects ({MAX_REDIRECT_HOPS}): {target_url}")
    }

    /// No-redirect client for attachment downloads, built once per client (it loads the
    /// OS trust store, which is too slow to repeat for every attachment).
    fn download_http_client(&self) -> Result<reqwest::Client> {
        if let Some(client) = self.download_http.get() {
            return Ok(client.clone());
        }
        let client = build_http_client(|builder| {
            builder
                .timeout(Duration::from_secs(60))
                .redirect(reqwest::redirect::Policy::none())
        })
        .context("Failed to initialize download HTTP client")?;
        Ok(self.download_http.get_or_init(|| client).clone())
    }

    async fn resolve_auth_header(&self, auth: &AuthManager) -> Result<(String, Option<String>)> {
        let creds = auth.load_credentials()?.ok_or_else(|| {
            CodedError::not_authenticated(
                "Not signed in. Run `atlassian login` or `confluence login` first.",
            )
        })?;
        match creds {
            StoredCredentials::CloudOAuth { .. } => {
                let fresh = auth
                    .ensure_fresh_credentials(&self.http, &self.oauth_auth_base)
                    .await?;
                let token = fresh.oauth_access_token().map(str::to_string);
                Ok((fresh.authorization_header(), token))
            }
            other => Ok((other.authorization_header(), None)),
        }
    }

    async fn send_with_retry<F>(&self, target_url: &str, build_req: F) -> Result<reqwest::Response>
    where
        F: FnMut(&str) -> Result<reqwest::RequestBuilder>,
    {
        self.send_with_retry_policy(target_url, build_req, RetryStatuses::Transient)
            .await
    }

    /// Sends the request built by "build_req" with the credential that belongs to
    /// "target_url" (the already gateway-resolved URL the request goes to).
    async fn send_with_retry_policy<F>(
        &self,
        target_url: &str,
        mut build_req: F,
        retry_statuses: RetryStatuses,
    ) -> Result<reqwest::Response>
    where
        F: FnMut(&str) -> Result<reqwest::RequestBuilder>,
    {
        let auth = self.auth_for_url(target_url);
        let (mut auth_header, mut oauth_token) = self.resolve_auth_header(auth).await?;
        let mut refreshed_on_401 = false;

        loop {
            let mut attempt = 1usize;
            let result = loop {
                let req = build_req(&auth_header)?;
                let resp = req.send().await.map_err(send_error)?;
                let status = resp.status();

                if status.is_success() {
                    // Every request on this path carries a credential and expects JSON, so
                    // an anonymous 2xx means the credential was not accepted.
                    if let Some(signal) = self.anonymous_signal_for(target_url, &resp) {
                        break Err(Some(self.anonymous_error(target_url, &signal)));
                    }
                    return Ok(resp);
                }
                if status.is_redirection() {
                    return Ok(resp);
                }

                if status == StatusCode::UNAUTHORIZED && oauth_token.is_some() && !refreshed_on_401
                {
                    break Err(None);
                }

                if retry_statuses.allows(status) && attempt < MAX_RETRY_ATTEMPTS {
                    let delay = retry_delay(resp.headers().get(RETRY_AFTER), attempt);
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    attempt += 1;
                    continue;
                }

                let body = resp.text().await.unwrap_or_default();
                let message = extract_atlassian_error(status, &body);
                break Err(Some(anyhow::Error::from(HttpStatusError {
                    status,
                    message,
                    body,
                })));
            };

            match result {
                Ok(resp) => return Ok(resp),
                Err(Some(err)) => return Err(err),
                Err(None) => {
                    let refreshed = auth
                        .force_refresh_credentials(
                            &self.http,
                            &self.oauth_auth_base,
                            oauth_token.as_deref(),
                        )
                        .await
                        .context(
                            "Failed to refresh expired Atlassian OAuth token after HTTP 401",
                        )?;
                    auth_header = refreshed.authorization_header();
                    oauth_token = refreshed.oauth_access_token().map(str::to_string);
                    refreshed_on_401 = true;
                }
            }
        }
    }
}

async fn send_request_with_retry_client<F>(
    _client: &reqwest::Client,
    mut build_req: F,
) -> Result<reqwest::Response>
where
    F: FnMut() -> Result<reqwest::RequestBuilder>,
{
    for attempt in 1..=MAX_RETRY_ATTEMPTS {
        let req = build_req()?;
        let resp = req.send().await.map_err(send_error)?;
        let status = resp.status();

        if status.is_success() || status.is_redirection() {
            return Ok(resp);
        }

        if is_retryable_status(status) && attempt < MAX_RETRY_ATTEMPTS {
            let delay = retry_delay(resp.headers().get(RETRY_AFTER), attempt);
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            continue;
        }

        let body = resp.text().await.unwrap_or_default();
        let message = extract_atlassian_error(status, &body);
        return Err(HttpStatusError {
            status,
            message,
            body,
        }
        .into());
    }

    unreachable!("retry loop always returns on final attempt")
}

#[derive(Clone, Copy)]
enum RetryStatuses {
    None,
    RateLimit,
    Transient,
}

impl RetryStatuses {
    fn allows(self, status: StatusCode) -> bool {
        match self {
            Self::None => false,
            Self::RateLimit => status == StatusCode::TOO_MANY_REQUESTS,
            Self::Transient => is_retryable_status(status),
        }
    }
}

fn is_retryable_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

fn retry_delay(header: Option<&reqwest::header::HeaderValue>, attempt: usize) -> Duration {
    if let Some(val) = header.and_then(|v| v.to_str().ok()) {
        if let Ok(secs) = val.trim().parse::<u64>() {
            return Duration::from_secs(secs.min(MAX_RETRY_AFTER_SECS));
        }
    }
    let base_ms = if cfg!(test) { 20 } else { 300 };
    Duration::from_millis(base_ms * attempt as u64)
}

fn is_same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

async fn decode_json_response<T: DeserializeOwned>(
    resp: reqwest::Response,
    url: &str,
) -> Result<T> {
    let text = resp
        .text()
        .await
        .with_context(|| format!("Failed to read response body: {url}"))?;
    serde_json::from_str::<T>(&text).with_context(|| {
        let preview: String = text.chars().take(240).collect();
        format!("Failed to parse Atlassian JSON response ({url}): {preview}")
    })
}
