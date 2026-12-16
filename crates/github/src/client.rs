use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue, LINK};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{GithubError, TokenSource};

const API_URL: &str = "https://api.github.com";
/// Safety net for runaway pagination (GitHub caps PR files at 3000 = 30 pages).
const MAX_PAGES: usize = 30;

/// Authenticated GitHub API client. Cheap to clone (shares the connection pool).
#[derive(Debug, Clone)]
pub struct GithubClient {
    http: reqwest::Client,
    base_url: String,
}

impl GithubClient {
    /// Resolve a token from `source` and build a client for api.github.com.
    pub async fn connect(source: &dyn TokenSource) -> Result<Self, GithubError> {
        let token = source
            .token()
            .await
            .ok_or_else(|| GithubError::NoCredentials(source.describe()))?;
        Self::with_token(&token, API_URL)
    }

    pub fn with_token(token: &str, base_url: impl Into<String>) -> Result<Self, GithubError> {
        let mut auth = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| GithubError::NoCredentials("token contains invalid characters".into()))?;
        auth.set_sensitive(true);

        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, auth);
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/vnd.github+json"),
        );
        headers.insert(
            "X-GitHub-Api-Version",
            HeaderValue::from_static("2022-11-28"),
        );

        let http = reqwest::Client::builder()
            .user_agent(concat!("revu/", env!("CARGO_PKG_VERSION")))
            .default_headers(headers)
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
        })
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, GithubError> {
        let response = self.send(self.http.get(self.url(path))).await?;
        decode(response).await
    }

    /// GET every page of a list endpoint, following `Link: rel="next"`.
    pub async fn get_all<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>, GithubError> {
        let separator = if path.contains('?') { '&' } else { '?' };
        let mut next = Some(self.url(&format!("{path}{separator}per_page=100")));
        let mut items = Vec::new();
        for _ in 0..MAX_PAGES {
            let Some(url) = next.take() else { break };
            let response = self.send(self.http.get(url)).await?;
            next = next_page(response.headers());
            items.extend(decode::<Vec<T>>(response).await?);
        }
        Ok(items)
    }

    pub async fn post<B, T>(&self, path: &str, body: &B) -> Result<T, GithubError>
    where
        B: Serialize + ?Sized,
        T: DeserializeOwned,
    {
        let response = self.send(self.http.post(self.url(path)).json(body)).await?;
        decode(response).await
    }

    /// Run a GraphQL query. Partial results (data + errors) are accepted and
    /// the errors logged; a response without data is an error.
    pub async fn graphql<T: DeserializeOwned>(
        &self,
        query: &str,
        variables: serde_json::Value,
    ) -> Result<T, GithubError> {
        #[derive(serde::Deserialize)]
        struct Envelope<T> {
            data: Option<T>,
            #[serde(default)]
            errors: Vec<GraphQlError>,
        }
        #[derive(serde::Deserialize)]
        struct GraphQlError {
            message: String,
        }

        let body = serde_json::json!({ "query": query, "variables": variables });
        let envelope: Envelope<T> = self.post("/graphql", &body).await?;
        let messages = || {
            envelope
                .errors
                .iter()
                .map(|e| e.message.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        };
        if !envelope.errors.is_empty() {
            tracing::warn!(errors = %messages(), "GraphQL returned errors");
        }
        match envelope.data {
            Some(data) => Ok(data),
            None => Err(GithubError::GraphQl(messages())),
        }
    }

    fn url(&self, path: &str) -> String {
        if path.starts_with("http") {
            path.to_owned()
        } else {
            format!("{}{path}", self.base_url)
        }
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response, GithubError> {
        let response = request.send().await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let rate_limited = response
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|v| v.as_bytes() == b"0");
        let url = response.url().path().to_owned();
        let message = error_message(&response.text().await.unwrap_or_default());
        tracing::warn!(%status, %url, %message, "GitHub request failed");
        Err(match status {
            StatusCode::UNAUTHORIZED => GithubError::Unauthorized,
            StatusCode::TOO_MANY_REQUESTS => GithubError::RateLimited,
            StatusCode::FORBIDDEN if rate_limited => GithubError::RateLimited,
            StatusCode::NOT_FOUND => GithubError::NotFound(url),
            StatusCode::FORBIDDEN | StatusCode::UNPROCESSABLE_ENTITY => {
                GithubError::Rejected(message)
            }
            other => GithubError::Http {
                status: other.as_u16(),
                message,
            },
        })
    }
}

async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, GithubError> {
    let bytes = response.bytes().await?;
    serde_json::from_slice(&bytes).map_err(|e| GithubError::Decode(e.to_string()))
}

/// Extract a readable message from a GitHub error body:
/// `{"message": "...", "errors": ["..." | {"message": "..."}]}`.
fn error_message(body: &str) -> String {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else {
        return body.chars().take(200).collect();
    };
    let mut parts: Vec<String> = json["message"]
        .as_str()
        .map(str::to_owned)
        .into_iter()
        .collect();
    if let Some(errors) = json["errors"].as_array() {
        parts.extend(errors.iter().filter_map(|e| {
            e.as_str()
                .or_else(|| e["message"].as_str())
                .map(str::to_owned)
        }));
    }
    parts.join(": ")
}

fn next_page(headers: &HeaderMap) -> Option<String> {
    parse_next_link(headers.get(LINK)?.to_str().ok()?)
}

fn parse_next_link(link: &str) -> Option<String> {
    link.split(',').find_map(|part| {
        let (url, rel) = part.split_once(';')?;
        rel.contains("rel=\"next\"").then(|| {
            url.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_owned()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_next_link() {
        let header = r#"<https://api.github.com/x?page=2>; rel="next", <https://api.github.com/x?page=5>; rel="last""#;
        assert_eq!(
            parse_next_link(header).as_deref(),
            Some("https://api.github.com/x?page=2")
        );
        assert_eq!(parse_next_link(r#"<https://a/x?page=1>; rel="prev""#), None);
    }

    #[test]
    fn extracts_error_messages() {
        let body = r#"{"message":"Unprocessable Entity","errors":["Can not approve your own pull request"]}"#;
        assert_eq!(
            error_message(body),
            "Unprocessable Entity: Can not approve your own pull request"
        );
        let body = r#"{"message":"Validation Failed","errors":[{"message":"line must be part of the diff"}]}"#;
        assert_eq!(
            error_message(body),
            "Validation Failed: line must be part of the diff"
        );
    }
}
