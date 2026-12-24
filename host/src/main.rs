//! scx-host: external LuaJIT compute host for ScrapComputers (SCX).

mod app;
mod computer;
mod conn;
mod display;
mod fonts;
mod http;
mod media;
mod net;
mod protocol;
mod shell;

use app::App;
use conn::Conn;
use serde_json::Value;
use std::cell::RefCell;
use std::io;
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

/// Lightweight diagnostics log (%TEMP%\scx-host.log); append, low volume.
pub fn hlog(msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::temp_dir().join("scx-host.log"))
    {
        let _ = writeln!(f, "{}", msg);
    }
}

// ---- infinite-loop watchdog ------------------------------------------------
// LuaJIT debug hooks disable the JIT compiler, so instead of hooks we run a
// separate watchdog thread. It tracks how long the current external Lua call
// has been running (pausing the clock while we wait for the game's RPC
// answers via watch_beat()) and hard-exits the host if a script runs away
// (e.g. `while true do end`). The DLL respawns a fresh host and the game-side
// bridge re-registers every computer on the new connection.
static WATCH_START_MS: AtomicU64 = AtomicU64::new(0);
static WATCH_CID: AtomicU32 = AtomicU32::new(0);
static WATCH_FN: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// Computer that was killed by the watchdog right before this host instance
/// was started (see the watchdog thread). Its first `comp_open` after a
/// reconnect is answered with an error so the game shows "script stopped"
/// instead of silently re-running the infinite loop.
pub static KILLED_CID: AtomicU32 = AtomicU32::new(0);
pub static KILLED_FN: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
pub static KILLED_VALID_MS: AtomicU64 = AtomicU64::new(0);

fn watchdog_file() -> std::path::PathBuf {
    std::env::temp_dir().join("scx-watchdog.txt")
}

fn epoch_ms() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}

pub fn epoch_ms_pub() -> u64 {
    epoch_ms()
}

pub fn watch_begin(cid: u32, func: &str) {
    WATCH_CID.store(cid, Ordering::Relaxed);
    if let Ok(mut f) = WATCH_FN.lock() {
        f.clear();
        f.push_str(func);
    }
    WATCH_START_MS.store(epoch_ms().max(1), Ordering::Relaxed);
}

pub fn watch_end() {
    WATCH_START_MS.store(0, Ordering::Relaxed);
}

/// Called while waiting for the game to answer an RPC, so slow game answers
/// do not count as script execution time.
pub fn watch_beat() {
    if WATCH_START_MS.load(Ordering::Relaxed) != 0 {
        WATCH_START_MS.store(epoch_ms().max(1), Ordering::Relaxed);
    }
}

/// Pushes queued media audio chunks (Opus/Ogg pages for the game DLL / Steam
/// P2P) onto the Lua connection as FRAME_AUDIO_NET frames.
fn flush_audio_tx(conn: &Rc<RefCell<Conn>>) -> io::Result<()> {
    let chunks = crate::media::take_net_tx();
    if chunks.is_empty() {
        return Ok(());
    }
    let mut c = conn.borrow_mut();
    for chunk in chunks {
        protocol::write_frame(&mut c.stream, protocol::FRAME_AUDIO_NET, &chunk)?;
    }
    Ok(())
}

fn handle_client(stream: TcpStream) -> io::Result<()> {
    let mut stream = stream;
    // Peek the first frame to tell the Lua bridge connection from the local
    // network-audio connection (client playback: `audio_net_open`).
    stream.set_read_timeout(Some(std::time::Duration::from_millis(500)))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let first = loop {
        match protocol::read_frame(&mut stream) {
            Ok(f) => break f,
            Err(e)
                if (e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::TimedOut)
                    && std::time::Instant::now() < deadline =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    };
    if first.0 == protocol::FRAME_JSON {
        if let Ok(v) = serde_json::from_slice::<Value>(&first.1) {
            if v.get("t").and_then(|x| x.as_str()) == Some("audio_net_open") {
                let _ = stream.set_read_timeout(None);
                return crate::media::net_client_conn(stream, &v);
            }
        }
    }
    let conn = Rc::new(RefCell::new(Conn::new(stream)?));
    conn.borrow_mut().pending.push_back(first);
    let mut app = App::new(conn.clone());
    loop {
        if let Err(_) = flush_audio_tx(&conn) {
            return Ok(());
        }
        let ftype;
        let data;
        {
            let mut c = conn.borrow_mut();
            let frame = if let Some(f) = c.pending.pop_front() {
                Ok(f)
            } else {
                protocol::read_frame(&mut c.stream)
            };
            match frame {
                Ok((ft, payload)) => {
                    ftype = ft;
                    data = payload;
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
        }
        if ftype != protocol::FRAME_JSON {
            continue;
        }
        let msg: Value = match serde_json::from_slice(&data) {
            Ok(v) => v,
            Err(e) => {
                hlog(&format!("bad json len={} err={} head={:?}", data.len(), e, String::from_utf8_lossy(&data[..data.len().min(80)])));
                continue;
            }
        };
        if let Err(e) = app.handle(msg) {
            eprintln!("handle error: {}", e);
            return Ok(());
        }
    }
}

fn game_running() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("tasklist")
            .args(["/NH", "/FI", "IMAGENAME eq ScrapMechanic.exe"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        if let Ok(o) = out {
            let s = String::from_utf8_lossy(&o.stdout);
            return s.contains("ScrapMechanic.exe");
        }
        false
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = args
        .iter()
        .position(|a| a == "--port")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(8767);
    let watch = args.iter().any(|a| a == "--watch-game");
    // Optional rectangle budget override for display scenes (testing engine
    // limits): --max-rects N or %TEMP%\scx-maxrects.txt containing a number.
    let mut max_rects: Option<usize> = args
        .iter()
        .position(|a| a == "--max-rects")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok());
    if max_rects.is_none() {
        let p = std::env::temp_dir().join("scx-maxrects.txt");
        if let Ok(txt) = std::fs::read_to_string(&p) {
            max_rects = txt.trim().parse().ok();
        }
    }
    if let Some(n) = max_rects {
        display::set_max_fine_rects(n);
    }
    let call_timeout_ms: u64 = args
        .iter()
        .position(|a| a == "--call-timeout-ms")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(4000);
    // A previous host instance may have been killed by the watchdog; report
    // that computer's error on reconnect instead of silently looping again.
    if let Ok(meta) = std::fs::metadata(watchdog_file()) {
        let fresh = meta
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .map(|d| d.as_secs() < 60)
            .unwrap_or(false);
        if fresh {
            if let Ok(txt) = std::fs::read_to_string(watchdog_file()) {
                let mut parts = txt.trim().splitn(2, '|');
                let cid = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
                let func = parts.next().unwrap_or("?").to_string();
                if cid != 0 {
                    KILLED_CID.store(cid, Ordering::SeqCst);
                    if let Ok(mut f) = KILLED_FN.lock() {
                        *f = func;
                    }
                    KILLED_VALID_MS.store(epoch_ms() + 60_000, Ordering::SeqCst);
                }
            }
        }
        let _ = std::fs::remove_file(watchdog_file());
    }
    std::thread::spawn(move || {
        let mut ticks: u32 = 0;
        loop {
        std::thread::sleep(std::time::Duration::from_millis(50));
        // Live-reload the display rectangle budget from %TEMP%\scx-maxrects.txt
        // (checked once per second) so effect limits can be tuned in-game.
        ticks = ticks.wrapping_add(1);
        if ticks % 20 == 0 {
            let p = std::env::temp_dir().join("scx-maxrects.txt");
            if let Ok(txt) = std::fs::read_to_string(&p) {
                if let Ok(n) = txt.trim().parse::<usize>() {
                    display::set_max_fine_rects(n);
                }
            }
        }
        let start = WATCH_START_MS.load(Ordering::Relaxed);
        if start != 0 {
            let now = epoch_ms();
            if now.saturating_sub(start) > call_timeout_ms {
                let cid = WATCH_CID.load(Ordering::Relaxed);
                let func = WATCH_FN
                    .lock()
                    .map(|s| s.clone())
                    .unwrap_or_else(|_| "?".to_string());
                hlog(&format!(
                    "WATCHDOG cid={} fn={} script ran >{}ms, restarting host",
                    cid, func, call_timeout_ms
                ));
                let _ = std::fs::write(watchdog_file(), format!("{}|{}", cid, func));
                std::process::exit(77);
            }
        }
        }
    });
    let grace_ms: u64 = 30_000;
    if watch {
        std::thread::spawn(move || {
            let mut missing_since: Option<std::time::Instant> = None;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                if game_running() {
                    missing_since = None;
                } else {
                    let since = *missing_since.get_or_insert_with(std::time::Instant::now);
                    if since.elapsed().as_millis() as u64 >= grace_ms {
                        std::process::exit(0);
                    }
                }
            }
        });
    }
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    eprintln!("scx-host listening on 127.0.0.1:{}", port);
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                // One thread per connection: the Lua bridge connection and the
                // local network-audio connection (client playback) run at the
                // same time on the same host.
                std::thread::spawn(move || {
                    if let Err(e) = handle_client(stream) {
                        eprintln!("client error: {}", e);
                    }
                });
            }
            Err(e) => eprintln!("accept error: {}", e),
        }
    }
    Ok(())
}
