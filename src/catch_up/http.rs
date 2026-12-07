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

/// The most of an answer that is read.
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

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
    // A summary answer is a few kilobytes; anything past the limit is not
    // read, and the cut answer then reads as incomplete.
    let mut response = response;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| classify(&e))? {
        let room = MAX_RESPONSE_BYTES.saturating_sub(body.len());
        body.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if body.len() >= MAX_RESPONSE_BYTES {
            break;
        }
    }
    Ok(HttpResponse { status, body })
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

    /// A tiny server on this computer: answers each connection with `reply`
    /// (or never answers when it is `None`) and counts the connections.
    fn local_server(
        reply: Option<&'static str>,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/v1/messages", listener.local_addr().unwrap());
        let count = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = std::sync::Arc::clone(&count);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                seen.fetch_add(1, Ordering::SeqCst);
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer);
                match reply {
                    Some(reply) => {
                        let _ = stream.write_all(reply.as_bytes());
                    }
                    // Hold the connection open without a word.
                    None => std::thread::sleep(Duration::from_secs(5)),
                }
            }
        });
        (address, count)
    }

    fn local_request(url: String) -> HttpRequest {
        HttpRequest {
            method: "POST".into(),
            url,
            headers: vec![("content-type".into(), "application/json".into())],
            body: b"{}".to_vec(),
        }
    }

    /// A redirect is never followed; the 302 comes back as the answer
    /// (a failure for the summarizer) after exactly one request.
    #[test]
    fn a_redirect_is_never_followed() {
        let (url, count) = local_server(Some(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ));
        let response = ReqwestTransport::new(Duration::from_secs(5))
            .send(local_request(url))
            .unwrap();
        assert_eq!(response.status, 302);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// A service that never answers ends as "took too long", not a hang.
    #[test]
    fn a_silent_service_times_out() {
        let (url, _) = local_server(None);
        let started = std::time::Instant::now();
        let result = ReqwestTransport::new(Duration::from_millis(300)).send(local_request(url));
        assert_eq!(result.unwrap_err(), TransportError::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(4));
    }
}
