use crate::conn::Conn;
use crate::display::Display;
use mlua::{
    Function, HookTriggers, Lua, LuaOptions, LuaSerdeExt, MultiValue, StdLib, Table, Value as LV,
    VmState,
};
use serde_json::{json, Map, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SANDBOX: &str = include_str!("lua/sandbox.lua");
const LUA_TIME_BUDGET_MS: u64 = 8;

// ScrapComputers' own Lua modules, embedded verbatim (synced from the
// workshop mod with scx/sync_modules.py). The host runs them in an internal
// environment with a small `sm` shim, so `sc.<module>` matches the original
// mod's behaviour exactly.
const MODULES: &[(&str, &str)] = &[
    ("ErrorHandler", include_str!("lua/mods/ErrorHandler.lua")),
    ("Table", include_str!("lua/mods/Table.lua")),
    ("Metatable", include_str!("lua/mods/Metatable.lua")),
    ("Util", include_str!("lua/mods/Util.lua")),
    ("UTF8", include_str!("lua/mods/UTF8.lua")),
    ("String", include_str!("lua/mods/String.lua")),
    ("Time", include_str!("lua/mods/Time.lua")),
    ("Vector2", include_str!("lua/mods/Vector2.lua")),
    ("Vector3", include_str!("lua/mods/Vector3.lua")),
    ("Color", include_str!("lua/mods/Color.lua")),
    ("JSON", include_str!("lua/mods/JSON.lua")),
    ("Base64", include_str!("lua/mods/Base64.lua")),
    ("Base91", include_str!("lua/mods/Base91.lua")),
    ("LZ4", include_str!("lua/mods/LZ4.lua")),
    ("MD5", include_str!("lua/mods/MD5.lua")),
    ("SHA256", include_str!("lua/mods/SHA256.lua")),
    ("AES256", include_str!("lua/mods/AES256.lua")),
    ("QRCode", include_str!("lua/mods/QRCode.lua")),
    ("BitStream", include_str!("lua/mods/BitStream.lua")),
    ("KWC", include_str!("lua/mods/KWC.lua")),
    ("NBS", include_str!("lua/mods/NBS.lua")),
    ("MIDI", include_str!("lua/mods/MIDI.lua")),
    ("Audio", include_str!("lua/mods/Audio.lua")),
    ("VirtualDisplay", include_str!("lua/mods/VirtualDisplay.lua")),
    ("Multidisplay", include_str!("lua/mods/Multidisplay.lua")),
];
const SYNTAX_SOURCES: &[(&str, &str)] = &[
    ("Tokenizer", include_str!("lua/mods/syntax_Tokenizer.lua")),
    ("Comment", include_str!("lua/mods/syntax_Comment.lua")),
    ("Syntax", include_str!("lua/mods/syntax_Syntax.lua")),
];
const AUDIO_JSON: &str = include_str!("lua/mods/audio.json");

#[derive(Default)]
pub struct TickOut {
    pub logs: Vec<String>,
    pub chats: Vec<String>,
    pub alerts: Vec<(String, f64)>,
    pub cmds: Vec<Value>,
}

impl TickOut {
    pub fn drain_json(&mut self) -> Value {
        let logs = std::mem::take(&mut self.logs);
        let chats = std::mem::take(&mut self.chats);
        let alerts: Vec<Value> = std::mem::take(&mut self.alerts)
            .into_iter()
            .map(|(m, d)| json!([m, d]))
            .collect();
        let cmds = std::mem::take(&mut self.cmds);
        let mut body = json!({
            "logs": logs,
            "chats": chats,
            "alerts": alerts,
        });
        if !cmds.is_empty() {
            body.as_object_mut().unwrap().insert("cmds".into(), Value::Array(cmds));
        }
        body
    }
}

pub struct Response {
    pub body: Value,
    pub bins: Vec<Vec<u8>>,
}

type SharedConn = Rc<RefCell<Conn>>;
type SharedFiles = Rc<RefCell<HashMap<String, String>>>;
type SharedDisplays = Rc<RefCell<HashMap<u32, Display>>>;
type SharedOut = Rc<RefCell<TickOut>>;
type SharedDeadline = Arc<Mutex<Instant>>;

pub struct Computer {
    pub cid: u32,
    conn: SharedConn,
    components: Value,
    files: SharedFiles,
    displays: SharedDisplays,
    out: SharedOut,
    lua: Lua,
    env: Table,
    deadline: SharedDeadline,
}

fn a_err(msg: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(msg.into())
}

fn build_lua(
    cid: u32,
    conn: SharedConn,
    components: &Value,
    files: SharedFiles,
    displays: SharedDisplays,
    out: SharedOut,
    deadline: SharedDeadline,
) -> Result<(Lua, Table), String> {
    // NOTE: the full stdlib (including `debug`, needed by the sandbox's
    // `require` caller-location lookup) is opened in the raw Lua state, but
    // user code only ever sees the whitelisted `env` table built by
    // sandbox.lua (no raw _G, debug, io, package or ffi there).
    let lua = unsafe { Lua::unsafe_new_with(StdLib::ALL, LuaOptions::default()) };
    // NOTE: no debug hook here. LuaJIT disables JIT compilation while a hook
    // is installed, which made display rendering ~10x slower (microfreezes,
    // late input polling). Timeout protection will be revisited via a
    // LuaJIT build with LUAJIT_ENABLE_CHECKHOOK or a watchdog design.
    let _ = &deadline;

    let font_map: Rc<RefCell<HashMap<String, Arc<crate::display::FontData>>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let host = make_host(&lua, cid, conn, out, files, displays, font_map.clone())
        .map_err(|e| format!("host funcs: {}", e))?;
    let globals = lua.globals();
    globals
        .set("SCX_HOST", host)
        .map_err(|e| format!("set SCX_HOST: {}", e))?;
    let comp_val = lua
        .to_value(components)
        .map_err(|e| format!("components: {}", e))?;
    globals
        .set("SCX_COMPONENTS", comp_val)
        .map_err(|e| format!("set SCX_COMPONENTS: {}", e))?;
    let flags = lua
        .to_value(&json!({"safe": true}))
        .map_err(|e| format!("flags: {}", e))?;
    globals
        .set("SCX_FLAGS", flags)
        .map_err(|e| format!("set SCX_FLAGS: {}", e))?;

    let mods_tbl = lua.create_table().map_err(|e| format!("mods: {}", e))?;
    for (name, src) in MODULES {
        mods_tbl
            .set(*name, *src)
            .map_err(|e| format!("mod {}: {}", name, e))?;
    }
    globals
        .set("SCX_MODS", mods_tbl)
        .map_err(|e| format!("set SCX_MODS: {}", e))?;
    let syntax_tbl = lua.create_table().map_err(|e| format!("syntax: {}", e))?;
    for (name, src) in SYNTAX_SOURCES {
        syntax_tbl
            .set(*name, *src)
            .map_err(|e| format!("syntax {}: {}", name, e))?;
    }
    globals
        .set("SCX_SYNTAX_SRC", syntax_tbl)
        .map_err(|e| format!("set SCX_SYNTAX_SRC: {}", e))?;
    let audio: Value = serde_json::from_str(AUDIO_JSON).map_err(|e| format!("audio json: {}", e))?;
    let audio_val = lua.to_value(&audio).map_err(|e| format!("audio value: {}", e))?;
    globals
        .set("SCX_AUDIO_JSON", audio_val)
        .map_err(|e| format!("set SCX_AUDIO_JSON: {}", e))?;

    let env: Table = lua
        .load(SANDBOX)
        .set_name("@scx_sandbox.lua")
        .eval()
        .map_err(|e| format!("sandbox init: {}", e))?;
    Ok((lua, env))
}


/// Locate the ScrapComputers mod folder so big data files referenced as
/// $CONTENT_DATA/... (DisplayVideos JSON, 8-40 MB) can be read and parsed by
/// the host directly instead of round-tripping through the game Lua bridge.
fn find_mod_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SCX_MOD_DIR") {
        let pb = PathBuf::from(p);
        if pb.is_dir() {
            return Some(pb);
        }
    }
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        // <steamapps>\common\Scrap Mechanic\Release\DLLModules\scx-host.exe
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        for _ in 0..4 {
            dir = dir.and_then(|d| d.parent().map(|p| p.to_path_buf()));
        }
        if let Some(steamapps) = dir {
            cands.push(
                steamapps
                    .join("workshop")
                    .join("content")
                    .join("387990")
                    .join("3269912087"),
            );
        }
    }
    cands.push(PathBuf::from(
        r"D:\SteamLibrary\steamapps\workshop\content\387990\3269912087",
    ));
    cands.push(PathBuf::from(
        r"C:\Program Files (x86)\Steam\steamapps\workshop\content\387990\3269912087",
    ));
    for c in cands {
        if c.is_dir() {
            return Some(c);
        }
    }
    None
}

fn mod_rel_path(path: &str) -> Option<PathBuf> {
    let rel = if let Some(r) = path.strip_prefix("$CONTENT_DATA/") {
        r
    } else if let Some(r) = path.strip_prefix("$CONTENT_632be32f-6ebd-414e-a061-d45906ae4dc6/") {
        r
    } else {
        return None;
    };
    if rel.contains("..") {
        return None;
    }
    let mod_dir = find_mod_dir()?;
    Some(mod_dir.join(rel))
}

fn read_mod_json(path: &str) -> Option<Value> {
    let full = mod_rel_path(path)?;
    let bytes = std::fs::read(&full).ok()?;
    serde_json::from_slice::<Value>(&bytes).ok()
}


fn cam_hex_decode(hex: &[u8]) -> Vec<u8> {
    let val = |c: u8| -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => 0,
        }
    };
    let mut out = Vec::with_capacity(hex.len() / 2);
    let mut i = 0;
    while i + 1 < hex.len() {
        out.push((val(hex[i]) << 4) | val(hex[i + 1]));
        i += 2;
    }
    out
}

const CAM_SKY: [(u8, u8, u8); 10] = [
    (7, 7, 22),
    (80, 143, 188),
    (86, 187, 207),
    (86, 187, 207),
    (86, 187, 207),
    (86, 187, 207),
    (86, 187, 207),
    (163, 120, 88),
    (7, 7, 22),
    (7, 7, 22),
];
const CAM_DARK: [f32; 10] = [0.4, 0.7, 1.0, 1.2, 1.2, 1.2, 1.0, 0.7, 0.4, 0.4];
const CAM_SUN: (f32, f32, f32) = (0.232843, 0.688331, -0.687011);

fn cam_texel(kind: u8, mat: u8) -> Option<(f32, f32, f32)> {
    // kind 1 = terrainSurface, 2 = terrainAsset
    let sand = (0.988235f32, 0.666667, 0.254902);
    let dirt = (0.411765, 0.447059, 0.0);
    let grass = (0.411765, 0.619608, 0.0);
    let rock = (0.494118, 0.470588, 0.376471);
    let generic = (0.588235, 0.266667, 0.054902);
    match (kind, mat) {
        (1, 1) => Some(sand),
        (1, 2) => Some(dirt),
        (1, 3) => Some(grass),
        (1, 4) => Some(rock),
        (1, _) => None,
        (2, 1) | (2, 2) | (2, 3) => Some(generic),
        (2, 4) => Some(rock),
        (2, _) => None,
        _ => None,
    }
}

fn cam_id(r: f32, g: f32, b: f32) -> u32 {
    let ch = |v: f32| -> u32 {
        let n = (v * 255.0).floor() as i32;
        n.clamp(0, 255) as u32
    };
    (ch(r) << 16) | (ch(g) << 8) | ch(b)
}

#[inline]
fn hex_nibble(b: u8) -> Option<u32> {
    match b {
        b'0'..=b'9' => Some((b - b'0') as u32),
        b'a'..=b'f' => Some((b - b'a' + 10) as u32),
        b'A'..=b'F' => Some((b - b'A' + 10) as u32),
        _ => None,
    }
}

fn parse_lua_hex_pair(bytes: &[u8], start: usize, end: usize) -> Option<i64> {
    if start >= bytes.len() {
        return None;
    }
    let slice = &bytes[start..end.min(bytes.len())];
    let s = std::str::from_utf8(slice).ok()?.trim();
    if s.is_empty() {
        return None;
    }
    i64::from_str_radix(s, 16).ok()
}

fn hex_str_to_id(s: &[u8]) -> u32 {
    if s.len() >= 6 {
        if let (Some(n0), Some(n1), Some(n2), Some(n3), Some(n4), Some(n5)) = (
            hex_nibble(s[0]),
            hex_nibble(s[1]),
            hex_nibble(s[2]),
            hex_nibble(s[3]),
            hex_nibble(s[4]),
            hex_nibble(s[5]),
        ) {
            return (n0 << 20) | (n1 << 16) | (n2 << 12) | (n3 << 8) | (n4 << 4) | n5;
        }
    }
    let r = parse_lua_hex_pair(s, 0, 2);
    let g = parse_lua_hex_pair(s, 2, 4);
    let b = parse_lua_hex_pair(s, 4, 6);
    if r.is_none() && g.is_none() && b.is_none() {
        return 0;
    }
    r.unwrap_or(0)
        .wrapping_mul(65536)
        .wrapping_add(g.unwrap_or(0).wrapping_mul(256))
        .wrapping_add(b.unwrap_or(0))
        .rem_euclid(0x100_0000) as u32
}

#[inline]
fn num_to_color_id(n: f64) -> u32 {
    if !n.is_finite() {
        0
    } else {
        (n.floor() as i64).rem_euclid(0x100_0000) as u32
    }
}

#[inline]
fn color_ch(v: f64) -> u32 {
    if v.is_nan() {
        0
    } else {
        ((v * 255.0).floor() as i32).clamp(0, 255) as u32
    }
}

fn json_color_to_id(v: &Value) -> u32 {
    match v {
        Value::String(s) => hex_str_to_id(s.as_bytes()),
        Value::Number(n) => n.as_f64().map(num_to_color_id).unwrap_or(0),
        Value::Object(map) => {
            if map.get("__sc_type").and_then(|t| t.as_str()) == Some("Color") {
                let r = map.get("r").and_then(|x| x.as_f64()).map(color_ch).unwrap_or(0);
                let g = map.get("g").and_then(|x| x.as_f64()).map(color_ch).unwrap_or(0);
                let b = map.get("b").and_then(|x| x.as_f64()).map(color_ch).unwrap_or(0);
                (r << 16) | (g << 8) | b
            } else {
                0
            }
        }
        _ => 0,
    }
}

#[inline]
fn lv_as_f64(v: &LV) -> Option<f64> {
    match v {
        LV::Number(n) => Some(*n),
        LV::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

#[inline]
fn lv_coerce_f64(v: &LV) -> Option<f64> {
    lv_as_f64(v).or_else(|| match v {
        LV::String(s) => s.to_str().ok().and_then(|st| st.trim().parse::<f64>().ok()),
        _ => None,
    })
}

#[inline]
fn table_get_fast(t: &Table, key: &mlua::LuaString) -> mlua::Result<LV> {
    let v = t.raw_get::<LV>(key)?;
    if matches!(v, LV::Nil) && t.metatable().is_some() {
        return t.get::<LV>(key);
    }
    Ok(v)
}

fn lv_color_to_id(
    v: &LV,
    k_sc_type: &mlua::LuaString,
    k_r: &mlua::LuaString,
    k_g: &mlua::LuaString,
    k_b: &mlua::LuaString,
) -> mlua::Result<u32> {
    match v {
        LV::Integer(n) => Ok((*n as i64).rem_euclid(0x100_0000) as u32),
        LV::Number(n) => Ok(num_to_color_id(*n)),
        LV::String(s) => Ok(hex_str_to_id(&s.as_bytes())),
        LV::Table(t) => {
            let ty = table_get_fast(t, k_sc_type)?;
            if matches!(&ty, LV::String(s) if &*s.as_bytes() == b"Color") {
                let rv = table_get_fast(t, k_r)?;
                let gv = table_get_fast(t, k_g)?;
                let bv = table_get_fast(t, k_b)?;
                let r = lv_as_f64(&rv).map(color_ch).unwrap_or(0);
                let g = lv_as_f64(&gv).map(color_ch).unwrap_or(0);
                let b = lv_as_f64(&bv).map(color_ch).unwrap_or(0);
                Ok((r << 16) | (g << 8) | b)
            } else {
                Ok(0)
            }
        }
        _ => Ok(0),
    }
}

/// Parses a font table ({fontWidth, fontHeight, charset, errorChar}) into a
/// FontData. Used by disp_text (first use) and HOST.disp_font_register.
fn font_from_lua_table(tbl: &Table) -> mlua::Result<Arc<crate::display::FontData>> {
    let fw = (tbl.get::<i64>("fontWidth").unwrap_or(6) as i32).max(1);
    let fh = (tbl.get::<i64>("fontHeight").unwrap_or(8) as i32).max(1);
    let mut charset = HashMap::new();
    if let Ok(cs) = tbl.get::<Table>("charset") {
        for pair in cs.pairs::<LV, Table>() {
            let (k, rows_tbl) = pair?;
            if let LV::String(ks) = k {
                let mut rows = Vec::new();
                for r in rows_tbl.sequence_values::<String>() {
                    rows.push(r?);
                }
                charset.insert(ks.to_str()?.to_string(), rows);
            }
        }
    }
    let mut error = Vec::new();
    if let Ok(et) = tbl.get::<Table>("errorChar") {
        for r in et.sequence_values::<String>() {
            error.push(r?);
        }
    }
    Ok(Arc::new(crate::display::FontData {
        width: fw,
        height: fh,
        charset,
        error,
    }))
}

/// Coalesces strictly consecutive same-color 1D runs (+x or +y) into filled
/// rects to cut Pending enum entries for bulk image and pixel-table uploads.
struct PixelRunEmitter {
    active: bool,
    x: i32,
    y: i32,
    len: i32,
    dir: u8, // 0 = single, 1 = +x horiz, 2 = +y vert
    color: u32,
}

impl PixelRunEmitter {
    fn new() -> Self {
        Self {
            active: false,
            x: 0,
            y: 0,
            len: 0,
            dir: 0,
            color: 0,
        }
    }

    #[inline]
    fn push_with(&mut self, x: i32, y: i32, color: u32, mut emit: impl FnMut(i32, i32, i32, i32, u32)) {
        let c = color & 0x00FF_FFFF;
        if self.active && self.color == c {
            if (self.dir == 0 || self.dir == 1) && y == self.y && x == self.x + self.len {
                self.dir = 1;
                self.len += 1;
                return;
            }
            if (self.dir == 0 || self.dir == 2) && x == self.x && y == self.y + self.len {
                self.dir = 2;
                self.len += 1;
                return;
            }
        }
        if self.active {
            match self.dir {
                1 => emit(self.x, self.y, self.len, 1, self.color),
                2 => emit(self.x, self.y, 1, self.len, self.color),
                _ => emit(self.x, self.y, 1, 1, self.color),
            }
        }
        self.active = true;
        self.x = x;
        self.y = y;
        self.len = 1;
        self.dir = 0;
        self.color = c;
    }

    #[inline]
    fn flush_with(&mut self, mut emit: impl FnMut(i32, i32, i32, i32, u32)) {
        if self.active {
            match self.dir {
                1 => emit(self.x, self.y, self.len, 1, self.color),
                2 => emit(self.x, self.y, 1, self.len, self.color),
                _ => emit(self.x, self.y, 1, 1, self.color),
            }
            self.active = false;
        }
    }

    #[inline]
    fn push(&mut self, disp: &mut Display, x: i32, y: i32, color: u32) {
        self.push_with(x, y, color, |rx, ry, rw, rh, rc| {
            if rw == 1 && rh == 1 {
                disp.pixel_pending(rx as f64, ry as f64, rc);
            } else {
                disp.rect_pending(rx as f64, ry as f64, rw as f64, rh as f64, rc, true);
            }
        });
    }

    #[inline]
    fn flush(&mut self, disp: &mut Display) {
        self.flush_with(|rx, ry, rw, rh, rc| {
            if rw == 1 && rh == 1 {
                disp.pixel_pending(rx as f64, ry as f64, rc);
            } else {
                disp.rect_pending(rx as f64, ry as f64, rw as f64, rh as f64, rc, true);
            }
        });
    }

    #[inline]
    fn push_to_vec(&mut self, out: &mut Vec<(i32, i32, i32, i32, u32)>, x: i32, y: i32, color: u32) {
        self.push_with(x, y, color, |rx, ry, rw, rh, rc| {
            out.push((rx, ry, rw, rh, rc));
        });
    }

    #[inline]
    fn flush_to_vec(&mut self, out: &mut Vec<(i32, i32, i32, i32, u32)>) {
        self.flush_with(|rx, ry, rw, rh, rc| {
            out.push((rx, ry, rw, rh, rc));
        });
    }
}

fn apply_image_json_array(disp: &mut Display, w: i32, h: i32, arr: &[Value]) {
    let max_x = w.min(disp.width as i32);
    let max_y = h.min(disp.height as i32);
    if max_x <= 0 || max_y <= 0 {
        return;
    }
    let mut emitter = PixelRunEmitter::new();
    let (mut px, mut py) = (1i32, 1i32);
    for item in arr {
        if px > max_x {
            break;
        }
        if py <= max_y {
            emitter.push(disp, px, py, json_color_to_id(item));
        }
        py += 1;
        if py > h {
            py = 1;
            px += 1;
        }
    }
    emitter.flush(disp);
}

/// Colourise packed 16-byte ray records (see Camera.lua __scxProbe) the same
/// way Camera.lua simpleDraw does and push the pixels into the host display.
fn apply_camera_records(disp: &mut Display, bin: &[u8], time: f64, xoff: i32, yoff: i32, scale: i32) {
    let idx = (((time.clamp(0.0, 1.0)) * 9.0).floor() as usize).min(9);
    let tm = CAM_DARK[idx];
    let sky = {
        let (r, g, b) = CAM_SKY[idx];
        (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
    };
    let mut pos = 0usize;
    while pos + 16 <= bin.len() {
        let rec = &bin[pos..pos + 16];
        pos += 16;
        let kind = rec[0];
        let mat = rec[1];
        let nx = i16::from_le_bytes([rec[6], rec[7]]) as f32 / 32767.0;
        let ny = i16::from_le_bytes([rec[8], rec[9]]) as f32 / 32767.0;
        let nz = i16::from_le_bytes([rec[10], rec[11]]) as f32 / 32767.0;
        let sx = u16::from_le_bytes([rec[12], rec[13]]) as i32;
        let sy = u16::from_le_bytes([rec[14], rec[15]]) as i32;
        let (r, g, b) = if kind == 0 {
            sky
        } else {
            let base = match kind {
                1 | 2 => cam_texel(kind, mat).unwrap_or(sky),
                3 | 4 => (
                    rec[2] as f32 / 255.0,
                    rec[3] as f32 / 255.0,
                    rec[4] as f32 / 255.0,
                ),
                5 => sky,
                6 => (0.921569, 0.717647, 0.0),
                7 => (1.0, 0.0, 0.0),
                8 => (0x38 as f32 / 255.0, 0x31 as f32 / 255.0, 0x12 as f32 / 255.0),
                _ => sky,
            };
            let nm = if kind == 5 {
                1.0
            } else {
                let d = -(CAM_SUN.0 * nx + CAM_SUN.1 * ny + CAM_SUN.2 * nz);
                d * 0.4 + 0.4
            };
            let k = tm * nm;
            (base.0 * k, base.1 * k, base.2 * k)
        };
        let sc = if scale < 1 { 1 } else if scale > 8 { 8 } else { scale };
        let cid = cam_id(r, g, b);
        let bx = (sx - 1) * sc + 1 + xoff;
        let by = (sy - 1) * sc + 1 + yoff;
        if sc == 1 {
            disp.pixel_pending(bx as f64, by as f64, cid);
        } else {
            disp.rect_pending(bx as f64, by as f64, sc as f64, sc as f64, cid, true);
        }
    }
}

fn make_host(
    lua: &Lua,
    cid: u32,
    conn: SharedConn,
    out: SharedOut,
    files: SharedFiles,
    displays: SharedDisplays,
    fonts: Rc<RefCell<HashMap<String, Arc<crate::display::FontData>>>>,
) -> mlua::Result<Table> {
    let t = lua.create_table()?;

    {
        let files = files.clone();
        t.set(
            "file",
            lua.create_function(move |_lua, path: String| -> mlua::Result<Option<String>> {
                Ok(files.borrow().get(&path).cloned())
            })?,
        )?;
    }
    {
        let out = out.clone();
        t.set(
            "log",
            lua.create_function(move |_lua, s: String| {
                out.borrow_mut().logs.push(s);
                Ok(())
            })?,
        )?;
    }
    {
        let out = out.clone();
        t.set(
            "chat",
            lua.create_function(move |_lua, s: String| {
                out.borrow_mut().chats.push(s);
                Ok(())
            })?,
        )?;
    }
    {
        let out = out.clone();
        t.set(
            "alert",
            lua.create_function(move |_lua, (m, d): (String, Option<f64>)| {
                out.borrow_mut().alerts.push((m, d.unwrap_or(5.0)));
                Ok(())
            })?,
        )?;
    }
    {
        t.set(
            "json_file",
            lua.create_function(move |lua, path: String| -> mlua::Result<LV> {
                match read_mod_json(&path) {
                    Some(v) => lua.to_value(&v),
                    None => Ok(LV::Nil),
                }
            })?,
        )?;
    }
    {
        t.set(
            "get_font",
            lua.create_function(move |lua, name: String| -> mlua::Result<LV> {
                match crate::fonts::get_font(&name) {
                    Some(asset) => Ok(LV::Table(crate::fonts::font_to_lua(lua, &asset)?)),
                    None => Ok(LV::Nil),
                }
            })?,
        )?;
        t.set(
            "get_font_names",
            lua.create_function(move |lua, _: ()| -> mlua::Result<Table> {
                let tbl = lua.create_table()?;
                for (i, n) in crate::fonts::get_font_names().iter().enumerate() {
                    tbl.raw_set(i + 1, lua.create_string(n)?)?;
                }
                Ok(tbl)
            })?,
        )?;
        t.set(
            "get_examples",
            lua.create_function(move |lua, _: ()| -> mlua::Result<LV> {
                match crate::fonts::get_examples() {
                    Some(v) => lua.to_value(&v),
                    None => Ok(LV::Nil),
                }
            })?,
        )?;
        t.set(
            "get_languages",
            lua.create_function(move |lua, _: ()| -> mlua::Result<Table> {
                let tbl = lua.create_table()?;
                for (i, n) in crate::fonts::get_languages().iter().enumerate() {
                    tbl.raw_set(i + 1, lua.create_string(n)?)?;
                }
                Ok(tbl)
            })?,
        )?;
    }
    {
        t.set(
            "json_parse",
            lua.create_function(move |lua, s: String| -> mlua::Result<LV> {
                match serde_json::from_str::<Value>(&s) {
                    Ok(v) => lua.to_value(&v),
                    Err(_) => Ok(LV::Nil),
                }
            })?,
        )?;
        t.set(
            "json_file_exists",
            lua.create_function(move |_lua, path: String| -> mlua::Result<Option<bool>> {
                match mod_rel_path(&path) {
                    Some(p) => Ok(Some(p.is_file())),
                    None => Ok(None),
                }
            })?,
        )?;
    }
    {
        let out = out.clone();
        t.set(
            "cmd",
            lua.create_function(
                move |lua, (comp, comp_id, method, args): (String, u32, String, LV)| {
                    let args_json = match args {
                        LV::Nil => Value::Null,
                        v => lua.from_value::<Value>(v)?,
                    };
                    let arr: Vec<Value> = match args_json {
                        Value::Null => Vec::new(),
                        Value::Array(a) => a,
                        other => vec![other],
                    };
                    let cmd = json!({"c": comp, "i": comp_id, "m": method, "a": arr});
                    out.borrow_mut().cmds.push(cmd);
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let conn = conn.clone();
        let out = out.clone();
        t.set(
            "rpc",
            lua.create_function(
                move |lua, (comp, comp_id, method, args): (String, u32, String, LV)| {
                    let args_json = match args {
                        LV::Nil => Value::Null,
                        v => lua.from_value::<Value>(v)?,
                    };
                    let arr: Vec<Value> = match args_json {
                        Value::Null => Vec::new(),
                        Value::Array(a) => a,
                        other => vec![other],
                    };
                    // Commands queued by this tick so far are applied by the
                    // game before the synchronous RPC, preserving set->get
                    // ordering within a tick.
                    let cmds = {
                        let mut o = out.borrow_mut();
                        let c = std::mem::take(&mut o.cmds);
                        if c.is_empty() { None } else { Some(c) }
                    };
                    let res = conn
                        .borrow_mut()
                        .rpc(cid, &comp, comp_id, &method, arr, cmds)
                        .map_err(|e| a_err(format!("RPC {}.{}: {}", comp, method, e)))?;
                    lua.to_value(&res)
                },
            )?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_get_pixel",
            lua.create_function(move |_lua, (did, x, y): (u32, i32, i32)| -> mlua::Result<Option<u32>> {
                let mut d = displays.borrow_mut();
                let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                // Original Display.getPixel sees pixels drawn earlier in the
                // same tick even before the next commit flushes pending ops.
                disp.flush_pending();
                Ok(disp.get_pixel(x, y))
            })?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_camera_color",
            lua.create_function(
                move |_lua, (did, hex, time, xoff, yoff, scale): (u32, String, f64, i32, i32, i32)| {
                    let bin = cam_hex_decode(hex.as_bytes());
                    let mut d = displays.borrow_mut();
                    let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                    apply_camera_records(disp, &bin, time, xoff, yoff, scale);
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_pixels_packed",
            lua.create_function(move |_lua, (did, tbl): (u32, Table)| {
                let mut d = displays.borrow_mut();
                let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                for v in tbl.sequence_values::<f64>() {
                    let v = v?;
                    let iv = v as u64;
                    let color = (iv & 0xFF_FFFF) as u32;
                    let q = iv >> 24;
                    let x = (q & 2047) as i32;
                    let y = (q >> 11) as i32;
                    disp.pixel_pending(x as f64, y as f64, color);
                }
                Ok(())
            })?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_load_image",
            lua.create_function(
                move |_lua, (did, w, h, path, _custom): (u32, i32, i32, String, Option<LV>)| -> mlua::Result<bool> {
                    if w <= 0 || h <= 0 {
                        return Ok(false);
                    }
                    let Some(val) = read_mod_json(&path) else {
                        return Ok(false);
                    };
                    let Some(arr) = val.as_array() else {
                        return Ok(false);
                    };
                    let mut d = displays.borrow_mut();
                    let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                    apply_image_json_array(disp, w, h, arr);
                    Ok(true)
                },
            )?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_pixels_many",
            lua.create_function(move |_lua, (did, tbl): (u32, Table)| -> mlua::Result<()> {
                let mut d = displays.borrow_mut();
                let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                let dw = disp.width as i32;
                let dh = disp.height as i32;
                let mut emitter = PixelRunEmitter::new();
                tbl.for_each_value::<f64>(|v| {
                    if v.is_finite() && v >= 0.0 {
                        let iv = v as u64;
                        let color = (iv & 0xFF_FFFF) as u32;
                        let x = ((iv >> 24) & 0x3FFF) as i32;
                        let y = ((iv >> 38) & 0x3FFF) as i32;
                        if x >= 1 && x <= dw && y >= 1 && y <= dh {
                            emitter.push(disp, x, y, color);
                        }
                    }
                    Ok(())
                })?;
                emitter.flush(disp);
                Ok(())
            })?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_draw_table",
            lua.create_function(move |lua, (did, tbl): (u32, Table)| -> mlua::Result<()> {
                let (dw, dh) = {
                    let d = displays.borrow();
                    let disp = d.get(&did).ok_or_else(|| a_err("unknown display"))?;
                    (disp.width as i32, disp.height as i32)
                };
                let n = tbl.raw_len();
                if n == 0 {
                    return Ok(());
                }
                let k_x = lua.create_string("x")?;
                let k_y = lua.create_string("y")?;
                let k_color = lua.create_string("color")?;
                let k_sc_type = lua.create_string("__sc_type")?;
                let k_r = lua.create_string("r")?;
                let k_g = lua.create_string("g")?;
                let k_b = lua.create_string("b")?;
                let tbl_has_mt = tbl.metatable().is_some();
                let mut emitter = PixelRunEmitter::new();
                let mut runs: Vec<(i32, i32, i32, i32, u32)> = Vec::new();
                for i in 1..=n {
                    let item = if tbl_has_mt {
                        tbl.get::<LV>(i)?
                    } else {
                        tbl.raw_get::<LV>(i)?
                    };
                    let px = match item {
                        LV::Table(t) => t,
                        LV::Nil => continue,
                        _ => {
                            return Err(a_err(format!(
                                "drawFromTable: expected table at index {}",
                                i
                            )));
                        }
                    };
                    let xv = table_get_fast(&px, &k_x)?;
                    if matches!(xv, LV::Nil | LV::Boolean(false)) {
                        continue;
                    }
                    let yv = table_get_fast(&px, &k_y)?;
                    if matches!(yv, LV::Nil | LV::Boolean(false)) {
                        continue;
                    }
                    if let (Some(x), Some(y)) = (lv_as_f64(&xv), lv_as_f64(&yv)) {
                        if !x.is_finite() || !y.is_finite() {
                            continue;
                        }
                        let rx = (x + 0.5).floor() as i32;
                        let ry = (y + 0.5).floor() as i32;
                        if rx < 1 || ry < 1 || rx > dw || ry > dh {
                            continue;
                        }
                    }
                    let cv = table_get_fast(&px, &k_color)?;
                    if matches!(cv, LV::Nil | LV::Boolean(false)) {
                        continue;
                    }
                    let x = lv_coerce_f64(&xv)
                        .ok_or_else(|| a_err(format!("drawFromTable: bad x at index {}", i)))?;
                    let y = lv_coerce_f64(&yv)
                        .ok_or_else(|| a_err(format!("drawFromTable: bad y at index {}", i)))?;
                    if !x.is_finite() || !y.is_finite() {
                        continue;
                    }
                    let rx = (x + 0.5).floor() as i32;
                    let ry = (y + 0.5).floor() as i32;
                    if rx < 1 || ry < 1 || rx > dw || ry > dh {
                        continue;
                    }
                    let cid = lv_color_to_id(&cv, &k_sc_type, &k_r, &k_g, &k_b)?;
                    emitter.push_to_vec(&mut runs, rx, ry, cid);
                }
                emitter.flush_to_vec(&mut runs);
                if !runs.is_empty() {
                    let mut d = displays.borrow_mut();
                    let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                    for (rx, ry, rw, rh, rc) in runs {
                        if rw == 1 && rh == 1 {
                            disp.pixel_pending(rx as f64, ry as f64, rc);
                        } else {
                            disp.rect_pending(rx as f64, ry as f64, rw as f64, rh as f64, rc, true);
                        }
                    }
                }
                Ok(())
            })?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_clear",
            lua.create_function(move |_lua, (did, color): (u32, i64)| {
                let mut d = displays.borrow_mut();
                let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                disp.clear(color as u32);
                Ok(())
            })?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_pixel",
            lua.create_function(move |_lua, (did, x, y, color): (u32, f64, f64, i64)| {
                let mut d = displays.borrow_mut();
                let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                disp.pixel_pending(x, y, color as u32);
                Ok(())
            })?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_line",
            lua.create_function(
                move |_lua, (did, x0, y0, x1, y1, color): (u32, f64, f64, f64, f64, i64)| {
                    let mut d = displays.borrow_mut();
                    let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                    disp.line_pending(x0, y0, x1, y1, color as u32);
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_circle",
            lua.create_function(
                move |_lua, (did, x, y, r, color, filled): (u32, f64, f64, f64, i64, bool)| {
                    let mut d = displays.borrow_mut();
                    let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                    disp.circle_pending(x, y, r, color as u32, filled);
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_triangle",
            lua.create_function(
                move |_lua,
                      (did, x1, y1, x2, y2, x3, y3, color, filled): (
                    u32,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    i64,
                    Option<bool>,
                )| {
                    let mut d = displays.borrow_mut();
                    let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                    disp.triangle_pending(
                        x1,
                        y1,
                        x2,
                        y2,
                        x3,
                        y3,
                        color as u32,
                        filled.unwrap_or(false),
                    );
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_rect",
            lua.create_function(
                move |_lua,
                      (did, x, y, w, h, color, filled): (
                    u32,
                    f64,
                    f64,
                    f64,
                    f64,
                    i64,
                    bool,
                )| {
                    let mut d = displays.borrow_mut();
                    let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                    disp.rect_pending(x, y, w, h, color as u32, filled);
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_points",
            lua.create_function(move |_lua, (did, pts, color): (u32, Vec<f64>, i64)| {
                let mut d = displays.borrow_mut();
                let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                let flat: Vec<i32> = pts.iter().map(|v| (*v + 0.5).floor() as i32).collect();
                disp.points_pending(flat, color as u32);
                Ok(())
            })?,
        )?;
    }
    {
        let displays = displays.clone();
        let fonts = fonts.clone();
        t.set(
            "disp_text",
            lua.create_function(
                move |_lua,
                      (did, x, y, text, color, fname, font_tbl, maxw, wrap): (
                    u32,
                    f64,
                    f64,
                    String,
                    i64,
                    String,
                    LV,
                    Option<f64>,
                    Option<bool>,
                )| {
                    let cached = fonts.borrow().get(&fname).cloned();
                    let font = match cached {
                        Some(f) => f,
                        None => {
                            let tbl = match font_tbl {
                                LV::Table(t) => t,
                                _ => return Err(a_err("drawText: font must be a table")),
                            };
                            let fd = font_from_lua_table(&tbl)?;
                            fonts.borrow_mut().insert(fname.clone(), fd.clone());
                            fd
                        }
                    };
                    let mut d = displays.borrow_mut();
                    let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                    let default_w = disp.width as f64;
                    disp.text_pending(
                        x,
                        y,
                        text,
                        color as u32,
                        font,
                        maxw.unwrap_or(default_w),
                        wrap.unwrap_or(true),
                    );
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_set_clip",
            lua.create_function(move |_lua, (did, x, y, w, h): (u32, f64, f64, f64, f64)| {
                let mut d = displays.borrow_mut();
                let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                disp.set_clip(x, y, w, h);
                Ok(())
            })?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_reset_clip",
            lua.create_function(move |_lua, did: u32| {
                let mut d = displays.borrow_mut();
                let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                disp.reset_clip();
                Ok(())
            })?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_update",
            lua.create_function(move |_lua, did: u32| {
                let mut d = displays.borrow_mut();
                let is_multi = d
                    .get(&did)
                    .ok_or_else(|| a_err("unknown display"))?
                    .multi()
                    .is_some();
                if !is_multi {
                    let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                    disp.update();
                    return Ok(());
                }
                // Native multidisplay: apply the composite ops, then blit
                // each grid slice into its physical display and schedule
                // that display's mirror commit.
                let mut comp = d.remove(&did).ok_or_else(|| a_err("unknown display"))?;
                comp.apply_pending_now();
                let info = match comp.multi() {
                    Some(i) => i.clone(),
                    None => {
                        d.insert(did, comp);
                        return Ok(());
                    }
                };
                let cols = info.cols.max(1) as usize;
                let rows = info.rows.max(1) as usize;
                let cw = (comp.width as usize / cols).max(1);
                let ch = (comp.height as usize / rows).max(1);
                for (i, cid) in info.children.iter().enumerate() {
                    let col = i % cols;
                    let row = i / cols;
                    if let Some(mut child) = d.remove(cid) {
                        child.blit_from(&comp, col * cw, row * ch, cw, ch);
                        d.insert(*cid, child);
                    }
                }
                d.insert(did, comp);
                Ok(())
            })?,

        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_multi_new",
            lua.create_function(
                move |_lua, (ids, cols, rows, w, h): (Table, u32, u32, u32, u32)| -> mlua::Result<u32> {
                    let mut child_ids: Vec<u32> = Vec::new();
                    for v in ids.sequence_values::<u32>() {
                        child_ids.push(v?);
                    }
                    if child_ids.is_empty()
                        || cols == 0
                        || rows == 0
                        || child_ids.len() != (cols as usize) * (rows as usize)
                    {
                        return Err(a_err("bad multidisplay dimensions"));
                    }
                    if w == 0 || h == 0 || w > 1024 || h > 1024 {
                        return Err(a_err("bad multidisplay size"));
                    }
                    let mut d = displays.borrow_mut();
                    for cid in &child_ids {
                        let c = d
                            .get(cid)
                            .ok_or_else(|| a_err("multidisplay child not found"))?;
                        if c.width != w || c.height != h {
                            return Err(a_err("multidisplay child size mismatch"));
                        }
                    }
                    let tw = w
                        .checked_mul(cols)
                        .filter(|v| *v <= 4096)
                        .ok_or_else(|| a_err("multidisplay too wide"))?;
                    let th = h
                        .checked_mul(rows)
                        .filter(|v| *v <= 4096)
                        .ok_or_else(|| a_err("multidisplay too tall"))?;
                    let mut mid: u32 = 0x7F00_0000;
                    while d.contains_key(&mid) {
                        mid = mid.wrapping_add(1);
                        if mid == 0 {
                            return Err(a_err("no multidisplay id"));
                        }
                    }
                    d.insert(
                        mid,
                        crate::display::Display::new_multi(mid, tw, th, child_ids, cols, rows),
                    );
                    Ok(mid)
                },
            )?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_get_threshold",
            lua.create_function(move |_lua, did: u32| -> mlua::Result<f64> {
                let d = displays.borrow();
                let disp = d.get(&did).ok_or_else(|| a_err("unknown display"))?;
                Ok(disp.threshold())
            })?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_set_threshold",
            lua.create_function(move |_lua, (did, v): (u32, f64)| {
                let mut d = displays.borrow_mut();
                let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                disp.set_threshold(v);
                Ok(())
            })?,
        )?;
    }
    // --- async HTTP (WinHTTP) ---
    {
        t.set(
            "http_start",
            lua.create_function(move |_lua, (url, timeout): (String, Option<u32>)| {
                crate::http::start(url, timeout.unwrap_or(10_000), cid).map_err(a_err)
            })?,
        )?;
        t.set(
            "http_poll",
            lua.create_function(move |lua, _: ()| {
                let list = crate::http::poll(cid);
                let out = lua.create_table()?;
                for (i, d) in list.into_iter().enumerate() {
                    let e = lua.create_table()?;
                    e.set("id", d.id)?;
                    e.set("ok", d.ok)?;
                    e.set("status", d.status)?;
                    // Lua strings are binary-safe: pass raw bytes (JPEG etc.)
                    e.set("body", lua.create_string(&d.body)?)?;
                    e.set("err", d.err)?;
                    out.raw_set(i + 1, e)?;
                }
                Ok(out)
            })?,
        )?;
    }
    // --- world-local LAN bus between computers ---
    {
        t.set(
            "net_send",
            lua.create_function(move |lua, (channel, payload): (String, LV)| {
                let v: Value = match payload {
                    LV::Nil => Value::Null,
                    v => lua.from_value::<Value>(v)?,
                };
                Ok(crate::net::send(cid, &channel, v))
            })?,
        )?;
        t.set(
            "net_recv",
            lua.create_function(move |lua, channel: String| {
                let list = crate::net::recv(cid, &channel);
                let out = lua.create_table()?;
                for (i, (from, seq, payload)) in list.into_iter().enumerate() {
                    let e = lua.create_table()?;
                    e.set("from", from)?;
                    e.set("seq", seq)?;
                    e.set("data", lua.to_value(&payload)?)?;
                    out.raw_set(i + 1, e)?;
                }
                Ok(out)
            })?,
        )?;
        t.set(
            "net_clear",
            lua.create_function(move |_lua, channel: String| {
                crate::net::clear(cid, &channel);
                Ok(())
            })?,
        )?;
    }
    // --- metrics ---
    {
        let peak = Rc::new(Cell::new(0usize));
        let peak_m = peak.clone();
        let peak_r = peak.clone();
        t.set(
            "perf_mem",
            lua.create_function(move |lua, _: ()| {
                let mem = lua.used_memory();
                if mem > peak_m.get() {
                    peak_m.set(mem);
                }
                Ok(mem as f64 / 1024.0)
            })?,
        )?;
        t.set(
            "perf_peak",
            lua.create_function(move |_lua, _: ()| Ok(peak_r.get() as f64 / 1024.0))?,
        )?;
        t.set(
            "perf_reset_peak",
            lua.create_function(move |lua, _: ()| {
                peak.set(lua.used_memory());
                Ok(())
            })?,
        )?;
    }
    // --- custom fonts + sprite blit ---
    {
        let fonts = fonts.clone();
        t.set(
            "disp_font_register",
            lua.create_function(move |_lua, (name, tbl): (String, LV)| {
                let tbl = match tbl {
                    LV::Table(t) => t,
                    _ => return Err(a_err("font must be a table")),
                };
                let fd = font_from_lua_table(&tbl)?;
                fonts.borrow_mut().insert(name, fd);
                Ok(true)
            })?,
        )?;
    }
    {
        let displays = displays.clone();
        t.set(
            "disp_sprite",
            lua.create_function(
                move |lua,
                      (did, x, y, w, h, pixels, transparent): (
                    u32,
                    i32,
                    i32,
                    u32,
                    u32,
                    Table,
                    LV,
                )| {
                    if w == 0 || h == 0 || w > 2048 || h > 2048 {
                        return Err(a_err("bad sprite size"));
                    }
                    let k_sc = lua.create_string("__sc_type")?;
                    let k_r = lua.create_string("r")?;
                    let k_g = lua.create_string("g")?;
                    let k_b = lua.create_string("b")?;
                    let transparent_id: Option<u32> = match &transparent {
                        LV::Nil => None,
                        v => Some(lv_color_to_id(v, &k_sc, &k_r, &k_g, &k_b)?),
                    };
                    let mut d = displays.borrow_mut();
                    let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                    let mut drawn = 0u32;
                    for iy in 0..h {
                        for ix in 0..w {
                            let idx = iy * w + ix + 1;
                            let v: LV = pixels.raw_get(idx)?;
                            if matches!(v, LV::Nil) {
                                continue;
                            }
                            let cid = lv_color_to_id(&v, &k_sc, &k_r, &k_g, &k_b)?;
                            if Some(cid) == transparent_id {
                                continue;
                            }
                            disp.pixel_pending(
                                (x + ix as i32) as f64,
                                (y + iy as i32) as f64,
                                cid,
                            );
                            drawn += 1;
                        }
                    }
                    Ok(drawn)
                },
            )?,
        )?;
    }
    // --- built-in media player (yt-dlp + ffmpeg + Speaker tones) ---
    {
        t.set(
            "player_start",
            lua.create_function(
                move |_lua,
                      (url, display_id, x, y, w, h, speaker_id, audio_mode, audio_delay_ms): (
                    String,
                    u32,
                    u32,
                    u32,
                    u32,
                    u32,
                    Option<u32>,
                    Option<String>,
                    Option<i64>,
                )| {
                    crate::media::start_with_audio(
                        cid,
                        url,
                        display_id,
                        x,
                        y,
                        w,
                        h,
                        speaker_id,
                        audio_mode.as_deref().unwrap_or("pc"),
                        audio_delay_ms.unwrap_or(-1),
                    )
                    .map_err(a_err)
                },
            )?,
        )?;
        t.set(
            "player_stop",
            lua.create_function(move |_lua, _: ()| {
                crate::media::stop(cid);
                Ok(())
            })?,
        )?;
        t.set(
            "player_status",
            lua.create_function(move |_lua, _: ()| Ok(crate::media::status(cid)))?,
        )?;
        t.set(
            "player_set_delay",
            lua.create_function(move |_lua, ms: i64| {
                crate::media::set_delay(cid, ms);
                Ok(())
            })?,
        )?;
        t.set(
            "player_pause",
            lua.create_function(move |_lua, paused: bool| {
                crate::media::set_paused(cid, paused);
                Ok(())
            })?,
        )?;
        t.set(
            "player_seek",
            lua.create_function(move |_lua, ms: i64| {
                crate::media::seek_ms(cid, ms.max(0) as u64);
                Ok(())
            })?,
        )?;
        t.set(
            "player_set_volume",
            lua.create_function(move |_lua, v: f64| {
                crate::media::set_volume(cid, v as f32);
                Ok(())
            })?,
        )?;
        t.set(
            "player_get_volume",
            lua.create_function(move |_lua, _: ()| Ok(crate::media::get_volume(cid) as f64))?,
        )?;
        t.set(
            "player_pos",
            lua.create_function(move |lua, _: ()| {
                let tbl = lua.create_table()?;
                tbl.set("pos", crate::media::get_pos_ms(cid))?;
                tbl.set("dur", crate::media::get_dur_ms(cid))?;
                tbl.set("paused", crate::media::is_paused(cid))?;
                tbl.set("status", crate::media::status(cid))?;
                Ok(tbl)
            })?,
        )?;
    }
    {
        let displays = displays.clone();
        let out = out.clone();
        t.set(
            "player_pump",
            lua.create_function(move |_lua, _: ()| {
                let p = crate::media::poll(cid);
                for (sp, pitch, note, dur) in p.notes {
                    out.borrow_mut()
                        .cmds
                        .push(crate::media::note_cmd(sp, pitch, note, dur));
                }
                if let Some((did, x, y, w, h, rgb)) = p.frame {
                    let mut d = displays.borrow_mut();
                    let is_multi = d
                        .get(&did)
                        .and_then(|disp| disp.multi())
                        .is_some();
                    if is_multi {
                        if let Some(mut comp) = d.remove(&did) {
                            comp.set_frame_rgb24_rect(x, y, w, h, w, h, &rgb);
                            comp.apply_pending_now();
                            if let Some(info) = comp.multi().cloned() {
                                let cols = info.cols.max(1) as usize;
                                let rows = info.rows.max(1) as usize;
                                let cw = (comp.width as usize / cols).max(1);
                                let ch = (comp.height as usize / rows).max(1);
                                for (i, child_id) in info.children.iter().enumerate() {
                                    let col = i % cols;
                                    let row = i / cols;
                                    if let Some(mut child) = d.remove(child_id) {
                                        child.blit_from(&comp, col * cw, row * ch, cw, ch);
                                        d.insert(*child_id, child);
                                    }
                                }
                            }
                            d.insert(did, comp);
                        }
                    } else if let Some(disp) = d.get_mut(&did) {
                        disp.set_frame_rgb24_rect(x, y, w, h, w, h, &rgb);
                    }
                }
                Ok(())
            })?,
        )?;
    }
    // --- open a URL in the system default browser ---
    t.set(
        "open_url",
        lua.create_function(move |_lua, url: String| {
            crate::shell::open_url(&url).map_err(a_err)
        })?,
    )?;
    // --- JPEG image blit (decoded in Rust, nearest-neighbour scaled) ---
    {
        let displays = displays.clone();
        t.set(
            "disp_jpeg",
            lua.create_function(
                move |lua,
                      (did, x, y, w, h, data, transparent): (
                    u32,
                    i32,
                    i32,
                    u32,
                    u32,
                    mlua::String,
                    LV,
                )| {
                    if w == 0 || h == 0 || w > 4096 || h > 4096 {
                        return Err(a_err("bad jpeg size"));
                    }
                    let bytes = data.as_bytes();
                    let mut dec = jpeg_decoder::Decoder::new(std::io::Cursor::new(&bytes[..]));
                    let pixels = dec
                        .decode()
                        .map_err(|e| a_err(format!("jpeg decode: {}", e)))?;
                    let info = dec.info().ok_or_else(|| a_err("jpeg info missing"))?;
                    let sw = info.width as usize;
                    let sh = info.height as usize;
                    if sw == 0 || sh == 0 {
                        return Err(a_err("empty jpeg"));
                    }
                    let fmt = info.pixel_format;
                    let k_sc = lua.create_string("__sc_type")?;
                    let k_r = lua.create_string("r")?;
                    let k_g = lua.create_string("g")?;
                    let k_b = lua.create_string("b")?;
                    let transparent_id: Option<u32> = match &transparent {
                        LV::Nil => None,
                        v => Some(lv_color_to_id(v, &k_sc, &k_r, &k_g, &k_b)?),
                    };
                    let mut d = displays.borrow_mut();
                    let disp = d.get_mut(&did).ok_or_else(|| a_err("unknown display"))?;
                    let mut drawn = 0u32;
                    for dy in 0..h as usize {
                        let sy = dy * sh / h as usize;
                        for dx in 0..w as usize {
                            let sx = dx * sw / w as usize;
                            let idx = sy * sw + sx;
                            let (r, g, b) = match fmt {
                                jpeg_decoder::PixelFormat::RGB24 => {
                                    let p = idx * 3;
                                    if p + 2 >= pixels.len() {
                                        continue;
                                    }
                                    (pixels[p], pixels[p + 1], pixels[p + 2])
                                }
                                jpeg_decoder::PixelFormat::L8 => {
                                    let v = pixels.get(idx).copied().unwrap_or(0);
                                    (v, v, v)
                                }
                                jpeg_decoder::PixelFormat::L16 => {
                                    let v = pixels.get(idx * 2).copied().unwrap_or(0);
                                    (v, v, v)
                                }
                                jpeg_decoder::PixelFormat::CMYK32 => {
                                    let p = idx * 4;
                                    if p + 3 >= pixels.len() {
                                        continue;
                                    }
                                    let c = pixels[p] as u32;
                                    let m = pixels[p + 1] as u32;
                                    let yy = pixels[p + 2] as u32;
                                    let k = pixels[p + 3] as u32;
                                    let ik = 255 - k;
                                    (
                                        (((255 - c) * ik) / 255) as u8,
                                        (((255 - m) * ik) / 255) as u8,
                                        (((255 - yy) * ik) / 255) as u8,
                                    )
                                }
                                _ => continue,
                            };
                            let cid = ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
                            if Some(cid) == transparent_id {
                                continue;
                            }
                            disp.pixel_pending(
                                (x + dx as i32) as f64,
                                (y + dy as i32) as f64,
                                cid,
                            );
                            drawn += 1;
                        }
                    }
                    Ok(drawn)
                },
            )?,
        )?;
    }
    Ok(t)
}

impl Drop for Computer {
    fn drop(&mut self) {
        crate::media::stop(self.cid);
        crate::http::cancel_owner(self.cid);
    }
}

impl Computer {
    pub fn new(
        cid: u32,
        conn: SharedConn,
        components: Value,
        files: HashMap<String, String>,
    ) -> Result<Self, String> {
        let files = Rc::new(RefCell::new(files));
        let displays = Rc::new(RefCell::new(create_displays(&components)));
        let out = Rc::new(RefCell::new(TickOut::default()));
        let deadline = Arc::new(Mutex::new(Instant::now() + Duration::from_secs(1)));
        let (lua, env) = build_lua(
            cid,
            conn.clone(),
            &components,
            files.clone(),
            displays.clone(),
            out.clone(),
            deadline.clone(),
        )?;
        let dcount = displays.borrow().len();
        crate::hlog(&format!("comp_open cid={} displays={}", cid, dcount));
        Ok(Computer {
            cid,
            conn,
            components,
            files,
            displays,
            out,
            lua,
            env,
            deadline,
        })
    }

    pub fn display_scene(&self, did: u32) -> Option<Vec<Vec<u8>>> {
        self.displays.borrow().get(&did).map(|d| {
            if d.is_mirror() {
                d.scene_blocks()
            } else {
                vec![d.scene_block()]
            }
        })
    }

    fn begin_budget(&self) {
        *self.deadline.lock().unwrap() =
            Instant::now() + Duration::from_millis(LUA_TIME_BUDGET_MS);
    }

    fn gc_count(&self) -> f64 {
        self.lua.used_memory() as f64 / 1024.0
    }

    fn finish(
        &mut self,
        ok: bool,
        err: Option<String>,
        extra: Map<String, Value>,
        mem_old: f64,
        mem_new: f64,
    ) -> Response {
        let mut body = self.out.borrow_mut().drain_json();
        let obj = body.as_object_mut().unwrap();
        obj.insert("ok".into(), Value::Bool(ok));
        if let Some(ref e) = err {
            obj.insert("e".into(), Value::String(e.clone()));
        }
        obj.insert("mem".into(), json!([mem_old, mem_new]));
        for (k, v) in extra {
            obj.insert(k, v);
        }
        let mut bins = Vec::new();
        {
            let mut d = self.displays.borrow_mut();
            for disp in d.values_mut() {
                if disp.is_mirror() {
                    for b in disp.commit_mirror_blocks() {
                        bins.push(b);
                    }
                } else if let Some(b) = disp.commit() {
                    bins.push(b);
                }
            }
        }
        if !bins.is_empty() {
            obj.insert("bins".into(), json!(bins.len()));
        }
        if !ok {
            crate::hlog(&format!("cid={} ERR {}", self.cid, err.as_deref().unwrap_or("?")));
        }
        Response { body, bins }
    }

    pub fn reset(
        &mut self,
        files: Option<HashMap<String, String>>,
        components: Option<Value>,
    ) -> Response {
        crate::media::stop(self.cid);
        crate::http::cancel_owner(self.cid);
        if let Some(f) = files {
            *self.files.borrow_mut() = f;
        }
        if let Some(c) = components {
            self.components = c;
            let fresh = create_displays(&self.components);
            let mut d = self.displays.borrow_mut();
            let had = d.len();
            for (id, disp) in fresh {
                d.entry(id).or_insert(disp);
            }
            crate::hlog(&format!("reset cid={} displays {} -> {}", self.cid, had, d.len()));
        } else {
            crate::hlog(&format!("reset cid={} (no components field)", self.cid));
        }
        let old = 0.0;
        match build_lua(
            self.cid,
            self.conn.clone(),
            &self.components,
            self.files.clone(),
            self.displays.clone(),
            self.out.clone(),
            self.deadline.clone(),
        ) {
            Ok((lua, env)) => {
                self.lua = lua;
                self.env = env;
                let new = self.gc_count();
                self.finish(true, None, Map::new(), old, new)
            }
            Err(e) => self.finish(false, Some(e), Map::new(), old, old),
        }
    }

    pub fn require(&mut self, path: &str) -> Response {
        let mem_old = self.gc_count();
        self.begin_budget();
        let res: Result<LV, mlua::Error> = (|| {
            let req: Function = self.env.get("require")?;
            req.call::<LV>(path)
        })();
        let mem_new = self.gc_count();
        let (ok, err) = match res {
            Ok(_) => (true, None),
            Err(e) => (false, Some(normalize_lua_error(&e))),
        };
        self.finish(ok, err, Map::new(), mem_old, mem_new)
    }

    pub fn call(&mut self, name: &str, args: Vec<Value>, state: Option<Value>) -> Response {
        let t0 = Instant::now();
        let mem_old = self.gc_count();
        let r = (|| -> Result<bool, mlua::Error> {
            match &state {
                Some(st) => {
                    let is_delta = st.get("full").and_then(|v| v.as_bool()) == Some(false);
                    let lv = self.lua.to_value(st)?;
                    if !is_delta {
                        self.lua.globals().set("SCX_STATE", lv)?;
                    } else {
                        let globals = self.lua.globals();
                        let cur: LV = globals.get("SCX_STATE")?;
                        let mut merged = false;
                        if let (LV::Table(dst), LV::Table(src)) = (&cur, &lv) {
                            for key in ["tick", "time", "power"] {
                                if let Ok(v) = src.get::<LV>(key) {
                                    if !matches!(v, LV::Nil) {
                                        dst.set(key, v)?;
                                    }
                                }
                            }
                            for mapname in ["keyboards", "displays", "registers"] {
                                let src_map: LV = src.get(mapname)?;
                                if let LV::Table(sm) = src_map {
                                    let dst_map: Table = match dst.get::<LV>(mapname)? {
                                        LV::Table(t) => t,
                                        _ => {
                                            let t = self.lua.create_table()?;
                                            dst.set(mapname, t.clone())?;
                                            t
                                        }
                                    };
                                    for pair in sm.pairs::<LV, LV>() {
                                        let (k, v) = pair?;
                                        if let LV::Boolean(b) = v {
                                            if !b {
                                                dst_map.raw_set(k, LV::Nil)?;
                                                continue;
                                            }
                                        }
                                        dst_map.raw_set(k, v)?;
                                    }
                                }
                            }
                            merged = true;
                        }
                        if !merged {
                            globals.set("SCX_STATE", lv)?;
                        }
                    }
                }
                None => {
                    // onLoad/onError/... have no fresh snapshot: drop the
                    // previous tick's state so proxies fall back to RPC.
                    self.lua.globals().set("SCX_STATE", LV::Nil)?;
                }
            }
            // Host pump: deliver completed async HTTP responses to script
            // callbacks before the user callback runs.
            if let Ok(pump) = self.env.get::<LV>("__scx_pump") {
                if let LV::Function(pf) = pump {
                    let _ = pf.call::<()>(());
                }
            }
            if matches!(name, "onPowerLoss" | "onDestroy" | "onLoad" | "onReload") {
                crate::media::stop(self.cid);
            }
            let val: LV = self.env.get(name)?;
            let f = match val {
                LV::Function(f) => f,
                _ => return Ok(false),
            };
            let mut lua_args = Vec::with_capacity(args.len());
            for a in &args {
                lua_args.push(self.lua.to_value(a)?);
            }
            let mv = MultiValue::from_vec(lua_args);
            f.call::<LV>(mv)?;
            Ok(true)
        })();
        let mem_new = self.gc_count();
        let resp = match r {
            Ok(had_fn) => {
                let mut extra = Map::new();
                if !had_fn {
                    extra.insert("nofn".into(), Value::Bool(true));
                }
                self.finish(true, None, extra, mem_old, mem_new)
            }
            Err(e) => self.finish(
                false,
                Some(normalize_lua_error(&e)),
                Map::new(),
                mem_old,
                mem_new,
            ),
        };
        let _ = t0;
        resp
    }
}

pub fn create_displays(components: &Value) -> HashMap<u32, Display> {
    let mut out = HashMap::new();
    let displays_val = components
        .get("Displays")
        .or_else(|| components.get("components").and_then(|c| c.get("Displays")));
    if let Some(list) = displays_val.and_then(|v| v.as_array()) {
        for item in list {
            let id = item.get("id").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let props = item.get("props");
            let w = props
                .and_then(|p| p.get("width"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let h = props
                .and_then(|p| p.get("height"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            if id != 0 && w > 0 && h > 0 && w <= 4096 && h <= 4096 {
                let mut d = Display::new(id, w, h);
                d.set_mirror(true);
                out.insert(id, d);
            }
        }
    }
    out
}

/// Normalize LuaJIT error strings to the form expected by the mod's
/// ErrorParser: `[path "/Main.lua"]:12: message`.
pub fn normalize_lua_error(e: &mlua::Error) -> String {
    let mut s = e.to_string();
    for prefix in [
        "runtime error: ",
        "syntax error: ",
        "error loading code: ",
        "callback error: ",
    ] {
        if let Some(stripped) = s.strip_prefix(prefix) {
            s = stripped.to_string();
        }
    }
    rewrite_locations(&s)
}

fn rewrite_locations(s: &str) -> String {
    let bytes = s.as_bytes();
    let len = s.len();
    let mut out = String::with_capacity(len + 16);
    let mut i = 0usize;
    while i < len {
        let b = bytes[i];
        let candidate_start = if b == b'@' && i + 1 < len && bytes[i + 1] == b'/' {
            Some(i + 1)
        } else if b == b'/' {
            Some(i)
        } else {
            None
        };
        if let Some(start) = candidate_start {
            let mut j = start;
            while j < len {
                let c = bytes[j];
                if c.is_ascii_alphanumeric() || matches!(c, b'/' | b'.' | b'_' | b'-') {
                    j += 1;
                } else {
                    break;
                }
            }
            if j < len && bytes[j] == b':' {
                let mut k = j + 1;
                while k < len && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                if k > j + 1 && k < len && bytes[k] == b':' {
                    let path = &s[start..j];
                    let line = &s[j + 1..k];
                    out.push_str("[path \"");
                    out.push_str(path);
                    out.push_str("\"]:");
                    out.push_str(line);
                    out.push(':');
                    i = k + 1;
                    if i < len && bytes[i] == b' ' {
                        i += 1;
                        out.push(' ');
                    }
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    fn loopback_conn() -> (SharedConn, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local_addr");
        let client = TcpStream::connect(addr).expect("connect loopback");
        let (server, _) = listener.accept().expect("accept loopback");
        (Rc::new(RefCell::new(Conn::new(client).expect("conn"))), server)
    }

    fn flush_display(displays: &SharedDisplays, did: u32) {
        let mut d = displays.borrow_mut();
        let disp = d.get_mut(&did).expect("display exists");
        disp.update();
        let _ = disp.commit_mirror_blocks();
    }

    fn snapshot_pixels(displays: &SharedDisplays, did: u32) -> Vec<u32> {
        let d = displays.borrow();
        let disp = d.get(&did).expect("display exists");
        let mut out = Vec::with_capacity((disp.width * disp.height) as usize);
        for y in 1..=disp.height as i32 {
            for x in 1..=disp.width as i32 {
                out.push(disp.get_pixel(x, y).unwrap_or(0));
            }
        }
        out
    }

    #[test]
    fn color_helpers_match_lua() {
        assert_eq!(hex_str_to_id(b"1C303B"), 0x1C303B);
        assert_eq!(hex_str_to_id(b"ff0a7c"), 0xFF0A7C);
        assert_eq!(hex_str_to_id(b"112233FF"), 0x112233);
        assert_eq!(hex_str_to_id(b"FF"), 0xFF0000);
        assert_eq!(hex_str_to_id(b"FF0A"), 0xFF0A00);
        assert_eq!(hex_str_to_id(b"ZZZZZZ"), 0);
        assert_eq!(hex_str_to_id(b""), 0);

        assert_eq!(num_to_color_id(0x123456 as f64), 0x123456);
        assert_eq!(num_to_color_id(0x11223344 as f64), 0x223344);
        assert_eq!(num_to_color_id(-1.0), 0xFFFFFF);
        assert_eq!(num_to_color_id(f64::NAN), 0);
        assert_eq!(num_to_color_id(f64::INFINITY), 0);

        assert_eq!(color_ch(0.0), 0);
        assert_eq!(color_ch(1.0), 255);
        assert_eq!(color_ch(0.5), 127);
        assert_eq!(color_ch(-0.2), 0);
        assert_eq!(color_ch(1.5), 255);
        assert_eq!(color_ch(f64::NAN), 0);

        assert_eq!(json_color_to_id(&json!("AbCdEf")), 0xABCDEF);
        assert_eq!(json_color_to_id(&json!(0x00FF10)), 0x00FF10);
        assert_eq!(json_color_to_id(&json!(-1)), 0xFFFFFF);
        assert_eq!(
            json_color_to_id(&json!({"__sc_type": "Color", "r": 1.0, "g": 0.0, "b": 0.5})),
            0xFF007F
        );
        assert_eq!(json_color_to_id(&json!({"r": 1.0, "g": 1.0, "b": 1.0})), 0);
        assert_eq!(json_color_to_id(&Value::Null), 0);
    }

    #[test]
    fn image_array_column_major_and_bounds() {
        let mut disp = Display::new(1, 3, 2);
        // Image is 4x3 (larger than 3x2 display) to test skipping & clipping.
        let arr: Vec<Value> = vec![
            // col 1: (1,1)=111111, (1,2)=111111 (coalesces), (1,3)=clipped
            json!("111111"),
            json!("111111"),
            json!("DEAD01"),
            // col 2: (2,1)=222222, (2,2)=333333, (2,3)=clipped
            json!(0x222222),
            json!("333333"),
            json!("DEAD02"),
            // col 3: partial column (3,1)=444444
            json!("444444"),
        ];
        disp.clear(0x000000);
        apply_image_json_array(&mut disp, 4, 3, &arr);
        disp.update();
        let _ = disp.commit_mirror_blocks();
        assert_eq!(disp.get_pixel(1, 1), Some(0x111111));
        assert_eq!(disp.get_pixel(1, 2), Some(0x111111));
        assert_eq!(disp.get_pixel(2, 1), Some(0x222222));
        assert_eq!(disp.get_pixel(2, 2), Some(0x333333));
        assert_eq!(disp.get_pixel(3, 1), Some(0x444444));
        assert_eq!(disp.get_pixel(3, 2), Some(0x000000));

        // Full 4x3 image that exceeds display width 3 must stop cleanly at x > 3.
        let arr2: Vec<Value> = (0..12).map(|i| json!(i * 0x010101)).collect();
        disp.clear(0x000000);
        apply_image_json_array(&mut disp, 4, 3, &arr2);
        disp.update();
        let _ = disp.commit_mirror_blocks();
        assert_eq!(disp.get_pixel(1, 1), Some(0x000000));
        assert_eq!(disp.get_pixel(1, 2), Some(0x010101));
        assert_eq!(disp.get_pixel(2, 1), Some(0x030303));
        assert_eq!(disp.get_pixel(2, 2), Some(0x040404));
        assert_eq!(disp.get_pixel(3, 1), Some(0x060606));
        assert_eq!(disp.get_pixel(3, 2), Some(0x070707));
    }

    #[test]
    fn sandbox_draw_from_table_and_load_image() {
        let (conn, _server) = loopback_conn();
        let components = json!({
            "Displays": [
                {"id": 1, "props": {"width": 16, "height": 16, "scale": 1}},
                {"id": 2, "props": {"width": 16, "height": 16, "scale": 1}},
                {"id": 3, "props": {"width": 16, "height": 16, "scale": 1}},
                {"id": 4, "props": {"width": 256, "height": 256, "scale": 1}},
            ]
        });
        let files: SharedFiles = Rc::new(RefCell::new(HashMap::new()));
        let displays: SharedDisplays = Rc::new(RefCell::new(create_displays(&components)));
        let out: SharedOut = Rc::new(RefCell::new(TickOut::default()));
        let deadline = Arc::new(Mutex::new(Instant::now() + Duration::from_secs(5)));

        let (lua, env) = build_lua(1, conn, &components, files, displays.clone(), out, deadline)
            .expect("build_lua");

        let script = r#"
            local disps = sc.getDisplays()
            local d_ref, d_fast, d_rust = disps[1], disps[2], disps[3]

            local mt_entry = setmetatable({}, {
                __index = function(_, k)
                    if k == "x" then return 11 end
                    if k == "y" then return 12 end
                    if k == "color" then return "00FFAA" end
                end
            })

            local tbl = {
                { x = 1, y = 1, color = sm.color.new(1, 0, 0.5) },
                { x = 2, y = 1, color = "1C303B" },
                { x = 3, y = 1, color = "abcdef" },
                { x = 4, y = 1, color = 0xAABBCC },
                { x = 5, y = 1, color = 0 }, -- black must NOT be skipped
                { x = 6, y = 1, color = {} }, -- non-Color table -> black
                { x = 7, y = 1 }, -- missing color -> skip
                { x = 8, color = "FFFFFF" }, -- missing y -> skip
                { y = 2, color = "FFFFFF" }, -- missing x -> skip
                { x = 2.6, y = 3.4, color = "112233", scale = { x = 4, y = 4 } },
                { x = 0, y = 1, color = "FFFFFF" }, -- out of bounds -> skip
                { x = 99, y = 1, color = "FFFFFF" }, -- out of bounds -> skip
                { x = 1, y = 99, color = "FFFFFF" }, -- out of bounds -> skip
                { x = "9", y = "10", color = "445566" }, -- numeric string coords
                { x = 10, y = 10, color = 0x123456 },
                { x = 10, y = 11, color = 0x123456 },
                mt_entry,
            }

            d_ref.clear(0x777777)
            for i = 1, #tbl do
                local px = tbl[i]
                if px and px.x and px.y and px.color then
                    local nx, ny = tonumber(px.x), tonumber(px.y)
                    local cid = 0
                    local c = px.color
                    if type(c) == "number" then
                        cid = math.floor(c) % 0x1000000
                    elseif type(c) == "string" then
                        local r = tonumber(string.sub(c, 1, 2), 16)
                        local g = tonumber(string.sub(c, 3, 4), 16)
                        local b = tonumber(string.sub(c, 5, 6), 16)
                        if r or g or b then cid = (r or 0) * 65536 + (g or 0) * 256 + (b or 0) end
                    elseif type(c) == "table" and c.__sc_type == "Color" then
                        cid = math.floor(c.r * 255) * 65536 + math.floor(c.g * 255) * 256 + math.floor(c.b * 255)
                    end
                    d_ref.drawPixel(nx, ny, cid)
                end
            end

            d_fast.clear(0x777777)
            d_fast.drawFromTable(tbl)
            -- Second smaller call must not leak tail entries from reused buffer.
            d_fast.drawFromTable({ { x = 14, y = 14, color = "FEDCBA" } })
            d_ref.drawPixel(14, 14, 0xFEDCBA)

            local ok_err = pcall(d_fast.drawFromTable, 123)
            assert(not ok_err, "drawFromTable must reject non-table")

            -- Compare direct HOST.disp_draw_table separately.
            d_rust.clear(0x777777)
            return tbl
        "#;
        let chunk = lua.load(script).set_name("@test_dft.lua");
        let tbl: Table = {
            let f = chunk.into_function().expect("compile script");
            f.set_environment(env.clone()).expect("setfenv");
            f.call(()).expect("run script")
        };

        let host: Table = lua.globals().get("SCX_HOST").expect("SCX_HOST");
        let disp_draw_table: Function = host.get("disp_draw_table").expect("disp_draw_table");
        disp_draw_table.call::<()>((3u32, tbl)).expect("disp_draw_table call");
        {
            let mut d = displays.borrow_mut();
            d.get_mut(&3).unwrap().pixel_pending(14.0, 14.0, 0xFEDCBA);
        }

        flush_display(&displays, 1);
        flush_display(&displays, 2);
        flush_display(&displays, 3);
        let p_ref = snapshot_pixels(&displays, 1);
        let p_fast = snapshot_pixels(&displays, 2);
        let p_rust = snapshot_pixels(&displays, 3);
        assert_eq!(p_fast, p_ref, "drawFromTable (disp_pixels_many) diverged from reference");
        assert_eq!(p_rust, p_ref, "disp_draw_table diverged from reference");
        assert_eq!(displays.borrow().get(&2).unwrap().get_pixel(5, 1), Some(0x000000));
        assert_eq!(displays.borrow().get(&2).unwrap().get_pixel(11, 12), Some(0x00FFAA));
        assert_eq!(displays.borrow().get(&2).unwrap().get_pixel(3, 3), Some(0x112233));

        // Verify disp_load_image rejects non-mod and missing paths.
        let disp_load_image: Function = host.get("disp_load_image").expect("disp_load_image");
        assert!(!disp_load_image
            .call::<bool>((4u32, 256i32, 256i32, "C:/not_in_mod/foo.json", LV::Boolean(true)))
            .unwrap());
        assert!(!disp_load_image
            .call::<bool>((4u32, 256i32, 256i32, "$CONTENT_DATA/DisplayImages/missing_123.json", LV::Nil))
            .unwrap());
        assert!(!disp_load_image
            .call::<bool>((4u32, 0i32, 256i32, "$CONTENT_DATA/DisplayImages/example.json", LV::Nil))
            .unwrap());

        // Verify disp_load_image on example.json if mod dir exists on disk.
        let example_path = "$CONTENT_632be32f-6ebd-414e-a061-d45906ae4dc6/DisplayImages/example.json";
        let has_example = mod_rel_path(example_path).map(|p| p.is_file()).unwrap_or(false);
        if has_example {
            let t0 = Instant::now();
            let loaded = {
                let f = lua
                    .load("local d = sc.getDisplays()[4]; d.clear(0); d.loadImage(256, 256, 'example.json')")
                    .into_function()
                    .unwrap();
                f.set_environment(env.clone()).unwrap();
                f.call::<()>(()).is_ok()
            };
            let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
            assert!(loaded, "d.loadImage example.json failed");
            flush_display(&displays, 4);
            {
                let d = displays.borrow();
                let disp = d.get(&4).unwrap();
                assert_eq!(disp.get_pixel(1, 1), Some(0x1C303B));
                assert_eq!(disp.get_pixel(1, 10), Some(0x1B2F3A));
                assert_eq!(disp.get_pixel(2, 1), Some(0x1C303B));
            }
            println!("bench 256x256 loadImage (disp_load_image): {:.3} ms", load_ms);
        } else {
            println!("skipping example.json loadImage check (mod dir not present)");
        }

        // Benchmark 256x256 (65,536 pixels) drawFromTable paths.
        let bench_setup = r#"
            local tbl = {}
            local idx = 1
            for x = 1, 256 do
                for y = 1, 256 do
                    tbl[idx] = { x = x, y = y, scale = { x = 1, y = 1 }, color = sm.color.new((x % 256) / 255, (y % 256) / 255, 0.25) }
                    idx = idx + 1
                end
            end
            return tbl
        "#;
        let big_tbl: Table = {
            let f = lua.load(bench_setup).into_function().unwrap();
            f.set_environment(env.clone()).unwrap();
            f.call(()).unwrap()
        };

        // Old path: Lua loop calling HOST.disp_pixel per pixel.
        let old_fn = {
            let f = lua
                .load(r#"
                    local tbl = ...
                    local host = SCX_HOST
                    for i = 1, #tbl do
                        local px = tbl[i]
                        local c = px.color
                        local cid = math.floor(c.r * 255) * 65536 + math.floor(c.g * 255) * 256 + math.floor(c.b * 255)
                        host.disp_pixel(4, px.x, px.y, cid)
                    end
                "#)
                .into_function()
                .unwrap();
            f
        };
        displays.borrow_mut().get_mut(&4).unwrap().clear(0);
        let t_old = Instant::now();
        old_fn.call::<()>(big_tbl.clone()).unwrap();
        let old_ms = t_old.elapsed().as_secs_f64() * 1000.0;

        // Direct Rust table walk (HOST.disp_draw_table).
        displays.borrow_mut().get_mut(&4).unwrap().clear(0);
        let t_rust = Instant::now();
        disp_draw_table.call::<()>((4u32, big_tbl.clone())).unwrap();
        let rust_ms = t_rust.elapsed().as_secs_f64() * 1000.0;

        // Sandbox d.drawFromTable (LuaJIT pack + HOST.disp_pixels_many).
        let fast_fn = {
            let f = lua
                .load("local tbl = ...; local d = sc.getDisplays()[4]; d.drawFromTable(tbl)")
                .into_function()
                .unwrap();
            f.set_environment(env).unwrap();
            f
        };
        displays.borrow_mut().get_mut(&4).unwrap().clear(0);
        let t_many = Instant::now();
        fast_fn.call::<()>(big_tbl).unwrap();
        let many_ms = t_many.elapsed().as_secs_f64() * 1000.0;

        println!(
            "bench 256x256 drawFromTable: old disp_pixel={:.3} ms | disp_draw_table={:.3} ms | drawFromTable(disp_pixels_many)={:.3} ms",
            old_ms, rust_ms, many_ms
        );
    }
#[test]
fn get_pixel_sees_pending_before_commit() {
    let (conn, _server) = loopback_conn();
    let components = json!({
        "Displays": [ {"id": 1, "props": {"width": 64, "height": 64, "scale": 1}} ]
    });
    let files: SharedFiles = Rc::new(RefCell::new(HashMap::new()));
    let displays: SharedDisplays = Rc::new(RefCell::new(create_displays(&components)));
    let out: SharedOut = Rc::new(RefCell::new(TickOut::default()));
    let deadline = Arc::new(Mutex::new(Instant::now() + Duration::from_secs(5)));
    let (lua, env) = build_lua(1, conn, &components, files, displays.clone(), out, deadline)
        .expect("build_lua");
    lua.load(
        "local d = sc.getDisplays()[1]\n         d.clear(0x000000)\n         d.drawPixel(1, 64, 0x00FF00)\n         d.update()\n         local p = d.getPixel(1, 64)\n         assert(p ~= nil and p.g == 1 and p.r == 0 and p.b == 0, 'stale getPixel')"
    )
    .set_environment(env)
    .exec()
    .expect("draw+getPixel");
    let blocks = displays.borrow_mut().get_mut(&1).unwrap().commit_mirror_blocks();
    assert!(!blocks.is_empty(), "early getPixel must not swallow the frame");
}

#[test]
fn native_multidisplay_spans_displays() {
    let (conn, _server) = loopback_conn();
    let components = json!({
        "Displays": [
            {"id": 1, "props": {"width": 8, "height": 4, "scale": 1}},
            {"id": 2, "props": {"width": 8, "height": 4, "scale": 1}}
        ]
    });
    let files: SharedFiles = Rc::new(RefCell::new(HashMap::new()));
    let displays: SharedDisplays = Rc::new(RefCell::new(create_displays(&components)));
    let out: SharedOut = Rc::new(RefCell::new(TickOut::default()));
    let deadline = Arc::new(Mutex::new(Instant::now() + Duration::from_secs(5)));
    let (lua, env) = build_lua(1, conn, &components, files, displays.clone(), out, deadline)
        .expect("build_lua");
    lua.load(
        "local ds = sc.getDisplays()\n         local m = sc.multidisplay.new(ds, 2, 1)\n         assert(m, 'native multidisplay expected')\n         local w, h = m.getDimensions()\n         assert(w == 16 and h == 4, 'dims ' .. tostring(w) .. 'x' .. tostring(h))\n         m.clear(0xFF0000)\n         m.drawFilledRect(9, 1, 8, 4, 0x00FF00)\n         m.update()\n         local p = m.getPixel(2, 2)\n         assert(p ~= nil and p.r == 1 and p.g == 0, 'composite pixel')\n         assert(#ds == 2, 'physical displays still listed')"
    )
    .set_environment(env)
    .exec()
    .expect("multidisplay script");
    let mut d = displays.borrow_mut();
    let b1 = d.get_mut(&1).unwrap().commit_mirror_blocks();
    let b2 = d.get_mut(&2).unwrap().commit_mirror_blocks();
    assert!(!b1.is_empty(), "left display must get mirror blocks");
    assert!(!b2.is_empty(), "right display must get mirror blocks");
    assert_eq!(d.get(&1).unwrap().get_pixel(8, 4), Some(0xFF0000));
    assert_eq!(d.get(&2).unwrap().get_pixel(1, 1), Some(0x00FF00));
    assert_eq!(d.get(&2).unwrap().get_pixel(8, 4), Some(0x00FF00));
    // the composite entry must never leak into mirror commits
    let mid = *d
        .keys()
        .find(|k| **k >= 0x7F00_0000)
        .expect("composite display id");
    assert!(d.get_mut(&mid).unwrap().commit_mirror_blocks().is_empty());
}

#[test]
fn multidisplay_enable_touch_forwards_to_children() {
    let (conn, _server) = loopback_conn();
    let components = json!({
        "Displays": [
            {"id": 1, "props": {"width": 8, "height": 4, "scale": 1}},
            {"id": 2, "props": {"width": 8, "height": 4, "scale": 1}}
        ]
    });
    let files: SharedFiles = Rc::new(RefCell::new(HashMap::new()));
    let displays: SharedDisplays = Rc::new(RefCell::new(create_displays(&components)));
    let out: SharedOut = Rc::new(RefCell::new(TickOut::default()));
    let deadline = Arc::new(Mutex::new(Instant::now() + Duration::from_secs(5)));
    let (lua, env) = build_lua(1, conn, &components, files, displays.clone(), out.clone(), deadline)
        .expect("build_lua");
    lua.load(
        "local m = sc.multidisplay.new(sc.getDisplays(), 2, 1)\n         m.enableTouchScreen(true)\n         m.hide()\n         m.show()\n         m.setRenderDistance(64)"
    )
    .set_environment(env)
    .exec()
    .expect("multidisplay touch forwarding");
    let cmds = &out.borrow().cmds;
    let mut touch_ids: Vec<i64> = Vec::new();
    let mut hide_ids: Vec<i64> = Vec::new();
    let mut rd_ids: Vec<i64> = Vec::new();
    for c in cmds {
        let m = c.get("m").and_then(|v| v.as_str()).unwrap_or("");
        let id = c.get("i").and_then(|v| v.as_i64()).unwrap_or(-1);
        match m {
            "enableTouchScreen" => {
                assert_eq!(c.get("a"), Some(&json!([true])), "enableTouchScreen args: {:?}", c);
                touch_ids.push(id);
            }
            "hide" => hide_ids.push(id),
            "setRenderDistance" => {
                assert_eq!(c.get("a"), Some(&json!([64])), "setRenderDistance args: {:?}", c);
                rd_ids.push(id);
            }
            _ => {}
        }
    }
    assert_eq!(touch_ids, vec![1, 2], "cmds: {:?}", cmds);
    assert_eq!(hide_ids, vec![1, 2], "cmds: {:?}", cmds);
    assert_eq!(rd_ids, vec![1, 2], "cmds: {:?}", cmds);
}

#[test]
fn new_apis_coroutine_perf_font_sprite() {
    let (conn, _server) = loopback_conn();
    let components = json!({
        "Displays": [ {"id": 1, "props": {"width": 16, "height": 16, "scale": 1}} ]
    });
    let files: SharedFiles = Rc::new(RefCell::new(HashMap::new()));
    let displays: SharedDisplays = Rc::new(RefCell::new(create_displays(&components)));
    let out: SharedOut = Rc::new(RefCell::new(TickOut::default()));
    let deadline = Arc::new(Mutex::new(Instant::now() + Duration::from_secs(5)));
    let (lua, env) = build_lua(1, conn, &components, files, displays.clone(), out, deadline)
        .expect("build_lua");
    lua.load(
        r#"
local co = coroutine.wrap(function(a)
    local b = coroutine.yield(a + 1)
    return b * 2
end)
local r1 = co(10)
local r2 = co(21)
assert(r1 == 11 and r2 == 42, 'coroutine ' .. tostring(r1) .. ',' .. tostring(r2))
local mem = sc.perf.mem_kb()
assert(mem > 0, 'mem_kb')
local pk = sc.perf.peak_kb()
assert(pk > 0, 'peak_kb')
assert(type(sc.perf.cpu_ms()) == 'number', 'cpu_ms')
sc.perf.reset_peak()
sc.font.register('Tiny', { fontWidth = 1, fontHeight = 1, charset = { ['A'] = { '#' } }, errorChar = { '?' } })
local d = sc.getDisplays()[1]
d.clear('000000')
d.drawText(1, 1, 'A', 'ff0000', 'Tiny', 16, false)
d.update()
local p = d.getPixel(1, 1)
assert(p and math.floor(p.r * 255 + 0.5) == 255 and p.g == 0, 'custom font pixel')
d.clear('000000')
local n = d.drawSprite(3, 3, 2, 2, { 'ff0000', '00ff00', '00ff00', 'ff0000' }, '00ff00')
assert(n == 2, 'sprite drawn ' .. tostring(n))
d.update()
local a = d.getPixel(3, 3)
local b = d.getPixel(4, 3)
local c = d.getPixel(4, 4)
assert(a.r == 1 and a.g == 0, 'sprite A')
assert(b.r == 0 and b.g == 0, 'sprite transparent')
assert(c.r == 1 and c.g == 0, 'sprite C')
"#,
    )
    .set_environment(env)
    .exec()
    .expect("new apis script");
    let d = displays.borrow();
    assert_eq!(d.get(&1).unwrap().get_pixel(3, 3), Some(0xFF0000));
    assert_eq!(d.get(&1).unwrap().get_pixel(4, 4), Some(0xFF0000));
}

#[test]
fn net_bus_between_computers() {
    let mk = |cid: u32| {
        let (conn, _server) = loopback_conn();
        let components = json!({});
        let files: SharedFiles = Rc::new(RefCell::new(HashMap::new()));
        let displays: SharedDisplays = Rc::new(RefCell::new(HashMap::new()));
        let out: SharedOut = Rc::new(RefCell::new(TickOut::default()));
        let deadline = Arc::new(Mutex::new(Instant::now() + Duration::from_secs(5)));
        build_lua(cid, conn, &components, files, displays, out, deadline).expect("build_lua")
    };
    let (lua1, env1) = mk(101);
    let (lua2, env2) = mk(202);
    let chan = "scx_test_chan_bus_1";
    lua1.load(&format!(
        "sc.net.send('{}', {{ v = 42, s = 'hi', list = {{ 1, 2 }} }})",
        chan
    ))
    .set_environment(env1.clone())
    .exec()
    .expect("send from 101");

    lua2.load(&format!(
        r#"
local m = sc.net.recv('{chan}')
assert(type(m) == 'table' and #m == 1, 'recv count')
assert(m[1].from == 101, 'from')
assert(m[1].data.v == 42 and m[1].data.s == 'hi' and m[1].data.list[2] == 2, 'payload')
assert(sc.net.recv('{chan}') == nil, 'queue drained')
sc.net.send('{chan}', 'pong')
"#,
        chan = chan
    ))
    .set_environment(env2)
    .exec()
    .expect("recv/send on 202");

    lua1.load(&format!(
        r#"
local m = sc.net.recv('{chan}')
assert(type(m) == 'table' and #m == 1 and m[1].from == 202 and m[1].data == 'pong', 'reply')
"#,
        chan = chan
    ))
    .set_environment(env1)
    .exec()
    .expect("recv reply on 101");
}

#[test]
fn http_callback_pumped_from_host() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 1024];
        let _ = s.read(&mut buf);
        let body = "pong-body";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = s.write_all(resp.as_bytes());
    });
    let (conn, _server) = loopback_conn();
    let components = json!({});
    let files: SharedFiles = Rc::new(RefCell::new(HashMap::new()));
    let displays: SharedDisplays = Rc::new(RefCell::new(HashMap::new()));
    let out: SharedOut = Rc::new(RefCell::new(TickOut::default()));
    let deadline = Arc::new(Mutex::new(Instant::now() + Duration::from_secs(5)));
    let (lua, env) = build_lua(303, conn, &components, files, displays, out, deadline)
        .expect("build_lua");
    lua.load(&format!(
        r#"
sc.http.get('http://{addr}/cb', function(ok, status, body)
    HTTP_RES = tostring(ok) .. ',' .. tostring(status) .. ',' .. tostring(body)
end)
"#,
        addr = addr
    ))
    .set_environment(env.clone())
    .exec()
    .expect("http get");
    let mut got: Option<String> = None;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(30));
        let pump: Function = env.get("__scx_pump").expect("pump");
        let _ = pump.call::<()>(());
        if let Ok(LV::String(s)) = env.get::<LV>("HTTP_RES") {
            got = Some(s.to_str().unwrap().to_string());
            break;
        }
    }
    let got = got.expect("http callback result");
    assert!(got.starts_with("true,200,pong-body"), "got: {}", got);
    let _ = server.join();
}
#[test]
fn yt_lua_parse_saved_html() {
    let html = match std::fs::read_to_string(r"C:\Windows\Temp\yt_search.html") {
        Ok(s) => s,
        Err(_) => return, // probe file not present; fetch with http_probe_youtube_search
    };
    let lua = Lua::new();
    let yt_src = include_str!("../../samples/yt.lua");
    let yt: Table = lua.load(yt_src).eval().expect("yt.lua loads");
    let parse: Function = yt.get("parseSearch").expect("parseSearch");
    let res: Table = parse.call(html).expect("parseSearch call");
    let n = res.len().expect("len");
    println!("parsed videos: {}", n);
    assert!(n >= 5, "parsed {}", n);
    let first: Table = res.get(1).unwrap();
    let id: String = first.get("id").unwrap();
    let title: String = first.get("title").unwrap();
    let len: Option<String> = first.get("length").ok();
    let ch: Option<String> = first.get("channel").ok();
    let views: Option<String> = first.get("views").ok();
    println!("first: {} | {} | len {:?} | ch {:?} | views {:?}", id, title, len, ch, views);
    assert!(!id.is_empty() && !title.is_empty());
}

}
