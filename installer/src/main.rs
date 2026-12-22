// SCX Setup - installs/uninstalls the SCX overlay into ScrapComputers
// (workshop mod 3269912087) and scxbridge.dll + scx-host.exe into
// Release\DLLModules (loaded by Retrofit / SM-DLL-Injector).
//
// Every player installs the same package. Only the player who hosts the
// world runs computer Lua / rendering computations: the mod checks
// sm.isHost before talking to scx-host.exe, and remote clients only apply
// display ops that arrive from the host over the normal game network.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const VERSION: &str = "0.1.0";
const MOD_ID: &str = "3269912087";

const MOD_OVERLAY: &[(&str, &[u8])] = &[
    ("Scripts/Computer/Computer.lua", include_bytes!("../assets/mod/Scripts/Computer/Computer.lua")),
    ("Scripts/Computer/SCXVM.lua", include_bytes!("../assets/mod/Scripts/Computer/SCXVM.lua")),
    ("Scripts/Camera.lua", include_bytes!("../assets/mod/Scripts/Camera.lua")),
    ("Scripts/Display.lua", include_bytes!("../assets/mod/Scripts/Display.lua")),
    ("Scripts/SCX/bus.lua", include_bytes!("../assets/mod/Scripts/SCX/bus.lua")),
    ("Scripts/SCX/json.lua", include_bytes!("../assets/mod/Scripts/SCX/json.lua")),
    ("Scripts/SCX/transport.lua", include_bytes!("../assets/mod/Scripts/SCX/transport.lua")),
    ("Scripts/Tools/Auto/SCXBridge.lua", include_bytes!("../assets/mod/Scripts/Tools/Auto/SCXBridge.lua")),
    ("Tools/Database/ToolSets/main.toolset", include_bytes!("../assets/mod/Tools/Database/ToolSets/main.toolset")),
    ("Effects/Database/effectsets.json", include_bytes!("../assets/mod/Effects/Database/effectsets.json")),
    ("Effects/Database/EffectSets/SCXScreen.json", include_bytes!("../assets/mod/Effects/Database/EffectSets/SCXScreen.json")),
    ("Renderable/scx_screen_0.rend", include_bytes!("../assets/mod/Renderable/scx_screen_0.rend")),
    ("Renderable/scx_screen_1.rend", include_bytes!("../assets/mod/Renderable/scx_screen_1.rend")),
    ("Renderable/scx_screen_2.rend", include_bytes!("../assets/mod/Renderable/scx_screen_2.rend")),
    ("Renderable/scx_screen_3.rend", include_bytes!("../assets/mod/Renderable/scx_screen_3.rend")),
    ("Renderable/scx_screen_4.rend", include_bytes!("../assets/mod/Renderable/scx_screen_4.rend")),
    ("Renderable/scx_screen_5.rend", include_bytes!("../assets/mod/Renderable/scx_screen_5.rend")),
    ("Renderable/scx_screen_6.rend", include_bytes!("../assets/mod/Renderable/scx_screen_6.rend")),
    ("Renderable/scx_screen_7.rend", include_bytes!("../assets/mod/Renderable/scx_screen_7.rend")),
    ("Renderable/scx_screen_8.rend", include_bytes!("../assets/mod/Renderable/scx_screen_8.rend")),
    ("Renderable/scx_screen_9.rend", include_bytes!("../assets/mod/Renderable/scx_screen_9.rend")),
    ("Renderable/scx_screen_10.rend", include_bytes!("../assets/mod/Renderable/scx_screen_10.rend")),
    ("Renderable/scx_screen_11.rend", include_bytes!("../assets/mod/Renderable/scx_screen_11.rend")),
    ("Renderable/scx_screen_12.rend", include_bytes!("../assets/mod/Renderable/scx_screen_12.rend")),
    ("Renderable/scx_screen_13.rend", include_bytes!("../assets/mod/Renderable/scx_screen_13.rend")),
    ("Renderable/scx_screen_14.rend", include_bytes!("../assets/mod/Renderable/scx_screen_14.rend")),
    ("Renderable/scx_screen_15.rend", include_bytes!("../assets/mod/Renderable/scx_screen_15.rend")),
    ("Objects/Textures/scx_screen_0.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_0.tga")),
    ("Objects/Textures/scx_screen_1.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_1.tga")),
    ("Objects/Textures/scx_screen_2.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_2.tga")),
    ("Objects/Textures/scx_screen_3.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_3.tga")),
    ("Objects/Textures/scx_screen_4.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_4.tga")),
    ("Objects/Textures/scx_screen_5.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_5.tga")),
    ("Objects/Textures/scx_screen_6.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_6.tga")),
    ("Objects/Textures/scx_screen_7.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_7.tga")),
    ("Objects/Textures/scx_screen_8.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_8.tga")),
    ("Objects/Textures/scx_screen_9.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_9.tga")),
    ("Objects/Textures/scx_screen_10.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_10.tga")),
    ("Objects/Textures/scx_screen_11.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_11.tga")),
    ("Objects/Textures/scx_screen_12.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_12.tga")),
    ("Objects/Textures/scx_screen_13.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_13.tga")),
    ("Objects/Textures/scx_screen_14.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_14.tga")),
    ("Objects/Textures/scx_screen_15.tga", include_bytes!("../assets/mod/Objects/Textures/scx_screen_15.tga")),
];
const PATCHED_ORIGINALS: &[&str] = &[
    "Scripts/Computer/Computer.lua",
    "Scripts/Camera.lua",
    "Scripts/Display.lua",
    "Tools/Database/ToolSets/main.toolset",
    "Effects/Database/effectsets.json",
];
const ADDED_FILES: &[&str] = &[
    "Scripts/Computer/SCXVM.lua",
    "Scripts/Tools/Auto/SCXBridge.lua",
    "Effects/Database/EffectSets/SCXScreen.json",
    "Renderable/scx_screen_0.rend",
    "Renderable/scx_screen_1.rend",
    "Renderable/scx_screen_2.rend",
    "Renderable/scx_screen_3.rend",
    "Renderable/scx_screen_4.rend",
    "Renderable/scx_screen_5.rend",
    "Renderable/scx_screen_6.rend",
    "Renderable/scx_screen_7.rend",
    "Renderable/scx_screen_8.rend",
    "Renderable/scx_screen_9.rend",
    "Renderable/scx_screen_10.rend",
    "Renderable/scx_screen_11.rend",
    "Renderable/scx_screen_12.rend",
    "Renderable/scx_screen_13.rend",
    "Renderable/scx_screen_14.rend",
    "Renderable/scx_screen_15.rend",
    "Objects/Textures/scx_screen_0.tga",
    "Objects/Textures/scx_screen_1.tga",
    "Objects/Textures/scx_screen_2.tga",
    "Objects/Textures/scx_screen_3.tga",
    "Objects/Textures/scx_screen_4.tga",
    "Objects/Textures/scx_screen_5.tga",
    "Objects/Textures/scx_screen_6.tga",
    "Objects/Textures/scx_screen_7.tga",
    "Objects/Textures/scx_screen_8.tga",
    "Objects/Textures/scx_screen_9.tga",
    "Objects/Textures/scx_screen_10.tga",
    "Objects/Textures/scx_screen_11.tga",
    "Objects/Textures/scx_screen_12.tga",
    "Objects/Textures/scx_screen_13.tga",
    "Objects/Textures/scx_screen_14.tga",
    "Objects/Textures/scx_screen_15.tga",
];
const ADDED_DIRS: &[&str] = &["Scripts/SCX"];
const STALE_FILES: &[&str] = &[
    "Objects/Textures/scx_screen.tga",
    "Renderable/scx_screen.rend",
];


const DLL_BYTES: &[u8] = include_bytes!("../assets/scxbridge.dll");
const HOST_BYTES: &[u8] = include_bytes!("../assets/scx-host.exe");
const LICENSE: &[u8] = include_bytes!("../assets/SCX-LICENSE.txt");
const NOTICE: &[u8] = include_bytes!("../assets/SCX-NOTICE.txt");

fn out(msg: &str) {
    println!("{}", msg);
}

fn app_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("ScrapComputersSCX")
}

fn backup_dir() -> PathBuf {
    app_dir().join("backup")
}

fn game_running() -> bool {
    let out = Command::new("tasklist")
        .args(["/NH", "/FI", "IMAGENAME eq ScrapMechanic.exe"])
        .output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).contains("ScrapMechanic.exe"),
        Err(_) => false,
    }
}

/// Parse `libraryfolders.vdf` for all library paths + the Steam root.
fn steam_libraries() -> Vec<PathBuf> {
    let mut libs: Vec<PathBuf> = Vec::new();
    let mut steam_root: Option<PathBuf> = None;
    // Registry: HKCU\Software\Valve\Steam SteamPath
    if let Ok(o) = Command::new("reg")
        .args(["query", r"HKCU\Software\Valve\Steam", "/v", "SteamPath"])
        .output()
    {
        let s = String::from_utf8_lossy(&o.stdout);
        for line in s.lines() {
            if let Some(pos) = line.find("REG_SZ") {
                let p = line[pos + 6..].trim();
                if !p.is_empty() {
                    steam_root = Some(PathBuf::from(p.replace('/', "\\")));
                    break;
                }
            }
        }
    }
    let candidates = [
        r"C:\Program Files (x86)\Steam",
        r"C:\Program Files\Steam",
        r"D:\Steam",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.join("steamapps").is_dir() && steam_root.is_none() {
            steam_root = Some(p);
        }
    }
    if let Some(root) = &steam_root {
        libs.push(root.clone());
    }
    // Parse libraryfolders.vdf of each known Steam root (and roots found inside)
    let mut idx = 0usize;
    while idx < libs.len() {
        let root = libs[idx].clone();
        idx += 1;
        let vdf = root.join("steamapps").join("libraryfolders.vdf");
        if let Ok(text) = fs::read_to_string(&vdf) {
            let mut rest = text.as_str();
            while let Some(p) = rest.find("\"path\"") {
                rest = &rest[p + 6..];
                if let Some(q1) = rest.find('"') {
                    rest = &rest[q1 + 1..];
                    if let Some(q2) = rest.find('"') {
                        let raw = &rest[..q2];
                        let path = PathBuf::from(raw.replace("\\\\", "\\"));
                        if !libs.contains(&path) {
                            libs.push(path.clone());
                        }
                        let checked = path.join("steamapps").join("libraryfolders.vdf");
                        if checked != vdf && checked.is_file() && !libs.contains(&path) {
                            libs.push(path);
                        }
                        rest = &rest[q2 + 1..];
                        continue;
                    }
                }
                break;
            }
        }
    }
    libs
}

struct Locations {
    game_dir: PathBuf,
    mod_dir: PathBuf,
}

fn from_library(lib: &Path) -> Option<Locations> {
    let game = lib.join("steamapps").join("common").join("Scrap Mechanic");
    let mod_dir = lib
        .join("steamapps")
        .join("workshop")
        .join("content")
        .join("387990")
        .join(MOD_ID);
    if game.join("Release").join("ScrapMechanic.exe").is_file() && mod_dir.join("description.json").is_file() {
        return Some(Locations { game_dir: game, mod_dir });
    }
    None
}

fn find_locations(game_override: Option<&str>) -> Option<Locations> {
    if let Some(g) = game_override {
        let game = PathBuf::from(g);
        // game = <lib>\steamapps\common\Scrap Mechanic
        let lib = game.parent()?.parent()?.parent()?;
        if let Some(loc) = from_library(lib) {
            return Some(loc);
        }
        let mod_dir = lib.join("steamapps").join("workshop").join("content").join("387990").join(MOD_ID);
        if game.join("Release").join("ScrapMechanic.exe").is_file() && mod_dir.join("description.json").is_file() {
            return Some(Locations { game_dir: game, mod_dir });
        }
        return None;
    }
    for lib in steam_libraries() {
        if let Some(loc) = from_library(&lib) {
            return Some(loc);
        }
    }
    None
}

fn copy_file(src: &[u8], dst: &Path) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(dst, src)
}

fn overlay_marker(rel: &str) -> Option<&'static str> {
    match rel {
        "Scripts/Computer/Computer.lua" => Some("SCXVM"),
        "Scripts/Display.lua" => Some("cl_scxApplyOps"),
        "Tools/Database/ToolSets/main.toolset" => Some("SCXBridgeClass"),
        "Effects/Database/effectsets.json" => Some("SCXScreen.json"),
        _ => None,
    }
}

fn looks_patched(path: &Path, rel: &str) -> bool {
    let marker = match overlay_marker(rel) {
        Some(m) => m,
        None => return false,
    };
    match fs::read_to_string(path) {
        Ok(text) => text.contains(marker),
        Err(_) => false,
    }
}

fn injector_status(loc: &Locations) -> bool {
    let dll_dir = loc.game_dir.join("Release").join("DLLModules");
    let release = loc.game_dir.join("Release");
    let proxy = release.join("vcruntime140_1.dll").is_file()
        && release.join("vcruntime140_1_.dll").is_file();
    let retrofit = dll_dir.join("retrofit.dll").is_file() || dll_dir.join("Retrofit").is_dir();
    proxy && retrofit
}

fn write_readme() {
    let text = "SCX (ScrapComputers) \u{2014} \u{443}\u{441}\u{442}\u{430}\u{43d}\u{43e}\u{432}\u{43a}\u{430} \u{438} \u{43e}\u{442}\u{43a}\u{430}\u{442}\n\
========================================\n\n\
\u{422}\u{440}\u{435}\u{431}\u{43e}\u{432}\u{430}\u{43d}\u{438}\u{44f}\n\
- Scrap Mechanic + \u{43c}\u{43e}\u{434} ScrapComputers \u{438}\u{437} Workshop (3269912087).\n\
- \u{41c}\u{43e}\u{434} Retrofit (SM-DLL-Injector): https://steamcommunity.com/sharedfiles/filedetails/?id=3857929703\n\
  \u{423}\u{441}\u{442}\u{430}\u{43d}\u{43e}\u{432}\u{438} \u{435}\u{433}\u{43e} \u{414}\u{41e} SCX: \u{431}\u{435}\u{437} Retrofit scxbridge.dll \u{43d}\u{435} \u{437}\u{430}\u{433}\u{440}\u{443}\u{437}\u{438}\u{442}\u{441}\u{44f}.\n\n\
\u{423}\u{441}\u{442}\u{430}\u{43d}\u{43e}\u{432}\u{43a}\u{430}\n\
1. \u{417}\u{430}\u{43a}\u{440}\u{43e}\u{439} Scrap Mechanic.\n\
2. \u{417}\u{430}\u{43f}\u{443}\u{441}\u{442}\u{438} scx-setup.exe (\u{434}\u{432}\u{43e}\u{439}\u{43d}\u{43e}\u{439} \u{43a}\u{43b}\u{438}\u{43a}) \u{438} \u{432}\u{44b}\u{431}\u{435}\u{440}\u{438} 1.\n\
   \u{418}\u{43b}\u{438} \u{438}\u{437} \u{43a}\u{43e}\u{43d}\u{441}\u{43e}\u{43b}\u{438}: scx-setup.exe --install\n\
3. \u{414}\u{43e}\u{436}\u{434}\u{438}\u{441}\u{44c} \u{441}\u{442}\u{440}\u{43e}\u{43a}\u{438} \"SCX installed.\" \u{438} \u{437}\u{430}\u{43f}\u{443}\u{441}\u{442}\u{438} \u{438}\u{433}\u{440}\u{443}.\n\n\
\u{41f}\u{440}\u{43e}\u{432}\u{435}\u{440}\u{438}\u{442}\u{44c} \u{443}\u{441}\u{442}\u{430}\u{43d}\u{43e}\u{432}\u{43a}\u{443}: scx-setup.exe --verify (\u{438}\u{43b}\u{438} \u{43f}\u{443}\u{43d}\u{43a}\u{442} 2 \u{432} \u{43c}\u{435}\u{43d}\u{44e}).\n\n\
\u{41e}\u{442}\u{43a}\u{430}\u{442}\n\
1. \u{417}\u{430}\u{43a}\u{440}\u{43e}\u{439} Scrap Mechanic.\n\
2. \u{417}\u{430}\u{43f}\u{443}\u{441}\u{442}\u{438} scx-setup.exe \u{438} \u{432}\u{44b}\u{431}\u{435}\u{440}\u{438} 3 (\u{438}\u{43b}\u{438} scx-setup.exe --uninstall).\n\
3. \u{41e}\u{440}\u{438}\u{433}\u{438}\u{43d}\u{430}\u{43b}\u{44c}\u{43d}\u{44b}\u{435} \u{444}\u{430}\u{439}\u{43b}\u{44b} \u{43c}\u{43e}\u{434}\u{430} \u{432}\u{43e}\u{441}\u{441}\u{442}\u{430}\u{43d}\u{43e}\u{432}\u{44f}\u{442}\u{441}\u{44f} \u{438}\u{437} \u{431}\u{44d}\u{43a}\u{430}\u{43f}\u{430}, \u{444}\u{430}\u{439}\u{43b}\u{44b} SCX \u{443}\u{434}\u{430}\u{43b}\u{44f}\u{442}\u{441}\u{44f}.\n";
    let dir = app_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(dir.join("README.txt"), text);
}

fn install(loc: &Locations, force: bool) -> bool {
    if game_running() && !force {
        out("ERROR: Scrap Mechanic is running. Close the game and run the installer again.");
        return false;
    }
    let backup = backup_dir();
    // one-time backup of pristine files
    for rel in PATCHED_ORIGINALS {
        let src = loc.mod_dir.join(rel);
        let bak = backup.join("mod").join(rel);
        if bak.is_file() {
            continue;
        }
        if !src.is_file() {
            out(&format!("WARNING: source file missing during backup: {}", rel));
            continue;
        }
        if looks_patched(&src, rel) {
            out(&format!(
                "WARNING: {} already contains the SCX overlay and no pristine backup exists.",
                rel
            ));
            out("         Uninstall will not be able to restore the original of this file.");
            continue;
        }
        if let Some(parent) = bak.parent() {
            let _ = fs::create_dir_all(parent);
        }
        match fs::copy(&src, &bak) {
            Ok(_) => out(&format!("backup: {}", rel)),
            Err(e) => {
                out(&format!("ERROR: cannot backup {}: {}", rel, e));
                return false;
            }
        }
    }
    let mut ok = true;
    for (rel, data) in MOD_OVERLAY {
        let dst = loc.mod_dir.join(rel);
        if let Err(e) = copy_file(data, &dst) {
            out(&format!("ERROR: install {}: {}", rel, e));
            ok = false;
        } else {
            out(&format!("installed mod file: {}", rel));
        }
    }
    for rel in STALE_FILES {
        let p = loc.mod_dir.join(rel);
        if p.is_file() {
            let _ = fs::remove_file(&p);
            out(&format!("removed stale: {}", rel));
        }
    }
    // Drop compiled caches of the changed screen renderables/textures so the
    // engine re-reads them after an update.
    for sub in ["Cache/Data", "Cache/Raw", "Cache/Textures", "Cache/Bundle"] {
        if let Ok(rd) = fs::read_dir(loc.mod_dir.join(sub)) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with("scx_screen") {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
    }
    let dll_dir = loc.game_dir.join("Release").join("DLLModules");
    if let Err(e) = fs::create_dir_all(&dll_dir) {
        out(&format!("ERROR: create {}: {}", dll_dir.display(), e));
        ok = false;
    }
    if let Err(e) = fs::write(dll_dir.join("scxbridge.dll"), DLL_BYTES) {
        out(&format!("ERROR: install scxbridge.dll: {}", e));
        ok = false;
    } else {
        out("installed: Release\\DLLModules\\scxbridge.dll");
    }
    if let Err(e) = fs::write(dll_dir.join("scx-host.exe"), HOST_BYTES) {
        out(&format!("ERROR: install scx-host.exe: {}", e));
        ok = false;
    } else {
        out("installed: Release\\DLLModules\\scx-host.exe");
    }
    // Notices
    let _ = fs::write(app_dir().join("SCX-LICENSE.txt"), LICENSE);
    let _ = fs::write(app_dir().join("SCX-NOTICE.txt"), NOTICE);
    write_readme();

    if injector_status(loc) {
        out("Retrofit / SM-DLL-Injector detected: OK");
    } else {
        out("WARNING: Retrofit (SM-DLL-Injector) not detected in the game folder.");
        out("         Install Retrofit first, otherwise scxbridge.dll will not be loaded:");
        out("         https://steamcommunity.com/sharedfiles/filedetails/?id=3857929703");
        out("         (Retrofit / SM-DLL-Injector; https://github.com/RetrofitSM/Retrofit)");
    }
    if !ok {
        return false;
    }
    out("");
    out("SCX installed. Start Scrap Mechanic. All players use the same package;");
    out("only the world host computes, clients just render synced display updates.");
    out("Diagnostics: %TEMP%\\scxbridge_dbg.log / %TEMP%\\scx-host.log");
    true
}

fn uninstall(loc: &Locations) -> bool {
    if game_running() {
        out("ERROR: Scrap Mechanic is running. Close the game first.");
        return false;
    }
    let backup = backup_dir().join("mod");
    let mut ok = true;
    for rel in PATCHED_ORIGINALS {
        let bak = backup.join(rel);
        let dst = loc.mod_dir.join(rel);
        if bak.is_file() {
            if let Err(e) = fs::copy(&bak, &dst) {
                out(&format!("ERROR: restore {}: {}", rel, e));
                ok = false;
            } else {
                out(&format!("restored: {}", rel));
            }
        } else {
            out(&format!("WARNING: backup missing for {}", rel));
            ok = false;
        }
    }
    for rel in ADDED_FILES {
        let p = loc.mod_dir.join(rel);
        if p.is_file() {
            let _ = fs::remove_file(&p);
            out(&format!("removed: {}", rel));
        }
    }
    for rel in STALE_FILES {
        let p = loc.mod_dir.join(rel);
        if p.is_file() {
            let _ = fs::remove_file(&p);
            out(&format!("removed: {}", rel));
        }
    }
    for rel in ADDED_DIRS {
        let p = loc.mod_dir.join(rel);
        if p.is_dir() {
            let _ = fs::remove_dir_all(&p);
            out(&format!("removed dir: {}", rel));
        }
    }
    let dll_dir = loc.game_dir.join("Release").join("DLLModules");
    for name in ["scxbridge.dll", "scx-host.exe"] {
        let p = dll_dir.join(name);
        if p.is_file() {
            let _ = fs::remove_file(&p);
            out(&format!("removed: Release\\DLLModules\\{}", name));
        }
    }
    if ok {
        out("SCX uninstalled. The workshop mod is back to its original files.");
    } else {
        out("SCX partially uninstalled - see warnings above (Steam can also re-download the mod).");
    }
    ok
}

fn verify(loc: &Locations) -> bool {
    let mut all = true;
    for (rel, _) in MOD_OVERLAY {
        let ok = loc.mod_dir.join(rel).is_file();
        out(&format!("[{}] mod\\{}", if ok { "OK" } else { "MISSING" }, rel.replace('/', "\\")));
        all &= ok;
    }
    let dll_dir = loc.game_dir.join("Release").join("DLLModules");
    for name in ["scxbridge.dll", "scx-host.exe"] {
        let ok = dll_dir.join(name).is_file();
        out(&format!("[{}] DLLModules\\{}", if ok { "OK" } else { "MISSING" }, name));
        all &= ok;
    }
    let injector = injector_status(loc);
    out(&format!("[{}] Retrofit / SM-DLL-Injector", if injector { "OK" } else { "MISSING" }));
    let backups_ok = PATCHED_ORIGINALS.iter().all(|rel| backup_dir().join("mod").join(rel).is_file());
    out(&format!(
        "[{}] pristine mod backup",
        if backups_ok { "OK" } else { "MISSING" }
    ));
    let patched = loc.mod_dir.join("Scripts").join("Display.lua");
    let ok_marker = fs::read_to_string(&patched).map(|s| s.contains("cl_scxApplyOps")).unwrap_or(false);
    out(&format!("[{}] overlay marker (Display cl_scxApplyOps)", if ok_marker { "OK" } else { "MISSING" }));
    let good = all && injector && ok_marker;
    if !good {
        out("Verification FAILED.");
    } else if !backups_ok {
        out("Verification OK (backup missing - uninstall may be incomplete).");
    } else {
        out("Verification OK.");
    }
    good
}

fn pause() {
    print!("\nPress Enter to close... ");
    let _ = io::stdout().flush();
    let mut s = String::new();
    let _ = io::stdin().read_line(&mut s);
}

fn print_usage() {
    out(&format!("SCX Setup {}", VERSION));
    out("Usage: scx-setup.exe [--install | --uninstall | --verify] [--force] [--game <Scrap Mechanic dir>]");
    out("Without arguments starts the interactive menu.");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let interactive = args.len() <= 1;
    let force = args.iter().any(|a| a == "--force");
    let mut game_override: Option<String> = None;
    if let Some(pos) = args.iter().position(|a| a == "--game") {
        if let Some(v) = args.get(pos + 1) {
            game_override = Some(v.clone());
        }
    }
    let mut mode = if args.iter().any(|a| a == "--uninstall") {
        "uninstall"
    } else if args.iter().any(|a| a == "--verify") {
        "verify"
    } else if args.iter().any(|a| a == "--help" || a == "-h") {
        "help"
    } else if interactive {
        "menu"
    } else {
        "install"
    };

    if mode == "help" {
        print_usage();
        return;
    }

    loop {
        if mode == "menu" {
            out(&format!("ScrapComputers SCX Setup {}", VERSION));
            out("  1) Install / update");
            out("  2) Verify installation");
            out("  3) Uninstall (restore original mod)");
            out("  0) Exit");
            print!("Choice [1]: ");
            let _ = io::stdout().flush();
            let mut s = String::new();
            if io::stdin().read_line(&mut s).is_err() {
                return;
            }
            match s.trim() {
                "" | "1" => mode = "install",
                "2" => mode = "verify",
                "3" => mode = "uninstall",
                "0" | "q" => return,
                other => {
                    out(&format!("Unknown choice: {}\n", other));
                    continue;
                }
            }
        }
        let loc = match find_locations(game_override.as_deref()) {
            Some(l) => l,
            None => {
                out("ERROR: Scrap Mechanic + ScrapComputers workshop mod (3269912087) not found.");
                out("Check Steam installation / subscription to ScrapComputers,");
                out("or pass --game \"<...>\\steamapps\\common\\Scrap Mechanic\".");
                if interactive {
                    pause();
                }
                std::process::exit(1);
            }
        };
        if mode == "verify" {
            out(&format!("game: {}", loc.game_dir.display()));
            out(&format!("mod:  {}", loc.mod_dir.display()));
        }
        let result = match mode {
            "install" => {
                out(&format!("game: {}", loc.game_dir.display()));
                out(&format!("mod:  {}", loc.mod_dir.display()));
                install(&loc, force)
            }
            "uninstall" => uninstall(&loc),
            "verify" => verify(&loc),
            _ => true,
        };
        if interactive {
            // Return to the menu after an interactive action; the user can
            // pick 0 to exit. Non-interactive runs use the process exit code.
            if mode != "menu" {
                out("");
                pause();
            }
            mode = "menu";
            if !result {
                // keep menu available; user sees the messages above
            }
        } else {
            if !result {
                std::process::exit(1);
            }
            let _ = std::io::stdout().flush();
            return;
        }
    }
}
