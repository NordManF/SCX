//! Built-in media player for SCX hosts.
//!
//! External tools (auto-downloaded once into %LOCALAPPDATA%\SCX\bin):
//!   yt-dlp.exe  — resolves/downloads a YouTube video into a progressive MP4
//!   ffmpeg.exe  — decodes video frames (raw RGB24 at display resolution,
//!                 30 fps, realtime) and audio PCM (8 kHz mono) for tone
//!                 synthesis through the in-game Speaker component.
//!
//! Video frames are pulled by the game tick pump (player_pump) and written
//! straight into the target Display canvas at the display's native resolution.
//! Audio is approximated as monophonic notes (pitch + amplitude envelope)
//! played through Speaker's built-in instruments (ScrapComputers - AUDIO0..9),
//! because the mod's Speaker cannot play arbitrary PCM streams.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const YTDLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const FFMPEG_ZIP_URL: &str = "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";
const DENO_ZIP_URL: &str = "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip";

struct Frame {
    seq: u64,
    w: u32,
    h: u32,
    rgb: Vec<u8>,
}

struct Shared {
    state: Mutex<String>,
    latest: Mutex<Option<Frame>>,
    notes: Mutex<Vec<(f64, u32, u32)>>,
    stop: AtomicBool,
    seq: AtomicU64,
}

struct Session {
    display_id: u32,
    speaker_id: Option<u32>,
    shared: Arc<Shared>,
    last_seq: u64,
    children: Arc<Mutex<Vec<Child>>>,
}

pub struct Pumped {
    pub frame: Option<(u32, u32, u32, Vec<u8>)>,
    /// (speaker_id, pitch 0..1, note index 0..9, duration ticks)
    pub notes: Vec<(u32, f64, u32, u32)>,
}

static SESSIONS: OnceLock<Mutex<HashMap<u32, Session>>> = OnceLock::new();
static TOOL_LOCK: Mutex<()> = Mutex::new(());

fn sessions() -> &'static Mutex<HashMap<u32, Session>> {
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn set_state(sh: &Shared, s: impl Into<String>) {
    let mut g = sh.state.lock().unwrap_or_else(|p| p.into_inner());
    *g = s.into();
}

fn append_bounded_utf8(dst: &mut String, chunk: &str, max_bytes: usize) {
    dst.push_str(chunk);
    if dst.len() > max_bytes {
        let mut cut = dst.len() - max_bytes;
        while cut < dst.len() && !dst.is_char_boundary(cut) {
            cut += 1;
        }
        dst.drain(..cut);
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = s[..end].to_string();
    out.push_str("...");
    out
}

fn sanitize_urls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    loop {
        let next_https = rest.find("https://");
        let next_http = rest.find("http://");
        let start = match (next_https, next_http) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some(pos) = start else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let tok_end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | ')' | ']' | '>'))
            .unwrap_or(after.len());
        let url_tok = &after[..tok_end];
        if url_tok.len() > 80 {
            if let Some(q) = url_tok.find('?') {
                out.push_str(&url_tok[..q]);
                out.push_str("?...");
            } else {
                out.push_str(&truncate_utf8(url_tok, 77));
            }
        } else {
            out.push_str(url_tok);
        }
        rest = &after[tok_end..];
    }
    out
}

fn summarize_ffmpeg_err(stderr: &str, _exit_code: Option<i32>) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    // Prefer an informative error line over a raw "Error opening input file https://..." URL dump.
    let chosen = lines
        .iter()
        .rev()
        .find(|l| !l.starts_with("Error opening input file http"))
        .copied()
        .unwrap_or_else(|| lines[lines.len() - 1]);
    let clean = sanitize_urls(chosen);
    truncate_utf8(&clean, 160)
}

fn register_child(sh: &Shared, children: &Mutex<Vec<Child>>, mut child: Child) -> bool {
    let mut c = children.lock().unwrap_or_else(|p| p.into_inner());
    if sh.stop.load(Ordering::SeqCst) {
        drop(c);
        let _ = child.kill();
        let _ = child.wait();
        return false;
    }
    c.push(child);
    true
}

fn kill_all_children(children: &Mutex<Vec<Child>>) {
    let mut popped: Vec<Child> = {
        let mut c = children.lock().unwrap_or_else(|p| p.into_inner());
        std::mem::take(&mut *c)
    };
    for child in popped.iter_mut() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn take_and_wait_child(children: &Mutex<Vec<Child>>, pid: u32) -> Option<std::process::ExitStatus> {
    let child = {
        let mut c = children.lock().unwrap_or_else(|p| p.into_inner());
        let pos = c.iter().position(|ch| ch.id() == pid)?;
        c.swap_remove(pos)
    };
    let mut child = child;
    child.wait().ok()
}

fn spawn_stderr_reader(mut errp: std::process::ChildStderr) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut out = String::new();
        let mut b = [0u8; 2048];
        loop {
            match errp.read(&mut b) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let txt = String::from_utf8_lossy(&b[..n]);
                    append_bounded_utf8(&mut out, &txt, 4096);
                }
            }
        }
        out
    })
}

#[cfg(windows)]
fn hide_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_window(_cmd: &mut Command) {}

fn tool_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("SCX").join("bin")
}

fn find_file(dir: &Path, name: &str, depth: u32) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() {
                if let Some(n) = p.file_name().and_then(|s| s.to_str()) {
                    if n.eq_ignore_ascii_case(name) {
                        return Some(p);
                    }
                }
            } else if p.is_dir() && depth > 1 {
                if let Some(found) = find_file(&p, name, depth - 1) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn ensure_ytdlp(sh: &Shared) -> Result<PathBuf, String> {
    let dir = tool_dir();
    let exe = dir.join("yt-dlp.exe");
    if exe.is_file() {
        return Ok(exe);
    }
    let _guard = TOOL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    if exe.is_file() {
        return Ok(exe);
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir tools: {}", e))?;
    set_state(sh, "downloading yt-dlp (~24 MB)...");
    let tmp = dir.join("yt-dlp.exe.part");
    crate::http::download_file(YTDLP_URL, &tmp)?;
    let _ = std::fs::rename(&tmp, &exe);
    if !exe.is_file() {
        return Err("yt-dlp download failed".into());
    }
    Ok(exe)
}

fn ensure_ffmpeg(sh: &Shared) -> Result<PathBuf, String> {
    let dir = tool_dir();
    let exe = dir.join("ffmpeg.exe");
    if exe.is_file() {
        return Ok(exe);
    }
    let _guard = TOOL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    if exe.is_file() {
        return Ok(exe);
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir tools: {}", e))?;
    set_state(sh, "downloading ffmpeg (~115 MB, once)...");
    let zip = dir.join("ffmpeg.zip");
    crate::http::download_file(FFMPEG_ZIP_URL, &zip)?;
    set_state(sh, "extracting ffmpeg...");
    let extract = dir.join("ffmpeg_extract");
    let _ = std::fs::remove_dir_all(&extract);
    std::fs::create_dir_all(&extract).map_err(|e| format!("mkdir extract: {}", e))?;
    let mut cmd = Command::new("tar.exe");
    cmd.args(["-xf", &zip.to_string_lossy(), "-C", &extract.to_string_lossy()]);
    hide_window(&mut cmd);
    let ok = cmd.status().map(|s| s.success()).unwrap_or(false);
    if !ok {
        let mut ps = Command::new("powershell.exe");
        ps.args([
            "-NoProfile",
            "-Command",
            &format!(
                "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                zip.display(),
                extract.display()
            ),
        ]);
        hide_window(&mut ps);
        let _ = ps.status();
    }
    let found = find_file(&extract, "ffmpeg.exe", 5).ok_or_else(|| "ffmpeg.exe not found in archive".to_string())?;
    if let Err(e) = std::fs::copy(&found, &exe) {
        return Err(format!("install ffmpeg: {}", e));
    }
    let _ = std::fs::remove_file(&zip);
    let _ = std::fs::remove_dir_all(&extract);
    Ok(exe)
}

fn ensure_deno(sh: &Shared) -> Result<PathBuf, String> {
    let dir = tool_dir();
    let exe = dir.join("deno").join("deno.exe");
    if exe.is_file() {
        return Ok(exe);
    }
    let _guard = TOOL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    if exe.is_file() {
        return Ok(exe);
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir tools: {}", e))?;
    set_state(sh, "downloading deno JS runtime (~44 MB, once)...");
    let zip = dir.join("deno.zip");
    crate::http::download_file(DENO_ZIP_URL, &zip)?;
    set_state(sh, "extracting deno...");
    let extract = dir.join("deno");
    let _ = std::fs::remove_dir_all(&extract);
    std::fs::create_dir_all(&extract).map_err(|e| format!("mkdir deno: {}", e))?;
    let mut cmd = Command::new("tar.exe");
    cmd.args(["-xf", &zip.to_string_lossy(), "-C", &extract.to_string_lossy()]);
    hide_window(&mut cmd);
    let ok = cmd.status().map(|s| s.success()).unwrap_or(false);
    if !ok {
        let mut ps = Command::new("powershell.exe");
        ps.args([
            "-NoProfile",
            "-Command",
            &format!(
                "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                zip.display(),
                extract.display()
            ),
        ]);
        hide_window(&mut ps);
        let _ = ps.status();
    }
    let _ = std::fs::remove_file(&zip);
    if exe.is_file() {
        Ok(exe)
    } else {
        Err("deno.exe not found in archive".into())
    }
}

/// Backwards-compatible entry point: plays synthesized notes through Speaker.
pub fn start(
    cid: u32,
    url: String,
    display_id: u32,
    w: u32,
    h: u32,
    speaker_id: Option<u32>,
) -> Result<String, String> {
    start_with_audio(cid, url, display_id, w, h, speaker_id, "speaker")
}

/// audio_mode: "pc" (real PCM via Windows waveOut on the host PC),
/// "speaker" (approximate notes through the in-game Speaker), "both", "none".
pub fn start_with_audio(
    cid: u32,
    url: String,
    display_id: u32,
    w: u32,
    h: u32,
    speaker_id: Option<u32>,
    audio_mode: &str,
) -> Result<String, String> {
    if w == 0 || h == 0 || w > 1024 || h > 1024 {
        return Err("bad display size".into());
    }
    stop(cid);
    let has_speaker = speaker_id.is_some();
    let audio_mode = match audio_mode {
        "pc" | "speaker" | "both" | "none" => audio_mode.to_string(),
        _ => "pc".to_string(),
    };
    let shared = Arc::new(Shared {
        state: Mutex::new("starting".into()),
        latest: Mutex::new(None),
        notes: Mutex::new(Vec::new()),
        stop: AtomicBool::new(false),
        seq: AtomicU64::new(0),
    });
    let children: Arc<Mutex<Vec<Child>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let mut map = match sessions().lock() {
            Ok(m) => m,
            Err(p) => p.into_inner(),
        };
        map.insert(
            cid,
            Session {
                display_id,
                speaker_id,
                shared: shared.clone(),
                last_seq: 0,
                children: children.clone(),
            },
        );
    }
    let url2 = url.clone();
    let sh = shared.clone();
    let ch = children.clone();
    std::thread::spawn(move || {
        let res = worker(cid, &url2, w, h, has_speaker, &audio_mode, &sh, &ch);
        if let Err(e) = res {
            if !sh.stop.load(Ordering::SeqCst) {
                set_state(&sh, format!("error: {}", e));
            }
        }
        kill_all_children(&ch);
    });
    Ok("starting".into())
}

pub fn stop(cid: u32) {
    let target = {
        let map = match sessions().lock() {
            Ok(m) => m,
            Err(p) => p.into_inner(),
        };
        map.get(&cid).map(|s| {
            s.shared.stop.store(true, Ordering::SeqCst);
            set_state(&s.shared, "stopped");
            s.children.clone()
        })
    };
    if let Some(children) = target {
        kill_all_children(&children);
    }
}

pub fn status(cid: u32) -> String {
    let map = match sessions().lock() {
        Ok(m) => m,
        Err(p) => p.into_inner(),
    };
    match map.get(&cid) {
        Some(s) => match s.shared.state.lock() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        },
        None => "idle".into(),
    }
}

pub fn poll(cid: u32) -> Pumped {
    let mut map = match sessions().lock() {
        Ok(m) => m,
        Err(p) => p.into_inner(),
    };
    let Some(s) = map.get_mut(&cid) else {
        return Pumped {
            frame: None,
            notes: Vec::new(),
        };
    };
    let mut frame_out = None;
    if let Ok(latest) = s.shared.latest.lock() {
        if let Some(f) = latest.as_ref() {
            if f.seq > s.last_seq {
                s.last_seq = f.seq;
                frame_out = Some((s.display_id, f.w, f.h, f.rgb.clone()));
            }
        }
    }
    let notes_raw = match s.shared.notes.lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(p) => std::mem::take(&mut *p.into_inner()),
    };
    let speaker = s.speaker_id;
    let mut notes = Vec::new();
    if let Some(sp) = speaker {
        for (pitch, note, dur) in notes_raw {
            notes.push((sp, pitch, note, dur));
        }
    }
    Pumped {
        frame: frame_out,
        notes,
    }
}

fn add_input(cmd: &mut Command, url: &str) {
    if url.starts_with("http://") || url.starts_with("https://") {
        cmd.args([
            "-reconnect",
            "1",
            "-reconnect_streamed",
            "1",
            "-reconnect_delay_max",
            "5",
        ]);
        cmd.arg("-user_agent").arg(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36",
        );
    }
    cmd.arg("-i").arg(url);
}

fn worker(
    cid: u32,
    url: &str,
    w: u32,
    h: u32,
    has_speaker: bool,
    audio_mode: &str,
    sh: &Arc<Shared>,
    children: &Arc<Mutex<Vec<Child>>>,
) -> Result<(), String> {
    let ffmpeg = ensure_ffmpeg(sh)?;
    if sh.stop.load(Ordering::SeqCst) {
        return Ok(());
    }
    let lower = url.to_ascii_lowercase();
    let is_http = lower.starts_with("http://") || lower.starts_with("https://");
    let is_local = !is_http && std::path::Path::new(url).is_file();
    let is_youtube = lower.contains("youtube.com") || lower.contains("youtu.be");
    let inputs: Vec<String>;
    if is_local {
        inputs = vec![url.to_string()];
    } else if is_youtube || !is_http {
        let ytdlp = ensure_ytdlp(sh)?;
        let deno = ensure_deno(sh)?;
        if sh.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        set_state(sh, "resolving video...");
        let url_full = if lower.starts_with("http") {
            url.to_string()
        } else {
            format!("https://www.youtube.com/watch?v={}", url)
        };
        let deno_arg = format!("deno:{}", deno.display());
        let ff_loc = tool_dir();
        let mut cmd = Command::new(&ytdlp);
        cmd.args([
            "--no-playlist",
            "--no-warnings",
            "--no-progress",
            "--js-runtimes",
            &deno_arg,
            "--extractor-args",
            "youtube:player_client=default,-visionos,-ios",
            "--ffmpeg-location",
            &ff_loc.to_string_lossy(),
            "-g",
            "-f",
            "bv*[ext=mp4][vcodec^=avc1][height<=720]+ba[ext=m4a]/b[ext=mp4][height<=720]/b[ext=mp4]/18/b",
            &url_full,
        ]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_window(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| format!("yt-dlp start: {}", e))?;
        let ytdlp_pid = child.id();
        let mut yt_stdout = child
            .stdout
            .take()
            .ok_or_else(|| "yt-dlp stdout".to_string())?;
        let yt_stderr_handle = child.stderr.take().map(spawn_stderr_reader);
        if !register_child(sh, children, child) {
            return Ok(());
        }
        let mut stdout = String::new();
        let _ = yt_stdout.read_to_string(&mut stdout);
        let yt_status = take_and_wait_child(children, ytdlp_pid);
        let yt_stderr = yt_stderr_handle
            .and_then(|jh| jh.join().ok())
            .unwrap_or_default();
        if sh.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let ok = yt_status.map(|s| s.success()).unwrap_or(false);
        if !ok {
            let reason = summarize_ffmpeg_err(&yt_stderr, yt_status.and_then(|s| s.code()));
            crate::hlog(&format!(
                "media cid={} yt-dlp failed (exit={:?}): {}",
                cid,
                yt_status.and_then(|s| s.code()),
                reason
            ));
            if reason.is_empty() {
                return Err("yt-dlp failed to resolve video".into());
            }
            return Err(format!("yt-dlp: {}", reason));
        }
        let urls: Vec<String> = stdout
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| l.starts_with("http://") || l.starts_with("https://"))
            .collect();
        if urls.is_empty() {
            return Err("yt-dlp returned no stream URLs".into());
        }
        crate::hlog(&format!("media cid={} resolved {} url(s)", cid, urls.len()));
        inputs = urls;
    } else {
        inputs = vec![url.to_string()];
    }
    if sh.stop.load(Ordering::SeqCst) {
        return Ok(());
    }
    set_state(sh, "buffering...");
    if audio_mode == "pc" || audio_mode == "both" {
        if let Err(e) = spawn_pc_audio(&ffmpeg, &inputs, sh, children) {
            crate::hlog(&format!("media cid={} pc audio start failed: {}", cid, e));
        }
    }
    if (audio_mode == "speaker" || audio_mode == "both") && has_speaker {
        if let Err(e) = spawn_audio(&ffmpeg, &inputs, sh, children) {
            crate::hlog(&format!("media cid={} audio start failed: {}", cid, e));
        }
    }
    // Video process: open only the video stream URL (inputs[0]) so an unusable
    // audio stream URL can never abort video decoding.
    let vf = format!(
        "scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black,fps=30",
        w = w,
        h = h
    );
    let mut vcmd = Command::new(&ffmpeg);
    vcmd.args(["-hide_banner", "-loglevel", "error", "-re"]);
    add_input(&mut vcmd, &inputs[0]);
    vcmd.args([
        "-map",
        "0:v:0",
        "-an",
        "-sn",
        "-dn",
        "-vf",
        &vf,
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "pipe:1",
    ]);
    vcmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null());
    hide_window(&mut vcmd);
    let mut child = vcmd.spawn().map_err(|e| format!("ffmpeg start: {}", e))?;
    let video_pid = child.id();
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg stdout".to_string())?;
    let stderr_handle = child.stderr.take().map(spawn_stderr_reader);
    if !register_child(sh, children, child) {
        return Ok(());
    }
    let frame_size = (w as usize) * (h as usize) * 3;
    let mut buf = vec![0u8; frame_size];
    let mut first = true;
    loop {
        if sh.stop.load(Ordering::SeqCst) {
            break;
        }
        match stdout.read_exact(&mut buf) {
            Ok(()) => {
                if first {
                    first = false;
                    set_state(sh, "playing");
                }
                let seq = sh.seq.fetch_add(1, Ordering::SeqCst) + 1;
                if let Ok(mut latest) = sh.latest.lock() {
                    *latest = Some(Frame {
                        seq,
                        w,
                        h,
                        rgb: buf.clone(),
                    });
                }
            }
            Err(_) => {
                break;
            }
        }
    }
    if sh.stop.load(Ordering::SeqCst) {
        kill_all_children(children);
        if let Some(jh) = stderr_handle {
            let _ = jh.join();
        }
        set_state(sh, "stopped");
        return Ok(());
    }
    let exit_code = take_and_wait_child(children, video_pid).and_then(|s| s.code());
    let stderr_all = stderr_handle
        .and_then(|jh| jh.join().ok())
        .unwrap_or_default();
    if sh.stop.load(Ordering::SeqCst) {
        set_state(sh, "stopped");
    } else if first {
        let summary = summarize_ffmpeg_err(&stderr_all, exit_code);
        crate::hlog(&format!(
            "media cid={} ffmpeg failed ({}x{}, exit={:?}): {}",
            cid, w, h, exit_code, summary
        ));
        let msg = if !summary.is_empty() {
            format!("error: ffmpeg: {}", summary)
        } else if let Some(code) = exit_code {
            format!("error: no video frames decoded (exit {})", code)
        } else {
            "error: no video frames decoded".to_string()
        };
        set_state(sh, msg);
    } else if let Some(code) = exit_code.filter(|&c| c != 0) {
        let summary = summarize_ffmpeg_err(&stderr_all, Some(code));
        crate::hlog(&format!(
            "media cid={} ffmpeg exited with code {}: {}",
            cid, code, summary
        ));
        if !summary.is_empty() {
            set_state(sh, format!("error: ffmpeg: {}", summary));
        } else {
            set_state(sh, "ended");
        }
    } else {
        set_state(sh, "ended");
    }
    Ok(())
}

#[cfg(windows)]
mod wave {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct WaveFormatEx {
        pub w_format_tag: u16,
        pub n_channels: u16,
        pub n_samples_per_sec: u32,
        pub n_avg_bytes_per_sec: u32,
        pub n_block_align: u16,
        pub w_bits_per_sample: u16,
        pub cb_size: u16,
    }

    #[repr(C)]
    pub struct WaveHdr {
        pub lp_data: *mut u8,
        pub dw_buffer_length: u32,
        pub dw_bytes_recorded: u32,
        pub dw_user: usize,
        pub dw_flags: u32,
        pub dw_loops: u32,
        pub lp_next: *mut WaveHdr,
        pub reserved: usize,
    }

    #[link(name = "winmm")]
    extern "system" {
        pub fn waveOutOpen(
            phwo: *mut *mut c_void,
            u_device_id: u32,
            pwfx: *const WaveFormatEx,
            dw_callback: usize,
            dw_instance: usize,
            fdw_open: u32,
        ) -> u32;
        pub fn waveOutPrepareHeader(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        pub fn waveOutWrite(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        pub fn waveOutReset(hwo: *mut c_void) -> u32;
        pub fn waveOutClose(hwo: *mut c_void) -> u32;
        pub fn waveOutUnprepareHeader(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
    }

    pub const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
    pub const WHDR_DONE: u32 = 0x1;
}

/// Real audio playback on the host PC's default sound device (WinMM waveOut).
/// ffmpeg decodes the audio stream to 48 kHz stereo s16le; chunks are queued
/// into waveOut (bounded queue) so sound stays in sync with the video.
fn spawn_pc_audio(
    ffmpeg: &Path,
    inputs: &[String],
    sh: &Arc<Shared>,
    children: &Arc<Mutex<Vec<Child>>>,
) -> Result<(), String> {
    let audio_src = if inputs.len() >= 2 {
        &inputs[1]
    } else {
        &inputs[0]
    };
    let mut acmd = Command::new(ffmpeg);
    acmd.args(["-hide_banner", "-loglevel", "error", "-re"]);
    add_input(&mut acmd, audio_src);
    acmd.args([
        "-vn",
        "-ac",
        "2",
        "-ar",
        "48000",
        "-f",
        "s16le",
        "pipe:1",
    ]);
    acmd.stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null());
    hide_window(&mut acmd);
    let mut child = acmd
        .spawn()
        .map_err(|e| format!("ffmpeg audio start: {}", e))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg audio stdout".to_string())?;
    if !register_child(sh, children, child) {
        return Ok(());
    }
    let sh2 = sh.clone();
    std::thread::spawn(move || {
        #[cfg(windows)]
        unsafe {
            use wave::*;
            let fmt = WaveFormatEx {
                w_format_tag: 1,
                n_channels: 2,
                n_samples_per_sec: 48000,
                n_avg_bytes_per_sec: 192000,
                n_block_align: 4,
                w_bits_per_sample: 16,
                cb_size: 0,
            };
            let mut hwo: *mut std::ffi::c_void = std::ptr::null_mut();
            let rc = waveOutOpen(&mut hwo, WAVE_MAPPER, &fmt, 0, 0, 0);
            if rc != 0 || hwo.is_null() {
                crate::hlog(&format!("media pc audio: waveOutOpen failed ({})", rc));
                return;
            }
            const CHUNK: usize = 9600; // 50 ms of 48 kHz stereo s16
            struct Slot {
                _data: Vec<u8>,
                hdr: Box<WaveHdr>,
            }
            let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
            let mut queue: std::collections::VecDeque<Slot> = std::collections::VecDeque::new();
            let mut buf = vec![0u8; CHUNK];
            while !sh2.stop.load(Ordering::SeqCst) {
                if stdout.read_exact(&mut buf).is_err() {
                    break;
                }
                // Reap finished slots.
                while let Some(front) = queue.front() {
                    if front.hdr.dw_flags & WHDR_DONE != 0 {
                        let mut slot = queue.pop_front().unwrap();
                        waveOutUnprepareHeader(
                            hwo,
                            &mut *slot.hdr as *mut WaveHdr,
                            hdr_size,
                        );
                    } else {
                        break;
                    }
                }
                // Backpressure: keep at most 6 buffers (~300 ms) queued.
                while queue.len() >= 6 && !sh2.stop.load(Ordering::SeqCst) {
                    if let Some(front) = queue.front() {
                        if front.hdr.dw_flags & WHDR_DONE != 0 {
                            let mut slot = queue.pop_front().unwrap();
                            waveOutUnprepareHeader(
                                hwo,
                                &mut *slot.hdr as *mut WaveHdr,
                                hdr_size,
                            );
                            continue;
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                if sh2.stop.load(Ordering::SeqCst) {
                    break;
                }
                let data = std::mem::replace(&mut buf, vec![0u8; CHUNK]);
                let mut slot = Slot {
                    _data: data,
                    hdr: Box::new(std::mem::zeroed()),
                };
                slot.hdr.lp_data = slot._data.as_ptr() as *mut u8;
                slot.hdr.dw_buffer_length = slot._data.len() as u32;
                waveOutPrepareHeader(hwo, &mut *slot.hdr as *mut WaveHdr, hdr_size);
                waveOutWrite(hwo, &mut *slot.hdr as *mut WaveHdr, hdr_size);
                queue.push_back(slot);
            }
            waveOutReset(hwo);
            while let Some(mut slot) = queue.pop_front() {
                waveOutUnprepareHeader(hwo, &mut *slot.hdr as *mut WaveHdr, hdr_size);
            }
            waveOutClose(hwo);
        }
        #[cfg(not(windows))]
        {
            let _ = &mut stdout;
        }
    });
    Ok(())
}

fn spawn_audio(
    ffmpeg: &Path,
    inputs: &[String],
    sh: &Arc<Shared>,
    children: &Arc<Mutex<Vec<Child>>>,
) -> Result<(), String> {
    let audio_src = if inputs.len() >= 2 { &inputs[1] } else { &inputs[0] };
    let mut acmd = Command::new(ffmpeg);
    acmd.args(["-hide_banner", "-loglevel", "error", "-re"]);
    add_input(&mut acmd, audio_src);
    acmd.args([
        "-vn",
        "-ac",
        "1",
        "-ar",
        "8000",
        "-f",
        "s16le",
        "pipe:1",
    ]);
    acmd.stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null());
    hide_window(&mut acmd);
    let mut child = acmd.spawn().map_err(|e| format!("ffmpeg audio start: {}", e))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg audio stdout".to_string())?;
    if !register_child(sh, children, child) {
        return Ok(());
    }
    let sh2 = sh.clone();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 800 * 2]; // 0.1 s at 8 kHz mono i16
        let mut prev_rms = 0.0f32;
        while !sh2.stop.load(Ordering::SeqCst) {
            if stdout.read_exact(&mut buf).is_err() {
                break;
            }
            let mut samples = Vec::with_capacity(800);
            for c in buf.chunks_exact(2) {
                samples.push(i16::from_le_bytes([c[0], c[1]]) as f32);
            }
            let rms = (samples.iter().map(|v| v * v).sum::<f32>() / samples.len() as f32).sqrt();
            if rms > 220.0 {
                let freq = estimate_freq(&samples, 8000.0).unwrap_or(440.0);
                // Map 110 Hz .. 3520 Hz logarithmically onto the 0..1 pitch
                // parameter of the mod's instruments.
                let pitch = ((freq / 110.0).log2() / 5.0).clamp(0.0, 1.0) as f64;
                // Pick an instrument by register: retrobass for lows, piano
                // for mids, lead for highs.
                let inst = if freq < 130.0 {
                    5u32
                } else if freq < 420.0 {
                    4u32
                } else {
                    2u32
                };
                let mut q = match sh2.notes.lock() {
                    Ok(q) => q,
                    Err(p) => p.into_inner(),
                };
                if q.len() < 12 {
                    q.push((pitch, inst, 6u32));
                }
                // Percussive accent on strong energy jumps (rhythm).
                if prev_rms > 0.0 && rms > prev_rms * 1.7 && rms > 500.0 && q.len() < 12 {
                    q.push((0.5, 1u32, 4u32));
                }
            }
            prev_rms = rms;
        }
    });
    Ok(())
}

fn estimate_freq(s: &[f32], sr: f32) -> Option<f32> {
    let n = s.len();
    if n < 160 {
        return None;
    }
    let mean = s.iter().sum::<f32>() / n as f32;
    let x: Vec<f32> = s.iter().map(|v| v - mean).collect();
    let energy: f32 = x.iter().map(|v| v * v).sum();
    if energy <= 1.0 {
        return None;
    }
    let min_lag = 8usize; // 1000 Hz
    let max_lag = (n / 2).min(120); // ~66 Hz
    let mut best = 0.0f32;
    let mut best_lag = 0usize;
    for lag in min_lag..=max_lag {
        let mut sum = 0.0f32;
        for i in 0..(n - lag) {
            sum += x[i] * x[i + lag];
        }
        let corr = sum / energy;
        if corr > best {
            best = corr;
            best_lag = lag;
        }
    }
    if best > 0.3 && best_lag > 0 {
        Some(sr / best_lag as f32)
    } else {
        None
    }
}

/// Builds the Speaker fastPlaySound command for a synthesized note.
pub fn note_cmd(speaker_id: u32, pitch: f64, note: u32, dur: u32) -> Value {
    json!({
        "c": "Speakers",
        "i": speaker_id,
        "m": "SC_PRIVATE_fastPlaySound",
        "a": [format!("AUDIO{}", note), {"pitch": (pitch * 1000.0).round() / 1000.0}, dur]
    })
}


#[cfg(test)]
mod tests {
    #[test]
    fn append_bounded_utf8_cyrillic_safe() {
        let mut s = String::new();
        for _ in 0..20 {
            super::append_bounded_utf8(&mut s, "Ошибка декодирования видео ", 32);
        }
        assert!(s.len() <= 32);
        assert!(std::str::from_utf8(s.as_bytes()).is_ok());
    }

    #[test]
    fn summarize_ffmpeg_err_prefers_useful_line() {
        let long_url = format!(
            "https://rr4---sn-u1qxac-c2.googlevideo.com/videoplayback?sig={}",
            "a".repeat(300)
        );
        let stderr = format!(
            "[https @ 0001] HTTP error 403 Forbidden\n[in#1 @ 0002] Error opening input: Server returned 403 Forbidden (access denied)\nError opening input file {}.\n",
            long_url
        );
        let msg = super::summarize_ffmpeg_err(&stderr, Some(1));
        assert!(msg.contains("403 Forbidden"), "got: {}", msg);
        assert!(!msg.contains(&"a".repeat(50)), "url not sanitized: {}", msg);
        assert!(msg.len() <= 163);
        assert_eq!(super::summarize_ffmpeg_err("   \n\t\n", None), "");
        let url_only = format!("Error opening input file {}", long_url);
        let msg2 = super::summarize_ffmpeg_err(&url_only, Some(1));
        assert!(msg2.contains("?..."), "expected sanitized query: {}", msg2);
    }

    #[test]
    #[ignore]
    fn media_pipeline_probe() {
        let cid = 4242;
        let r = super::start(
            cid,
            "https://www.youtube.com/watch?v=jNQXAC9IVRw".to_string(),
            1,
            64,
            36,
            Some(7),
        );
        assert!(r.is_ok(), "{:?}", r);
        let mut frames = 0u64;
        let mut notes = 0u64;
        let mut last_notes = 0usize;
        let mut last_state = String::new();
        for i in 0..1200 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let p = super::poll(cid);
            if p.frame.is_some() {
                frames += 1;
            }
            notes += p.notes.len() as u64;
            if i % 20 == 0 {
                let st = super::status(cid);
                if st != last_state {
                    println!("[{:?}] state: {}", i, st);
                    last_state = st.clone();
                }
                if st.starts_with("error:") {
                    panic!("media error: {}", st);
                }
                if st == "ended" || st == "stopped" {
                    break;
                }
            }
            last_notes = p.notes.len();
        }
        println!("frames={} notes={} last_batch={}", frames, notes, last_notes);
        assert!(frames > 5, "no video frames decoded (frames={})", frames);
        super::stop(cid);
    }
    #[test]
    #[ignore]
    fn media_probe_1l() {
        let cid = 4243;
        let r = super::start(
            cid,
            "https://www.youtube.com/watch?v=1L-ICCKCKe4".to_string(),
            1,
            512,
            512,
            Some(7),
        );
        assert!(r.is_ok(), "{:?}", r);
        let mut frames = 0u64;
        let mut last = String::new();
        for i in 0..600 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let p = super::poll(cid);
            if p.frame.is_some() { frames += 1; }
            if i % 10 == 0 {
                let st = super::status(cid);
                if st != last { println!("[{:?}] state: {}", i, st); last = st.clone(); }
                if st.starts_with("error:") { panic!("media error: {}", st); }
                if st == "ended" || st == "stopped" { break; }
            }
            if frames > 20 { break; }
        }
        println!("frames={}", frames);
        assert!(frames > 5, "no frames");
        super::stop(cid);
    }

    #[test]
    #[ignore]
    fn media_pc_audio_probe() {
        let cid = 4244;
        let r = super::start_with_audio(
            cid,
            "https://www.youtube.com/watch?v=jNQXAC9IVRw".to_string(),
            1,
            64,
            36,
            None,
            "pc",
        );
        assert!(r.is_ok(), "{:?}", r);
        let mut frames = 0u64;
        let mut last = String::new();
        for i in 0..300 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let p = super::poll(cid);
            if p.frame.is_some() { frames += 1; }
            if i % 10 == 0 {
                let st = super::status(cid);
                if st != last { println!("[{:?}] state: {}", i, st); last = st.clone(); }
                if st.starts_with("error:") { panic!("media error: {}", st); }
                if st == "ended" || st == "stopped" { break; }
            }
            if frames > 10 { break; }
        }
        println!("frames={}", frames);
        assert!(frames > 5, "no frames");
        super::stop(cid);
    }

}
