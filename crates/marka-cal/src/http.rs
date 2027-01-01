use crate::provider::{ProviderError, Secret};
use std::fmt;
use std::io::ErrorKind;
use std::time::Duration;
use ureq::http::HeaderValue;
use url::Url;
use zeroize::Zeroizing;

const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_BODY: u64 = 8 * 1024 * 1024;

/// A POST if it has a form, otherwise a GET.
#[derive(Clone)]
pub struct Request {
    pub url: String,
    pub bearer: Option<Secret>,
    pub form: Option<Secret>,
}

/// Only the host: paths and queries hold addresses.
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let url = Url::parse(&self.url).ok();
        let host = url.as_ref().and_then(Url::host_str).unwrap_or("?");
        write!(f, "Request({host})")
    }
}

#[derive(Clone)]
pub struct Response {
    pub status: u16,
    pub retry_after: Option<Duration>,
    pub body: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Response({}, {} bytes)", self.status, self.body.len())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpError {
    Offline,
    Failed(&'static str),
}

impl From<HttpError> for ProviderError {
    fn from(e: HttpError) -> Self {
        match e {
            HttpError::Offline => Self::Offline,
            HttpError::Failed(why) => Self::Other(why.into()),
        }
    }
}

/// Any status is a `Response`; errors mean there was none.
pub trait Http: Send + Sync {
    fn send(&self, req: Request) -> Result<Response, HttpError>;
}

pub struct Https(ureq::Agent);

impl Https {
    pub fn new() -> Self {
        Self(agent(
            ureq::Agent::config_builder().https_only(true),
            TIMEOUT,
        ))
    }
}

impl Default for Https {
    fn default() -> Self {
        Self::new()
    }
}

/// Redirects aren't followed at all, so a token can't end up at another host.
fn agent(
    config: ureq::config::ConfigBuilder<ureq::typestate::AgentScope>,
    timeout: Duration,
) -> ureq::Agent {
    config
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .build()
        .new_agent()
}

impl Http for Https {
    fn send(&self, req: Request) -> Result<Response, HttpError> {
        let auth = req.bearer.as_ref().map(bearer).transpose()?;
        let mut reply = match &req.form {
            Some(form) => {
                let mut post = self
                    .0
                    .post(&req.url)
                    .content_type("application/x-www-form-urlencoded");
                if let Some(auth) = auth {
                    post = post.header("Authorization", auth);
                }
                post.send(form.reveal())
            }
            None => {
                let mut get = self.0.get(&req.url);
                if let Some(auth) = auth {
                    get = get.header("Authorization", auth);
                }
                get.call()
            }
        }
        .map_err(failure)?;
        let retry_after = reply
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok()?.trim().parse().ok())
            .map(Duration::from_secs);
        let body = reply
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()
            .map_err(failure)?;
        Ok(Response {
            status: reply.status().as_u16(),
            retry_after,
            body: Zeroizing::new(body),
        })
    }
}

fn bearer(token: &Secret) -> Result<HeaderValue, HttpError> {
    let text = Zeroizing::new(format!("Bearer {}", token.reveal()));
    let mut value =
        HeaderValue::from_str(&text).map_err(|_| HttpError::Failed("unusable token"))?;
    value.set_sensitive(true);
    Ok(value)
}

/// `ureq`'s own text can quote the address, so it isn't passed on.
fn failure(e: ureq::Error) -> HttpError {
    use ureq::Error as E;
    match e {
        // How rustls reports a bad certificate.
        E::Io(e) if e.kind() == ErrorKind::InvalidData => HttpError::Failed("insecure connection"),
        E::Rustls(_) | E::Tls(_) => HttpError::Failed("insecure connection"),
        E::Io(_) | E::Timeout(_) | E::HostNotFound | E::ConnectionFailed => HttpError::Offline,
        E::BodyExceedsLimit(_) => HttpError::Failed("reply too large"),
        _ => HttpError::Failed("request failed"),
    }
}

#[cfg(test)]
pub mod fake {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// Gives the queued replies in order and keeps what was asked.
    #[derive(Default)]
    pub struct Fake {
        replies: Mutex<VecDeque<Result<Response, HttpError>>>,
        pub asked: Mutex<Vec<Request>>,
    }

    impl Fake {
        pub fn new(replies: impl IntoIterator<Item = Result<Response, HttpError>>) -> Self {
            Self {
                replies: Mutex::new(replies.into_iter().collect()),
                ..Self::default()
            }
        }

        pub fn urls(&self) -> Vec<Url> {
            let asked = self.asked.lock().unwrap();
            asked.iter().map(|r| r.url.parse().unwrap()).collect()
        }

        /// The fields of request `n`'s form.
        pub fn form(&self, n: usize) -> Vec<(String, String)> {
            let asked = self.asked.lock().unwrap();
            let form = asked[n].form.as_ref().unwrap().reveal().as_bytes();
            url::form_urlencoded::parse(form).into_owned().collect()
        }
    }

    impl Http for Fake {
        fn send(&self, req: Request) -> Result<Response, HttpError> {
            self.asked.lock().unwrap().push(req);
            let reply = self.replies.lock().unwrap().pop_front();
            reply.expect("an unexpected request")
        }
    }

    pub fn reply(status: u16, body: &str) -> Result<Response, HttpError> {
        Ok(Response {
            status,
            retry_after: None,
            body: Zeroizing::new(body.into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logging::Quiet;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    /// Answers one request with `reply`, then returns what it got.
    fn server(reply: Vec<u8>, stall: Duration) -> (String, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let thread = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0; 1024];
            while !String::from_utf8_lossy(&got).contains("\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
            }
            // The client may hang up before the end.
            let _ = stream.write_all(&reply);
            thread::sleep(stall);
            String::from_utf8(got).unwrap()
        });
        (url, thread)
    }

    fn local(timeout: Duration) -> Https {
        Https(agent(ureq::Agent::config_builder().proxy(None), timeout))
    }

    fn get(url: &str) -> Request {
        Request {
            url: url.into(),
            bearer: Some(Secret::new("t0ken".into())),
            form: None,
        }
    }

    fn http(status: &str, headers: &str, body: &str) -> Vec<u8> {
        let length = body.len();
        format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\n{headers}\r\n{body}").into()
    }

    #[test]
    fn sends_the_token_and_returns_any_status() {
        let (url, server) = server(
            http("429 Too Many", "Retry-After: 7\r\n", "slow"),
            Duration::ZERO,
        );
        let reply = local(TIMEOUT).send(get(&format!("{url}/a?b=c"))).unwrap();
        assert_eq!((reply.status, reply.body.as_slice()), (429, &b"slow"[..]));
        assert_eq!(reply.retry_after, Some(Duration::from_secs(7)));
        let got = server.join().unwrap();
        assert!(got.starts_with("GET /a?b=c HTTP/1.1\r\n"), "{got}");
        assert!(
            got.to_lowercase()
                .contains("\r\nauthorization: bearer t0ken\r\n")
        );
    }

    #[test]
    fn a_form_is_posted() {
        let (url, server) = server(http("200 OK", "", "{}"), Duration::from_millis(50));
        let form = Some(Secret::new("a=b".into()));
        let req = Request {
            bearer: None,
            form,
            ..get(&url)
        };
        assert_eq!(local(TIMEOUT).send(req).unwrap().status, 200);
        let got = server.join().unwrap().to_lowercase();
        assert!(got.starts_with("post / http/1.1\r\n"), "{got}");
        assert!(got.contains("content-type: application/x-www-form-urlencoded"));
        assert!(!got.contains("authorization"));
    }

    #[test]
    fn redirects_are_not_followed() {
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        other.set_nonblocking(true).unwrap();
        let to = format!("Location: http://{}/\r\n", other.local_addr().unwrap());
        let (url, server) = server(http("302 Found", &to, ""), Duration::ZERO);
        assert_eq!(local(TIMEOUT).send(get(&url)).unwrap().status, 302);
        server.join().unwrap();
        assert!(other.accept().is_err());
    }

    #[test]
    fn a_stalled_body_counts_as_offline() {
        let (url, server) = server(
            b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhalf".into(),
            Duration::from_secs(2),
        );
        let start = Instant::now();
        let result = local(Duration::from_millis(200)).send(get(&url));
        assert_eq!(result.unwrap_err(), HttpError::Offline);
        assert!(start.elapsed() < Duration::from_secs(1));
        server.join().unwrap();
    }

    #[test]
    fn a_refused_connection_is_offline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let result = local(TIMEOUT).send(get(&url));
        assert_eq!(result.unwrap_err(), HttpError::Offline);
    }

    #[test]
    fn a_huge_body_is_cut_off() {
        let body = "x".repeat(MAX_BODY as usize + 1);
        let (url, server) = server(http("200 OK", "", &body), Duration::ZERO);
        let result = local(TIMEOUT).send(get(&url));
        assert_eq!(result.unwrap_err(), HttpError::Failed("reply too large"));
        server.join().unwrap();
    }

    #[test]
    fn plain_http_is_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let result = Https::new().send(get(&url));
        assert_eq!(result.unwrap_err(), HttpError::Failed("request failed"));
        assert!(listener.accept().is_err());
    }

    /// The only test that may set the process's logger.
    #[test]
    fn trace_logs_hold_no_tokens_or_addresses() {
        #[derive(Clone, Default)]
        struct Captured(Arc<Mutex<Vec<u8>>>);
        impl Write for Captured {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().write(bytes)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let captured = Captured::default();
        let logger = env_logger::Builder::new()
            .parse_filters("trace,ureq::run=trace,ureq_proto::util=trace")
            .target(env_logger::Target::Pipe(Box::new(captured.clone())))
            .build();
        log::set_boxed_logger(Box::new(Quiet(logger))).unwrap();
        log::set_max_level(log::LevelFilter::Trace);

        let (url, server) = server(http("200 OK", "", "b0dy"), Duration::from_millis(50));
        let request = Request {
            bearer: Some(Secret::new("b3arer-t0ken".into())),
            form: Some(Secret::new("code=c0de".into())),
            url: format!("{url}/ana@example.com"),
        };
        local(TIMEOUT).send(request).unwrap();
        server.join().unwrap();
        let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        assert!(text.contains("DEBUG ureq"), "{text}");
        // `ureq_proto` writes 16 characters to a line.
        for part in ["b3ar", "c0de", "b0dy", "ana@"] {
            assert!(!text.contains(part), "{part} in {text}");
        }
    }
}
