//! SCX wire protocol framing: [u32 BE len][u8 type][payload].
//! type 1 = JSON (UTF-8), type 2 = BIN, type 3 = BLOB (reserved).

use std::io::{self, Read, Write};
use std::net::TcpStream;

pub const FRAME_JSON: u8 = 1;
pub const FRAME_BIN: u8 = 2;
#[allow(dead_code)]
pub const FRAME_BLOB: u8 = 3;
/// Ogg/Opus audio chunks from the media player (host -> game DLL) and
/// game DLL -> local scx-host audio connection (client net playback).
pub const FRAME_AUDIO_NET: u8 = 0x41;
pub const MAX_FRAME: usize = 64 * 1024 * 1024;

pub fn write_frame(stream: &mut TcpStream, ftype: u8, payload: &[u8]) -> io::Result<()> {
    let n = payload.len() + 1;
    if n > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame too large"));
    }
    let mut out = Vec::with_capacity(4 + n);
    out.extend_from_slice(&(n as u32).to_be_bytes());
    out.push(ftype);
    out.extend_from_slice(payload);
    stream.write_all(&out)?;
    stream.flush()
}

pub fn write_json(stream: &mut TcpStream, v: &serde_json::Value) -> io::Result<()> {
    let s = serde_json::to_string(v)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_frame(stream, FRAME_JSON, s.as_bytes())
}

pub fn read_frame(stream: &mut TcpStream) -> io::Result<(u8, Vec<u8>)> {
    let mut lenb = [0u8; 4];
    stream.read_exact(&mut lenb)?;
    let n = u32::from_be_bytes(lenb) as usize;
    if n == 0 || n > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad frame length"));
    }
    let mut buf = vec![0u8; n];
    stream.read_exact(&mut buf)?;
    let ftype = buf[0];
    buf.drain(..1);
    Ok((ftype, buf))
}

pub fn read_json(stream: &mut TcpStream) -> io::Result<serde_json::Value> {
    loop {
        let (ftype, data) = read_frame(stream)?;
        if ftype == FRAME_JSON {
            let v: serde_json::Value = serde_json::from_slice(&data)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            return Ok(v);
        }
        // ignore unexpected non-JSON frames here
    }
}
