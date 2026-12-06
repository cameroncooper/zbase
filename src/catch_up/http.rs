//! The one way Catch me up talks to the network. Requests carry the key in a
//! header, so nothing here ever prints headers or bodies.
use std::fmt;
use std::time::Duration;

#[derive(Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

const KEY_HEADER: &str = "x-api-key";

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers: Vec<(&str, &str)> = self
            .headers
            .iter()
            .map(|(name, value)| {
                if name.eq_ignore_ascii_case(KEY_HEADER) {
                    (name.as_str(), "<redacted>")
                } else {
                    (name.as_str(), value.as_str())
                }
            })
            .collect();
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &headers)
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// A response's body may hold a summary, so `Debug` shows only its length.
#[derive(Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("body_len", &self.body.len())
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportError {
    Unreachable,
    TimedOut,
}

pub trait HttpTransport: Send + Sync {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError>;
}

pub struct ReqwestTransport {
    timeout: Duration,
}

impl ReqwestTransport {
    pub fn new(timeout: Duration) -> Self {
        Self { timeout }
    }
}

fn classify(error: &reqwest::Error) -> TransportError {
    if error.is_timeout() {
        TransportError::TimedOut
    } else {
        TransportError::Unreachable
    }
}

async fn send_async(
    request: HttpRequest,
    timeout: Duration,
) -> Result<HttpResponse, TransportError> {
    use reqwest::header::{HeaderName, HeaderValue};

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(timeout)
        .build()
        .map_err(|_| TransportError::Unreachable)?;
    let method = reqwest::Method::from_bytes(request.method.as_bytes())
        .map_err(|_| TransportError::Unreachable)?;
    let mut builder = client.request(method, &request.url);
    for (name, value) in &request.headers {
        let header_name =
            HeaderName::from_bytes(name.as_bytes()).map_err(|_| TransportError::Unreachable)?;
        let mut header_value =
            HeaderValue::from_str(value).map_err(|_| TransportError::Unreachable)?;
        if name.eq_ignore_ascii_case(KEY_HEADER) {
            header_value.set_sensitive(true);
        }
        builder = builder.header(header_name, header_value);
    }
    let response = builder
        .body(request.body)
        .send()
        .await
        .map_err(|e| classify(&e))?;
    let status = response.status().as_u16();
    tracing::debug!(status, "catch_up.http.response");
    let body = response.bytes().await.map_err(|e| classify(&e))?;
    Ok(HttpResponse {
        status,
        body: body.to_vec(),
    })
}

impl HttpTransport for ReqwestTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|_| TransportError::Unreachable)?;
        runtime.block_on(send_async(request, self.timeout))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(headers: Vec<(&str, &str)>) -> HttpRequest {
        HttpRequest {
            method: "POST".into(),
            url: "https://example.test/x".into(),
            headers: headers
                .into_iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect(),
            body: b"secret message body".to_vec(),
        }
    }

    #[test]
    fn debug_redacts_the_key_header() {
        let shown = format!(
            "{:?}",
            request(vec![
                ("X-Api-Key", "sk-fictional-0000"),
                ("content-type", "application/json"),
            ])
        );
        assert!(!shown.contains("sk-fictional"));
        assert!(shown.contains("<redacted>"));
        assert!(shown.contains("application/json"));
    }

    #[test]
    fn debug_shows_other_headers_normally() {
        let shown = format!("{:?}", request(vec![("anthropic-version", "2026-10-21")]));
        assert!(shown.contains("anthropic-version"));
        assert!(shown.contains("2026-10-21"));
        assert!(!shown.contains("<redacted>"));
    }

    #[test]
    fn debug_never_shows_the_body() {
        let shown = format!("{:?}", request(vec![]));
        assert!(!shown.contains("secret message body"));
        assert!(shown.contains("body_len: 19"));
    }

    #[test]
    fn response_debug_never_shows_the_body() {
        let response = HttpResponse {
            status: 200,
            body: b"a summary nobody may log".to_vec(),
        };
        let shown = format!("{response:?}");
        assert!(!shown.contains("summary"));
        assert_eq!(shown, "HttpResponse { status: 200, body_len: 24 }");
    }
}
