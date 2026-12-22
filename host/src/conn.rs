use crate::protocol;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io;
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub struct Conn {
    pub stream: TcpStream,
    pub next_rid: u32,
    /// Frames read while waiting for an rpc_res that belong to the main
    /// request loop (e.g. async ticks of other computers).
    pub pending: VecDeque<(u8, Vec<u8>)>,
}

impl Conn {
    pub fn new(stream: TcpStream) -> io::Result<Self> {
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_millis(25)))?;
        Ok(Conn {
            stream,
            next_rid: 1,
            pending: VecDeque::new(),
        })
    }

    /// Synchronous host->game RPC issued from inside a Lua call. The game is
    /// inside its request pump and must answer with `rpc_res`.
    pub fn rpc(
        &mut self,
        cid: u32,
        comp: &str,
        id: u32,
        method: &str,
        args: Vec<Value>,
        cmds: Option<Vec<Value>>,
    ) -> Result<Value, String> {
        let rid = self.next_rid;
        self.next_rid = self.next_rid.wrapping_add(1).max(1);
        let mut msg = json!({
            "t": "rpc", "rid": rid, "cid": cid,
            "comp": comp, "id": id, "m": method, "a": args
        });
        if let Some(cmds) = cmds {
            msg.as_object_mut().unwrap().insert("cmds".into(), Value::Array(cmds));
        }
        protocol::write_json(&mut self.stream, &msg)
            .map_err(|e| format!("write rpc: {}", e))?;
        let deadline = Instant::now() + Duration::from_millis(8000);
        loop {
            crate::watch_beat();
            match protocol::read_frame(&mut self.stream) {
                Ok((ftype, data)) => {
                    if ftype != protocol::FRAME_JSON {
                        self.pending.push_back((ftype, data));
                        continue;
                    }
                    let v: Value = match serde_json::from_slice(&data) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    if v.get("t").and_then(|x| x.as_str()) == Some("rpc_res")
                        && v.get("rid").and_then(|x| x.as_u64()) == Some(rid as u64)
                    {
                        if v.get("ok").and_then(|x| x.as_bool()) == Some(false) {
                            let e = v
                                .get("e")
                                .and_then(|x| x.as_str())
                                .unwrap_or("rpc error")
                                .to_string();
                            crate::hlog(&format!("RPC ERR {}.{}: {}", comp, method, e));
                            return Err(e);
                        }
                        let res = v.get("r").cloned().unwrap_or(Value::Null);
                        return Ok(res);
                    }
                    // Not our rpc_res: keep it for the main request loop
                    // (async ticks of other computers may arrive meanwhile).
                    self.pending.push_back((ftype, data));
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    if Instant::now() > deadline {
                        return Err("rpc timeout waiting for game".into());
                    }
                }
                Err(e) => return Err(format!("rpc read: {}", e)),
            }
        }
    }
}
