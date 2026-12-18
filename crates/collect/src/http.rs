//! A minimal HTTPS GET over WinHTTP, for the unofficial collectors only.
//!
//! - HTTPS only (port 443, TLS by the OS), the host is a `&'static str`
//!   so that it can only come from the source code;
//! - redirects are refused (a 3xx status is returned as it is), cookies and
//!   automatic authentication are off;
//! - one request per call, no retry;
//! - resolve / connect / send / receive timeouts and a response size cap;
//! - the caller gets the status, the body and a small allow-list of
//!   rate-limit headers. Request headers (which carry the token) and the
//!   response are never logged and never put in an error.

use crate::proc::Children;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use burndeck_core::model::FetchError;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_DISABLE_AUTHENTICATION,
    WINHTTP_DISABLE_COOKIES, WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_RAW_HEADERS_CRLF, WINHTTP_QUERY_STATUS_CODE,
};

/// Overall request deadline, also used as the per-phase timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default response size cap. Usage documents are a few kilobytes.
pub const DEFAULT_MAX_BODY: usize = 1024 * 1024;

/// Response headers a caller may see: exact names ...
const ALLOWED_HEADERS: &[&str] = &[
    "content-type",
    "retry-after",
    "x-should-retry",
    "cf-mitigated",
];
/// ... and name prefixes. Everything else (cookies, request ids, server
/// details) is dropped before the response leaves this module.
const ALLOWED_HEADER_PREFIXES: &[&str] = &["x-ratelimit-", "ratelimit-", "anthropic-ratelimit-"];

// WinHTTP error codes (winhttp.h), as the low word of the HRESULT.
const ERROR_WINHTTP_TIMEOUT: u32 = 12002;
const ERROR_WINHTTP_NAME_NOT_RESOLVED: u32 = 12007;
const ERROR_WINHTTP_CANNOT_CONNECT: u32 = 12029;
const ERROR_WINHTTP_CONNECTION_ERROR: u32 = 12030;
const ERROR_WINHTTP_SECURE_FAILURE: u32 = 12175;

/// One GET request.
#[derive(Clone)]
pub struct Request {
    host: &'static str,
    path: String,
    headers: Vec<(String, String)>,
    user_agent: String,
    timeout: Duration,
    max_body: usize,
}

impl Request {
    /// `GET https://<host><path>`. `host` is a bare host name written in the
    /// source; `path` starts with `/` and may carry a fixed query string.
    pub fn get(host: &'static str, path: &str) -> Self {
        Request {
            host,
            path: path.into(),
            headers: Vec::new(),
            user_agent: default_user_agent(crate::CLIENT_NAME),
            timeout: DEFAULT_TIMEOUT,
            max_body: DEFAULT_MAX_BODY,
        }
    }

    /// Add a request header. The value may be a secret: it is handed to
    /// WinHTTP and never stored or reported anywhere else.
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = user_agent.into();
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn max_body(mut self, bytes: usize) -> Self {
        self.max_body = bytes;
        self
    }

    /// Send the request once. See the module documentation.
    pub fn send(&self) -> Result<Response, HttpError> {
        self.send_in(&Children::default())
    }

    pub fn send_in(&self, group: &Children) -> Result<Response, HttpError> {
        let request = self.clone();
        bounded(group, self.timeout, move |deadline, group| {
            send(&request, deadline, group)
        })
    }
}

/// A neutral `User-Agent`: `<client>/<version> (Windows; x86_64)`.
pub fn default_user_agent(client_name: &str) -> String {
    format!(
        "{client_name}/{} (Windows; {})",
        crate::CLIENT_VERSION,
        std::env::consts::ARCH
    )
}

/// What came back.
#[derive(Clone)]
pub struct Response {
    pub status: u16,
    /// The body, at most the request's size cap.
    pub body: Vec<u8>,
    /// Allow-listed response headers, names in lowercase, in arrival order.
    pub headers: Vec<(String, String)>,
}

impl core::fmt::Debug for Response {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // The body may hold identities: only its size is ever printed.
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("body_len", &self.body.len())
            .field("headers", &self.headers.len())
            .finish()
    }
}

impl Response {
    /// An allow-listed header by name (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// `Retry-After` when it is a plain number of seconds.
    pub fn retry_after_secs(&self) -> Option<u64> {
        self.header("retry-after")?.trim().parse().ok()
    }

    pub fn is_json(&self) -> bool {
        self.header("content-type")
            .is_some_and(|v| v.to_ascii_lowercase().contains("json"))
    }

    /// The body as JSON.
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// Why no response was obtained. Carries no text from the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpError {
    /// Host or path is not acceptable (programming error).
    BadRequest,
    Timeout,
    /// DNS failure.
    Resolve,
    /// TCP connect failed or the connection broke.
    Connect,
    /// Certificate or TLS failure.
    Tls,
    /// The response is larger than the cap.
    TooLarge,
    /// Any other WinHTTP failure, with its error code.
    Other(u32),
}

impl HttpError {
    /// A network-class fetch error with a fixed phrase.
    pub fn to_fetch_error(self) -> FetchError {
        match self {
            HttpError::BadRequest => FetchError::unknown("request not acceptable"),
            HttpError::Timeout => FetchError::network("request timed out"),
            HttpError::Resolve => FetchError::network("host name not resolved"),
            HttpError::Connect => FetchError::network("connection failed"),
            HttpError::Tls => FetchError::network("TLS failure"),
            HttpError::TooLarge => FetchError::parse("response too large"),
            HttpError::Other(code) => FetchError::network(format!("WinHTTP error {code}")),
        }
    }
}

impl core::fmt::Display for HttpError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for HttpError {}

impl From<windows::core::Error> for HttpError {
    fn from(error: windows::core::Error) -> Self {
        // HRESULT_FROM_WIN32: the Win32 code is the low 16 bits.
        match (error.code().0 as u32) & 0xffff {
            ERROR_WINHTTP_TIMEOUT => HttpError::Timeout,
            ERROR_WINHTTP_NAME_NOT_RESOLVED => HttpError::Resolve,
            ERROR_WINHTTP_CANNOT_CONNECT | ERROR_WINHTTP_CONNECTION_ERROR => HttpError::Connect,
            ERROR_WINHTTP_SECURE_FAILURE => HttpError::Tls,
            code => HttpError::Other(code),
        }
    }
}

/// An owned WinHTTP handle.
struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Handle, HttpError> {
        if raw.is_null() {
            Err(HttpError::from(windows::core::Error::from_win32()))
        } else {
            Ok(Handle(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed exactly once.
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.contains('.')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn valid_path(path: &str) -> bool {
    path.starts_with('/') && !path.starts_with("//") && path.bytes().all(|b| b.is_ascii_graphic())
}

fn valid_header(name: &str, value: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && !value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

// A synchronous WinHTTP call can stall inside a single phase. Its thread
// owns all buffers and handles until the OS returns. The caller never joins
// it on shutdown, and it may not begin another phase after cancellation.
fn check(deadline: Instant, group: &Children) -> Result<(), HttpError> {
    if group.cancelled() || Instant::now() >= deadline {
        Err(HttpError::Timeout)
    } else {
        Ok(())
    }
}

fn bounded<T: Send + 'static>(
    group: &Children,
    timeout: Duration,
    operation: impl FnOnce(Instant, &Children) -> Result<T, HttpError> + Send + 'static,
) -> Result<T, HttpError> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or(HttpError::BadRequest)?;
    check(deadline, group)?;
    let owned = group.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .spawn(move || {
            let _ = tx.send(operation(deadline, &owned));
        })
        .map_err(|_| HttpError::Connect)?;
    loop {
        check(deadline, group)?;
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        match rx.recv_timeout(wait) {
            Ok(result) => {
                check(deadline, group)?;
                return result;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err(HttpError::Connect),
            Err(_) => {}
        }
    }
}

fn send(request: &Request, deadline: Instant, group: &Children) -> Result<Response, HttpError> {
    check(deadline, group)?;
    if !valid_host(request.host) || !valid_path(&request.path) {
        return Err(HttpError::BadRequest);
    }
    if request.headers.iter().any(|(n, v)| !valid_header(n, v)) {
        return Err(HttpError::BadRequest);
    }
    let millis = i32::try_from(request.timeout.as_millis())
        .unwrap_or(i32::MAX)
        .max(1);

    // SAFETY: every pointer handed to WinHTTP outlives the call it is used
    // in; handles are owned by `Handle` and closed on every path.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            &HSTRING::from(request.user_agent.as_str()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, millis, millis, millis, millis)?;

        let connection = Handle::new(WinHttpConnect(
            session.0,
            &HSTRING::from(request.host),
            443,
            0,
        ))?;
        let handle = Handle::new(WinHttpOpenRequest(
            connection.0,
            &HSTRING::from("GET"),
            &HSTRING::from(request.path.as_str()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;

        // No redirects (the token must not follow one), no cookies, no
        // automatic credentials.
        let features =
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        WinHttpSetOption(
            Some(handle.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&features.to_ne_bytes()),
        )?;
        WinHttpSetOption(
            Some(handle.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
        )?;

        for (name, value) in &request.headers {
            // Built straight into the wide buffer, so that no second copy
            // of a secret value is left behind in a temporary string.
            let mut line: Vec<u16> = name
                .encode_utf16()
                .chain(": ".encode_utf16())
                .chain(value.encode_utf16())
                .collect();
            let added = WinHttpAddRequestHeaders(
                handle.0,
                &line,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
            // The line may hold the token: wipe our copy before going on.
            line.fill(0);
            added?;
        }

        check(deadline, group)?;
        WinHttpSendRequest(handle.0, None, None, 0, 0, 0)?;
        check(deadline, group)?;
        WinHttpReceiveResponse(handle.0, std::ptr::null_mut())?;

        let status = query_status(&handle)?;
        let headers = allowed_headers(&query_raw_headers(&handle));
        // The status alone establishes a rate limit. A large or stalled
        // error body must not turn it into a generic transport error.
        let body = if status == 429 {
            Vec::new()
        } else {
            read_body(&handle, request.max_body, deadline, group)?
        };
        Ok(Response {
            status,
            body,
            headers,
        })
    }
}

unsafe fn query_status(handle: &Handle) -> Result<u16, HttpError> {
    let mut status: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    WinHttpQueryHeaders(
        handle.0,
        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        PCWSTR::null(),
        Some(std::ptr::from_mut(&mut status).cast::<c_void>()),
        &mut size,
        std::ptr::null_mut(),
    )?;
    u16::try_from(status).map_err(|_| HttpError::Other(0))
}

/// All response headers as one CRLF-separated text; empty on failure.
unsafe fn query_raw_headers(handle: &Handle) -> String {
    let mut size: u32 = 0;
    // First call: ask for the size (fails with "insufficient buffer").
    let _ = WinHttpQueryHeaders(
        handle.0,
        WINHTTP_QUERY_RAW_HEADERS_CRLF,
        PCWSTR::null(),
        None,
        &mut size,
        std::ptr::null_mut(),
    );
    if size == 0 || size > 256 * 1024 {
        return String::new();
    }
    let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
    let ok = WinHttpQueryHeaders(
        handle.0,
        WINHTTP_QUERY_RAW_HEADERS_CRLF,
        PCWSTR::null(),
        Some(buffer.as_mut_ptr().cast::<c_void>()),
        &mut size,
        std::ptr::null_mut(),
    )
    .is_ok();
    if !ok {
        return String::new();
    }
    let len = ((size as usize) / 2).min(buffer.len());
    String::from_utf16_lossy(&buffer[..len])
}

/// Keep only the allow-listed headers of a raw header block.
fn allowed_headers(raw: &str) -> Vec<(String, String)> {
    raw.lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .filter(|(name, _)| {
            ALLOWED_HEADERS.contains(&name.as_str())
                || ALLOWED_HEADER_PREFIXES.iter().any(|p| name.starts_with(p))
        })
        .map(|(name, value)| {
            let short: String = value.chars().take(256).collect();
            (name, short)
        })
        .collect()
}

unsafe fn read_body(
    handle: &Handle,
    max_body: usize,
    deadline: Instant,
    group: &Children,
) -> Result<Vec<u8>, HttpError> {
    let mut body = Vec::new();
    loop {
        let mut available: u32 = 0;
        check(deadline, group)?;
        WinHttpQueryDataAvailable(handle.0, &mut available)?;
        if available == 0 {
            return Ok(body);
        }
        if body.len() + available as usize > max_body {
            return Err(HttpError::TooLarge);
        }
        let start = body.len();
        body.resize(start + available as usize, 0);
        let mut read: u32 = 0;
        check(deadline, group)?;
        WinHttpReadData(
            handle.0,
            body[start..].as_mut_ptr().cast::<c_void>(),
            available,
            &mut read,
        )?;
        body.truncate(start + read as usize);
        if read == 0 {
            return Ok(body);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn stalled_transport_obeys_deadline_and_shutdown() {
        for cancel in [false, true] {
            let group = Children::default();
            let started = Instant::now();
            let timeout = if cancel {
                DEFAULT_TIMEOUT
            } else {
                Duration::from_millis(50)
            };
            let (send, recv) = std::sync::mpsc::channel();
            let result = bounded(&group, timeout, move |_, group| {
                if cancel {
                    group.cancel();
                }
                let _ = recv.recv_timeout(Duration::from_secs(3));
                Ok(())
            });
            assert_eq!(result, Err(HttpError::Timeout));
            assert!(started.elapsed() < Duration::from_secs(2));
            let _ = send.send(());
        }
    }

    use super::*;
    use burndeck_core::model::FetchErrorClass;

    #[test]
    fn only_allow_listed_headers_survive() {
        let raw = "HTTP/1.1 429 Too Many Requests\r\n\
                   Content-Type: application/json; charset=utf-8\r\n\
                   Set-Cookie: session=secret-value\r\n\
                   Retry-After: 120\r\n\
                   X-RateLimit-Remaining: 0\r\n\
                   anthropic-ratelimit-unified-reset: 1797940800\r\n\
                   X-Request-Id: abcdef\r\n\
                   Server: cloudflare\r\n\r\n";
        let headers = allowed_headers(raw);
        let names: Vec<&str> = headers.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                "content-type",
                "retry-after",
                "x-ratelimit-remaining",
                "anthropic-ratelimit-unified-reset"
            ]
        );
        let response = Response {
            status: 429,
            body: Vec::new(),
            headers,
        };
        assert_eq!(response.retry_after_secs(), Some(120));
        assert!(response.is_json());
        assert_eq!(response.header("X-RateLimit-Remaining"), Some("0"));
        assert_eq!(response.header("set-cookie"), None);
    }

    #[test]
    fn debug_output_never_shows_the_body() {
        let response = Response {
            status: 200,
            body: b"{\"email\":\"someone@example.com\"}".to_vec(),
            headers: vec![("content-type".into(), "application/json".into())],
        };
        let text = format!("{response:?}");
        assert!(!text.contains("someone"));
        assert!(text.contains("200"));
        assert_eq!(response.json().unwrap()["email"], "someone@example.com");
    }

    #[test]
    fn hosts_paths_and_headers_are_validated_before_any_network_use() {
        assert!(valid_host("chatgpt.com"));
        assert!(!valid_host("localhost"));
        assert!(!valid_host("evil.example/path"));
        assert!(!valid_host("user@host.example"));
        assert!(!valid_host("host.example:8443"));
        assert!(valid_path("/backend-api/wham/usage"));
        assert!(valid_path("/v1/billing?format=credits"));
        assert!(!valid_path("backend-api"));
        assert!(!valid_path("//other.example/x"));
        assert!(!valid_path("/a b"));
        assert!(!valid_path("/a\r\nHost: x"));
        assert!(valid_header("Authorization", "Bearer abc"));
        assert!(!valid_header("X-Bad", "a\r\nInjected: 1"));
        assert!(!valid_header("Bad Name", "v"));

        let bad = Request::get("not a host", "/").send().unwrap_err();
        assert_eq!(bad, HttpError::BadRequest);
        let bad = Request::get("example.com", "/")
            .header("X-A", "line\nbreak")
            .send()
            .unwrap_err();
        assert_eq!(bad, HttpError::BadRequest);
    }

    #[test]
    fn errors_map_to_fixed_phrases() {
        assert_eq!(
            HttpError::Timeout.to_fetch_error().class,
            FetchErrorClass::Network
        );
        assert_eq!(
            HttpError::TooLarge.to_fetch_error().class,
            FetchErrorClass::Parse
        );
        assert_eq!(
            HttpError::Other(12152).to_fetch_error().detail,
            "WinHTTP error 12152"
        );
    }

    #[test]
    fn user_agent_is_neutral() {
        let ua = default_user_agent(crate::CLIENT_NAME);
        assert!(ua.starts_with("usage-widget/"));
        assert!(!ua.to_ascii_lowercase().contains("burndeck"));
    }

    /// Live check of the transport against public hosts. No credentials,
    /// no user data. Run by hand:
    /// `cargo test -p burndeck-collect -- --ignored http_live`
    #[test]
    #[ignore = "network"]
    fn http_live_get_and_redirect_refusal() {
        let ok = Request::get("example.com", "/").send().unwrap();
        assert_eq!(ok.status, 200);
        assert!(!ok.body.is_empty());
        assert!(ok.header("content-type").is_some());

        // A host that answers GET / with a redirect to its www name: the
        // 3xx must be handed back, not followed.
        let moved = Request::get("google.com", "/").send().unwrap();
        assert!(
            (300..400).contains(&moved.status),
            "unexpected status {}",
            moved.status
        );

        // Request headers arrive as written (a public echo service; the
        // value is a constant, not a credential).
        let echoed = Request::get("httpbin.org", "/headers")
            .header("X-Usage-Widget-Test", "header-value-1")
            .header("Accept", "application/json")
            .send()
            .unwrap();
        if echoed.status == 200 {
            let text = String::from_utf8_lossy(&echoed.body).into_owned();
            assert!(text.contains("header-value-1"));
            assert!(text.contains("usage-widget/"), "the User-Agent is ours");
            assert!(echoed.is_json());
        } else {
            println!(
                "echo service answered {}; header check skipped",
                echoed.status
            );
        }

        let tiny = Request::get("example.com", "/").max_body(16).send();
        assert_eq!(tiny.unwrap_err(), HttpError::TooLarge);

        let nowhere = Request::get("no-such-host.invalid", "/")
            .timeout(Duration::from_secs(5))
            .send();
        assert!(matches!(
            nowhere.unwrap_err(),
            HttpError::Resolve | HttpError::Connect | HttpError::Timeout | HttpError::Other(_)
        ));
    }
}
