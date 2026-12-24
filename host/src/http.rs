//! Minimal asynchronous HTTP(S) GET client backed by WinHTTP (Windows
//! built-in, HTTPS through Schannel). No extra crates: the host is a small
//! Rust binary that already links against the system DLLs.
//!
//! `start(url, timeout_ms)` spawns a worker thread and returns a request id.
//! `poll()` drains finished requests; the Lua sandbox calls it once per tick
//! (pump) and invokes the script's callback.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

type Hinternet = *mut c_void;

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        psz_agent_w: *const u16,
        dw_access_type: u32,
        psz_proxy_w: *const u16,
        psz_proxy_bypass_w: *const u16,
        dw_flags: u32,
    ) -> Hinternet;
    fn WinHttpConnect(
        h_session: Hinternet,
        pswz_server_name: *const u16,
        n_server_port: u16,
        dw_reserved: u32,
    ) -> Hinternet;
    fn WinHttpOpenRequest(
        h_connect: Hinternet,
        pwsz_verb: *const u16,
        pwsz_object_name: *const u16,
        pwsz_version: *const u16,
        pwsz_referrer: *const u16,
        ppwsz_accept_types: *const *const u16,
        dw_flags: u32,
    ) -> Hinternet;
    fn WinHttpSendRequest(
        h_request: Hinternet,
        lpsz_headers: *const u16,
        dw_headers_length: u32,
        lp_optional: *const c_void,
        dw_optional_length: u32,
        dw_total_length: u32,
        dw_context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(h_request: Hinternet, lp_reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(
        h_request: Hinternet,
        dw_info_level: u32,
        pwsz_name: *const u16,
        lp_buffer: *mut c_void,
        lpdw_buffer_length: *mut u32,
        lpdw_index: *mut u32,
    ) -> i32;
    fn WinHttpReadData(
        h_request: Hinternet,
        lp_buffer: *mut c_void,
        dw_number_of_bytes_to_read: u32,
        lpdw_number_of_bytes_read: *mut u32,
    ) -> i32;
    fn WinHttpCloseHandle(h_internet: Hinternet) -> i32;
    fn WinHttpSetTimeouts(
        h_internet: Hinternet,
        dw_resolve_timeout: i32,
        dw_connect_timeout: i32,
        dw_send_timeout: i32,
        dw_receive_timeout: i32,
    ) -> i32;
}

const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const WINHTTP_QUERY_LOCATION: u32 = 33;
const INTERNET_DEFAULT_HTTP_PORT: u16 = 80;
const INTERNET_DEFAULT_HTTPS_PORT: u16 = 443;
const MAX_REDIRECTS: usize = 5;
const MAX_BODY: usize = 4 * 1024 * 1024;
const MAX_CONCURRENT: u64 = 12;
const MAX_PENDING: usize = 128;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static INFLIGHT: AtomicU64 = AtomicU64::new(0);
static DONE: OnceLock<Mutex<Vec<Done>>> = OnceLock::new();
static PENDING: OnceLock<Mutex<VecDeque<(u64, u32, String, i32)>>> = OnceLock::new();

fn pending() -> &'static Mutex<VecDeque<(u64, u32, String, i32)>> {
    PENDING.get_or_init(|| Mutex::new(VecDeque::new()))
}

pub struct Done {
    pub id: u64,
    pub owner: u32,
    pub ok: bool,
    pub status: u16,
    pub body: Vec<u8>,
    pub err: String,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Url {
    secure: bool,
    scheme: String,
    authority: String,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(url: &str) -> Result<Url, String> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("only http:// and https:// URLs are supported".into());
    };
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(i) => {
            let (a, p) = rest.split_at(i);
            let p = if p.starts_with('/') {
                p.to_string()
            } else {
                format!("/{}", p)
            };
            (a, p)
        }
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return Err("empty host".into());
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        // IPv6 literal: [::1]:port
        match stripped.find(']') {
            Some(end) => {
                let h = &stripped[..end];
                let tail = &stripped[end + 1..];
                let port = if let Some(p) = tail.strip_prefix(':') {
                    p.parse::<u16>().map_err(|_| "bad port".to_string())?
                } else if secure {
                    INTERNET_DEFAULT_HTTPS_PORT
                } else {
                    INTERNET_DEFAULT_HTTP_PORT
                };
                (h.to_string(), port)
            }
            None => return Err("bad IPv6 host".into()),
        }
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => (
                h.to_string(),
                p.parse::<u16>().map_err(|_| "bad port".to_string())?,
            ),
            _ => (
                authority.to_string(),
                if secure {
                    INTERNET_DEFAULT_HTTPS_PORT
                } else {
                    INTERNET_DEFAULT_HTTP_PORT
                },
            ),
        }
    };
    if host.is_empty() {
        return Err("empty host".into());
    }
    Ok(Url {
        secure,
        scheme: if secure { "https".into() } else { "http".into() },
        authority: authority.to_string(),
        host,
        port,
        path,
    })
}

fn fetch_once(u: &Url, timeout_ms: i32) -> Result<(u16, Option<String>, Vec<u8>), String> {
    unsafe {
        let agent = wide("scx-host/0.1");
        let mut session =
            WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, ptr::null(), ptr::null(), 0);
        if session.is_null() {
            session = WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            );
        }
        if session.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        WinHttpSetTimeouts(session, timeout_ms, timeout_ms, timeout_ms, timeout_ms);

        let host_w = wide(&u.host);
        let conn = WinHttpConnect(session, host_w.as_ptr(), u.port, 0);
        if conn.is_null() {
            WinHttpCloseHandle(session);
            return Err("WinHttpConnect failed".into());
        }
        let verb = wide("GET");
        let path_w = wide(&u.path);
        let flags = if u.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let req = WinHttpOpenRequest(
            conn,
            verb.as_ptr(),
            path_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            flags,
        );
        if req.is_null() {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("WinHttpOpenRequest failed".into());
        }
        // A browser-like User-Agent / Accept-Language avoids consent/empty
        // pages on sites such as YouTube (WinHTTP has no default UA).
        let headers = wide(
            "User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36\r\nAccept-Language: en-US,en;q=0.9\r\nAccept: */*",
        );
        let hdr_len = (headers.len() - 1) as u32;
        let send_ok = WinHttpSendRequest(
            req,
            headers.as_ptr(),
            hdr_len,
            ptr::null(),
            0,
            0,
            0,
        ) != 0
            && WinHttpReceiveResponse(req, ptr::null_mut()) != 0;
        if !send_ok {
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("HTTP request failed (connection/timeout)".into());
        }
        let mut status: u32 = 0;
        let mut slen: u32 = 4;
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut slen,
            ptr::null_mut(),
        );
        let mut location: Option<String> = None;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let mut buf = [0u16; 2048];
            let mut len: u32 = (buf.len() * 2) as u32;
            let q = WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_LOCATION,
                ptr::null(),
                buf.as_mut_ptr() as *mut c_void,
                &mut len,
                ptr::null_mut(),
            );
            if q != 0 {
                let chars = (len / 2) as usize;
                let end = buf[..chars.min(buf.len())]
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(chars.min(buf.len()));
                if end > 0 {
                    location = Some(String::from_utf16_lossy(&buf[..end]));
                }
            }
        }
        let mut body: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let mut read: u32 = 0;
            let ok = WinHttpReadData(
                req,
                chunk.as_mut_ptr() as *mut c_void,
                chunk.len() as u32,
                &mut read,
            );
            if ok == 0 {
                break;
            }
            if read == 0 {
                break;
            }
            if body.len() + read as usize > MAX_BODY {
                WinHttpCloseHandle(req);
                WinHttpCloseHandle(conn);
                WinHttpCloseHandle(session);
                return Err("response body too large".into());
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }
        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);
        Ok((status as u16, location, body))
    }
}

fn resolve_redirect(base: &Url, loc: &str) -> String {
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return loc.to_string();
    }
    if loc.starts_with("//") {
        return format!("{}:{}", base.scheme, loc);
    }
    if loc.starts_with('/') {
        return format!("{}://{}{}", base.scheme, base.authority, loc);
    }
    // Relative path: resolve against the directory of the current path.
    let dir = match base.path.rfind('/') {
        Some(i) => &base.path[..=i],
        None => "/",
    };
    format!("{}://{}{}{}", base.scheme, base.authority, dir, loc)
}

fn get_sync(url: &str, timeout_ms: i32) -> Result<(u16, Vec<u8>), String> {
    let mut current = url.to_string();
    for step in 0..=MAX_REDIRECTS {
        let u = parse_url(&current)?;
        let (status, loc, body) = fetch_once(&u, timeout_ms)?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if step == MAX_REDIRECTS {
                return Err("too many redirects".into());
            }
            let loc = loc.ok_or_else(|| "redirect without Location".to_string())?;
            current = resolve_redirect(&u, loc.trim());
            continue;
        }
        return Ok((status, body));
    }
    Err("too many redirects".into())
}

fn dispatch() {
    loop {
        let job = {
            let mut q = match pending().lock() {
                Ok(q) => q,
                Err(p) => p.into_inner(),
            };
            if q.is_empty() || INFLIGHT.load(Ordering::SeqCst) >= MAX_CONCURRENT {
                None
            } else {
                INFLIGHT.fetch_add(1, Ordering::SeqCst);
                q.pop_front()
            }
        };
        let Some((id, owner, url, timeout)) = job else {
            break;
        };
        std::thread::spawn(move || {
            let d = match get_sync(&url, timeout) {
                Ok((status, body)) => Done {
                    id,
                    owner,
                    ok: (200..400).contains(&status),
                    status,
                    body,
                    err: String::new(),
                },
                Err(e) => Done {
                    id,
                    owner,
                    ok: false,
                    status: 0,
                    body: Vec::new(),
                    err: e,
                },
            };
            if let Ok(mut q) = DONE.get_or_init(|| Mutex::new(Vec::new())).lock() {
                q.push(d);
            }
            INFLIGHT.fetch_sub(1, Ordering::SeqCst);
            dispatch();
        });
    }
}

/// Starts an asynchronous GET request; returns the request id. Requests above
/// the concurrency limit are queued (up to MAX_PENDING) instead of failing.
pub fn start(url: String, timeout_ms: u32, owner: u32) -> Result<u64, String> {
    let timeout = timeout_ms.clamp(1000, 60000) as i32;
    parse_url(&url)?;
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    {
        let mut q = match pending().lock() {
            Ok(q) => q,
            Err(p) => p.into_inner(),
        };
        if q.len() >= MAX_PENDING {
            return Err("HTTP request queue is full".into());
        }
        q.push_back((id, owner, url, timeout));
    }
    dispatch();
    Ok(id)
}

/// Drains finished requests belonging to `owner` (other owners' results stay
/// queued for their own `poll`).
pub fn poll(owner: u32) -> Vec<Done> {
    let mut guard = match DONE.get_or_init(|| Mutex::new(Vec::new())).lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let all = std::mem::take(&mut *guard);
    let mut out = Vec::new();
    for d in all {
        if d.owner == owner {
            out.push(d);
        } else {
            guard.push(d);
        }
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn parse_urls() {
        let u = parse_url("https://example.com/a/b?x=1").unwrap();
        assert!(u.secure && u.host == "example.com" && u.port == 443 && u.path == "/a/b?x=1");
        let u = parse_url("http://example.com:8080").unwrap();
        assert!(!u.secure && u.host == "example.com" && u.port == 8080 && u.path == "/");
        let u = parse_url("http://example.com?q=1").unwrap();
        assert_eq!(u.path, "/?q=1");
        assert!(parse_url("ftp://example.com").is_err());
        assert!(parse_url("not a url").is_err());
        assert!(parse_url("http://").is_err());
    }

    #[test]
    fn http_get_local() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let body = "hello http";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(resp.as_bytes());
        });
        let id = start(format!("http://{}/test", addr), 3000, 1).unwrap();
        let mut done = None;
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(30));
            for d in poll(1) {
                if d.id == id {
                    done = Some(d);
                }
            }
            if done.is_some() {
                break;
            }
        }
        let d = done.expect("http response");
        assert!(d.ok, "err={}", d.err);
        assert_eq!(d.status, 200);
        assert_eq!(d.body, b"hello http");
        let _ = t.join();
    }
}

#[test]
#[ignore]
fn http_probe_youtube() {
    let id = start("https://www.youtube.com/".to_string(), 15000, 999).unwrap();
    let mut done = None;
    for _ in 0..400 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        for d in poll(999) {
            if d.id == id {
                done = Some(d);
            }
        }
        if done.is_some() {
            break;
        }
    }
    let d = done.expect("youtube response");
    println!("status={} ok={} len={} err={}", d.status, d.ok, d.body.len(), d.err);
    let text = String::from_utf8_lossy(&d.body);
    let low = text.to_lowercase();
    println!("has <title>: {} has youtube: {}", low.contains("<title"), low.contains("youtube"));
    assert!(d.ok && d.status == 200, "status {} err {}", d.status, d.err);
}

#[test]
#[ignore]
fn http_probe_youtube_search() {
    let urls = [
        ("search", "https://www.youtube.com/results?search_query=scrap+mechanic"),
        ("trending", "https://www.youtube.com/feed/trending"),
    ];
    for (name, url) in urls {
        let id = start(url.to_string(), 15000, 998).unwrap();
        let mut done = None;
        for _ in 0..400 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            for d in poll(998) {
                if d.id == id {
                    done = Some(d);
                }
            }
            if done.is_some() {
                break;
            }
        }
        let d = done.expect("response");
        println!(
            "{}: status={} ok={} len={} err={} videoRenderer={}",
            name,
            d.status,
            d.ok,
            d.body.len(),
            d.err,
            d.body.windows(15).filter(|w| *w == b"\"videoRenderer\"").count()
        );
        let _ = std::fs::write(format!("C:\\Windows\\Temp\\yt_{}.html", name), &d.body);
    }
}

/// Streams a (possibly large) URL to a file on disk. Follows redirects.
/// Used by the media player to fetch yt-dlp / ffmpeg binaries.
pub fn download_file(url: &str, dest: &std::path::Path) -> Result<u64, String> {
    use std::fs::File;
    use std::io::Write;
    let mut current = url.to_string();
    for step in 0..=MAX_REDIRECTS {
        let u = parse_url(&current)?;
        let (status, loc, written) = fetch_to_file(&u, dest)?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if step == MAX_REDIRECTS {
                return Err("too many redirects".into());
            }
            let loc = loc.ok_or_else(|| "redirect without Location".to_string())?;
            current = resolve_redirect(&u, loc.trim());
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {}", status));
        }
        let _ = File::open(dest);
        return Ok(written);
    }
    Err("too many redirects".into())
}

fn fetch_to_file(
    u: &Url,
    dest: &std::path::Path,
) -> Result<(u16, Option<String>, u64), String> {
    use std::fs::File;
    use std::io::Write;
    unsafe {
        let agent = wide("scx-host/0.1");
        let mut session =
            WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, ptr::null(), ptr::null(), 0);
        if session.is_null() {
            session = WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            );
        }
        if session.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        WinHttpSetTimeouts(session, 20000, 20000, 60000, 60000);
        let host_w = wide(&u.host);
        let conn = WinHttpConnect(session, host_w.as_ptr(), u.port, 0);
        if conn.is_null() {
            WinHttpCloseHandle(session);
            return Err("WinHttpConnect failed".into());
        }
        let verb = wide("GET");
        let path_w = wide(&u.path);
        let flags = if u.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let req = WinHttpOpenRequest(
            conn,
            verb.as_ptr(),
            path_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            flags,
        );
        if req.is_null() {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("WinHttpOpenRequest failed".into());
        }
        let headers = wide(
            "User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36\r\nAccept: */*",
        );
        let hdr_len = (headers.len() - 1) as u32;
        let ok = WinHttpSendRequest(req, headers.as_ptr(), hdr_len, ptr::null(), 0, 0, 0) != 0
            && WinHttpReceiveResponse(req, ptr::null_mut()) != 0;
        if !ok {
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("HTTP request failed".into());
        }
        let mut status: u32 = 0;
        let mut slen: u32 = 4;
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut slen,
            ptr::null_mut(),
        );
        let mut location: Option<String> = None;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let mut buf = [0u16; 2048];
            let mut len: u32 = (buf.len() * 2) as u32;
            if WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_LOCATION,
                ptr::null(),
                buf.as_mut_ptr() as *mut c_void,
                &mut len,
                ptr::null_mut(),
            ) != 0
            {
                let chars = (len / 2) as usize;
                let end = buf[..chars.min(buf.len())]
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(chars.min(buf.len()));
                if end > 0 {
                    location = Some(String::from_utf16_lossy(&buf[..end]));
                }
            }
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Ok((status as u16, location, 0));
        }
        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut file = File::create(dest).map_err(|e| format!("create {}: {}", dest.display(), e))?;
        let mut total: u64 = 0;
        let mut chunk = [0u8; 65536];
        loop {
            let mut read: u32 = 0;
            let r = WinHttpReadData(
                req,
                chunk.as_mut_ptr() as *mut c_void,
                chunk.len() as u32,
                &mut read,
            );
            if r == 0 || read == 0 {
                break;
            }
            file.write_all(&chunk[..read as usize])
                .map_err(|e| format!("write: {}", e))?;
            total += read as u64;
        }
        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);
        Ok((status as u16, None, total))
    }
}
