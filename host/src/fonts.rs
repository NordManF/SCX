//! Read-only mod data loaded directly from disk by the host: fonts
//! (Scripts/Fonts/*.lua executed in an isolated Lua state), examples
//! (JSON/examples.json) and language list (Gui/Language/*/scrapcomputers.json).
//! All getters have RPC fallbacks in the sandbox for addon-registered data.

use mlua::{Lua, Table, Value as LV};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

pub struct FontAsset {
    pub width: i32,
    pub height: i32,
    pub characters: Vec<u8>,
    pub error: Vec<String>,
    /// charset key bytes -> glyph rows (line strings)
    pub charset: Vec<(Vec<u8>, Vec<String>)>,
}

fn find_mod_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SCX_MOD_DIR") {
        let pb = PathBuf::from(p);
        if pb.is_dir() {
            return Some(pb);
        }
    }
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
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

fn read_mod_bytes(path: &str) -> Option<Vec<u8>> {
    let full = mod_rel_path(path)?;
    std::fs::read(&full).ok()
}

fn parse_font_file(name: &str, source: &[u8]) -> Option<FontAsset> {
    let lua = Lua::new();
    // shim: sm.scrapcomputers.fontManager.fonts = {}
    let shim = lua.create_table().ok()?;
    let sc = lua.create_table().ok()?;
    let fm = lua.create_table().ok()?;
    let fonts = lua.create_table().ok()?;
    fm.set("fonts", fonts).ok()?;
    sc.set("fontManager", fm).ok()?;
    shim.set("scrapcomputers", sc).ok()?;
    lua.globals().set("sm", shim).ok()?;
    let src = std::str::from_utf8(source).ok()?;
    let chunk = lua.load(src).set_name(format!("@font_{}", name));
    if chunk.exec().is_err() {
        return None;
    }
    let sm: Table = lua.globals().get("sm").ok()?;
    let sc: Table = sm.get("scrapcomputers").ok()?;
    let fm: Table = sc.get("fontManager").ok()?;
    let fonts: Table = fm.get("fonts").ok()?;
    let data: Table = fonts.get(name).ok()?;
    let width = data.get::<i64>("fontWidth").ok()? as i32;
    let height = data.get::<i64>("fontHeight").ok()? as i32;
    let characters: Vec<u8> = match data.get::<LV>("characters").ok()? {
        LV::String(s) => s.as_bytes().to_vec(),
        _ => Vec::new(),
    };
    let mut error = Vec::new();
    if let Ok(tbl) = data.get::<Table>("errorChar") {
        for row in tbl.sequence_values::<mlua::String>() {
            if let Ok(s) = row {
                error.push(String::from_utf8_lossy(&s.as_bytes()).into_owned());
            }
        }
    }
    let mut charset = Vec::new();
    if let Ok(tbl) = data.get::<Table>("charset") {
        for pair in tbl.pairs::<mlua::String, Table>() {
            if let Ok((k, rows)) = pair {
                let key = k.as_bytes().to_vec();
                let mut row_vec = Vec::new();
                for row in rows.sequence_values::<mlua::String>() {
                    if let Ok(s) = row {
                        row_vec.push(String::from_utf8_lossy(&s.as_bytes()).into_owned());
                    }
                }
                charset.push((key, row_vec));
            }
        }
    }
    Some(FontAsset {
        width,
        height,
        characters,
        error,
        charset,
    })
}

fn fonts_cache() -> &'static HashMap<String, Arc<FontAsset>> {
    static CACHE: OnceLock<HashMap<String, Arc<FontAsset>>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut map = HashMap::new();
        let Some(bytes) = read_mod_bytes("$CONTENT_DATA/JSON/fonts.json") else {
            return map;
        };
        let Ok(Value::Array(names)) = serde_json::from_slice::<Value>(&bytes) else {
            return map;
        };
        for v in names {
            let Some(name) = v.as_str() else { continue };
            let path = format!("$CONTENT_DATA/Scripts/Fonts/{}.lua", name);
            if let Some(src) = read_mod_bytes(&path) {
                if let Some(asset) = parse_font_file(name, &src) {
                    map.insert(name.to_string(), Arc::new(asset));
                }
            }
        }
        map
    })
}

pub fn get_font(name: &str) -> Option<Arc<FontAsset>> {
    fonts_cache().get(name).cloned()
}

pub fn get_font_names() -> Vec<String> {
    if let Some(bytes) = read_mod_bytes("$CONTENT_DATA/JSON/fonts.json") {
        if let Ok(Value::Array(names)) = serde_json::from_slice::<Value>(&bytes) {
            return names
                .into_iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
        }
    }
    Vec::new()
}

/// Build the Lua table expected by the sandbox/old getFont RPC:
/// { fontWidth, fontHeight, characters, errorChar = {...}, charset = {[char]={...}} }
pub fn font_to_lua(lua: &Lua, asset: &FontAsset) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("fontWidth", asset.width)?;
    t.set("fontHeight", asset.height)?;
    let chars = lua.create_string(&asset.characters)?;
    t.set("characters", chars)?;
    let err = lua.create_table()?;
    for (i, row) in asset.error.iter().enumerate() {
        err.raw_set(i + 1, lua.create_string(row.as_bytes())?)?;
    }
    t.set("errorChar", err)?;
    let cs = lua.create_table()?;
    for (key, rows) in &asset.charset {
        // FontData uses UTF-8 String keys; non-UTF8 glyph keys are unusable.
        if std::str::from_utf8(key).is_err() {
            continue;
        }
        let rt = lua.create_table()?;
        for (i, row) in rows.iter().enumerate() {
            rt.raw_set(i + 1, lua.create_string(row.as_bytes())?)?;
        }
        cs.raw_set(lua.create_string(key)?, rt)?;
    }
    t.set("charset", cs)?;
    Ok(t)
}

pub fn get_examples() -> Option<Value> {
    let bytes = read_mod_bytes("$CONTENT_DATA/JSON/examples.json")?;
    serde_json::from_slice::<Value>(&bytes).ok()
}

pub fn get_languages() -> Vec<String> {
    let mut out = Vec::new();
    if let Some(mod_dir) = find_mod_dir() {
        if let Ok(rd) = std::fs::read_dir(mod_dir.join("Gui").join("Language")) {
            for e in rd.flatten() {
                if e.path().join("scrapcomputers.json").is_file() {
                    if let Some(name) = e.file_name().to_str() {
                        out.push(name.to_string());
                    }
                }
            }
        }
    }
    out.sort();
    out
}


#[cfg(test)]
mod tests {
    #[test]
    fn loads_mod_fonts_if_present() {
        let names = super::get_font_names();
        if names.is_empty() {
            return; // workshop mod not installed on this machine
        }
        assert!(names.iter().any(|n| n == "Lexis"), "fonts.json: {:?}", names);
        let f = super::get_font("Lexis").expect("Lexis font should parse");
        assert!(f.width > 0 && f.height > 0);
        assert!(!f.charset.is_empty());
        assert!(!f.error.is_empty());
    }
}
