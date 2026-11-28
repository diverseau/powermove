//! The system HTTP stack for extension `fetch` and Store downloads. Starting a
//! request only enqueues it; a worker polls or waits, AppKit never does.
//!
//! The host process has no sandbox, so a Store extension's fetch is held to the
//! shipped connect policy (HTTPS only) and may not reach this Mac or its network.
//! Trusted extensions and agents keep full freedom. A hostname is resolved and
//! checked at the request and at every redirect; a name that changes its answer
//! between that check and NSURLSession's own lookup is not caught.
use pm_runtime_v8::{Cancellation, Error, FetchRequest, FetchResponse, HostRequest, Result};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use url::{Host, Url};

const MAX_REDIRECTS: usize = 8;

/// Who a request is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reach {
    /// Trusted code and the app's own downloads.
    Open,
    /// Confined code: public HTTPS hosts only, also across redirects.
    Public,
    /// `assets.importUrl`, as the shipped app downloads media: public HTTPS
    /// only, across at most five redirects, without credentials.
    Media,
    /// The app's reads of one service (the Store): that origin only, at the
    /// request and before every redirect hop, so a foreign hop is never
    /// contacted and a scheme downgrade is refused.
    Origin(&'static str),
}
/// Media downloads follow at most this many redirects.
const MEDIA_REDIRECTS: usize = 5;

fn local_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (64..128).contains(&b))
        || (a == 198 && (b == 18 || b == 19))
}
fn local_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || first & 0xfe00 == 0xfc00
        || first & 0xffc0 == 0xfe80
        || first & 0xffc0 == 0xfec0
        || ip.to_ipv4_mapped().is_some_and(local_v4)
}
fn local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => local_v4(ip),
        IpAddr::V6(ip) => local_v6(ip),
    }
}
/// Worker-only: a hostname is looked up here.
fn admit(url: &str, reach: Reach) -> Result<()> {
    if reach == Reach::Open {
        return Ok(());
    }
    if let Reach::Origin(origin) = reach {
        let origin = Url::parse(origin).map_err(|_| Error::Invalid("origin"))?;
        return match Url::parse(url) {
            Ok(url) if url.origin() == origin.origin() => Ok(()),
            _ => Err(Error::Host(format!(
                "A request to {} was sent elsewhere",
                origin.origin().ascii_serialization()
            ))),
        };
    }
    let refused = || Error::Host(format!("Extensions cannot reach {url}"));
    let parsed = Url::parse(url).map_err(|_| Error::Invalid("request URL"))?;
    if parsed.scheme() != "https" {
        return Err(refused());
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    match parsed.host().ok_or_else(refused)? {
        Host::Ipv4(ip) if local_v4(ip) => Err(refused()),
        Host::Ipv6(ip) if local_v6(ip) => Err(refused()),
        Host::Ipv4(_) | Host::Ipv6(_) => Ok(()),
        Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            if name == "localhost" || name.ends_with(".localhost") || name.ends_with(".local") {
                return Err(refused());
            }
            let found = (name.as_str(), port).to_socket_addrs();
            // An unresolvable name fails in NSURLSession with its own message.
            if found.is_ok_and(|mut found| found.any(|address| local(address.ip()))) {
                return Err(refused());
            }
            Ok(())
        }
    }
}

/// Credentials set for one origin never follow a redirect to another.
fn same_origin(a: &str, b: &str) -> bool {
    match (Url::parse(a), Url::parse(b)) {
        (Ok(a), Ok(b)) => a.origin() == b.origin(),
        _ => false,
    }
}

type Slot = Arc<Mutex<Option<Result<FetchResponse>>>>;

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use block2::DynBlock;
    use objc2::{
        AnyThread, DefinedClass, define_class, msg_send,
        rc::Retained,
        runtime::{AnyObject, NSObject, ProtocolObject},
    };
    use objc2_foundation::{
        NSData, NSError, NSHTTPURLResponse, NSMutableCopying, NSMutableURLRequest,
        NSObjectProtocol, NSOperationQueue, NSString, NSTimeInterval, NSURL, NSURLRequest,
        NSURLResponse, NSURLSession, NSURLSessionConfiguration, NSURLSessionDataDelegate,
        NSURLSessionDataTask, NSURLSessionDelegate, NSURLSessionResponseDisposition,
        NSURLSessionTask, NSURLSessionTaskDelegate,
    };

    pub struct Task(Retained<NSURLSessionDataTask>);
    // SAFETY: NSURLSessionTask is documented thread-safe for resume and cancel.
    unsafe impl Send for Task {}
    impl Task {
        pub fn cancel(&self) {
            self.0.cancel();
        }
    }

    struct Delivery {
        limit: usize,
        reach: Reach,
        body: Mutex<Vec<u8>>,
        /// Why the task was cancelled from in here, ahead of its generic error.
        failure: Mutex<Option<Error>>,
        redirects: Mutex<usize>,
        fallback: String,
        result: Slot,
        /// Streamed requests: the status, then body bytes as they arrive.
        chunks: Option<std::sync::mpsc::Sender<Streamed>>,
        streamed: Mutex<usize>,
    }
    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "PMCompatFetchDelegate"]
        #[ivars = Delivery]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}
        unsafe impl NSURLSessionDelegate for Delegate {}
        unsafe impl NSURLSessionTaskDelegate for Delegate {
            #[unsafe(method(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:))]
            unsafe fn redirected(
                &self,
                _: &NSURLSession,
                task: &NSURLSessionTask,
                _: &NSHTTPURLResponse,
                request: &NSURLRequest,
                done: &DynBlock<dyn Fn(*mut NSURLRequest)>,
            ) {
                let next = request.URL().and_then(|url| url.absoluteString());
                let next = next.map(|url| url.to_string()).unwrap_or_default();
                let delivery = self.ivars();
                let mut count = delivery.redirects.lock().unwrap();
                *count += 1;
                let limit = if delivery.reach == Reach::Media {
                    MEDIA_REDIRECTS
                } else {
                    MAX_REDIRECTS
                };
                let allowed = if *count > limit {
                    Err(Error::Host("Too many redirects".into()))
                } else {
                    admit(&next, delivery.reach)
                };
                drop(count);
                if let Err(error) = allowed {
                    *delivery.failure.lock().unwrap() = Some(error);
                    task.cancel();
                    done.call((std::ptr::null_mut(),));
                    return;
                }
                let previous = task
                    .currentRequest()
                    .and_then(|r| r.URL())
                    .and_then(|url| url.absoluteString())
                    .map(|url| url.to_string())
                    .unwrap_or_default();
                let next_request = request.mutableCopy();
                if !same_origin(&previous, &next) {
                    for name in ["Authorization", "Cookie", "Proxy-Authorization"] {
                        next_request.setValue_forHTTPHeaderField(None, &NSString::from_str(name));
                    }
                }
                done.call((Retained::as_ptr(&next_request) as *mut NSURLRequest,));
            }

            #[unsafe(method(URLSession:task:didCompleteWithError:))]
            fn completed(
                &self,
                session: &NSURLSession,
                task: &NSURLSessionTask,
                error: Option<&NSError>,
            ) {
                let delivery = self.ivars();
                let outcome = match (delivery.failure.lock().unwrap().take(), error) {
                    (Some(failure), _) => Err(failure),
                    (None, Some(error)) => {
                        Err(Error::Host(error.localizedDescription().to_string()))
                    }
                    (None, None) => {
                        let body = std::mem::take(&mut *delivery.body.lock().unwrap());
                        let response = task.response();
                        Ok(response_of(response.as_deref(), &delivery.fallback, body))
                    }
                };
                *delivery.result.lock().unwrap() = Some(outcome);
                session.finishTasksAndInvalidate();
            }
        }
        unsafe impl NSURLSessionDataDelegate for Delegate {
            #[unsafe(method(URLSession:dataTask:didReceiveResponse:completionHandler:))]
            unsafe fn responded(
                &self,
                _: &NSURLSession,
                task: &NSURLSessionDataTask,
                response: &NSURLResponse,
                done: &DynBlock<dyn Fn(NSURLSessionResponseDisposition)>,
            ) {
                // A declared size over the limit stops before any body arrives.
                let delivery = self.ivars();
                if let Some(chunks) = &delivery.chunks {
                    let object: &AnyObject = response.as_ref();
                    let status = object
                        .downcast_ref::<NSHTTPURLResponse>()
                        .map_or(200, |http| http.statusCode() as u16);
                    let _ = chunks.send(Streamed::Status(status));
                }
                if response.expectedContentLength() > delivery.limit as i64 {
                    *delivery.failure.lock().unwrap() = Some(Error::Quota("response bytes"));
                    task.cancel();
                    done.call((NSURLSessionResponseDisposition::Cancel,));
                } else {
                    done.call((NSURLSessionResponseDisposition::Allow,));
                }
            }

            #[unsafe(method(URLSession:dataTask:didReceiveData:))]
            fn received(&self, _: &NSURLSession, task: &NSURLSessionDataTask, data: &NSData) {
                let delivery = self.ivars();
                let mut body = delivery.body.lock().unwrap();
                let mut streamed = delivery.streamed.lock().unwrap();
                *streamed = streamed.saturating_add(data.len());
                if body.len().saturating_add(data.len()) > delivery.limit
                    || *streamed > delivery.limit
                {
                    body.clear();
                    *delivery.failure.lock().unwrap() = Some(Error::Quota("response bytes"));
                    task.cancel();
                } else if let Some(chunks) = &delivery.chunks {
                    // Counted against the limit, never kept.
                    let _ = chunks.send(Streamed::Data(data.to_vec()));
                } else {
                    body.extend_from_slice(&data.to_vec());
                }
            }
        }
    );

    fn response_of(
        response: Option<&NSURLResponse>,
        fallback: &str,
        body: Vec<u8>,
    ) -> FetchResponse {
        let http = response.and_then(|r| {
            let object: &AnyObject = r.as_ref();
            object.downcast_ref::<NSHTTPURLResponse>()
        });
        let Some(http) = http else {
            return FetchResponse {
                status: 200,
                url: fallback.to_owned(),
                headers: vec![],
                body,
            };
        };
        let fields = http.allHeaderFields();
        let mut headers = vec![];
        for key in fields.allKeys() {
            if let Some(value) = fields.objectForKey(&*key) {
                let name = key.downcast_ref::<NSString>().map(|s| s.to_string());
                let value = value.downcast_ref::<NSString>().map(|s| s.to_string());
                if let (Some(name), Some(value)) = (name, value) {
                    headers.push((name, value));
                }
            }
        }
        FetchResponse {
            status: http.statusCode() as u16,
            url: http
                .URL()
                .and_then(|u| u.absoluteString())
                .map_or(fallback.to_owned(), |u| u.to_string()),
            headers,
            body,
        }
    }

    /// One session per request: ephemeral, with nowhere to keep or find cookies,
    /// cached bodies or credentials. It is invalidated when its task completes.
    pub fn start(
        input: &FetchRequest,
        reach: Reach,
        result: Slot,
        chunks: Option<std::sync::mpsc::Sender<Streamed>>,
    ) -> Result<Task> {
        let url = NSURL::URLWithString(&NSString::from_str(&input.url))
            .ok_or(Error::Invalid("request URL"))?;
        let request = NSMutableURLRequest::requestWithURL(&url);
        request.setHTTPMethod(&NSString::from_str(&input.method));
        let timeout = input
            .deadline
            .saturating_duration_since(std::time::Instant::now());
        request.setTimeoutInterval(timeout.as_secs_f64() as NSTimeInterval);
        for (name, value) in &input.headers {
            request.setValue_forHTTPHeaderField(
                Some(&NSString::from_str(value)),
                &NSString::from_str(name),
            );
        }
        if !input.body.is_empty() {
            request.setHTTPBody(Some(&NSData::with_bytes(&input.body)));
        }
        let configuration = NSURLSessionConfiguration::ephemeralSessionConfiguration();
        configuration.setHTTPCookieStorage(None);
        configuration.setURLCredentialStorage(None);
        configuration.setURLCache(None);
        configuration.setHTTPShouldSetCookies(false);
        let delegate: Retained<Delegate> = {
            let this = Delegate::alloc().set_ivars(Delivery {
                limit: input.max_response_bytes,
                reach,
                body: Mutex::default(),
                failure: Mutex::default(),
                redirects: Mutex::default(),
                fallback: input.url.clone(),
                result,
                chunks,
                streamed: Mutex::default(),
            });
            // SAFETY: NSObject's designated initializer on a freshly allocated object.
            unsafe { msg_send![super(this), init] }
        };
        // SAFETY: the session retains its delegate until invalidated, and Delegate
        // only touches its own locked state, from the session's serial queue.
        let session = unsafe {
            NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
                &configuration,
                Some(ProtocolObject::from_ref(&*delegate)),
                None::<&NSOperationQueue>,
            )
        };
        let task = session.dataTaskWithRequest(&request);
        task.resume();
        Ok(Task(task))
    }
}

/// WinHTTP, the system stack, run synchronously on the request's own thread.
/// Redirects, cookies and authentication are off in WinHTTP and redirects are
/// followed here, so every hop passes `admit` before it is contacted.
#[cfg(windows)]
mod system {
    use super::*;
    use std::ffi::c_void;
    use windows::{
        Win32::Networking::WinHttp::{
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
            WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_DISABLE_AUTHENTICATION, WINHTTP_DISABLE_COOKIES,
            WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
            WINHTTP_OPTION_DECOMPRESSION, WINHTTP_OPTION_DISABLE_FEATURE,
            WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
            WINHTTP_QUERY_RAW_HEADERS_CRLF, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
            WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
            WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
            WinHttpSetOption, WinHttpSetTimeouts,
        },
        core::{HSTRING, PCWSTR},
    };
    /// gzip | deflate, as NSURLSession decodes them.
    const DECOMPRESS_ALL: u32 = 3;

    /// The request handle in flight, closed by whichever side lets it go
    /// first: closing it from `cancel` aborts a blocked WinHTTP call.
    #[derive(Default)]
    struct Live {
        cancelled: bool,
        request: Option<usize>,
    }
    pub struct Task(Arc<Mutex<Live>>);
    impl Task {
        pub fn cancel(&self) {
            let mut live = self.0.lock().unwrap();
            live.cancelled = true;
            if let Some(request) = live.request.take() {
                // SAFETY: taken from `live`, so the worker no longer closes it.
                unsafe {
                    let _ = WinHttpCloseHandle(request as *mut c_void);
                }
            }
        }
    }

    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: a handle this module opened and still owns.
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }
    fn host_error() -> Error {
        Error::Host(std::io::Error::last_os_error().to_string())
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// One session per request: nowhere to keep cookies, cached bodies or
    /// credentials. The task runs on its own thread until it settles `result`.
    pub fn start(
        input: &FetchRequest,
        reach: Reach,
        result: Slot,
        chunks: Option<std::sync::mpsc::Sender<Streamed>>,
    ) -> Result<Task> {
        Url::parse(&input.url).map_err(|_| Error::Invalid("request URL"))?;
        let live = Arc::new(Mutex::new(Live::default()));
        let task = Task(live.clone());
        let input = FetchRequest {
            url: input.url.clone(),
            method: input.method.clone(),
            headers: input.headers.clone(),
            body: input.body.clone(),
            max_response_bytes: input.max_response_bytes,
            deadline: input.deadline,
        };
        std::thread::Builder::new()
            .name("pm-compat-fetch".into())
            .spawn(move || {
                let outcome = run(input, reach, &live, chunks.as_ref());
                let outcome = if live.lock().unwrap().cancelled {
                    outcome.and(Err(Error::Host("cancelled".into())))
                } else {
                    outcome
                };
                *result.lock().unwrap() = Some(outcome);
            })
            .map_err(|e| Error::Host(e.to_string()))?;
        Ok(task)
    }

    fn run(
        mut input: FetchRequest,
        reach: Reach,
        live: &Mutex<Live>,
        chunks: Option<&std::sync::mpsc::Sender<Streamed>>,
    ) -> Result<FetchResponse> {
        // SAFETY: plain WinHTTP calls over handles this function owns; the
        // request handle is shared with `Task::cancel` only through `live`.
        unsafe {
            let session = Handle(WinHttpOpen(
                &HSTRING::from("Powermove"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ));
            if session.0.is_null() {
                return Err(host_error());
            }
            let limit = if reach == Reach::Media {
                MEDIA_REDIRECTS
            } else {
                MAX_REDIRECTS
            };
            let mut redirects = 0;
            loop {
                let remaining = input
                    .deadline
                    .saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    return Err(Error::Host("Request timed out".into()));
                }
                let ms = remaining.as_millis().min(i32::MAX as u128) as i32;
                WinHttpSetTimeouts(session.0, ms, ms, ms, ms).map_err(|_| host_error())?;

                let url = Url::parse(&input.url).map_err(|_| Error::Invalid("request URL"))?;
                let secure = match url.scheme() {
                    "https" => true,
                    "http" => false,
                    _ => return Err(Error::Invalid("request URL")),
                };
                let host = url.host_str().ok_or(Error::Invalid("request URL"))?;
                let host = host.trim_start_matches('[').trim_end_matches(']');
                let port = url.port_or_known_default().unwrap_or(443);
                let connect = Handle(WinHttpConnect(session.0, &HSTRING::from(host), port, 0));
                if connect.0.is_null() {
                    return Err(host_error());
                }
                let mut object = url.path().to_owned();
                if let Some(query) = url.query() {
                    object.push('?');
                    object.push_str(query);
                }
                let request = WinHttpOpenRequest(
                    connect.0,
                    &HSTRING::from(input.method.as_str()),
                    &HSTRING::from(object.as_str()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    if secure {
                        WINHTTP_FLAG_SECURE
                    } else {
                        WINHTTP_OPEN_REQUEST_FLAGS(0)
                    },
                );
                if request.is_null() {
                    return Err(host_error());
                }
                {
                    let mut shared = live.lock().unwrap();
                    if shared.cancelled {
                        let _ = WinHttpCloseHandle(request);
                        return Err(Error::Host("cancelled".into()));
                    }
                    shared.request = Some(request as usize);
                }
                let step = exchange(request, &input, chunks);
                // Let the handle go unless `cancel` already closed it.
                if let Some(request) = live.lock().unwrap().request.take() {
                    let _ = WinHttpCloseHandle(request as *mut c_void);
                }
                match step? {
                    Step::Done(response) => return Ok(response),
                    Step::Redirect(status, location) => {
                        let next = url
                            .join(&location)
                            .map_err(|_| Error::Host("A redirect without a valid location".into()))?
                            .to_string();
                        redirects += 1;
                        if redirects > limit {
                            return Err(Error::Host("Too many redirects".into()));
                        }
                        admit(&next, reach)?;
                        if !same_origin(&input.url, &next) {
                            input.headers.retain(|(name, _)| {
                                !["authorization", "cookie", "proxy-authorization"]
                                    .contains(&name.to_ascii_lowercase().as_str())
                            });
                        }
                        // As browsers and NSURLSession: 303, and a POST's 301/302,
                        // continue as a GET without the body.
                        if status == 303
                            || (matches!(status, 301 | 302) && input.method == "POST")
                        {
                            if input.method != "HEAD" {
                                input.method = "GET".into();
                            }
                            input.body.clear();
                            input.headers.retain(|(name, _)| {
                                !name.eq_ignore_ascii_case("content-type")
                                    && !name.eq_ignore_ascii_case("content-length")
                            });
                        }
                        input.url = next;
                    }
                }
            }
        }
    }

    enum Step {
        Done(FetchResponse),
        Redirect(u16, String),
    }

    /// Sends `input` on `request` and reads its answer, or the redirect it names.
    unsafe fn exchange(
        request: *mut c_void,
        input: &FetchRequest,
        chunks: Option<&std::sync::mpsc::Sender<Streamed>>,
    ) -> Result<Step> {
        // SAFETY: `request` is open for this call (or closed by `cancel`, which
        // only makes the next call fail).
        unsafe {
            let disable = WINHTTP_DISABLE_COOKIES
                | WINHTTP_DISABLE_REDIRECTS
                | WINHTTP_DISABLE_AUTHENTICATION;
            WinHttpSetOption(
                Some(request),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&disable.to_ne_bytes()),
            )
            .map_err(|_| host_error())?;
            // Older systems lack decompression; bodies then arrive as sent.
            let _ = WinHttpSetOption(
                Some(request),
                WINHTTP_OPTION_DECOMPRESSION,
                Some(&DECOMPRESS_ALL.to_ne_bytes()),
            );
            if !input.headers.is_empty() {
                let mut lines = String::new();
                for (name, value) in &input.headers {
                    if name.contains(['\r', '\n', ':']) || value.contains(['\r', '\n']) {
                        return Err(Error::Invalid("request header"));
                    }
                    lines.push_str(name);
                    lines.push_str(": ");
                    lines.push_str(value);
                    lines.push_str("\r\n");
                }
                WinHttpAddRequestHeaders(
                    request,
                    &wide(&lines),
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                )
                .map_err(|_| host_error())?;
            }
            let body = (!input.body.is_empty()).then(|| input.body.as_ptr() as *const c_void);
            let length = input.body.len() as u32;
            WinHttpSendRequest(request, None, body, length, length, 0)
                .map_err(|_| host_error())?;
            WinHttpReceiveResponse(request, std::ptr::null_mut()).map_err(|_| host_error())?;

            let status = number(request, WINHTTP_QUERY_STATUS_CODE).unwrap_or(200) as u16;
            let headers = headers(request);
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let location = headers
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("location"))
                    .map(|(_, value)| value.clone());
                if let Some(location) = location {
                    return Ok(Step::Redirect(status, location));
                }
            }
            if let Some(chunks) = chunks {
                let _ = chunks.send(Streamed::Status(status));
            }
            // A declared size over the limit stops before any body arrives.
            if number(request, WINHTTP_QUERY_CONTENT_LENGTH)
                .is_some_and(|length| length as usize > input.max_response_bytes)
            {
                return Err(Error::Quota("response bytes"));
            }
            let mut body = vec![];
            let mut streamed = 0usize;
            let mut buffer = vec![0u8; 64 * 1024];
            loop {
                let mut read = 0u32;
                WinHttpReadData(
                    request,
                    buffer.as_mut_ptr() as *mut c_void,
                    buffer.len() as u32,
                    &mut read,
                )
                .map_err(|_| host_error())?;
                if read == 0 {
                    break;
                }
                let data = &buffer[..read as usize];
                streamed = streamed.saturating_add(data.len());
                if streamed > input.max_response_bytes {
                    return Err(Error::Quota("response bytes"));
                }
                match chunks {
                    // Counted against the limit, never kept.
                    Some(chunks) => {
                        let _ = chunks.send(Streamed::Data(data.to_vec()));
                    }
                    None => body.extend_from_slice(data),
                }
            }
            Ok(Step::Done(FetchResponse {
                status,
                url: input.url.clone(),
                headers,
                body,
            }))
        }
    }

    unsafe fn number(request: *mut c_void, query: u32) -> Option<u32> {
        let mut value = 0u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: a u32 out-buffer of the size given.
        unsafe {
            WinHttpQueryHeaders(
                request,
                query | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut value as *mut u32 as *mut c_void),
                &mut size,
                std::ptr::null_mut(),
            )
        }
        .ok()
        .map(|()| value)
    }

    /// The response's header fields, after its status line.
    unsafe fn headers(request: *mut c_void) -> Vec<(String, String)> {
        let mut size = 0u32;
        // SAFETY: the first call only measures; the second fills a buffer of
        // the measured size.
        let raw = unsafe {
            let _ = WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_RAW_HEADERS_CRLF,
                PCWSTR::null(),
                None,
                &mut size,
                std::ptr::null_mut(),
            );
            let mut buffer = vec![0u16; size as usize / 2 + 1];
            if WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_RAW_HEADERS_CRLF,
                PCWSTR::null(),
                Some(buffer.as_mut_ptr() as *mut c_void),
                &mut size,
                std::ptr::null_mut(),
            )
            .is_err()
            {
                return vec![];
            }
            String::from_utf16_lossy(&buffer[..size as usize / 2])
        };
        raw.split("\r\n")
            .skip(1)
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                Some((name.trim().to_owned(), value.trim().to_owned()))
            })
            .collect()
    }
}

struct Http {
    result: Slot,
    task: Arc<Mutex<Option<system::Task>>>,
    cancelled: Arc<AtomicBool>,
}
impl HostRequest for Http {
    fn poll(&mut self) -> Option<Result<FetchResponse>> {
        self.result.lock().unwrap().take()
    }
    fn cancel(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(task) = &*self.task.lock().unwrap() {
            task.cancel();
        }
    }
}

/// Starts `request` and returns at once. The body stops at the caller's limit
/// while it arrives; it is never buffered past it.
pub fn fetch(request: FetchRequest, reach: Reach, _: Cancellation) -> Result<Box<dyn HostRequest>> {
    begin(request, reach, None)
}
/// What a streamed request delivers before it completes.
#[derive(Debug)]
pub enum Streamed {
    Status(u16),
    Data(Vec<u8>),
}
/// Starts `request`, sending its status and then its body bytes to `chunks`
/// as they arrive (nothing is buffered); polling settles it with an empty body.
pub fn stream(
    request: FetchRequest,
    reach: Reach,
    chunks: std::sync::mpsc::Sender<Streamed>,
) -> Result<Box<dyn HostRequest>> {
    begin(request, reach, Some(chunks))
}
fn begin(
    request: FetchRequest,
    reach: Reach,
    chunks: Option<std::sync::mpsc::Sender<Streamed>>,
) -> Result<Box<dyn HostRequest>> {
    let http = Http {
        result: Arc::default(),
        task: Arc::default(),
        cancelled: Arc::default(),
    };
    let (result, task, cancelled) = (
        http.result.clone(),
        http.task.clone(),
        http.cancelled.clone(),
    );
    // Name resolution blocks, and the caller may be serving other requests.
    std::thread::spawn(move || {
        let started = admit(&request.url, reach)
            .and_then(|()| system::start(&request, reach, result.clone(), chunks));
        match started {
            Ok(started) => {
                let mut slot = task.lock().unwrap();
                if cancelled.load(Ordering::Acquire) {
                    started.cancel();
                }
                *slot = Some(started);
            }
            Err(error) => *result.lock().unwrap() = Some(Err(error)),
        }
    });
    Ok(Box::new(http))
}

/// Worker-only: the whole response, or the first failure.
pub fn get(url: &str, max_bytes: usize, seconds: u64) -> Result<FetchResponse> {
    request(url, max_bytes, seconds, Reach::Open)
}
/// Worker-only: a read that may not leave `origin`, even by redirect.
pub fn get_within(
    origin: &'static str,
    url: &str,
    max_bytes: usize,
    seconds: u64,
) -> Result<FetchResponse> {
    request(url, max_bytes, seconds, Reach::Origin(origin))
}
/// Worker-only: `assets.importUrl`'s download (`Reach::Media`).
pub fn download(url: &str, max_bytes: usize, seconds: u64) -> Result<FetchResponse> {
    request(url, max_bytes, seconds, Reach::Media)
}
fn request(url: &str, max_bytes: usize, seconds: u64, reach: Reach) -> Result<FetchResponse> {
    send(
        FetchRequest {
            url: url.to_owned(),
            method: "GET".into(),
            headers: vec![],
            body: vec![],
            max_response_bytes: max_bytes,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(seconds),
        },
        reach,
    )
}
/// Worker-only: any method, headers and body, waited for until its deadline.
pub fn send(request: FetchRequest, reach: Reach) -> Result<FetchResponse> {
    let deadline = request.deadline;
    let mut request = fetch(request, reach, Cancellation::default())?;
    loop {
        if let Some(result) = request.poll() {
            return result;
        }
        if std::time::Instant::now() >= deadline {
            request.cancel();
            return Err(Error::Host("Request timed out".into()));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    fn serve(replies: Vec<Vec<u8>>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut seen = vec![];
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buffer = [0; 2048];
                let read = stream.read(&mut buffer).unwrap_or(0);
                seen.push(String::from_utf8_lossy(&buffer[..read]).into_owned());
                let _ = stream.write_all(&reply);
            }
            seen
        });
        (port, server)
    }
    #[test]
    fn the_system_stack_returns_status_headers_and_body_and_enforces_the_limit() {
        let reply = b"HTTP/1.1 201 Created\r\nX-Synthetic: yes\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_vec();
        let (port, server) = serve(vec![reply.clone(), reply]);
        let url = format!("http://127.0.0.1:{port}/synthetic");
        let reply = get(&url, 1024, 10).unwrap();
        assert_eq!((reply.status, &reply.body[..]), (201, &b"hello"[..]));
        assert!(
            reply
                .headers
                .iter()
                .any(|(k, v)| k == "X-Synthetic" && v == "yes")
        );
        assert!(matches!(
            get(&url, 2, 10),
            Err(Error::Quota("response bytes"))
        ));
        server.join().unwrap();
    }
    #[test]
    fn a_body_without_a_declared_size_stops_at_the_limit_while_it_arrives() {
        let mut reply =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
        for _ in 0..64 {
            reply.extend_from_slice(b"1000\r\n");
            reply.extend_from_slice(&[b'x'; 4096]);
            reply.extend_from_slice(b"\r\n");
        }
        reply.extend_from_slice(b"0\r\n\r\n");
        let (port, server) = serve(vec![reply]);
        let url = format!("http://127.0.0.1:{port}/chunked");
        assert!(matches!(
            get(&url, 8192, 10),
            Err(Error::Quota("response bytes"))
        ));
        server.join().unwrap();
    }
    #[test]
    fn a_redirect_drops_credentials_across_origins() {
        let (target, target_server) = serve(vec![
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        ]);
        let redirect = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target}/end\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (port, server) = serve(vec![redirect.into_bytes()]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut request = fetch(
            FetchRequest {
                url: format!("http://127.0.0.1:{port}/start"),
                method: "GET".into(),
                headers: vec![("Authorization".into(), "Bearer synthetic".into())],
                body: vec![],
                max_response_bytes: 1024,
                deadline,
            },
            Reach::Open,
            Cancellation::default(),
        )
        .unwrap();
        let reply = loop {
            if let Some(result) = request.poll() {
                break result.unwrap();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(reply.body, b"ok");
        assert!(server.join().unwrap()[0].contains("Bearer synthetic"));
        assert!(!target_server.join().unwrap()[0].contains("Bearer synthetic"));
    }
    fn leak(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
    }
    #[test]
    fn origin_reads_follow_redirects_only_within_the_origin() {
        // A hop to another origin is refused before it is contacted.
        let (foreign, foreign_server) = serve(vec![]);
        let redirect = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{foreign}/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (port, server) = serve(vec![redirect.into_bytes()]);
        let origin = leak(format!("http://127.0.0.1:{port}"));
        let refused = get_within(origin, &format!("{origin}/v1/store/a"), 1024, 10);
        assert!(
            matches!(&refused, Err(Error::Host(m)) if m.contains("sent elsewhere")),
            "{refused:?}"
        );
        server.join().unwrap();
        drop(foreign_server);
        // A chain that stays on the origin is followed.
        let (port, server) = serve(vec![
            b"HTTP/1.1 302 Found\r\nLocation: /v1/store/b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        ]);
        let origin = leak(format!("http://127.0.0.1:{port}"));
        let reply = get_within(origin, &format!("{origin}/v1/store/a"), 1024, 10).unwrap();
        assert_eq!(reply.body, b"ok");
        server.join().unwrap();
        // A start elsewhere, or the same host on another scheme or port, is refused.
        let store = "https://store.example";
        for url in [
            "http://store.example/v1/store/a",
            "https://store.example:8443/v1/store/a",
            "https://other.example/v1/store/a",
            "https://store.example.evil/v1/store/a",
        ] {
            assert!(admit(url, Reach::Origin(store)).is_err(), "{url}");
        }
        assert!(admit("https://store.example/v1/store/a", Reach::Origin(store)).is_ok());
    }
    #[test]
    fn confined_requests_stay_on_public_https() {
        for url in [
            "http://example.com/",
            "file:///etc/hosts",
            "https://localhost/",
            "https://printer.local/",
            "https://127.0.0.1:8443/",
            "https://[::1]/",
            "https://[::ffff:10.0.0.1]/",
            "https://10.0.0.1/",
            "https://172.16.0.1/",
            "https://192.168.1.1/",
            "https://169.254.169.254/latest/meta-data",
            "https://100.64.0.1/",
            "https://[fd00::1]/",
            "https://[fe80::1]/",
        ] {
            assert!(admit(url, Reach::Public).is_err(), "{url}");
        }
        assert!(admit("https://93.184.216.34/", Reach::Public).is_ok());
        assert!(admit("http://127.0.0.1/", Reach::Open).is_ok());
    }
}
