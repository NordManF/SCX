#!/usr/bin/env python3
"""Copy the ScrapComputers Lua modules that scx-host embeds into
scx/host/src/lua/mods/.  Run after updating the workshop mod; the host
compiles them into the binary via include_str! (see computer.rs MODULES).

Usage: python scx/sync_modules.py
"""
import os
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parent
MOD_SCRIPTS = Path(
    os.environ.get("SCX_MOD_DIR", r"D:\SteamLibrary\steamapps\workshop\content\387990\3269912087")
) / "Scripts"
DST = ROOT / "host" / "src" / "lua" / "mods"

MODULES = [
    "ErrorHandler",
    "Table",
    "Metatable",
    "Util",
    "UTF8",
    "String",
    "Time",
    "Vector2",
    "Vector3",
    "Color",
    "JSON",
    "Base64",
    "Base91",
    "LZ4",
    "MD5",
    "SHA256",
    "AES256",
    "QRCode",
    "BitStream",
    "KWC",
    "NBS",
    "MIDI",
    "Audio",
    "VirtualDisplay",
    "Multidisplay",
]
SYNTAX = ["Tokenizer", "Comment", "Syntax"]
JSON_FILES = ["audio.json"]


def main() -> None:
    DST.mkdir(parents=True, exist_ok=True)
    n = 0
    for name in MODULES:
        src = MOD_SCRIPTS / "Modules" / f"{name}.lua"
        shutil.copyfile(src, DST / f"{name}.lua")
        n += 1
    for name in SYNTAX:
        src = MOD_SCRIPTS / "Syntax" / f"{name}.lua"
        shutil.copyfile(src, DST / f"syntax_{name}.lua")
        n += 1
    for name in JSON_FILES:
        src = MOD_SCRIPTS.parent / "JSON" / name
        shutil.copyfile(src, DST / name)
        n += 1
    print(f"synced {n} files -> {DST}")


if __name__ == "__main__":
    main()
