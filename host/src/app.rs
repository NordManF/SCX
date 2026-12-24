use crate::computer::{Computer, Response};
use crate::conn::Conn;
use crate::protocol;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub struct App {
    conn: Rc<RefCell<Conn>>,
    computers: HashMap<u32, Computer>,
}

fn err_res(id: Value, msg: impl Into<String>) -> Value {
    json!({"t":"res","id":id,"ok":false,"e":msg.into(),"logs":[],"chats":[],"alerts":[]})
}

impl App {
    pub fn new(conn: Rc<RefCell<Conn>>) -> Self {
        App {
            conn,
            computers: HashMap::new(),
        }
    }

    fn send_res(&mut self, id: &Value, resp: Response) -> Result<(), String> {
        let mut c = self.conn.borrow_mut();
        let mut v = resp.body;
        if let Some(obj) = v.as_object_mut() {
            obj.entry("t".to_string()).or_insert_with(|| json!("res"));
            obj.insert("id".to_string(), id.clone());
        }
        protocol::write_json(&mut c.stream, &v).map_err(|e| format!("write res: {}", e))?;
        for b in &resp.bins {
            protocol::write_frame(&mut c.stream, protocol::FRAME_BIN, b)
                .map_err(|e| format!("write bin: {}", e))?;
        }
        Ok(())
    }

    fn send_simple(&mut self, id: &Value, value: Value) -> Result<(), String> {
        let mut c = self.conn.borrow_mut();
        let mut v = value;
        if let Some(obj) = v.as_object_mut() {
            obj.insert("t".to_string(), json!("res"));
            obj.insert("id".to_string(), id.clone());
            if !obj.contains_key("ok") {
                obj.insert("ok".to_string(), json!(true));
            }
        }
        protocol::write_json(&mut c.stream, &v).map_err(|e| format!("write res: {}", e))
    }

    pub fn handle(&mut self, msg: Value) -> Result<(), String> {
        let t = msg.get("t").and_then(|v| v.as_str()).unwrap_or("");
        match t {
            "hello" => {
                let mut c = self.conn.borrow_mut();
                protocol::write_json(
                    &mut c.stream,
                    &json!({"t":"hello_ack","v":1,"info":format!("scx-host {}", env!("CARGO_PKG_VERSION"))}),
                )
                .map_err(|e| e.to_string())?;
                Ok(())
            }
            "ping" => {
                let mut c = self.conn.borrow_mut();
                protocol::write_json(
                    &mut c.stream,
                    &json!({"t":"pong","n":msg.get("n")}),
                )
                .map_err(|e| e.to_string())?;
                Ok(())
            }
            "audio_gain" => {
                let g = msg.get("g").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32;
                crate::media::set_gain(g);
                Ok(())
            }
            "req" => {
                let id = msg.get("id").cloned().unwrap_or(Value::Null);
                let method = msg.get("m").and_then(|v| v.as_str()).unwrap_or("");
                let p = msg.get("p").cloned().unwrap_or(json!({}));
                let runs_lua = matches!(method, "call" | "require" | "reset" | "comp_open");
                if runs_lua {
                    let cid = p.get("cid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    let func: String = match method {
                        "call" => p
                            .get("fn")
                            .and_then(|v| v.as_str())
                            .unwrap_or("?")
                            .to_string(),
                        "require" => p
                            .get("path")
                            .and_then(|v| v.as_str())
                            .unwrap_or("/Main.lua")
                            .to_string(),
                        other => other.to_string(),
                    };
                    crate::watch_begin(cid, &func);
                }
                let res = self.handle_req(id, method, p);
                if runs_lua {
                    crate::watch_end();
                }
                res
            }
            other => Err(format!("unknown message type: {}", other)),
        }
    }

    fn handle_req(&mut self, id: Value, method: &str, p: Value) -> Result<(), String> {
        match method {
            "comp_open" => {
                let cid = p.get("cid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let components = p.get("components").cloned().unwrap_or(json!({}));
                let files = parse_files(p.get("files")).unwrap_or_default();
                match Computer::new(cid, self.conn.clone(), components, files) {
                    Ok(comp) => {
                        self.computers.insert(cid, comp);
                        // If this computer was killed by the watchdog just
                        // before the host was restarted, report it now so the
                        // game shows the error instead of silently looping.
                        let valid = crate::epoch_ms_pub() <= crate::KILLED_VALID_MS.load(std::sync::atomic::Ordering::SeqCst);
                        if valid
                            && crate::KILLED_CID.load(std::sync::atomic::Ordering::SeqCst) == cid
                            && cid != 0
                        {
                            crate::KILLED_CID.store(0, std::sync::atomic::Ordering::SeqCst);
                            crate::KILLED_VALID_MS.store(0, std::sync::atomic::Ordering::SeqCst);
                            let f = crate::KILLED_FN
                                .lock()
                                .map(|s| s.clone())
                                .unwrap_or_else(|_| "?".to_string());
                            self.send_simple(
                                &id,
                                json!({
                                    "ok": false,
                                    "e": format!(
                                        "[path \"/Main.lua\"]:0: Script stopped: infinite loop / timeout in {}()",
                                        f
                                    )
                                }),
                            )?;
                        } else {
                            self.send_simple(&id, json!({"ok":true}))?;
                        }
                    }
                    Err(e) => {
                        self.send_simple(&id, json!({"ok":false,"e":e}))?;
                    }
                }
                Ok(())
            }
            "comp_close" => {
                let cid = p.get("cid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                self.computers.remove(&cid);
                self.send_simple(&id, json!({"ok":true}))
            }
            "reset" => {
                let cid = p.get("cid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let files = parse_files(p.get("files"));
                let components = p.get("components").cloned();
                match self.computers.get_mut(&cid) {
                    Some(comp) => {
                        let resp = comp.reset(files, components);
                        self.send_res(&id, resp)
                    }
                    None => self.send_simple(&id, json!({"ok":false,"e":"unknown computer"})),
                }
            }
            "require" => {
                let cid = p.get("cid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let path = p.get("path").and_then(|v| v.as_str()).unwrap_or("/Main.lua");
                match self.computers.get_mut(&cid) {
                    Some(comp) => {
                        let resp = comp.require(path);
                        self.send_res(&id, resp)
                    }
                    None => self.send_simple(&id, json!({"ok":false,"e":"unknown computer"})),
                }
            }
            "call" => {
                let cid = p.get("cid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let fname = p.get("fn").and_then(|v| v.as_str()).unwrap_or("");
                let args: Vec<Value> = p
                    .get("args")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let state = p.get("state").cloned();
                match self.computers.get_mut(&cid) {
                    Some(comp) => {
                        let resp = comp.call(fname, args, state);
                        self.send_res(&id, resp)
                    }
                    None => {
                        crate::hlog(&format!("call unknown cid={} fn={}", cid, fname));
                        self.send_simple(&id, json!({"ok":false,"e":"unknown computer"}))
                    }
                }
            }
            "player_net" => {
                let cid = p.get("cid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                match crate::media::net_info(cid) {
                    Some((display, delay_ms, volume)) => self.send_simple(
                        &id,
                        json!({"ok":true,"active":true,"display":display,"delayMs":delay_ms,"volume":volume}),
                    ),
                    None => self.send_simple(&id, json!({"ok":true,"active":false})),
                }
            }
            "scene_get" => {
                let did = p.get("did").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let mut found: Option<Vec<Vec<u8>>> = None;
                for c in self.computers.values() {
                    if let Some(b) = c.display_scene(did) {
                        found = Some(b);
                        break;
                    }
                }
                match found {
                    Some(blocks) => {
                        let mut c = self.conn.borrow_mut();
                        let res = json!({"t":"res","id":id,"ok":true,"bins":blocks.len(),"scene":true});
                        protocol::write_json(&mut c.stream, &res).map_err(|e| e.to_string())?;
                        for block in &blocks {
                            protocol::write_frame(&mut c.stream, protocol::FRAME_BIN, block)
                                .map_err(|e| e.to_string())?;
                        }
                    }
                    None => self.send_simple(&id, json!({"ok":false,"e":"display scene not found"}))?,
                }
                Ok(())
            }
            other => {
                let _ = err_res(id.clone(), format!("unknown method: {}", other));
                self.send_simple(&id, json!({"ok":false,"e":format!("unknown method: {}", other)}))
            }
        }
    }
}

fn parse_files(v: Option<&Value>) -> Option<HashMap<String, String>> {
    let obj = v?.as_object()?;
    let mut files = HashMap::new();
    for (k, val) in obj {
        if let Some(s) = val.as_str() {
            let key = if k.starts_with('/') {
                k.clone()
            } else {
                format!("/{}", k)
            };
            files.insert(key, s.to_string());
        }
    }
    Some(files)
}
