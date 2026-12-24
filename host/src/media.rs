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
    notes: Mutex<Vec<f64>>,
    stop: AtomicBool,
    seq: AtomicU64,
}

struct Session {
    display_id: u32,
    w: u32,
    h: u32,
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

fn sessions() -> &'static Mutex<HashMap<u32, Session>> {
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn set_state(sh: &Shared, s: impl Into<String>) {
    if let Ok(mut g) = sh.state.lock() {
        *g = s.into();
    }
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

pub fn start(
    cid: u32,
    url: String,
    display_id: u32,
    w: u32,
    h: u32,
    speaker_id: Option<u32>,
) -> Result<String, String> {
    if w == 0 || h == 0 || w > 1024 || h > 1024 {
        return Err("bad display size".into());
    }
    stop(cid);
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
                w,
                h,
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
        let res = worker(cid, &url2, w, h, &sh, &ch);
        if let Err(e) = res {
            if !sh.stop.load(Ordering::SeqCst) {
                set_state(&sh, format!("error: {}", e));
            }
        }
        if let Ok(mut c) = ch.lock() {
            for child in c.iter_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
            c.clear();
        }
    });
    Ok("starting".into())
}

pub fn stop(cid: u32) {
    let map = match sessions().lock() {
        Ok(m) => m,
        Err(p) => p.into_inner(),
    };
    if let Some(s) = map.get(&cid) {
        s.shared.stop.store(true, Ordering::SeqCst);
        set_state(&s.shared, "stopped");
        if let Ok(mut c) = s.children.lock() {
            for child in c.iter_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
            c.clear();
        }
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
    if let Ok(mut latest) = s.shared.latest.lock() {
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
        for pitch in notes_raw {
            notes.push((sp, pitch, 4u32, 6u32));
        }
    }
    Pumped {
        frame: frame_out,
        notes,
    }
}

fn add_input(cmd: &mut Command, url: &str) {
    if url.starts_with("http://") || url.starts_with("https://") {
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
            "--ffmpeg-location",
            &ff_loc.to_string_lossy(),
            "-g",
            "-f",
            "bv*[ext=mp4][vcodec^=avc1][height<=720]+ba[ext=m4a]/b[ext=mp4][height<=720]/b[ext=mp4]/18/b",
            &url_full,
        ]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        hide_window(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| format!("yt-dlp start: {}", e))?;
        if let Ok(mut c) = children.lock() {
            c.push(child);
        }
        let stdout: String = {
            let mut stdout = String::new();
            loop {
                if sh.stop.load(Ordering::SeqCst) {
                    return Ok(());
                }
                let done = {
                    let mut c = children.lock().unwrap();
                    if let Some(ch) = c.last_mut() {
                        match ch.try_wait() {
                            Ok(Some(status)) => {
                                if let Some(mut out) = ch.stdout.take() {
                                    let _ = out.read_to_string(&mut stdout);
                                }
                                Some(status.success())
                            }
                            Ok(None) => None,
                            Err(_) => Some(false),
                        }
                    } else {
                        Some(false)
                    }
                };
                if let Some(ok) = done {
                    if !ok {
                        return Err("yt-dlp failed to resolve video".into());
                    }
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            stdout
        };
        if let Ok(mut c) = children.lock() {
            c.clear();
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
    spawn_audio(&ffmpeg, &inputs, sh, children)?;
    // Video process: streamed over HTTPS, realtime, scaled to fit display,
    // 30 fps, raw RGB24.
    let vf = format!(
        "scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black,fps=30",
        w = w,
        h = h
    );
    let mut vcmd = Command::new(&ffmpeg);
    vcmd.args(["-hide_banner", "-loglevel", "error", "-re"]);
    for u in &inputs {
        add_input(&mut vcmd, u);
    }
    if inputs.len() >= 2 {
        vcmd.args(["-map", "0:v:0"]);
    }
    vcmd.args([
        "-an",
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
    let mut stdout = child.stdout.take().ok_or_else(|| "ffmpeg stdout".to_string())?;
    let stderr_pipe = child.stderr.take();
    let stderr_buf: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let stderr_out = stderr_buf.clone();
    if let Some(mut errp) = stderr_pipe {
        std::thread::spawn(move || {
            use std::io::Read as _;
            let mut b = [0u8; 2048];
            loop {
                match errp.read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut g) = stderr_out.lock() {
                            let txt = String::from_utf8_lossy(&b[..n]);
                            g.push_str(&txt);
                            if g.len() > 4096 {
                                let cut = g.len() - 4096;
                                let _ = g.drain(..cut);
                            }
                        }
                    }
                }
            }
        });
    }
    let frame_size = (w as usize) * (h as usize) * 3;
    let mut buf = vec![0u8; frame_size];
    let mut first = true;
    loop {
        if sh.stop.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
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
                let _ = child.wait();
                break;
            }
        }
    }
    if sh.stop.load(Ordering::SeqCst) {
        set_state(sh, "stopped");
    } else if first {
        std::thread::sleep(Duration::from_millis(150));
        let err_txt = match stderr_buf.lock() {
            Ok(g) => g.trim().lines().last().unwrap_or("").to_string(),
            Err(_) => String::new(),
        };
        let msg = if err_txt.is_empty() {
            "error: no video frames decoded".to_string()
        } else {
            format!("error: ffmpeg: {}", err_txt)
        };
        set_state(sh, msg);
    } else {
        set_state(sh, "ended");
    }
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
    if let Ok(mut c) = children.lock() {
        c.push(child);
    }
    let sh2 = sh.clone();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 800 * 2]; // 0.1 s at 8 kHz mono i16
        while !sh2.stop.load(Ordering::SeqCst) {
            if stdout.read_exact(&mut buf).is_err() {
                break;
            }
            let mut samples = Vec::with_capacity(800);
            for c in buf.chunks_exact(2) {
                samples.push(i16::from_le_bytes([c[0], c[1]]) as f32);
            }
            let rms = (samples.iter().map(|v| v * v).sum::<f32>() / samples.len() as f32).sqrt();
            if rms > 300.0 {
                let freq = estimate_freq(&samples, 8000.0).unwrap_or(440.0);
                let pitch = ((freq / 110.0).log2() / 5.0).clamp(0.0, 1.0) as f64;
                if let Ok(mut q) = sh2.notes.lock() {
                    if q.len() < 8 {
                        q.push(pitch);
                    }
                }
            }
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

}
