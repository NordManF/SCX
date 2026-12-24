//! World-local virtual LAN bus shared by all computers hosted in this
//! scx-host process. Scripts send named packets with `sc.net.send(channel,
//! data)` and poll `sc.net.recv(channel)`; messages are broadcast to every
//! other computer on the same channel (sender excluded).

use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

struct Bus {
    next_seq: u64,
    channels: HashMap<String, VecDeque<(u64, u32, Value)>>,
    cursors: HashMap<(u32, String), u64>,
}

const MAX_CHANNEL_MSGS: usize = 256;
const MAX_RECV_BATCH: usize = 32;
const MAX_CHANNELS: usize = 128;

fn bus() -> &'static Mutex<Bus> {
    static BUS: OnceLock<Mutex<Bus>> = OnceLock::new();
    BUS.get_or_init(|| {
        Mutex::new(Bus {
            next_seq: 1,
            channels: HashMap::new(),
            cursors: HashMap::new(),
        })
    })
}

pub fn send(from: u32, channel: &str, payload: Value) -> u64 {
    let mut b = match bus().lock() {
        Ok(b) => b,
        Err(p) => p.into_inner(),
    };
    let seq = b.next_seq;
    b.next_seq += 1;
    if !b.channels.contains_key(channel) && b.channels.len() >= MAX_CHANNELS {
        // Drop the channel with the oldest last sequence to bound memory.
        if let Some(old) = b
            .channels
            .iter()
            .filter_map(|(k, q)| q.back().map(|m| (k.clone(), m.0)))
            .min_by_key(|(_, s)| *s)
            .map(|(k, _)| k)
        {
            b.channels.remove(&old);
        }
    }
    let q = b.channels.entry(channel.to_string()).or_default();
    q.push_back((seq, from, payload));
    while q.len() > MAX_CHANNEL_MSGS {
        q.pop_front();
    }
    seq
}

/// Returns up to MAX_RECV_BATCH messages newer than this computer's cursor on
/// `channel`, excluding its own messages.
pub fn recv(cid: u32, channel: &str) -> Vec<(u32, u64, Value)> {
    let mut b = match bus().lock() {
        Ok(b) => b,
        Err(p) => p.into_inner(),
    };
    let key = (cid, channel.to_string());
    let cur = b.cursors.get(&key).copied().unwrap_or(0);
    let mut out: Vec<(u32, u64, Value)> = Vec::new();
    let mut new_cur = cur;
    if let Some(q) = b.channels.get(channel) {
        for (seq, from, payload) in q.iter() {
            if *seq <= cur {
                continue;
            }
            if *from == cid {
                if *seq > new_cur {
                    new_cur = *seq;
                }
                continue;
            }
            if out.len() >= MAX_RECV_BATCH {
                break;
            }
            out.push((*from, *seq, payload.clone()));
            if *seq > new_cur {
                new_cur = *seq;
            }
        }
    }
    b.cursors.insert(key, new_cur);
    out
}

pub fn clear(cid: u32, channel: &str) {
    let mut b = match bus().lock() {
        Ok(b) => b,
        Err(p) => p.into_inner(),
    };
    let seq = b.next_seq.saturating_sub(1);
    b.cursors.insert((cid, channel.to_string()), seq);
}

/// Drops message queues of channels nobody has used for a while (called when
/// a computer is closed). Keeps cursors; harmless.
pub fn cleanup() {
    let mut b = match bus().lock() {
        Ok(b) => b,
        Err(p) => p.into_inner(),
    };
    if b.channels.len() > MAX_CHANNELS {
        b.channels.clear();
    }
}
