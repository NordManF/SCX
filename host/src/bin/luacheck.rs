use std::fs;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: luacheck <file.lua>...");
        return ExitCode::from(2);
    }
    let lua = mlua::Lua::new();
    let mut bad = false;
    for path in args {
        let src = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{}: read error: {}", path, e);
                bad = true;
                continue;
            }
        };
        match lua.load(&src).set_name(format!("@{}", path)).into_function() {
            Ok(_) => println!("OK   {}", path),
            Err(e) => {
                eprintln!("FAIL {}: {}", path, e);
                bad = true;
            }
        }
    }
    if bad { ExitCode::from(1) } else { ExitCode::SUCCESS }
}
