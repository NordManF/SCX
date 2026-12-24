// scxbridge.dll - SCX host launcher + native transport provider for mod Lua.
//
// Scrap Mechanic mod scripts run in a locked-down Lua sandbox without ffi,
// require, io, socket etc. This DLL (loaded by SM-DLL-Injector/Retrofit):
//   1. spawns scx-host.exe (next to this DLL) hidden on process attach and
//      kills it on detach (plus --watch-game crash safety in the host);
//   2. IAT-hooks lua51!lua_setfenv in ScrapMechanic.exe and injects a global
//      `scx` table into every script environment: native TCP functions
//      (connect/is_open/close/send_frame/recv_frame/now_ms) that talk to the
//      host on 127.0.0.1:8767.

use std::ffi::{c_void, CStr, CString, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Mutex, OnceLock};

type BOOL = i32;
type DWORD = u32;
type HANDLE = *mut c_void;

const DLL_PROCESS_DETACH: DWORD = 0;
const DLL_PROCESS_ATTACH: DWORD = 1;
const DLL_THREAD_ATTACH: DWORD = 2;
const DLL_THREAD_DETACH: DWORD = 3;
const CREATE_NO_WINDOW: DWORD = 0x0800_0000;
const MAX_PATH: usize = 260;
const HOST_PORT: u16 = 8767;

#[repr(C)]
struct StartupInfoW {
    cb: DWORD,
    lp_reserved: *mut u16,
    lp_desktop: *mut u16,
    lp_title: *mut u16,
    dw_x: DWORD,
    dw_y: DWORD,
    dw_x_size: DWORD,
    dw_y_size: DWORD,
    dw_x_count_chars: DWORD,
    dw_y_count_chars: DWORD,
    dw_fill_attribute: DWORD,
    dw_flags: DWORD,
    w_show_window: u16,
    cb_reserved2: u16,
    lp_reserved2: *mut u8,
    h_std_input: HANDLE,
    h_std_output: HANDLE,
    h_std_error: HANDLE,
}

#[repr(C)]
struct ProcessInfo {
    h_process: HANDLE,
    h_thread: HANDLE,
    dw_process_id: DWORD,
    dw_thread_id: DWORD,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct JobBasicLimitInfo {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct JobExtendedLimitInfo {
    basic_limit_information: JobBasicLimitInfo,
    io_info: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;

#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(lp_job_attributes: *const c_void, lp_name: *const u16) -> HANDLE;
    fn SetInformationJobObject(
        h_job: HANDLE,
        job_object_info_class: u32,
        lp_job_object_info: *const c_void,
        cb_job_object_info_length: DWORD,
    ) -> BOOL;
    fn AssignProcessToJobObject(h_job: HANDLE, h_process: HANDLE) -> BOOL;
    fn CreateProcessW(
        lp_application_name: *const u16,
        lp_command_line: *mut u16,
        lp_process_attributes: *const c_void,
        lp_thread_attributes: *const c_void,
        b_inherit_handles: BOOL,
        dw_creation_flags: DWORD,
        lp_environment: *const c_void,
        lp_current_directory: *const u16,
        lp_startup_info: *const StartupInfoW,
        lp_process_information: *mut ProcessInfo,
    ) -> BOOL;
    fn CreateThread(
        lp_thread_attributes: *const c_void,
        dw_stack_size: usize,
        lp_start_address: unsafe extern "system" fn(*mut c_void) -> DWORD,
        lp_parameter: *mut c_void,
        dw_creation_flags: DWORD,
        lp_thread_id: *mut DWORD,
    ) -> HANDLE;
    fn TerminateProcess(h_process: HANDLE, u_exit_code: u32) -> BOOL;
    fn CloseHandle(h_object: HANDLE) -> BOOL;
    fn Sleep(dw_ms: DWORD);
    fn GetModuleFileNameW(h_module: HANDLE, lp_filename: *mut u16, n_size: DWORD) -> DWORD;
    fn GetModuleHandleW(lp_module_name: *const u16) -> HANDLE;
    fn GetProcAddress(h_module: HANDLE, lp_proc_name: *const u8) -> *const c_void;
    fn VirtualProtect(addr: *mut c_void, size: usize, new_protect: DWORD, old: *mut DWORD) -> BOOL;
    fn GetTempPathW(n_buffer_length: DWORD, lp_buffer: *mut u16) -> DWORD;
    fn CreateFileW(name: *const u16, access: DWORD, share: DWORD, security: *const c_void,
                   creation: DWORD, flags: DWORD, template: HANDLE) -> HANDLE;
    fn WriteFile(file: HANDLE, buffer: *const u8, n: DWORD, written: *mut DWORD, ov: *const c_void) -> BOOL;
    fn SetFilePointer(file: HANDLE, dist: i32, high: *mut DWORD, method: DWORD) -> DWORD;
    fn GetTickCount64() -> u64;
    fn WaitForSingleObject(h_handle: HANDLE, dw_ms: DWORD) -> DWORD;
    fn ReadFile(file: HANDLE, buffer: *mut u8, n: DWORD, read: *mut DWORD, ov: *const c_void) -> BOOL;
}

const INFINITE: DWORD = 0xFFFF_FFFF;

#[repr(C)]
struct FdSet {
    fd_count: u32,
    fd_array: [usize; 64],
}
#[repr(C)]
struct TimeVal {
    tv_sec: i32,
    tv_usec: i32,
}
#[repr(C)]
struct SockAddrIn {
    sin_family: u16,
    sin_port: u16,
    sin_addr: [u8; 4],
    sin_zero: [u8; 8],
}

#[link(name = "ws2_32")]
extern "system" {
    fn WSAStartup(ver: u16, data: *mut u8) -> i32;
    fn WSAGetLastError() -> i32;
    fn socket(af: i32, typ: i32, proto: i32) -> usize;
    fn connect(s: usize, name: *const SockAddrIn, namelen: i32) -> i32;
    fn send(s: usize, buf: *const u8, len: i32, flags: i32) -> i32;
    fn recv(s: usize, buf: *mut u8, len: i32, flags: i32) -> i32;
    fn closesocket(s: usize) -> i32;
    fn setsockopt(s: usize, level: i32, optname: i32, optval: *const u8, optlen: i32) -> i32;
    fn select(nfds: i32, rfds: *mut FdSet, wfds: *mut FdSet, efds: *mut FdSet, tv: *const TimeVal) -> i32;
}

static SPAWNED: AtomicBool = AtomicBool::new(false);
static DETACHED: AtomicBool = AtomicBool::new(false);
static H_PROCESS: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static H_MODULE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static H_JOB: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

unsafe fn host_path() -> String {
    let h = H_MODULE.load(Ordering::SeqCst);
    let mut buf = [0u16; MAX_PATH];
    let n = GetModuleFileNameW(h, buf.as_mut_ptr(), MAX_PATH as DWORD) as usize;
    if n == 0 || n >= MAX_PATH {
        return String::new();
    }
    let mut path = String::from_utf16_lossy(&buf[..n]);
    if let Some(idx) = path.rfind('\\').or_else(|| path.rfind('/')) {
        path.truncate(idx + 1);
    } else {
        path.clear();
    }
    path.push_str("scx-host.exe");
    path
}

static DBG_LOCK: Mutex<()> = Mutex::new(());

unsafe fn dbg(msg: &str) {
    let _guard = DBG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut tmp = [0u16; MAX_PATH];
    let n = GetTempPathW(MAX_PATH as DWORD, tmp.as_mut_ptr()) as usize;
    if n == 0 {
        return;
    }
    let mut path = String::from_utf16_lossy(&tmp[..n]);
    path.push_str("scxbridge_dbg.log");
    let wp = wide(&path);
    let h = CreateFileW(wp.as_ptr(), 0x4000_0000, 3, ptr::null(), 4, 0x80, ptr::null_mut());
    if h.is_null() || (h as isize) == -1 {
        return;
    }
    let mut hi: DWORD = 0;
    SetFilePointer(h, 0, &mut hi, 2);
    let mut line = String::from(msg);
    line.push('\n');
    let mut written: DWORD = 0;
    WriteFile(h, line.as_ptr(), line.len() as DWORD, &mut written, ptr::null());
    CloseHandle(h);
}

/// Creates (once) a Job Object with KILL_ON_JOB_CLOSE and returns its handle.
/// All host processes belong to this job, so the OS terminates them when the
/// game exits/crashes or the DLL is unloaded.
unsafe fn ensure_job() -> HANDLE {
    let existing = H_JOB.load(Ordering::SeqCst);
    if !existing.is_null() {
        return existing;
    }
    let job = CreateJobObjectW(ptr::null(), ptr::null());
    if job.is_null() {
        dbg("job create FAILED");
        return ptr::null_mut();
    }
    let mut info = JobExtendedLimitInfo::default();
    info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let ok = SetInformationJobObject(
        job,
        JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
        &info as *const _ as *const c_void,
        std::mem::size_of::<JobExtendedLimitInfo>() as DWORD,
    );
    if ok == 0 {
        dbg("job set info FAILED");
        CloseHandle(job);
        return ptr::null_mut();
    }
    H_JOB.store(job, Ordering::SeqCst);
    job
}

unsafe fn spawn_host() -> bool {
    let host = host_path();
    if host.is_empty() {
        return false;
    }
    let cmd = format!("\"{}\" --watch-game", host);
    let app_w = wide(&host);
    let mut cmd_w = wide(&cmd);
    let mut si: StartupInfoW = std::mem::zeroed();
    si.cb = std::mem::size_of::<StartupInfoW>() as DWORD;
    let mut pi: ProcessInfo = std::mem::zeroed();
    let ok = CreateProcessW(
        app_w.as_ptr(), cmd_w.as_mut_ptr(), ptr::null(), ptr::null(), 0,
        CREATE_NO_WINDOW, ptr::null(), ptr::null(), &si, &mut pi,
    );
    if ok == 0 {
        dbg("spawn FAILED");
        return false;
    }
    if !pi.h_thread.is_null() {
        CloseHandle(pi.h_thread);
    }
    H_PROCESS.store(pi.h_process, Ordering::SeqCst);
    // Put the host into a kill-on-close job: child of ScrapMechanic.exe and
    // guaranteed to die together with it (even on a hard crash).
    let job = ensure_job();
    let mut in_job = false;
    if !job.is_null() {
        let assigned = AssignProcessToJobObject(job, pi.h_process);
        in_job = assigned != 0;
        if !in_job {
            dbg("job assign FAILED");
        }
    }
    dbg(&format!("spawn OK pid={} job={}", pi.dw_process_id, in_job));
    true
}

// ---------------------------------------------------------------- Lua API

type LuaCFn = unsafe extern "C" fn(*mut c_void) -> i32;

struct LuaApi {
    orig_setfenv: unsafe extern "C" fn(*mut c_void, i32) -> i32,
    pushcclosure: unsafe extern "C" fn(*mut c_void, LuaCFn, i32),
    setfield: unsafe extern "C" fn(*mut c_void, i32, *const u8),
    createtable: unsafe extern "C" fn(*mut c_void, i32, i32),
    lua_type: unsafe extern "C" fn(*mut c_void, i32) -> i32,
    tolstring: unsafe extern "C" fn(*mut c_void, i32, *mut usize) -> *const u8,
    tointeger: unsafe extern "C" fn(*mut c_void, i32) -> isize,
    pushlstring: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    pushinteger: unsafe extern "C" fn(*mut c_void, isize),
    pushnil: unsafe extern "C" fn(*mut c_void),
    pushboolean: unsafe extern "C" fn(*mut c_void, i32),
    tonumber: unsafe extern "C" fn(*mut c_void, i32) -> f64,
}

static LUA_API: OnceLock<LuaApi> = OnceLock::new();

unsafe fn resolve_lua() -> Option<&'static LuaApi> {
    if let Some(a) = LUA_API.get() {
        return Some(a);
    }
    let name = wide("lua51.dll");
    let h = GetModuleHandleW(name.as_ptr());
    if h.is_null() {
        return None;
    }
    unsafe fn sym<T: Copy>(h: HANDLE, name: &[u8]) -> Option<T> {
        let p = GetProcAddress(h, name.as_ptr());
        if p.is_null() {
            return None;
        }
        Some(std::mem::transmute_copy(&p))
    }
    let api = LuaApi {
        orig_setfenv: sym(h, b"lua_setfenv\0")?,
        pushcclosure: sym(h, b"lua_pushcclosure\0")?,
        setfield: sym(h, b"lua_setfield\0")?,
        createtable: sym(h, b"lua_createtable\0")?,
        lua_type: sym(h, b"lua_type\0")?,
        tolstring: sym(h, b"lua_tolstring\0")?,
        tointeger: sym(h, b"lua_tointeger\0")?,
        pushlstring: sym(h, b"lua_pushlstring\0")?,
        pushinteger: sym(h, b"lua_pushinteger\0")?,
        pushnil: sym(h, b"lua_pushnil\0")?,
        pushboolean: sym(h, b"lua_pushboolean\0")?,
        tonumber: sym(h, b"lua_tonumber\0")?,
    };
    let _ = LUA_API.set(api);
    LUA_API.get()
}

// ---------------------------------------------------------------- socket state

struct NetState {
    sock: Option<usize>,
    rx: Vec<u8>,
    rx_pos: usize,
    tmp: Vec<u8>,
}
static NET: OnceLock<Mutex<NetState>> = OnceLock::new();

fn net() -> &'static Mutex<NetState> {
    NET.get_or_init(|| {
        Mutex::new(NetState {
            sock: None,
            rx: Vec::new(),
            rx_pos: 0,
            tmp: Vec::new(),
        })
    })
}

unsafe fn net_connect() -> Result<(), String> {
    let mut st = net().lock().unwrap();
    if st.sock.is_some() {
        return Ok(());
    }
    let mut wsa = [0u8; 512];
    let rc = WSAStartup(0x0202, wsa.as_mut_ptr());
    if rc != 0 {
        return Err(format!("WSAStartup rc={}", rc));
    }
    let s = socket(2, 1, 0); // AF_INET, SOCK_STREAM
    if s == usize::MAX || s == 0 {
        return Err(format!("socket err={}", WSAGetLastError()));
    }
    let sin = SockAddrIn {
        sin_family: 2,
        sin_port: HOST_PORT.to_be(),
        sin_addr: [127, 0, 0, 1],
        sin_zero: [0; 8],
    };
    let rc = connect(s, &sin, std::mem::size_of::<SockAddrIn>() as i32);
    if rc != 0 {
        let e = WSAGetLastError();
        closesocket(s);
        return Err(format!("connect err={}", e));
    }
    // Frames are small request/response messages: disable Nagle so a frame
    // is not delayed waiting for more data.
    let one: u32 = 1;
    let yes = &one as *const u32 as *const u8;
    if setsockopt(s, 6 /* IPPROTO_TCP */, 1 /* TCP_NODELAY */, yes, 4) != 0 {
        dbg(&format!("TCP_NODELAY failed err={}", WSAGetLastError()));
    }
    st.sock = Some(s);
    st.rx.clear();
    st.rx_pos = 0;
    Ok(())
}

unsafe fn net_close(st: &mut NetState) {
    if let Some(s) = st.sock.take() {
        closesocket(s);
    }
    st.rx.clear();
    st.rx_pos = 0;
}

unsafe fn net_send_frame(ftype: u8, payload: &[u8]) -> Result<(), String> {
    let mut st = net().lock().unwrap();
    let s = match st.sock {
        Some(s) => s,
        None => return Err("not connected".into()),
    };
    let n = payload.len() + 1;
    if n > 64 * 1024 * 1024 {
        return Err("frame too large".into());
    }
    let mut out = Vec::with_capacity(4 + n);
    out.extend_from_slice(&(n as u32).to_be_bytes());
    out.push(ftype);
    out.extend_from_slice(payload);
    let mut off = 0usize;
    while off < out.len() {
        let k = send(s, out[off..].as_ptr(), (out.len() - off) as i32, 0);
        if k > 0 {
            off += k as usize;
        } else {
            let e = WSAGetLastError();
            net_close(&mut st);
            return Err(format!("send err={}", e));
        }
    }
    Ok(())
}

unsafe fn wait_readable(s: usize, timeout_ms: i32) -> bool {
    let mut fds = FdSet {
        fd_count: 1,
        fd_array: [0; 64],
    };
    fds.fd_array[0] = s;
    let tv = TimeVal {
        tv_sec: timeout_ms / 1000,
        tv_usec: (timeout_ms % 1000) * 1000,
    };
    let r = select(0, &mut fds, ptr::null_mut(), ptr::null_mut(), &tv);
    r > 0
}

unsafe fn net_recv_frame(timeout_ms: i32) -> Result<(u8, Vec<u8>), String> {
    let deadline = GetTickCount64() + timeout_ms.max(0) as u64;
    let mut guard = net().lock().unwrap();
    let st = &mut *guard;
    loop {
        let avail = st.rx.len() - st.rx_pos;
        if avail >= 4 {
            let p = st.rx_pos;
            let n = u32::from_be_bytes([st.rx[p], st.rx[p + 1], st.rx[p + 2], st.rx[p + 3]]) as usize;
            if n == 0 || n > 64 * 1024 * 1024 {
                net_close(st);
                return Err("bad frame length".into());
            }
            if avail >= 4 + n {
                let ftype = st.rx[p + 4];
                let payload = st.rx[p + 5..p + 4 + n].to_vec();
                st.rx_pos = p + 4 + n;
                if st.rx_pos == st.rx.len() {
                    st.rx.clear();
                    st.rx_pos = 0;
                } else if st.rx_pos >= 256 * 1024 {
                    // Drop the already-consumed prefix so the buffer does not
                    // grow without bound while keeping a partial frame alive.
                    let start = st.rx_pos;
                    let keep = st.rx.len() - start;
                    st.rx.copy_within(start.., 0);
                    st.rx.truncate(keep);
                    st.rx_pos = 0;
                }
                return Ok((ftype, payload));
            }
        }
        let s = match st.sock {
            Some(s) => s,
            None => return Err("not connected".into()),
        };
        let now = GetTickCount64();
        let rem = if now >= deadline {
            0
        } else {
            (deadline - now).min(i32::MAX as u64) as i32
        };
        // Even with timeout_ms == 0 do a zero-timeout select+recv once so
        // non-blocking polling (SCX.pump) actually reads socket data.
        if wait_readable(s, rem) {
            if st.tmp.len() < 65536 {
                st.tmp.resize(65536, 0);
            }
            let k = recv(s, st.tmp.as_mut_ptr(), st.tmp.len() as i32, 0);
            if k > 0 {
                st.rx.extend_from_slice(&st.tmp[..k as usize]);
                continue;
            } else if k == 0 {
                net_close(st);
                return Err("eof".into());
            } else {
                let e = WSAGetLastError();
                if e == 10035 {
                    // fall through to deadline check
                } else {
                    net_close(st);
                    return Err(format!("recv err={}", e));
                }
            }
        }
        if GetTickCount64() >= deadline {
            return Err("timeout".into());
        }
    }
}

unsafe fn push_result_err(L: *mut c_void, api: &LuaApi, err: &str) -> i32 {
    (api.pushnil)(L);
    (api.pushlstring)(L, err.as_ptr(), err.len());
    2
}

unsafe extern "C" fn lua_scx_connect(L: *mut c_void) -> i32 {
    let api = match resolve_lua() {
        Some(a) => a,
        None => return 0,
    };
    match net_connect() {
        Ok(()) => {
            (api.pushboolean)(L, 1);
            1
        }
        Err(e) => push_result_err(L, api, &e),
    }
}

unsafe extern "C" fn lua_scx_is_open(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let open = net().lock().unwrap().sock.is_some();
    (api.pushboolean)(L, if open { 1 } else { 0 });
    1
}

unsafe extern "C" fn lua_scx_close(_L: *mut c_void) -> i32 {
    let mut st = net().lock().unwrap();
    net_close(&mut st);
    0
}

unsafe extern "C" fn lua_scx_now_ms(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    (api.pushinteger)(L, GetTickCount64() as isize);
    1
}

fn lua_string(L: *mut c_void, api: &LuaApi, idx: i32) -> Option<Vec<u8>> {
    let mut len: usize = 0;
    let p = unsafe { (api.tolstring)(L, idx, &mut len) };
    if p.is_null() {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(p, len) }.to_vec())
}

unsafe extern "C" fn lua_scx_send_frame(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let ftype = (api.tointeger)(L, 1) as u8;
    let payload = match lua_string(L, api, 2) {
        Some(p) => p,
        None => return push_result_err(L, api, "payload must be a string"),
    };
    match net_send_frame(ftype, &payload) {
        Ok(()) => {
            (api.pushboolean)(L, 1);
            1
        }
        Err(e) => push_result_err(L, api, &e),
    }
}

unsafe extern "C" fn lua_scx_recv_frame(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let timeout = (api.tointeger)(L, 1) as i32;
    let total = timeout.max(0) as u64;
    let deadline = GetTickCount64() + total;
    loop {
        let now = GetTickCount64();
        let rem = if total == 0 {
            0
        } else if now >= deadline {
            return push_result_err(L, api, "timeout");
        } else {
            (deadline - now).min(i32::MAX as u64) as i32
        };
        match net_recv_frame(rem) {
            Ok((ftype, payload)) => {
                if ftype == FRAME_AUDIO_NET {
                    // Media audio for multiplayer (Steam P2P fan-out): consumed
                    // here, never exposed to the Lua bridge.
                    audio_host_chunk(payload);
                    continue;
                }
                (api.pushinteger)(L, ftype as isize);
                (api.pushlstring)(L, payload.as_ptr(), payload.len());
                return 2;
            }
            Err(e) => {
                if e == "timeout" && total > 0 && GetTickCount64() < deadline {
                    continue;
                }
                return push_result_err(L, api, &e);
            }
        }
    }
}

unsafe extern "C" fn lua_scx_hex_encode(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let data = match lua_string(L, api, 1) {
        Some(d) => d,
        None => return push_result_err(L, api, "argument must be a string"),
    };
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(data.len() * 2);
    for b in &data {
        out.push(HEX[(b >> 4) as usize]);
        out.push(HEX[(b & 0xF) as usize]);
    }
    (api.pushlstring)(L, out.as_ptr(), out.len());
    1
}

unsafe extern "C" fn lua_scx_hex_decode(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let data = match lua_string(L, api, 1) {
        Some(d) => d,
        None => return push_result_err(L, api, "argument must be a string"),
    };
    if data.len() % 2 != 0 {
        return push_result_err(L, api, "odd hex length");
    }
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(data.len() / 2);
    for pair in data.chunks_exact(2) {
        match (val(pair[0]), val(pair[1])) {
            (Some(h), Some(l)) => out.push((h << 4) | l),
            _ => return push_result_err(L, api, "invalid hex digit"),
        }
    }
    (api.pushlstring)(L, out.as_ptr(), out.len());
    1
}

// ---------------------------------------------------------------- Steam P2P audio
//
// Multiplayer audio transport. The world host's DLL receives Opus/Ogg audio
// chunks from its scx-host (FRAME_AUDIO_NET frames on the Lua connection) and
// fans them out to clients over Steam's P2P API (legacy ISteamNetworking v006
// from the game's steam_api64.dll, relay allowed). A client DLL connects to
// the host's SteamID, receives the chunks and feeds them to its own local
// scx-host (a second localhost connection), which decodes and plays them on
// the client's sound card. See host/src/media.rs `net_client_conn`.

use std::collections::{HashMap, VecDeque};

const FRAME_AUDIO_NET: u8 = 0x41;
const FRAME_JSON_WIRE: u8 = 1;
const AUDIO_CH: i32 = 3;
const PKT_HELLO: u8 = 1;
const PKT_HELLO_ACK: u8 = 2;
const PKT_AUDIO: u8 = 3;
const PKT_BYE: u8 = 4;
const PKT_RESTART: u8 = 5;
const P2P_RELIABLE: i32 = 2;
const PEER_TIMEOUT_MS: u64 = 7000;
const MAX_FRAG: usize = 800;

struct SteamFns {
    net: *mut c_void,
    user: *mut c_void,
    get_steam_id: unsafe extern "C" fn(*mut c_void) -> u64,
    send_p2p: unsafe extern "C" fn(*mut c_void, u64, *const u8, u32, i32, i32) -> u8,
    is_avail: unsafe extern "C" fn(*mut c_void, *mut u32, i32) -> u8,
    read_p2p: unsafe extern "C" fn(*mut c_void, *mut u8, u32, *mut u32, *mut u64, i32) -> u8,
    accept_p2p: unsafe extern "C" fn(*mut c_void, u64) -> u8,
    close_p2p: unsafe extern "C" fn(*mut c_void, u64) -> u8,
    allow_relay: unsafe extern "C" fn(*mut c_void, u8) -> u8,
}
unsafe impl Send for SteamFns {}
unsafe impl Sync for SteamFns {}

static STEAM: OnceLock<Result<SteamFns, String>> = OnceLock::new();

unsafe fn steam() -> Result<&'static SteamFns, String> {
    let r = STEAM.get_or_init(|| {
        let h = GetModuleHandleW(wide("steam_api64.dll").as_ptr());
        if h.is_null() {
            return Err("steam_api64.dll is not loaded in the game process".to_string());
        }
        macro_rules! proc {
            ($name:literal, $t:ty) => {{
                let p = GetProcAddress(h, concat!($name, "\0").as_bytes().as_ptr());
                if p.is_null() {
                    return Err(format!("steam export missing: {}", $name));
                }
                std::mem::transmute::<*const c_void, $t>(p)
            }};
        }
        let get_net: unsafe extern "C" fn() -> *mut c_void =
            proc!("SteamAPI_SteamNetworking_v006", unsafe extern "C" fn() -> *mut c_void);
        let get_user: unsafe extern "C" fn() -> *mut c_void =
            proc!("SteamAPI_SteamUser_v021", unsafe extern "C" fn() -> *mut c_void);
        let get_steam_id =
            proc!("SteamAPI_ISteamUser_GetSteamID", unsafe extern "C" fn(*mut c_void) -> u64);
        let send_p2p = proc!(
            "SteamAPI_ISteamNetworking_SendP2PPacket",
            unsafe extern "C" fn(*mut c_void, u64, *const u8, u32, i32, i32) -> u8
        );
        let is_avail = proc!(
            "SteamAPI_ISteamNetworking_IsP2PPacketAvailable",
            unsafe extern "C" fn(*mut c_void, *mut u32, i32) -> u8
        );
        let read_p2p = proc!(
            "SteamAPI_ISteamNetworking_ReadP2PPacket",
            unsafe extern "C" fn(*mut c_void, *mut u8, u32, *mut u32, *mut u64, i32) -> u8
        );
        let accept_p2p = proc!(
            "SteamAPI_ISteamNetworking_AcceptP2PSessionWithUser",
            unsafe extern "C" fn(*mut c_void, u64) -> u8
        );
        let close_p2p = proc!(
            "SteamAPI_ISteamNetworking_CloseP2PSessionWithUser",
            unsafe extern "C" fn(*mut c_void, u64) -> u8
        );
        let allow_relay = proc!(
            "SteamAPI_ISteamNetworking_AllowP2PPacketRelay",
            unsafe extern "C" fn(*mut c_void, u8) -> u8
        );
        let net = get_net();
        let user = get_user();
        if net.is_null() || user.is_null() {
            return Err("steam networking/user interface unavailable".to_string());
        }
        Ok(SteamFns {
            net,
            user,
            get_steam_id,
            send_p2p,
            is_avail,
            read_p2p,
            accept_p2p,
            close_p2p,
            allow_relay,
        })
    });
    match r {
        Ok(f) => Ok(f),
        Err(e) => Err(e.clone()),
    }
}

unsafe fn steam_id_u64() -> Result<u64, String> {
    let f = steam()?;
    let id = (f.get_steam_id)(f.user);
    if id == 0 {
        return Err("Steam user is not logged in".to_string());
    }
    Ok(id)
}

struct Peer {
    last_seen: u64,
    needs_hdr: bool,
}

struct AudioState {
    host_mode: bool,
    host_dirty: bool,
    host_hdr: Vec<u8>,
    host_hdr_ready: bool,
    host_parse_buf: Vec<u8>,
    host_pages_seen: u32,
    host_chunks_emitted: u64,
    host_restart_pending: bool,
    host_tx: VecDeque<Vec<u8>>,
    host_tx_ok: u64,
    host_tx_err: u64,
    peers: HashMap<u64, Peer>,
    // client side
    client_active: bool,
    client_needs_cleanup: bool,
    client_pending_join: Option<(u64, u32, i64, f32)>,
    client_host: u64,
    client_cid: u32,
    client_delay_manual: i64,
    client_volume: f32,
    client_got_ack: bool,
    client_hello_sent: u64,
    client_last_hello: u64,
    client_rtt_ms: u32,
    client_game_ping_ms: u32,
    client_rx_bytes: u64,
    client_audio_seen: bool,
    client_accepted: bool,
    audio_sock: Option<usize>,
    audio_sock_next_try: u64,
    delay_sent: i32,
    volume_sent: f32,
    pending_gain: Option<f32>,
    gain_sent: f32,
    last_err: String,
    last_status_log: u64,
    worker_started: bool,
}

impl AudioState {
    fn new() -> Self {
        AudioState {
            host_mode: false,
            host_dirty: false,
            host_hdr: Vec::new(),
            host_hdr_ready: false,
            host_parse_buf: Vec::new(),
            host_pages_seen: 0,
            host_chunks_emitted: 0,
            host_restart_pending: false,
            host_tx: VecDeque::new(),
            host_tx_ok: 0,
            host_tx_err: 0,
            peers: HashMap::new(),
            client_active: false,
            client_needs_cleanup: false,
            client_pending_join: None,
            client_host: 0,
            client_cid: 0,
            client_delay_manual: -1,
            client_volume: 1.0,
            client_got_ack: false,
            client_hello_sent: 0,
            client_last_hello: 0,
            client_rtt_ms: 0,
            client_game_ping_ms: 0,
            client_rx_bytes: 0,
            client_audio_seen: false,
            client_accepted: false,
            audio_sock: None,
            audio_sock_next_try: 0,
            delay_sent: -9999,
            volume_sent: -1.0,
            pending_gain: None,
            gain_sent: 1.0,
            last_err: String::new(),
            last_status_log: 0,
            worker_started: false,
        }
    }
}

static AUDIO: OnceLock<Mutex<AudioState>> = OnceLock::new();

fn audio_state() -> &'static Mutex<AudioState> {
    AUDIO.get_or_init(|| Mutex::new(AudioState::new()))
}

unsafe fn ensure_audio_worker() {
    let spawn = {
        let mut st = audio_state().lock().unwrap_or_else(|p| p.into_inner());
        if st.worker_started {
            false
        } else {
            st.worker_started = true;
            true
        }
    };
    if spawn {
        let _ = std::thread::Builder::new()
            .name("scx-audio".to_string())
            .spawn(|| audio_worker());
    }
}

unsafe fn sock_send_all(s: usize, data: &[u8]) -> bool {
    let mut off = 0usize;
    while off < data.len() {
        let k = send(s, data[off..].as_ptr(), (data.len() - off) as i32, 0);
        if k <= 0 {
            return false;
        }
        off += k as usize;
    }
    true
}

unsafe fn write_audio_frame(s: usize, ftype: u8, payload: &[u8]) -> bool {
    let n = (payload.len() + 1) as u32;
    let mut hdr = [0u8; 5];
    hdr[0..4].copy_from_slice(&n.to_be_bytes());
    hdr[4] = ftype;
    if !sock_send_all(s, &hdr) {
        return false;
    }
    if payload.is_empty() {
        return true;
    }
    sock_send_all(s, payload)
}

unsafe fn send_fragmented(f: &SteamFns, peer: u64, kind: u8, data: &[u8], st: &mut AudioState) {
    if data.is_empty() {
        return;
    }
    let mut off = 0usize;
    let mut pkt: Vec<u8> = Vec::with_capacity(MAX_FRAG + 1);
    while off < data.len() {
        let n = (data.len() - off).min(MAX_FRAG);
        pkt.clear();
        pkt.push(kind);
        pkt.extend_from_slice(&data[off..off + n]);
        let ok =
            (f.send_p2p)(f.net, peer, pkt.as_ptr(), pkt.len() as u32, P2P_RELIABLE, AUDIO_CH) != 0;
        if ok {
            st.host_tx_ok += 1;
        } else {
            st.host_tx_err += 1;
        }
        off += n;
    }
}

fn client_effective_delay(st: &AudioState) -> i32 {
    if st.client_delay_manual >= 0 {
        return st.client_delay_manual.clamp(0, 2000) as i32;
    }
    // Auto: compensate for the video path through the game's display sync
    // (game network ping + ~2 ticks of sync buffering) versus the Steam P2P
    // audio path (measured hello round trip).
    if st.client_game_ping_ms > 0 {
        let rtt = st.client_rtt_ms as i64;
        let base = ((st.client_game_ping_ms as i64 - rtt) / 2).max(0) + 33;
        return base.clamp(0, 600) as i32;
    }
    if st.client_got_ack {
        return 90;
    }
    120
}

unsafe fn client_begin(st: &mut AudioState, host: u64, cid: u32, delay: i64, vol: f32) {
    st.client_host = host;
    st.client_cid = cid;
    st.client_delay_manual = delay;
    st.client_volume = vol;
    st.client_got_ack = false;
    st.client_rtt_ms = 0;
    st.client_hello_sent = 0;
    st.client_last_hello = 0;
    st.client_audio_seen = false;
    st.client_accepted = false;
    st.client_rx_bytes = 0;
    st.delay_sent = -9999;
    st.volume_sent = -1.0;
    st.gain_sent = 1.0;
    st.audio_sock_next_try = 0;
    st.client_active = true;
}

/// Opens the local audio connection to scx-host on first data (delayMs is
/// known by then: HELLO_ACK RTT and game ping arrive before audio usually).
unsafe fn client_audio_write(st: &mut AudioState, now: u64, data: &[u8]) {
    if st.audio_sock.is_none() {
        if now < st.audio_sock_next_try {
            return;
        }
        let s = socket(2, 1, 0);
        if s == usize::MAX || s == 0 {
            st.audio_sock_next_try = now + 500;
            return;
        }
        let one: u32 = 1;
        let _ = setsockopt(s, 6, 1, &one as *const u32 as *const u8, 4);
        let sin = SockAddrIn {
            sin_family: 2,
            sin_port: HOST_PORT.to_be(),
            sin_addr: [127, 0, 0, 1],
            sin_zero: [0; 8],
        };
        let rc = connect(s, &sin, std::mem::size_of::<SockAddrIn>() as i32);
        if rc != 0 {
            closesocket(s);
            st.audio_sock_next_try = now + 500;
            return;
        }
        let delay = client_effective_delay(st);
        let vol = st.client_volume.clamp(0.0, 1.0);
        let open = format!(
            "{{\"t\":\"audio_net_open\",\"cid\":{},\"delayMs\":{},\"volume\":{:.3}}}",
            st.client_cid, delay, vol
        );
        if !write_audio_frame(s, FRAME_JSON_WIRE, open.as_bytes()) {
            closesocket(s);
            st.audio_sock_next_try = now + 500;
            return;
        }
        st.audio_sock = Some(s);
        st.delay_sent = delay;
        st.volume_sent = vol;
        st.gain_sent = 1.0;
        dbg(&format!(
            "audio client: connected to local host (delayMs={} vol={:.2})",
            delay, vol
        ));
    }
    let s = match st.audio_sock {
        Some(s) => s,
        None => return,
    };
    if !write_audio_frame(s, FRAME_AUDIO_NET, data) {
        closesocket(s);
        st.audio_sock = None;
        st.audio_sock_next_try = now + 300;
        dbg("audio client: local host connection lost");
    }
}

unsafe fn client_flush_control(st: &mut AudioState) {
    let s = match st.audio_sock {
        Some(s) => s,
        None => return,
    };
    let delay = client_effective_delay(st);
    if delay != st.delay_sent {
        let msg = format!("{{\"t\":\"audio_delay\",\"ms\":{}}}", delay);
        if write_audio_frame(s, FRAME_JSON_WIRE, msg.as_bytes()) {
            st.delay_sent = delay;
        }
    }
    let vol = st.client_volume.clamp(0.0, 1.0);
    if (vol - st.volume_sent).abs() > 0.004 {
        let msg = format!("{{\"t\":\"audio_volume\",\"v\":{:.3}}}", vol);
        if write_audio_frame(s, FRAME_JSON_WIRE, msg.as_bytes()) {
            st.volume_sent = vol;
        }
    }
    if let Some(g) = st.pending_gain.take() {
        let msg = format!("{{\"t\":\"audio_gain\",\"g\":{:.3}}}", g);
        if write_audio_frame(s, FRAME_JSON_WIRE, msg.as_bytes()) {
            st.gain_sent = g;
        } else {
            st.pending_gain = Some(g);
        }
    }
}

unsafe fn audio_worker() {
    dbg("audio worker started");
    let mut pkt_buf = vec![0u8; 4096];
    let mut relay_set = false;
    loop {
        std::thread::sleep(std::time::Duration::from_millis(5));
        let now = GetTickCount64();
        let mut guard = audio_state().lock().unwrap_or_else(|p| p.into_inner());
        let st: &mut AudioState = &mut guard;
        if !st.host_mode && !st.client_active && !st.client_needs_cleanup && !st.host_dirty {
            continue;
        }
        let f = match steam() {
            Ok(f) => f,
            Err(e) => {
                if st.last_err != e {
                    st.last_err = e.clone();
                    dbg(&format!("audio: steam unavailable: {}", e));
                }
                continue;
            }
        };
        if !relay_set {
            (f.allow_relay)(f.net, 1);
            relay_set = true;
        }
        if st.host_mode {
            // --- inbound packets from clients (HELLO keepalive) ---
            loop {
                let mut sz: u32 = 0;
                if (f.is_avail)(f.net, &mut sz, AUDIO_CH) == 0 {
                    break;
                }
                let mut got: u32 = 0;
                let mut remote: u64 = 0;
                if (f.read_p2p)(
                    f.net,
                    pkt_buf.as_mut_ptr(),
                    pkt_buf.len() as u32,
                    &mut got,
                    &mut remote,
                    AUDIO_CH,
                ) == 0
                {
                    break;
                }
                let pkt_len = got as usize;
                if pkt_len == 0 || remote == 0 {
                    continue;
                }
                let kind = pkt_buf[0];
                if kind == PKT_HELLO {
                    if !st.peers.contains_key(&remote) {
                        let _ = (f.accept_p2p)(f.net, remote);
                        let needs_hdr = st.host_hdr_ready && st.host_chunks_emitted > 0;
                        st.peers.insert(
                            remote,
                            Peer {
                                last_seen: now,
                                needs_hdr,
                            },
                        );
                        dbg(&format!(
                            "audio host: peer accepted {} (needs_hdr={})",
                            remote, needs_hdr
                        ));
                    }
                    if let Some(p) = st.peers.get_mut(&remote) {
                        p.last_seen = now;
                    }
                    let ack = [PKT_HELLO_ACK];
                    let _ = (f.send_p2p)(
                        f.net,
                        remote,
                        ack.as_ptr(),
                        1,
                        P2P_RELIABLE,
                        AUDIO_CH,
                    );
                } else if kind == PKT_BYE {
                    if st.peers.remove(&remote).is_some() {
                        let _ = (f.close_p2p)(f.net, remote);
                        dbg(&format!("audio host: peer left {}", remote));
                    }
                }
            }
            // --- drop stale peers ---
            let stale: Vec<u64> = st
                .peers
                .iter()
                .filter(|(_, p)| now.saturating_sub(p.last_seen) > PEER_TIMEOUT_MS)
                .map(|(k, _)| *k)
                .collect();
            for k in stale {
                st.peers.remove(&k);
                let _ = (f.close_p2p)(f.net, k);
                dbg(&format!("audio host: peer timeout {}", k));
            }
            // --- notify peers before fanning out a restarted stream ---
            if st.host_restart_pending {
                st.host_restart_pending = false;
                let peers: Vec<u64> = st.peers.keys().copied().collect();
                let pkt = [PKT_RESTART];
                for &peer in &peers {
                    let ok = (f.send_p2p)(
                        f.net,
                        peer,
                        pkt.as_ptr(),
                        1,
                        P2P_RELIABLE,
                        AUDIO_CH,
                    ) != 0;
                    if ok {
                        st.host_tx_ok += 1;
                    } else {
                        st.host_tx_err += 1;
                    }
                }
            }
            // --- fan out queued audio chunks ---
            let chunks: Vec<Vec<u8>> = st.host_tx.drain(..).collect();
            if !chunks.is_empty() {
                let hdr = st.host_hdr.clone();
                let peers: Vec<u64> = st.peers.keys().copied().collect();
                for chunk in chunks {
                    st.host_chunks_emitted += 1;
                    for &peer in &peers {
                        let send_hdr = st
                            .peers
                            .get(&peer)
                            .map(|p| p.needs_hdr)
                            .unwrap_or(false);
                        if send_hdr {
                            if !hdr.is_empty() {
                                send_fragmented(f, peer, PKT_AUDIO, &hdr, &mut *st);
                            }
                            if let Some(p) = st.peers.get_mut(&peer) {
                                p.needs_hdr = false;
                            }
                        }
                        send_fragmented(f, peer, PKT_AUDIO, &chunk, &mut *st);
                    }
                }
            }
            if now.saturating_sub(st.last_status_log) >= 3000 && !st.peers.is_empty() {
                st.last_status_log = now;
                dbg(&format!(
                    "audio host: peers={} emitted={} tx_ok={} tx_err={}",
                    st.peers.len(),
                    st.host_chunks_emitted,
                    st.host_tx_ok,
                    st.host_tx_err
                ));
            }
        } else if st.host_dirty {
            let peers: Vec<u64> = st.peers.keys().copied().collect();
            for p in peers {
                let _ = (f.close_p2p)(f.net, p);
            }
            st.peers.clear();
            st.host_tx.clear();
            st.host_hdr.clear();
            st.host_hdr_ready = false;
            st.host_parse_buf.clear();
            st.host_pages_seen = 0;
            st.host_chunks_emitted = 0;
            st.host_restart_pending = false;
            st.host_dirty = false;
            dbg("audio host: stopped");
        }
        if st.client_active {
            let host = st.client_host;
            // HELLO: starts the session, measures RTT, keeps the peer alive
            let hello_period = if st.client_got_ack && st.client_audio_seen {
                1000
            } else {
                400
            };
            if st.client_last_hello == 0 || now.saturating_sub(st.client_last_hello) >= hello_period
            {
                let hello = [PKT_HELLO];
                let ok = (f.send_p2p)(
                    f.net,
                    host,
                    hello.as_ptr(),
                    1,
                    P2P_RELIABLE,
                    AUDIO_CH,
                ) != 0;
                if !ok && st.last_err != "send_p2p hello failed" {
                    st.last_err = "send_p2p hello failed".to_string();
                    dbg("audio client: send hello failed");
                }
                if !st.client_got_ack || !st.client_audio_seen {
                    st.client_hello_sent = now;
                }
                st.client_last_hello = now;
            }
            // inbound packets from the host
            loop {
                let mut sz: u32 = 0;
                if (f.is_avail)(f.net, &mut sz, AUDIO_CH) == 0 {
                    break;
                }
                let mut got: u32 = 0;
                let mut remote: u64 = 0;
                if (f.read_p2p)(
                    f.net,
                    pkt_buf.as_mut_ptr(),
                    pkt_buf.len() as u32,
                    &mut got,
                    &mut remote,
                    AUDIO_CH,
                ) == 0
                {
                    break;
                }
                let pkt_len = got as usize;
                if pkt_len == 0 || remote != host {
                    continue;
                }
                if !st.client_accepted {
                    let _ = (f.accept_p2p)(f.net, host);
                    st.client_accepted = true;
                }
                let kind = pkt_buf[0];
                if kind == PKT_HELLO_ACK {
                    if !st.client_got_ack {
                        let rtt = now.saturating_sub(st.client_hello_sent).max(1);
                        st.client_rtt_ms = rtt.min(5000) as u32;
                        st.client_got_ack = true;
                        dbg(&format!("audio client: hello_ack rtt={}ms", rtt));
                    }
                } else if kind == PKT_RESTART {
                    st.client_audio_seen = false;
                    if let Some(s) = st.audio_sock {
                        let msg = b"{\"t\":\"audio_net_restart\"}";
                        if !write_audio_frame(s, FRAME_JSON_WIRE, msg) {
                            closesocket(s);
                            st.audio_sock = None;
                            st.audio_sock_next_try = now + 300;
                        }
                    }
                    dbg("audio client: stream restart");
                } else if kind == PKT_AUDIO {
                    if !st.client_audio_seen {
                        st.client_audio_seen = true;
                        dbg(&format!(
                            "audio client: first audio packet ({} bytes, ping_game={}ms rtt={}ms)",
                            pkt_len - 1,
                            st.client_game_ping_ms,
                            st.client_rtt_ms
                        ));
                    }
                    st.client_rx_bytes += (pkt_len - 1) as u64;
                    let payload = pkt_buf[1..pkt_len].to_vec();
                    client_audio_write(st, now, &payload);
                }
            }
            client_flush_control(st);
            if now.saturating_sub(st.last_status_log) >= 3000 && st.client_audio_seen {
                st.last_status_log = now;
                dbg(&format!(
                    "audio client: rx_bytes={} rtt={} ping_game={} delay={} sock={}",
                    st.client_rx_bytes,
                    st.client_rtt_ms,
                    st.client_game_ping_ms,
                    client_effective_delay(st),
                    st.audio_sock.is_some()
                ));
            }
        } else if st.client_needs_cleanup {
            if let Some(s) = st.audio_sock.take() {
                closesocket(s);
            }
            if st.client_host != 0 {
                let _ = (f.close_p2p)(f.net, st.client_host);
            }
            st.client_host = 0;
            st.client_got_ack = false;
            st.client_audio_seen = false;
            st.client_rx_bytes = 0;
            st.client_needs_cleanup = false;
            dbg("audio client: stopped");
            if let Some((host, cid, delay, vol)) = st.client_pending_join.take() {
                client_begin(st, host, cid, delay, vol);
            }
        }
    }
}

/// Called from the Lua recv path for each FRAME_AUDIO_NET frame coming from
/// the host-side scx-host (Opus/Ogg pages of the media audio).
unsafe fn audio_host_chunk(payload: Vec<u8>) {
    let mut guard = audio_state().lock().unwrap_or_else(|p| p.into_inner());
    let st: &mut AudioState = &mut guard;
    // Detect a new logical Ogg stream (BOS page after seek or pause/resume).
    if st.host_hdr_ready
        && payload.len() >= 6
        && &payload[0..4] == b"OggS"
        && (payload[5] & 2) != 0
    {
        st.host_hdr.clear();
        st.host_parse_buf.clear();
        st.host_tx.clear();
        st.host_pages_seen = 0;
        st.host_hdr_ready = false;
        st.host_chunks_emitted = 0;
        for p in st.peers.values_mut() {
            p.needs_hdr = false;
        }
        if st.host_mode {
            st.host_restart_pending = true;
        }
    }
    // Capture the Ogg headers (OpusHead + OpusTags pages) from stream start.
    if !st.host_hdr_ready {
        st.host_parse_buf.extend_from_slice(&payload);
        loop {
            let (action, total) = {
                let buf = &st.host_parse_buf;
                if buf.len() < 27 {
                    (0u8, 0usize)
                } else if &buf[0..4] != b"OggS" {
                    (2u8, 0usize)
                } else {
                    let nseg = buf[26] as usize;
                    if buf.len() < 27 + nseg {
                        (0u8, 0usize)
                    } else {
                        let mut plen = 0usize;
                        for b in &buf[27..27 + nseg] {
                            plen += *b as usize;
                        }
                        let total = 27 + nseg + plen;
                        if buf.len() < total {
                            (0u8, 0usize)
                        } else {
                            (1u8, total)
                        }
                    }
                }
            };
            if action == 0 {
                break;
            }
            if action == 2 {
                st.host_hdr_ready = true;
                st.host_parse_buf.clear();
                break;
            }
            let page: Vec<u8> = st.host_parse_buf.drain(..total).collect();
            st.host_hdr.extend_from_slice(&page);
            st.host_pages_seen += 1;
            if st.host_pages_seen >= 2 {
                st.host_hdr_ready = true;
                st.host_parse_buf.clear();
                break;
            }
        }
    }
    if !st.host_mode {
        return;
    }
    while st.host_tx.len() >= 600 {
        st.host_tx.pop_front();
    }
    st.host_tx.push_back(payload);
}

// ---- Lua natives for the audio transport ----

unsafe extern "C" fn lua_scx_steam_id(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    match steam_id_u64() {
        Ok(id) => {
            let s = id.to_string();
            (api.pushlstring)(L, s.as_ptr(), s.len());
            1
        }
        Err(e) => push_result_err(L, api, &e),
    }
}

unsafe extern "C" fn lua_scx_audio_host(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let on = (api.tointeger)(L, 1) != 0;
    ensure_audio_worker();
    {
        let mut guard = audio_state().lock().unwrap_or_else(|p| p.into_inner());
        let st: &mut AudioState = &mut guard;
        if on {
            if !st.host_mode {
                st.host_mode = true;
                st.host_dirty = false;
                st.host_tx.clear();
                st.host_restart_pending = false;
                st.host_chunks_emitted = if st.host_hdr_ready { 1 } else { 0 };
                for p in st.peers.values_mut() {
                    p.needs_hdr = false;
                }
                dbg("audio host: enabled");
            }
        } else if st.host_mode {
            st.host_mode = false;
            st.host_dirty = true;
        }
    }
    (api.pushboolean)(L, 1);
    1
}

unsafe extern "C" fn lua_scx_audio_net_join(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let host_s = match lua_string(L, api, 1) {
        Some(v) => v,
        None => return push_result_err(L, api, "host steam id expected"),
    };
    let host_str = String::from_utf8_lossy(&host_s).trim().to_string();
    let host: u64 = match host_str.parse::<u64>() {
        Ok(v) if v != 0 => v,
        _ => return push_result_err(L, api, "bad steam id"),
    };
    let cid = (api.tointeger)(L, 2) as u32;
    let delay = (api.tointeger)(L, 3) as i64;
    let vol: f32 = if (api.lua_type)(L, 4) == 3 {
        let v = (api.tonumber)(L, 4);
        if v.is_finite() {
            v.clamp(0.0, 1.0) as f32
        } else {
            1.0
        }
    } else {
        1.0
    };
    ensure_audio_worker();
    {
        let mut guard = audio_state().lock().unwrap_or_else(|p| p.into_inner());
        let st: &mut AudioState = &mut guard;
        if st.client_active && st.client_host == host {
            st.client_delay_manual = delay;
            st.client_cid = cid;
            st.client_volume = vol;
        } else if st.client_active || st.client_needs_cleanup {
            st.client_pending_join = Some((host, cid, delay, vol));
            if st.client_active {
                st.client_active = false;
                st.client_needs_cleanup = true;
            }
        } else {
            client_begin(st, host, cid, delay, vol);
            dbg(&format!(
                "audio client: joining host {} cid={} delay={} vol={:.2}",
                host, cid, delay, vol
            ));
        }
    }
    (api.pushboolean)(L, 1);
    1
}

unsafe extern "C" fn lua_scx_audio_net_leave(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    {
        let mut guard = audio_state().lock().unwrap_or_else(|p| p.into_inner());
        let st: &mut AudioState = &mut guard;
        st.client_pending_join = None;
        if st.client_active {
            st.client_active = false;
            st.client_needs_cleanup = true;
        }
    }
    (api.pushboolean)(L, 1);
    1
}

unsafe extern "C" fn lua_scx_audio_ping(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let ms = (api.tonumber)(L, 1);
    if ms.is_finite() && ms >= 0.0 {
        let mut guard = audio_state().lock().unwrap_or_else(|p| p.into_inner());
        let st: &mut AudioState = &mut guard;
        st.client_game_ping_ms = ms.min(5000.0) as u32;
    }
    (api.pushboolean)(L, 1);
    1
}

unsafe extern "C" fn lua_scx_audio_gain(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let g = (api.tonumber)(L, 1);
    let g = if g.is_finite() {
        g.clamp(0.0, 1.0) as f32
    } else {
        1.0
    };
    let json = format!("{{\"t\":\"audio_gain\",\"g\":{:.3}}}", g);
    // Host: the main Lua connection to scx-host is open; send it there.
    // Client: queue it for the audio connection (worker sends it).
    let main_open = match net().lock() {
        Ok(s) => s.sock.is_some(),
        Err(p) => p.into_inner().sock.is_some(),
    };
    if main_open {
        let _ = net_send_frame(FRAME_JSON_WIRE, json.as_bytes());
    } else {
        let mut guard = audio_state().lock().unwrap_or_else(|p| p.into_inner());
        guard.pending_gain = Some(g);
    }
    (api.pushboolean)(L, 1);
    1
}

unsafe extern "C" fn lua_scx_audio_status(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let s = {
        let guard = audio_state().lock().unwrap_or_else(|p| p.into_inner());
        let st = &*guard;
        format!(
            "host_mode={} peers={} emitted={} tx_ok={} tx_err={} hdr={} | client_active={} host={} rtt={} ping={} delay={} sock={} rx={} err={}",
            st.host_mode,
            st.peers.len(),
            st.host_chunks_emitted,
            st.host_tx_ok,
            st.host_tx_err,
            st.host_hdr_ready,
            st.client_active,
            st.client_host,
            st.client_rtt_ms,
            st.client_game_ping_ms,
            client_effective_delay(st),
            st.audio_sock.is_some(),
            st.client_rx_bytes,
            st.last_err
        )
    };
    (api.pushlstring)(L, s.as_ptr(), s.len());
    1
}

unsafe fn inject_scx(L: *mut c_void) {
    let api = match resolve_lua() {
        Some(a) => a,
        None => return,
    };
    // stack: [env_table] on top when lua_setfenv is called
    if (api.lua_type)(L, -1) != 5 {
        return;
    }
    (api.createtable)(L, 0, 21);
    let fields: [(&[u8], LuaCFn); 21] = [
        (b"connect\0", lua_scx_connect),
        (b"is_open\0", lua_scx_is_open),
        (b"close\0", lua_scx_close),
        (b"now_ms\0", lua_scx_now_ms),
        (b"send_frame\0", lua_scx_send_frame),
        (b"recv_frame\0", lua_scx_recv_frame),
        (b"hex_encode\0", lua_scx_hex_encode),
        (b"hex_decode\0", lua_scx_hex_decode),
        (b"screen_block_hex\0", lua_scx_screen_block_hex),
        (b"screen_block_b91\0", lua_scx_screen_block_b91),
        (b"screen_block_raw\0", lua_scx_screen_block_raw),
        (b"screen_reset\0", lua_scx_screen_reset),
        (b"b91_encode\0", lua_scx_b91_encode),
        (b"b91_decode\0", lua_scx_b91_decode),
        (b"steam_id\0", lua_scx_steam_id),
        (b"audio_host\0", lua_scx_audio_host),
        (b"audio_net_join\0", lua_scx_audio_net_join),
        (b"audio_net_leave\0", lua_scx_audio_net_leave),
        (b"audio_ping\0", lua_scx_audio_ping),
        (b"audio_gain\0", lua_scx_audio_gain),
        (b"audio_status\0", lua_scx_audio_status),
    ];
    for (name, f) in fields {
        (api.pushcclosure)(L, f, 0);
        (api.setfield)(L, -2, name.as_ptr());
    }
    // env = env table (at -2), new table at -1
    (api.setfield)(L, -2, b"scx\0".as_ptr());
}

unsafe extern "C" fn hook_lua_setfenv(L: *mut c_void, idx: i32) -> i32 {
    inject_scx(L);
    let api = match resolve_lua() {
        Some(a) => a,
        None => return 0,
    };
    (api.orig_setfenv)(L, idx)
}


// ---------------------------------------------------------------- D3D11 mirror screen
// Hooks D3D11CreateDevice(AndSwapChain) and the device/swapchain vtables:
//   - device vtable[5] CreateTexture2D: the engine creates the placeholder
//     texture of each SCXScreen_<slot> renderable (solid marker colour that
//     encodes the slot). We replace it with a 1024x1024 RGBA
//     D3D11_USAGE_DEFAULT texture (1 mip) and remember it for that slot.
//   - swapchain vtable[8]/[22] Present/Present1: upload dirty slot shadow
//     buffers (live display frames) into the slot textures via
//     UpdateSubresource right before the frame is presented.

use std::sync::atomic::AtomicU32;

type CreateTexture2dFn = unsafe extern "system" fn(
    *mut c_void,
    *const D3d11Texture2dDesc,
    *const c_void,
    *mut *mut c_void,
) -> i32;
type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> i32;
type Present1Fn = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> i32;
type UpdateSubresourceFn = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    u32,
    *const c_void,
    *const c_void,
    u32,
    u32,
) -> ();

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d11Texture2dDesc {
    width: u32,
    height: u32,
    mip_levels: u32,
    array_size: u32,
    format: u32,
    sample_count: u32,
    sample_quality: u32,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
}

#[repr(C)]
struct D3d11SubresourceData {
    data: *const c_void,
    row_pitch: u32,
    depth_pitch: u32,
}

#[repr(C)]
struct D3d11MappedSubresource {
    data: *mut c_void,
    row_pitch: u32,
    depth_pitch: u32,
}

#[repr(C)]
struct D3d11Box {
    left: u32,
    top: u32,
    front: u32,
    right: u32,
    bottom: u32,
    back: u32,
}

const SCREEN_SLOT_COUNT: usize = 16;
const SCREEN_TEX_W: u32 = 1024;
const SCREEN_TEX_H: u32 = 1024;
const SCREEN_TEX_BYTES: usize = (SCREEN_TEX_W as usize) * (SCREEN_TEX_H as usize) * 4;
const MIRROR_MAGIC: u32 = 0x5343_5846; // bytes "FXCS"

struct SlotState {
    tex: usize,
    shadow: Vec<u8>,
    dirty: bool,
    verified: bool,
    uploads: u32,
    // Dirty region in 1024x1024 texture coordinates: rows [r0,r1), cols [c0,c1).
    // Empty marker: r0=1024, r1=0, c0=1024, c1=0.
    r0: u32,
    r1: u32,
    c0: u32,
    c1: u32,
}

static SCREEN_STATES: Mutex<Vec<SlotState>> = Mutex::new(Vec::new());
static D3D_DEVICE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static D3D_CONTEXT: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static D3D_SWAPCHAIN: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIG_D3D11_CREATE_SWAP: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIG_D3D11_CREATE_DEV: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIG_CREATE_TEX2D: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIG_PRESENT: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIG_PRESENT1: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static ORIG_CTX_UPDATE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static D3D_ATTACHED: AtomicBool = AtomicBool::new(false);
static PRESENT_CALLS: AtomicU32 = AtomicU32::new(0);
static TEX_COUNT: AtomicU32 = AtomicU32::new(0);
static UPLOADS_TOTAL: AtomicU32 = AtomicU32::new(0);

unsafe fn patch_vtable_slot(vtable: *mut usize, index: usize, new_fn: *mut c_void) -> *mut c_void {
    let slot = vtable.add(index) as *mut c_void;
    let mut old_prot = 0u32;
    let mut prev: *mut c_void = ptr::null_mut();
    if VirtualProtect(slot, 8, 0x40, &mut old_prot) != 0 {
        prev = *(slot as *const *mut c_void);
        *(slot as *mut usize) = new_fn as usize;
        let mut tmp = 0u32;
        VirtualProtect(slot, 8, old_prot, &mut tmp);
    }
    prev
}

fn slots_ensure() -> std::sync::MutexGuard<'static, Vec<SlotState>> {
    let mut g = SCREEN_STATES.lock().unwrap_or_else(|e| e.into_inner());
    while g.len() < SCREEN_SLOT_COUNT {
        g.push(SlotState {
            tex: 0,
            shadow: Vec::new(),
            dirty: false,
            verified: false,
            uploads: 0,
            r0: SCREEN_TEX_H,
            r1: 0,
            c0: SCREEN_TEX_W,
            c1: 0,
        });
    }
    g
}

unsafe extern "system" fn hook_create_texture2d(
    device: *mut c_void,
    desc: *const D3d11Texture2dDesc,
    init: *const c_void,
    out: *mut *mut c_void,
) -> i32 {
    let orig_ptr = ORIG_CREATE_TEX2D.load(Ordering::SeqCst);
    if orig_ptr.is_null() {
        return -1;
    }
    let orig: CreateTexture2dFn = std::mem::transmute(orig_ptr);
    // Placeholder marker: RGB = (255, 16 + 15*slot, 191), A = 255.
    let mut matched: i32 = -1;
    if !desc.is_null() && !init.is_null() {
        let d = *desc;
        if (d.format == 28 || d.format == 87) && d.width >= 8 && d.height >= 8 {
            let sub = &*(init as *const D3d11SubresourceData);
            if !sub.data.is_null() && sub.row_pitch >= d.width * 4 {
                let p = sub.data as *const u8;
                let c0 = *p;
                let c1 = *p.add(1);
                let c2 = *p.add(2);
                let c3 = *p.add(3);
                let (r, g, b) = if c0 == 255 && c2 == 191 {
                    (c0, c1, c2)
                } else if c2 == 255 && c0 == 191 {
                    (c2, c1, c0)
                } else {
                    (0, 0, 0)
                };
                if r == 255 && b == 191 && c3 == 255 && g >= 16 && g <= 241 && (g - 16) % 15 == 0 {
                    matched = ((g - 16) / 15) as i32;
                }
            }
        }
    }
    if matched >= 0 {
        let slot = matched as usize;
        let d = *desc;
        let nd = D3d11Texture2dDesc {
            width: SCREEN_TEX_W,
            height: SCREEN_TEX_H,
            mip_levels: 1,
            array_size: 1,
            format: 28,
            sample_count: 1,
            sample_quality: 0,
            usage: 0,
            bind_flags: if d.bind_flags != 0 { d.bind_flags } else { 0x8 },
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let mut tex: *mut c_void = ptr::null_mut();
        let hr = orig(device, &nd, ptr::null(), &mut tex);
        if hr >= 0 && !tex.is_null() {
            let vt = *(tex as *const *mut usize);
            let addref: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vt.add(1));
            addref(tex);
            {
                let mut g = slots_ensure();
                let st = &mut g[slot];
                st.tex = tex as usize;
                if st.shadow.len() != SCREEN_TEX_BYTES {
                    st.shadow = vec![0u8; SCREEN_TEX_BYTES];
                    for i in (0..SCREEN_TEX_BYTES).step_by(4) {
                        st.shadow[i + 3] = 255;
                    }
                }
                // fill with opaque black right away: an undriven slot must not
                // show a transparent/white quad
                st.dirty = true;
                st.verified = false;
                st.r0 = 0;
                st.r1 = SCREEN_TEX_H;
                st.c0 = 0;
                st.c1 = SCREEN_TEX_W;
            }
            dbg(&format!(
                "screen slot {} tex={:p} (src {}x{} mips={} usage={} -> {}x{} mips=1 DEFAULT)",
                slot, tex, d.width, d.height, d.mip_levels, d.usage, SCREEN_TEX_W, SCREEN_TEX_H
            ));
            *out = tex;
            return hr;
        }
        dbg(&format!("screen slot {} override failed hr={:#x}", slot, hr));
    }
    let n = TEX_COUNT.fetch_add(1, Ordering::Relaxed);
    let hr = orig(device, desc, init, out);
    if hr >= 0 && n < 24 && !desc.is_null() && !out.is_null() && !(*out).is_null() {
        let d = *desc;
        dbg(&format!(
            "tex2d {}x{} fmt={} mips={} ptr={:p}",
            d.width, d.height, d.format, d.mip_levels, *out
        ));
    }
    hr
}

fn hex_to_bytes(hex: &[u8]) -> Option<Vec<u8>> {
    if hex.len() % 2 != 0 {
        return None;
    }
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(hex.len() / 2);
    for pair in hex.chunks_exact(2) {
        match (val(pair[0]), val(pair[1])) {
            (Some(h), Some(l)) => out.push((h << 4) | l),
            _ => return None,
        }
    }
    Some(out)
}

#[inline]
fn rd_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

#[inline]
fn rd_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

const MIRROR_FLAG_RGB24: u8 = 2;
const MIRROR_FLAG_RLE: u8 = 4;
/// Sanity cap for one RLE rect's raw pixel buffer (4 MiB pixels = 12 MiB).
const MAX_RLE_RECT_PIXELS: usize = 4 * 1024 * 1024 * 4;

/// Blits one raw rect (`data` row-major, RGB24 or RGBA per `rgb24`) into the
/// rotated/scaled 1024x1024 shadow. Returns the dirty bbox in shadow
/// coordinates, or None if the rect is empty / fully outside the frame.
#[allow(clippy::too_many_arguments)]
fn blit_rect(
    shadow: &mut [u8],
    bw: usize,
    bh: usize,
    rgb24: bool,
    rx: usize,
    ry: usize,
    rw: usize,
    rh: usize,
    data: &[u8],
) -> Option<(usize, usize, usize, usize)> {
    if rw == 0 || rh == 0 || rx >= bw || ry >= bh {
        return None;
    }
    let tw = SCREEN_TEX_W as usize;
    let th = SCREEN_TEX_H as usize;
    // Fast path: when the frame dimensions divide the 1024 texture evenly
    // (powers of two / 512 / 256 / ...), the exact integer division below
    // becomes a multiply by the integer scale.
    let fast = (tw % bw == 0) && (th % bh == 0);
    let rscale = if fast { th / bw } else { 0 };
    let cscale = if fast { tw / bh } else { 0 };
    let sh = shadow.as_mut_ptr() as *mut u32;
    let mut wr0 = th;
    let mut wr1 = 0usize;
    let mut wc0 = tw;
    let mut wc1 = 0usize;
    let x_end = (rx + rw).min(bw);
    let y_end = (ry + rh).min(bh);
    let y_count = y_end - ry;
    // Pixel.obj UVs are rotated 90 degrees relative to the display pixel
    // grid (u = 0.5 - Y, v = 0.5 - Z): write canvas pixel (cx, cy) to
    // shadow row = bw-1-cx, col = bh-1-cy (scaled to 1024x1024).
    // Row-major order: for a canvas column cx compute its shadow row
    // range once, fill the first shadow row left-to-right over all cy,
    // then replicate that row segment into the remaining rows.
    for cx in rx..x_end {
        let (r0, r1) = if fast {
            let k = bw - 1 - cx;
            let r0 = k * rscale;
            (r0, ((k + 1) * rscale).max(r0 + 1).min(th))
        } else {
            let r0 = ((bw - 1 - cx) * th) / bw;
            (r0, (((bw - cx) * th) / bw).max(r0 + 1).min(th))
        };
        let x = cx - rx;
        let row0 = unsafe { sh.add(r0 * tw) };
        let mut cmin = tw;
        let mut cmax = 0usize;
        for y in 0..y_count {
            let cy = ry + y;
            let (c0, c1) = if fast {
                let k = bh - 1 - cy;
                let c0 = k * cscale;
                (c0, ((k + 1) * cscale).max(c0 + 1).min(tw))
            } else {
                let c0 = ((bh - 1 - cy) * tw) / bh;
                (c0, (((bh - cy) * tw) / bh).max(c0 + 1).min(tw))
            };
            let pxv = if rgb24 {
                let so = (y * rw + x) * 3;
                u32::from_ne_bytes([data[so], data[so + 1], data[so + 2], 255])
            } else {
                let so = (y * rw + x) * 4;
                u32::from_ne_bytes([
                    data[so],
                    data[so + 1],
                    data[so + 2],
                    data[so + 3],
                ])
            };
            unsafe {
                let mut c = c0;
                while c < c1 {
                    *row0.add(c) = pxv;
                    c += 1;
                }
            }
            if c0 < cmin {
                cmin = c0;
            }
            if c1 > cmax {
                cmax = c1;
            }
        }
        // Replicate the filled segment of row r0 into rows r0+1..r1.
        if r1 > r0 + 1 {
            let src = unsafe { sh.add(r0 * tw + cmin) };
            let len = cmax - cmin;
            unsafe {
                let mut r = r0 + 1;
                while r < r1 {
                    ptr::copy_nonoverlapping(src, sh.add(r * tw + cmin), len);
                    r += 1;
                }
            }
        }
        if r0 < wr0 {
            wr0 = r0;
        }
        if r1 > wr1 {
            wr1 = r1;
        }
        if cmin < wc0 {
            wc0 = cmin;
        }
        if cmax > wc1 {
            wc1 = cmax;
        }
    }
    Some((wr0, wr1, wc0, wc1))
}

/// Applies one mirror-frame block (binary, see host display.rs) to a slot's
/// 1024x1024 RGBA shadow buffer. Display frames smaller than 1024 are scaled
/// up by an integer factor (e.g. 512 -> 2x2 blocks).
///
/// Flags bit1 = raw RGB24 (else RGBA), bit2 = block-level RLE stream of RGB24
/// pixels: all rect headers first, then runs `{count u16 LE, R, G, B}` whose
/// pixels cover the rects in header order, row-major inside each rect.
fn apply_mirror_block(slot: usize, b: &[u8]) -> Result<bool, String> {
    if slot >= SCREEN_SLOT_COUNT {
        return Err("bad slot".into());
    }
    if b.len() < 16 {
        return Err("short block".into());
    }
    if rd_u32(b, 4) != MIRROR_MAGIC {
        return Err("bad magic".into());
    }
    let bw = rd_u16(b, 8) as usize;
    let bh = rd_u16(b, 10) as usize;
    let flags = b[12];
    let rgb24 = (flags & 2) != 0;
    let rle = (flags & MIRROR_FLAG_RLE) != 0;
    let bpp = if rgb24 { 3usize } else { 4usize };
    let nrect = rd_u16(b, 14) as usize;
    if bw == 0 || bh == 0 || bw > SCREEN_TEX_W as usize || bh > SCREEN_TEX_H as usize {
        return Err("bad frame size".into());
    }
    let tw = SCREEN_TEX_W as usize;
    let th = SCREEN_TEX_H as usize;
    let mut g = slots_ensure();
    let st = &mut g[slot];
    if st.shadow.len() != SCREEN_TEX_BYTES {
        st.shadow = vec![0u8; SCREEN_TEX_BYTES];
        for i in (0..SCREEN_TEX_BYTES).step_by(4) {
            st.shadow[i + 3] = 255;
        }
        st.dirty = true;
        st.r0 = 0;
        st.r1 = SCREEN_TEX_H;
        st.c0 = 0;
        st.c1 = SCREEN_TEX_W;
    }
    let mut pos = 16usize;
    let mut applied = 0usize;
    let mut wr0 = th;
    let mut wr1 = 0usize;
    let mut wc0 = tw;
    let mut wc1 = 0usize;
    let mut merge = |bb: (usize, usize, usize, usize)| {
        if bb.0 < wr0 {
            wr0 = bb.0;
        }
        if bb.1 > wr1 {
            wr1 = bb.1;
        }
        if bb.2 < wc0 {
            wc0 = bb.2;
        }
        if bb.3 > wc1 {
            wc1 = bb.3;
        }
    };
    if rle {
        // RLE blocks always carry RGB24 pixels. Headers first.
        let mut headers: Vec<(usize, usize, usize, usize)> = Vec::with_capacity(nrect);
        let mut total_pixels: u64 = 0u64;
        for _ in 0..nrect {
            if pos + 8 > b.len() {
                return Err("truncated rect header".into());
            }
            let rx = rd_u16(b, pos) as usize;
            let ry = rd_u16(b, pos + 2) as usize;
            let rw = rd_u16(b, pos + 4) as usize;
            let rh = rd_u16(b, pos + 6) as usize;
            pos += 8;
            let px = rw.checked_mul(rh).ok_or("rect too large")?;
            if px > MAX_RLE_RECT_PIXELS {
                return Err("rect too large".into());
            }
            total_pixels += px as u64;
            headers.push((rx, ry, rw, rh));
        }
        // Reject streams that cannot possibly produce total_pixels before
        // allocating anything (each run is 5 bytes and <= 65535 pixels).
        let max_stream_px = ((b.len() - pos) / 5) as u64 * 65535u64;
        if total_pixels > max_stream_px {
            return Err("truncated rle stream".into());
        }
        let mut run_left: usize = 0;
        let mut run_rgb: [u8; 3] = [0; 3];
        let mut decoding_err: Option<String> = None;
        for &(rx, ry, rw, rh) in &headers {
            let px_count = rw * rh;
            if px_count == 0 {
                continue;
            }
            let mut buf = vec![0u8; px_count * 3];
            let mut filled = 0usize;
            while filled < px_count {
                if run_left == 0 {
                    if pos + 5 > b.len() {
                        decoding_err = Some("truncated rle data".into());
                        break;
                    }
                    let count = rd_u16(b, pos) as usize;
                    run_rgb = [b[pos + 2], b[pos + 3], b[pos + 4]];
                    pos += 5;
                    if count == 0 {
                        decoding_err = Some("zero rle count".into());
                        break;
                    }
                    run_left = count;
                }
                let take = run_left.min(px_count - filled);
                let start = filled * 3;
                for dst in buf[start..start + take * 3].chunks_exact_mut(3) {
                    dst.copy_from_slice(&run_rgb);
                }
                filled += take;
                run_left -= take;
            }
            if let Some(e) = decoding_err {
                return Err(e);
            }
            if let Some(bb) = blit_rect(&mut st.shadow, bw, bh, true, rx, ry, rw, rh, &buf) {
                applied += 1;
                merge(bb);
            }
        }
        if run_left != 0 {
            return Err("rle stream overflow".into());
        }
        if pos != b.len() {
            return Err("trailing rle data".into());
        }
    } else {
        for _ in 0..nrect {
            if pos + 8 > b.len() {
                return Err("truncated rect header".into());
            }
            let rx = rd_u16(b, pos) as usize;
            let ry = rd_u16(b, pos + 2) as usize;
            let rw = rd_u16(b, pos + 4) as usize;
            let rh = rd_u16(b, pos + 6) as usize;
            pos += 8;
            let need = match rw.checked_mul(rh).and_then(|v| v.checked_mul(bpp)) {
                Some(v) => v,
                None => return Err("rect too large".into()),
            };
            if need > b.len() - pos {
                return Err("truncated rect data".into());
            }
            let data = &b[pos..pos + need];
            pos += need;
            if let Some(bb) = blit_rect(&mut st.shadow, bw, bh, rgb24, rx, ry, rw, rh, data) {
                applied += 1;
                merge(bb);
            }
        }
    }
    if applied > 0 {
        st.dirty = true;
        if wr0 < st.r0 as usize {
            st.r0 = wr0 as u32;
        }
        if wr1 > st.r1 as usize {
            st.r1 = wr1 as u32;
        }
        if wc0 < st.c0 as usize {
            st.c0 = wc0 as u32;
        }
        if wc1 > st.c1 as usize {
            st.c1 = wc1 as u32;
        }
    }
    Ok(applied > 0)
}

const B91_ALPHA: &[u8] = b"!#$%&()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[]^_`abcdefghijklmnopqrstuvwxyz{|}~";

fn b91_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() * 5 / 4 + 4);
    let mut b: u32 = 0;
    let mut n: u32 = 0;
    for &c in data {
        b |= (c as u32) << n;
        n += 8;
        if n > 13 {
            let mut v = b & 8191;
            if v > 88 {
                b >>= 13;
                n -= 13;
            } else {
                v = b & 16383;
                b >>= 14;
                n -= 14;
            }
            out.push(B91_ALPHA[(v % 91) as usize]);
            out.push(B91_ALPHA[(v / 91) as usize]);
        }
    }
    if n > 0 {
        out.push(B91_ALPHA[(b % 91) as usize]);
        if n > 7 || b > 90 {
            out.push(B91_ALPHA[(b / 91) as usize]);
        }
    }
    out
}

const fn make_b91_rev() -> [i16; 128] {
    let mut t = [-1i16; 128];
    let mut i = 0usize;
    while i < 91 {
        t[B91_ALPHA[i] as usize] = i as i16;
        i += 1;
    }
    t
}
const B91_REV: [i16; 128] = make_b91_rev();

fn b91_decode(data: &[u8]) -> Option<Vec<u8>> {
    let rev = &B91_REV;
    let mut out = Vec::with_capacity(data.len());
    let mut v: i32 = -1;
    let mut b: u32 = 0;
    let mut n: u32 = 0;
    for &ch in data {
        if ch >= 128 {
            return None;
        }
        let d = rev[ch as usize];
        if d < 0 {
            continue;
        }
        if v < 0 {
            v = d as i32;
        } else {
            v += (d as i32) * 91;
            b |= (v as u32) << n;
            n += if (v & 8191) > 88 { 13 } else { 14 };
            while n > 7 {
                out.push((b & 0xFF) as u8);
                b >>= 8;
                n -= 8;
            }
            v = -1;
        }
    }
    if v >= 0 {
        out.push(((b | ((v as u32) << n)) & 0xFF) as u8);
    }
    Some(out)
}

unsafe extern "C" fn lua_scx_screen_block_raw(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let slot_i = (api.tointeger)(L, 1);
    let did_exp = (api.tointeger)(L, 2) as i64;
    let mut len: usize = 0;
    let p = (api.tolstring)(L, 3, &mut len);
    if p.is_null() {
        return push_result_err(L, api, "block argument must be a string");
    }
    let bin = std::slice::from_raw_parts(p, len);
    if bin.len() < 16 {
        return push_result_err(L, api, "short block");
    }
    let did = rd_u32(bin, 0) as i64;
    if did != did_exp {
        (api.pushboolean)(L, 0);
        return 1;
    }
    if slot_i < 0 {
        return push_result_err(L, api, "bad slot");
    }
    match apply_mirror_block(slot_i as usize, bin) {
        Ok(applied) => {
            (api.pushboolean)(L, if applied { 1 } else { 0 });
            1
        }
        Err(e) => push_result_err(L, api, &e),
    }
}

unsafe extern "C" fn lua_scx_b91_encode(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let mut len: usize = 0;
    let p = (api.tolstring)(L, 1, &mut len);
    if p.is_null() {
        return push_result_err(L, api, "argument must be a string");
    }
    let data = std::slice::from_raw_parts(p, len);
    let out = b91_encode(data);
    (api.pushlstring)(L, out.as_ptr(), out.len());
    1
}

unsafe extern "C" fn lua_scx_b91_decode(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let mut len: usize = 0;
    let p = (api.tolstring)(L, 1, &mut len);
    if p.is_null() {
        return push_result_err(L, api, "argument must be a string");
    }
    let data = std::slice::from_raw_parts(p, len);
    match b91_decode(data) {
        Some(out) => {
            (api.pushlstring)(L, out.as_ptr(), out.len());
            1
        }
        None => push_result_err(L, api, "bad base91 data"),
    }
}

unsafe extern "C" fn lua_scx_screen_block_b91(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let slot_i = (api.tointeger)(L, 1);
    let did_exp = (api.tointeger)(L, 2) as i64;
    let mut len: usize = 0;
    let p = (api.tolstring)(L, 3, &mut len);
    if p.is_null() {
        return push_result_err(L, api, "encoded argument must be a string");
    }
    let mut enc = std::slice::from_raw_parts(p, len);
    if enc.first() == Some(&b'~') {
        enc = &enc[1..];
    }
    let bin = match b91_decode(enc) {
        Some(v) => v,
        None => return push_result_err(L, api, "bad base91 block"),
    };
    if bin.len() < 16 {
        return push_result_err(L, api, "short block");
    }
    let did = rd_u32(&bin, 0) as i64;
    if did != did_exp {
        (api.pushboolean)(L, 0);
        return 1;
    }
    if slot_i < 0 {
        return push_result_err(L, api, "bad slot");
    }
    match apply_mirror_block(slot_i as usize, &bin) {
        Ok(applied) => {
            (api.pushboolean)(L, if applied { 1 } else { 0 });
            1
        }
        Err(e) => push_result_err(L, api, &e),
    }
}

unsafe extern "C" fn lua_scx_screen_block_hex(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let slot_i = (api.tointeger)(L, 1);
    let mut len: usize = 0;
    let p = (api.tolstring)(L, 2, &mut len);
    if p.is_null() {
        return push_result_err(L, api, "hex argument must be a string");
    }
    let hex = std::slice::from_raw_parts(p, len);
    let bin = match hex_to_bytes(hex) {
        Some(v) => v,
        None => return push_result_err(L, api, "invalid hex block"),
    };
    if slot_i < 0 {
        return push_result_err(L, api, "bad slot");
    }
    match apply_mirror_block(slot_i as usize, &bin) {
        Ok(applied) => {
            (api.pushboolean)(L, if applied { 1 } else { 0 });
            1
        }
        Err(e) => push_result_err(L, api, &e),
    }
}

unsafe extern "C" fn lua_scx_screen_reset(L: *mut c_void) -> i32 {
    let api = resolve_lua().unwrap();
    let slot_i = (api.tointeger)(L, 1);
    if slot_i >= 0 && (slot_i as usize) < SCREEN_SLOT_COUNT {
        let mut g = slots_ensure();
        let st = &mut g[slot_i as usize];
        if st.shadow.len() == SCREEN_TEX_BYTES {
            for i in (0..SCREEN_TEX_BYTES).step_by(4) {
                st.shadow[i] = 0;
                st.shadow[i + 1] = 0;
                st.shadow[i + 2] = 0;
                st.shadow[i + 3] = 255;
            }
            st.dirty = true;
            st.r0 = 0;
            st.r1 = SCREEN_TEX_H;
            st.c0 = 0;
            st.c1 = SCREEN_TEX_W;
        }
    }
    (api.pushboolean)(L, 1);
    1
}

/// One-shot verification (copy slot texture to staging, read a couple of
/// pixels) so the log shows that UpdateSubresource reached the GPU.
unsafe fn readback_verify(ctx: *mut c_void, tex: usize, slot: usize) {
    let device = D3D_DEVICE.load(Ordering::SeqCst);
    let orig_ptr = ORIG_CREATE_TEX2D.load(Ordering::SeqCst);
    if device.is_null() || orig_ptr.is_null() {
        return;
    }
    let create: CreateTexture2dFn = std::mem::transmute(orig_ptr);
    let sdesc = D3d11Texture2dDesc {
        width: SCREEN_TEX_W,
        height: SCREEN_TEX_H,
        mip_levels: 1,
        array_size: 1,
        format: 28,
        sample_count: 1,
        sample_quality: 0,
        usage: 3,
        bind_flags: 0,
        cpu_access_flags: 0x20000,
        misc_flags: 0,
    };
    let mut stg: *mut c_void = ptr::null_mut();
    if create(device, &sdesc, ptr::null(), &mut stg) < 0 || stg.is_null() {
        return;
    }
    let ctx_vt = *(ctx as *const *mut usize);
    let copy_region: unsafe extern "system" fn(
        *mut c_void, *mut c_void, u32, u32, u32, u32, *mut c_void, u32, *const c_void,
    ) = std::mem::transmute(*ctx_vt.add(46));
    copy_region(ctx, stg, 0, 0, 0, 0, tex as *mut c_void, 0, ptr::null());
    let map_fn: unsafe extern "system" fn(
        *mut c_void, *mut c_void, u32, u32, u32, *mut D3d11MappedSubresource,
    ) -> i32 = std::mem::transmute(*ctx_vt.add(14));
    let unmap_fn: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) =
        std::mem::transmute(*ctx_vt.add(15));
    let mut m = D3d11MappedSubresource { data: ptr::null_mut(), row_pitch: 0, depth_pitch: 0 };
    if map_fn(ctx, stg, 0, 1, 0, &mut m) >= 0 && !m.data.is_null() {
        let p = m.data as *const u8;
        let pitch = m.row_pitch as usize;
        let p0 = [*p, *p.add(1), *p.add(2), *p.add(3)];
        let mid = 512 * pitch + 512 * 4;
        let pm = [*p.add(mid), *p.add(mid + 1), *p.add(mid + 2), *p.add(mid + 3)];
        dbg(&format!(
            "slot {} verify px0=RGBA({},{},{},{}) center=RGBA({},{},{},{}) pitch={}",
            slot, p0[0], p0[1], p0[2], p0[3], pm[0], pm[1], pm[2], pm[3], pitch
        ));
        unmap_fn(ctx, stg, 0);
    }
    let svt = *(stg as *const *mut usize);
    let rel: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*svt.add(2));
    rel(stg);
}

unsafe fn upload_frames() {
    let ctx = D3D_CONTEXT.load(Ordering::SeqCst);
    let upd = ORIG_CTX_UPDATE.load(Ordering::SeqCst);
    if ctx.is_null() || upd.is_null() {
        return;
    }
    let update: UpdateSubresourceFn = std::mem::transmute(upd);
    let mut g = match SCREEN_STATES.try_lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    for (idx, st) in g.iter_mut().enumerate() {
        if st.tex == 0 || !st.dirty || st.shadow.len() != SCREEN_TEX_BYTES {
            continue;
        }
        // Upload only the dirty region (box in 1024x1024 texture coordinates).
        // Empty/invalid marker falls back to the full texture.
        let (r0, r1, c0, c1) =
            if st.r0 < st.r1 && st.r1 <= SCREEN_TEX_H && st.c0 < st.c1 && st.c1 <= SCREEN_TEX_W {
                (st.r0, st.r1, st.c0, st.c1)
            } else {
                (0, SCREEN_TEX_H, 0, SCREEN_TEX_W)
            };
        let bx = D3d11Box {
            left: c0,
            top: r0,
            front: 0,
            right: c1,
            bottom: r1,
            back: 1,
        };
        let src = st
            .shadow
            .as_ptr()
            .add(((r0 as usize) * (SCREEN_TEX_W as usize) + (c0 as usize)) * 4)
            as *const c_void;
        update(
            ctx,
            st.tex as *mut c_void,
            0,
            &bx as *const D3d11Box as *const c_void,
            src,
            SCREEN_TEX_W * 4,
            0,
        );
        st.dirty = false;
        st.r0 = SCREEN_TEX_H;
        st.r1 = 0;
        st.c0 = SCREEN_TEX_W;
        st.c1 = 0;
        st.uploads += 1;
        let total = UPLOADS_TOTAL.fetch_add(1, Ordering::Relaxed) + 1;
        if st.uploads <= 2 || total % 500 == 0 {
            dbg(&format!("frame upload slot {} (n={})", idx, st.uploads));
        }
        if !st.verified {
            st.verified = true;
            readback_verify(ctx, st.tex, idx);
        }
    }
}

unsafe extern "system" fn hook_present(swap: *mut c_void, sync: u32, flags: u32) -> i32 {
    upload_frames();
    let n = PRESENT_CALLS.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 1 {
        dbg("present #1");
    }
    let orig_ptr = ORIG_PRESENT.load(Ordering::SeqCst);
    if orig_ptr.is_null() {
        return 0;
    }
    let orig: PresentFn = std::mem::transmute(orig_ptr);
    orig(swap, sync, flags)
}

unsafe extern "system" fn hook_present1(
    swap: *mut c_void,
    sync: u32,
    flags: u32,
    params: *const c_void,
) -> i32 {
    upload_frames();
    let orig_ptr = ORIG_PRESENT1.load(Ordering::SeqCst);
    if orig_ptr.is_null() {
        return 0;
    }
    let orig: Present1Fn = std::mem::transmute(orig_ptr);
    orig(swap, sync, flags, params)
}

unsafe fn d3d_attach(device: *mut c_void, context: *mut c_void, swap: *mut c_void) {
    if device.is_null() || D3D_ATTACHED.swap(true, Ordering::SeqCst) {
        return;
    }
    D3D_DEVICE.store(device, Ordering::SeqCst);
    let mut ctx = context;
    let dev_vt = *(device as *const *mut usize);
    if ctx.is_null() {
        // ID3D11Device::GetImmediateContext is vtable[40]
        let get_ctx: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) =
            std::mem::transmute(*dev_vt.add(40));
        let mut out: *mut c_void = ptr::null_mut();
        get_ctx(device, &mut out);
        ctx = out;
    }
    D3D_CONTEXT.store(ctx, Ordering::SeqCst);
    if !ctx.is_null() {
        let ctx_vt = *(ctx as *const *mut usize);
        // Keep the original UpdateSubresource pointer; the engine restores
        // the context vtable, so we never patch those slots.
        ORIG_CTX_UPDATE.store(*ctx_vt.add(48) as *mut c_void, Ordering::SeqCst);
    }
    let prev = patch_vtable_slot(dev_vt, 5, hook_create_texture2d as *mut c_void);
    ORIG_CREATE_TEX2D.store(prev, Ordering::SeqCst);
    if !swap.is_null() {
        D3D_SWAPCHAIN.store(swap, Ordering::SeqCst);
        let sc_vt = *(swap as *const *mut usize);
        let prev_p = patch_vtable_slot(sc_vt, 8, hook_present as *mut c_void);
        ORIG_PRESENT.store(prev_p, Ordering::SeqCst);
        // IDXGISwapChain1::Present1 (vtable index 22)
        let prev_p1 = patch_vtable_slot(sc_vt, 22, hook_present1 as *mut c_void);
        ORIG_PRESENT1.store(prev_p1, Ordering::SeqCst);
    }
    dbg(&format!(
        "d3d attached device={:p} ctx={:p} swap={:p}",
        device, ctx, swap
    ));
}

type CreateDeviceAndSwapFn = unsafe extern "system" fn(
    *mut c_void,
    u32,
    *mut c_void,
    u32,
    *const u32,
    u32,
    u32,
    *mut c_void,
    *mut *mut c_void,
    *mut *mut c_void,
    *mut u32,
    *mut *mut c_void,
) -> i32;
type CreateDeviceFn = unsafe extern "system" fn(
    *mut c_void,
    u32,
    *mut c_void,
    u32,
    *const u32,
    u32,
    u32,
    *mut *mut c_void,
    *mut u32,
    *mut *mut c_void,
) -> i32;

unsafe extern "system" fn hook_d3d11_create_swap(
    adapter: *mut c_void,
    driver_type: u32,
    software: *mut c_void,
    flags: u32,
    feature_levels: *const u32,
    num_levels: u32,
    sdk_version: u32,
    swap_desc: *mut c_void,
    pp_swap: *mut *mut c_void,
    pp_device: *mut *mut c_void,
    p_level: *mut u32,
    pp_ctx: *mut *mut c_void,
) -> i32 {
    let orig_ptr = ORIG_D3D11_CREATE_SWAP.load(Ordering::SeqCst);
    if orig_ptr.is_null() {
        return -1;
    }
    let orig: CreateDeviceAndSwapFn = std::mem::transmute(orig_ptr);
    let hr = orig(
        adapter, driver_type, software, flags, feature_levels, num_levels, sdk_version,
        swap_desc, pp_swap, pp_device, p_level, pp_ctx,
    );
    if hr >= 0 && !pp_device.is_null() && !pp_ctx.is_null() && !pp_swap.is_null() {
        dbg(&format!("D3D11CreateDeviceAndSwapChain hr={}", hr));
        d3d_attach(*pp_device, *pp_ctx, *pp_swap);
    }
    hr
}

unsafe extern "system" fn hook_d3d11_create_dev(
    adapter: *mut c_void,
    driver_type: u32,
    software: *mut c_void,
    flags: u32,
    feature_levels: *const u32,
    num_levels: u32,
    sdk_version: u32,
    pp_device: *mut *mut c_void,
    p_level: *mut u32,
    pp_ctx: *mut *mut c_void,
) -> i32 {
    let orig_ptr = ORIG_D3D11_CREATE_DEV.load(Ordering::SeqCst);
    if orig_ptr.is_null() {
        return -1;
    }
    let orig: CreateDeviceFn = std::mem::transmute(orig_ptr);
    let hr = orig(
        adapter, driver_type, software, flags, feature_levels, num_levels, sdk_version,
        pp_device, p_level, pp_ctx,
    );
    if hr >= 0 && !pp_device.is_null() && !pp_ctx.is_null() {
        dbg(&format!("D3D11CreateDevice hr={}", hr));
        d3d_attach(*pp_device, *pp_ctx, ptr::null_mut());
    }
    hr
}

// ---------------------------------------------------------------- PE IAT hook

const IMAGE_IMPORT_DESCRIPTOR_SIZE: usize = 20;

unsafe fn patch_iat() -> bool {
    let base = GetModuleHandleW(ptr::null()) as *const u8;
    if base.is_null() {
        return false;
    }
    let e_lfanew = *(base.add(0x3C) as *const u32) as usize;
    let nt = base.add(e_lfanew);
    if *(nt as *const u32) != 0x0000_4550 {
        return false;
    }
    let opt = nt.add(24);
    let magic = *(opt as *const u16);
    let dd_off = if magic == 0x20b { 112 } else { 96 };
    let import_rva = *(opt.add(dd_off + 8) as *const u32) as usize;
    if import_rva == 0 {
        return false;
    }
    let mut imp = base.add(import_rva);
    let mut lua_ok = false;
    loop {
        let orig_first = *(imp as *const u32) as usize;
        let name_rva = *(imp.add(12) as *const u32) as usize;
        let first_thunk = *(imp.add(16) as *const u32) as usize;
        if name_rva == 0 && first_thunk == 0 {
            break;
        }
        if name_rva != 0 {
            let dll = CStr::from_ptr(base.add(name_rva) as *const i8)
                .to_string_lossy()
                .to_string();
            let is_lua = dll.eq_ignore_ascii_case("lua51.dll");
            let is_d3d = dll.eq_ignore_ascii_case("d3d11.dll");
            if is_lua || is_d3d {
                let mut thunk = base.add(first_thunk) as *mut usize;
                let orig = if orig_first != 0 {
                    base.add(orig_first) as *const usize
                } else {
                    thunk as *const usize
                };
                let mut i = 0usize;
                loop {
                    let val = *orig.add(i);
                    if val == 0 {
                        break;
                    }
                    if (val & (1usize << 63)) == 0 {
                        let hint_name = base.add(val) as *const u8;
                        let nm = CStr::from_ptr(hint_name.add(2) as *const i8)
                            .to_string_lossy()
                            .to_string();
                        if is_lua && nm == "lua_setfenv" {
                            let target = thunk.add(i) as *mut c_void;
                            let mut old = 0u32;
                            if VirtualProtect(target, 8, 0x40, &mut old) != 0 {
                                *thunk.add(i) = hook_lua_setfenv as usize;
                                VirtualProtect(target, 8, old, &mut old);
                                dbg("IAT lua_setfenv hooked");
                                lua_ok = true;
                            }
                        } else if is_d3d && nm == "D3D11CreateDeviceAndSwapChain" {
                            let target = thunk.add(i) as *mut c_void;
                            let mut old = 0u32;
                            if VirtualProtect(target, 8, 0x40, &mut old) != 0 {
                                let prev = *thunk.add(i) as *mut c_void;
                                ORIG_D3D11_CREATE_SWAP.store(prev, Ordering::SeqCst);
                                *thunk.add(i) = hook_d3d11_create_swap as usize;
                                VirtualProtect(target, 8, old, &mut old);
                                dbg("IAT D3D11CreateDeviceAndSwapChain hooked");
                            }
                        } else if is_d3d && nm == "D3D11CreateDevice" {
                            let target = thunk.add(i) as *mut c_void;
                            let mut old = 0u32;
                            if VirtualProtect(target, 8, 0x40, &mut old) != 0 {
                                let prev = *thunk.add(i) as *mut c_void;
                                ORIG_D3D11_CREATE_DEV.store(prev, Ordering::SeqCst);
                                *thunk.add(i) = hook_d3d11_create_dev as usize;
                                VirtualProtect(target, 8, old, &mut old);
                                dbg("IAT D3D11CreateDevice hooked");
                            }
                        }
                    }
                    i += 1;
                }
            }
        }
        imp = imp.add(IMAGE_IMPORT_DESCRIPTOR_SIZE);
    }
    lua_ok
}

unsafe extern "system" fn launcher(_param: *mut c_void) -> DWORD {
    dbg("launcher: start");
    // Install IAT hooks immediately: the game creates its D3D11 device right
    // at startup (a delay here misses D3D11CreateDevice entirely).
    let mut hooked = false;
    for _ in 0..100 {
        if patch_iat() {
            hooked = true;
            break;
        }
        Sleep(5);
    }
    if !hooked {
        dbg("IAT hook FAILED (lua51/lua_setfenv not found)");
    }
    Sleep(200);
    // Keep the host alive for the whole game session: if it exits (e.g. the
    // watchdog killed it because a user script was stuck in an infinite
    // loop), spawn a fresh one. The game-side bridge reconnects and
    // re-registers computers on the new host.
    let mut fast_exits: u32 = 0;
    loop {
        if DETACHED.load(Ordering::SeqCst) {
            break;
        }
        if !spawn_host() {
            fast_exits += 1;
            if fast_exits > 8 {
                dbg("host spawn keeps failing, giving up");
                break;
            }
            Sleep(1000);
            continue;
        }
        let h = H_PROCESS.load(Ordering::SeqCst);
        if h.is_null() {
            break;
        }
        // One-shot diagnostic: confirm the game's steam_api64.dll exposes the
        // P2P audio interfaces in this process (logged to scxbridge_dbg.log).
        {
            static STEAM_DIAG: AtomicBool = AtomicBool::new(false);
            if !STEAM_DIAG.swap(true, Ordering::SeqCst) {
                std::thread::spawn(|| {
                    for attempt in 0..6 {
                        std::thread::sleep(std::time::Duration::from_secs(5));
                        if DETACHED.load(Ordering::SeqCst) {
                            break;
                        }
                        match steam_id_u64() {
                            Ok(id) => {
                                dbg(&format!(
                                    "steam diag: ok id={} (attempt {})",
                                    id, attempt
                                ));
                                break;
                            }
                            Err(e) => {
                                if attempt == 5 {
                                    dbg(&format!("steam diag: FAILED {}", e));
                                }
                            }
                        }
                    }
                });
            }
        }
        let started = GetTickCount64();
        WaitForSingleObject(h, INFINITE);
        if DETACHED.load(Ordering::SeqCst) {
            break;
        }
        let cur = H_PROCESS.swap(ptr::null_mut(), Ordering::SeqCst);
        if cur == h {
            CloseHandle(h);
        }
        let lived = GetTickCount64().saturating_sub(started);
        dbg(&format!("host exited after {}ms", lived));
        if lived < 10_000 {
            fast_exits += 1;
            if fast_exits > 6 {
                dbg("host keeps exiting right after start, giving up");
                break;
            }
            Sleep(500 * fast_exits);
        } else {
            fast_exits = 0;
            Sleep(400);
        }
    }
    dbg("launcher: done");
    0
}

#[no_mangle]
pub unsafe extern "system" fn DllMain(
    h_module: HANDLE,
    dw_reason_for_call: DWORD,
    lp_reserved: *mut c_void,
) -> BOOL {
    match dw_reason_for_call {
        DLL_PROCESS_ATTACH => {
            H_MODULE.store(h_module, Ordering::SeqCst);
            dbg("attach build=v10_opt");
            if !SPAWNED.swap(true, Ordering::SeqCst) {
                let mut tid: DWORD = 0;
                let h = CreateThread(ptr::null(), 0, launcher, ptr::null_mut(), 0, &mut tid);
                if h.is_null() {
                    SPAWNED.store(false, Ordering::SeqCst);
                } else {
                    CloseHandle(h);
                }
            }
            1
        }
        DLL_PROCESS_DETACH => {
            let _ = lp_reserved;
            dbg("detach");
            DETACHED.store(true, Ordering::SeqCst);
            let h = H_PROCESS.swap(ptr::null_mut(), Ordering::SeqCst);
            if !h.is_null() {
                TerminateProcess(h, 0);
                CloseHandle(h);
            }
            let job = H_JOB.swap(ptr::null_mut(), Ordering::SeqCst);
            if !job.is_null() {
                CloseHandle(job);
            }
            SPAWNED.store(false, Ordering::SeqCst);
            1
        }
        DLL_THREAD_ATTACH | DLL_THREAD_DETACH => 1,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_block(
        bw: u16,
        bh: u16,
        flags: u8,
        rects: &[(u16, u16, u16, u16, Vec<u8>)],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&0x1111_2222u32.to_le_bytes()); // did
        out.extend_from_slice(&MIRROR_MAGIC.to_le_bytes());
        out.extend_from_slice(&bw.to_le_bytes());
        out.extend_from_slice(&bh.to_le_bytes());
        out.push(flags);
        out.push(0);
        out.extend_from_slice(&(rects.len() as u16).to_le_bytes());
        for (rx, ry, rw, rh, data) in rects {
            out.extend_from_slice(&rx.to_le_bytes());
            out.extend_from_slice(&ry.to_le_bytes());
            out.extend_from_slice(&rw.to_le_bytes());
            out.extend_from_slice(&rh.to_le_bytes());
            out.extend_from_slice(data);
        }
        out
    }

    fn fill_data(n: usize, seed: &mut u32) -> Vec<u8> {
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            v.push((*seed >> 24) as u8);
        }
        v
    }

    // Verbatim old algorithm (pre-v10_opt) on a 1024x1024 u32 shadow.
    fn old_apply(
        shadow: &mut [u32],
        bw: usize,
        bh: usize,
        rgb24: bool,
        rects: &[(u16, u16, u16, u16, Vec<u8>)],
    ) {
        let tw = SCREEN_TEX_W as usize;
        let th = SCREEN_TEX_H as usize;
        let bpp = if rgb24 { 3usize } else { 4usize };
        for (rx, ry, rw, rh, data) in rects {
            let (rx, ry, rw, rh) = (*rx as usize, *ry as usize, *rw as usize, *rh as usize);
            if data.len() < rw * rh * bpp {
                continue;
            }
            for y in 0..rh {
                let cy = ry + y;
                if cy >= bh {
                    continue;
                }
                let c0 = ((bh - 1 - cy) * tw) / bh;
                let c1 = (((bh - cy) * tw) / bh).max(c0 + 1).min(tw);
                for x in 0..rw {
                    let cx = rx + x;
                    if cx >= bw {
                        continue;
                    }
                    let pxv = if rgb24 {
                        let so = (y * rw + x) * 3;
                        u32::from_ne_bytes([data[so], data[so + 1], data[so + 2], 255])
                    } else {
                        let so = (y * rw + x) * 4;
                        u32::from_ne_bytes([
                            data[so],
                            data[so + 1],
                            data[so + 2],
                            data[so + 3],
                        ])
                    };
                    let r0 = ((bw - 1 - cx) * th) / bw;
                    let r1 = (((bw - cx) * th) / bw).max(r0 + 1).min(th);
                    for r in r0..r1 {
                        let base = r * tw + c0;
                        for c in 0..(c1 - c0) {
                            shadow[base + c] = pxv;
                        }
                    }
                }
            }
        }
    }

    fn reset_slot(slot: usize) {
        let mut g = slots_ensure();
        let st = &mut g[slot];
        st.tex = 0;
        st.shadow = vec![0u8; SCREEN_TEX_BYTES];
        for i in (0..SCREEN_TEX_BYTES).step_by(4) {
            st.shadow[i + 3] = 255;
        }
        st.dirty = false;
        st.verified = false;
        st.uploads = 0;
        st.r0 = SCREEN_TEX_H;
        st.r1 = 0;
        st.c0 = SCREEN_TEX_W;
        st.c1 = 0;
    }

    #[test]
    fn mirror_matches_old_formula() {
        let cases: &[(usize, usize, bool)] = &[
            (1024, 1024, false),
            (512, 512, true),
            (256, 128, false),
            (1024, 512, true),
            (640, 480, false),
            (3, 5, false),
            (7, 13, true),
            (100, 37, false),
            (1, 1, false),
            (1024, 3, true),
        ];
        let mut seed = 0x1234_5678u32;
        let bpp = |rgb24: bool| if rgb24 { 3 } else { 4 };
        for &(bw, bh, rgb24) in cases {
            let mut rects = Vec::new();
            // overlapping partial rect
            let rw = (bw / 2).max(1);
            let rh = (bh / 2).max(1);
            let rx = bw / 4;
            let ry = bh / 4;
            let data = fill_data(rw * rh * bpp(rgb24), &mut seed);
            rects.push((rx as u16, ry as u16, rw as u16, rh as u16, data));
            // rect that extends past the canvas edge
            let rw2 = (bw / 2 + 2).max(1);
            let rh2 = (bh / 2 + 2).max(1);
            let rx2 = (bw * 3 / 4).min(bw - 1);
            let ry2 = (bh * 3 / 4).min(bh - 1);
            let data2 = fill_data(rw2 * rh2 * bpp(rgb24), &mut seed);
            rects.push((rx2 as u16, ry2 as u16, rw2 as u16, rh2 as u16, data2));
            // background whole-frame pass first, then partial overlays
            let mut all = Vec::new();
            let full = fill_data(bw * bh * bpp(rgb24), &mut seed);
            all.push((0u16, 0u16, bw as u16, bh as u16, full));
            all.extend(rects);

            let block = build_block(bw as u16, bh as u16, if rgb24 { 2 } else { 1 }, &all);

            let mut exp = vec![u32::from_ne_bytes([0, 0, 0, 255]); (SCREEN_TEX_W * SCREEN_TEX_H) as usize];
            old_apply(&mut exp, bw, bh, rgb24, &all);

            let slot = 15usize;
            reset_slot(slot);
            let applied = apply_mirror_block(slot, &block).unwrap();
            assert!(applied, "case {}x{} rgb24={}", bw, bh, rgb24);
            let g = slots_ensure();
            let got: &[u32] = unsafe {
                std::slice::from_raw_parts(
                    g[slot].shadow.as_ptr() as *const u32,
                    (SCREEN_TEX_W * SCREEN_TEX_H) as usize,
                )
            };
            assert_eq!(got, &exp[..], "mismatch case {}x{} rgb24={}", bw, bh, rgb24);
            // whole-frame rect + overlays => full dirty bbox
            assert_eq!(
                (g[slot].r0, g[slot].r1, g[slot].c0, g[slot].c1),
                (0, SCREEN_TEX_H, 0, SCREEN_TEX_W),
                "bbox case {}x{}",
                bw,
                bh
            );
        }
    }

    #[test]
    fn mirror_out_of_bounds_and_bbox() {
        let slot = 14usize;
        // Out-of-bounds rect: no pixel written, applied must be false.
        reset_slot(slot);
        let block = build_block(64, 64, 1, &[(64, 0, 1, 1, vec![1, 2, 3, 4])]);
        assert_eq!(apply_mirror_block(slot, &block).unwrap(), false);
        {
            let g = slots_ensure();
            assert!(!g[slot].dirty);
            assert_eq!((g[slot].r0, g[slot].r1, g[slot].c0, g[slot].c1), (SCREEN_TEX_H, 0, SCREEN_TEX_W, 0));
        }
        // Partial rect on a 512x512 frame: fast path, exact bbox.
        let (bw, bh) = (512usize, 512usize);
        let (rx, ry, rw, rh) = (100usize, 50usize, 200usize, 100usize);
        let data = vec![9u8; rw * rh * 4];
        let block = build_block(bw as u16, bh as u16, 1, &[(rx as u16, ry as u16, rw as u16, rh as u16, data)]);
        reset_slot(slot);
        assert!(apply_mirror_block(slot, &block).unwrap());
        let g = slots_ensure();
        let st = &g[slot];
        assert!(st.dirty);
        // row(cx) = ((bw-1-cx)*1024)/bw = (511-cx)*2, +2 rows wide
        // col(cy) = ((bh-1-cy)*1024)/bh = (511-cy)*2, +2 cols wide
        let min_row = (bw - 1 - (rx + rw - 1)) * 2;
        let max_row = (bw - 1 - rx) * 2 + 2;
        let min_col = (bh - 1 - (ry + rh - 1)) * 2;
        let max_col = (bh - 1 - ry) * 2 + 2;
        assert_eq!(
            (st.r0 as usize, st.r1 as usize, st.c0 as usize, st.c1 as usize),
            (min_row, max_row, min_col, max_col)
        );
    }

    // Test-side RLE encoder mirroring the host: runs of `{count u16 LE, R,G,B}`
    // over concatenated RGB24 rect buffers (runs may span rect boundaries).
    fn rle_runs_of(rects: &[(u16, u16, u16, u16, Vec<u8>)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cur: Option<([u8; 3], u16)> = None;
        for (_, _, _, _, data) in rects {
            for px in data.chunks_exact(3) {
                let c = [px[0], px[1], px[2]];
                match cur {
                    Some((pc, n)) if pc == c && n < u16::MAX => cur = Some((pc, n + 1)),
                    Some((pc, n)) => {
                        out.extend_from_slice(&n.to_le_bytes());
                        out.extend_from_slice(&pc);
                        cur = Some((c, 1));
                    }
                    None => cur = Some((c, 1)),
                }
            }
        }
        if let Some((pc, n)) = cur {
            out.extend_from_slice(&n.to_le_bytes());
            out.extend_from_slice(&pc);
        }
        out
    }

    fn build_rle_block(
        bw: u16,
        bh: u16,
        full: bool,
        rects: &[(u16, u16, u16, u16, Vec<u8>)],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&0x1111_2222u32.to_le_bytes());
        out.extend_from_slice(&MIRROR_MAGIC.to_le_bytes());
        out.extend_from_slice(&bw.to_le_bytes());
        out.extend_from_slice(&bh.to_le_bytes());
        out.push(MIRROR_FLAG_RGB24 | MIRROR_FLAG_RLE | if full { 1 } else { 0 });
        out.push(0);
        out.extend_from_slice(&(rects.len() as u16).to_le_bytes());
        for (rx, ry, rw, rh, _) in rects {
            out.extend_from_slice(&rx.to_le_bytes());
            out.extend_from_slice(&ry.to_le_bytes());
            out.extend_from_slice(&rw.to_le_bytes());
            out.extend_from_slice(&rh.to_le_bytes());
        }
        out.extend_from_slice(&rle_runs_of(rects));
        out
    }

    fn slot_u32(slot: usize) -> Vec<u32> {
        let g = slots_ensure();
        unsafe {
            std::slice::from_raw_parts(
                g[slot].shadow.as_ptr() as *const u32,
                (SCREEN_TEX_W * SCREEN_TEX_H) as usize,
            )
            .to_vec()
        }
    }

    #[test]
    fn mirror_rle_matches_raw() {
        let mut seed = 0xA5A5_1234u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed
        };
        let cases: &[(usize, usize)] = &[
            (512, 512),
            (256, 128),
            (1024, 512),
            (64, 64),
            (100, 37),
            (7, 13),
            (300, 300),
        ];
        for &(bw, bh) in cases {
            let mut rects: Vec<(u16, u16, u16, u16, Vec<u8>)> = Vec::new();
            // Solid background covering the whole frame (one long run).
            let bg: Vec<u8> = std::iter::repeat([0x10u8, 0x20, 0x30])
                .take(bw * bh)
                .flatten()
                .collect();
            rects.push((0, 0, bw as u16, bh as u16, bg));
            // Solid partial overlay.
            let (rw, rh) = ((bw / 3).max(1), (bh / 3).max(1));
            let solid: Vec<u8> = std::iter::repeat([0xAAu8, 0xBB, 0xCC])
                .take(rw * rh)
                .flatten()
                .collect();
            rects.push(((bw / 4) as u16, (bh / 4) as u16, rw as u16, rh as u16, solid));
            // Random-colour partial rect (many short runs).
            let (rw2, rh2) = ((bw / 2 + 2).max(1), (bh / 5 + 1).max(1));
            let mut rnd = Vec::with_capacity(rw2 * rh2 * 3);
            for _ in 0..rw2 * rh2 {
                let v = next();
                rnd.push((v >> 16) as u8);
                rnd.push((v >> 8) as u8);
                rnd.push(v as u8);
            }
            rects.push((
                (bw * 3 / 4).min(bw.saturating_sub(1)) as u16,
                (bh / 2).min(bh.saturating_sub(1)) as u16,
                rw2 as u16,
                rh2 as u16,
                rnd,
            ));

            // Reference: raw RGB24 block (bit1, bit2 clear).
            let raw_block = build_block(bw as u16, bh as u16, 3, &rects);
            // RLE block (bit1 | bit2 | full).
            let rle_block = build_rle_block(bw as u16, bh as u16, true, &rects);
            assert!(
                rle_block.len() < raw_block.len() || bw < 100,
                "RLE should be smaller for {}x{}",
                bw,
                bh
            );

            reset_slot(12);
            reset_slot(13);
            assert!(apply_mirror_block(12, &raw_block).unwrap());
            assert!(apply_mirror_block(13, &rle_block).unwrap());
            assert_eq!(slot_u32(12), slot_u32(13), "shadow mismatch {}x{}", bw, bh);
            let g = slots_ensure();
            let (a, b) = (&g[12], &g[13]);
            assert_eq!(
                (a.r0, a.r1, a.c0, a.c1, a.dirty),
                (b.r0, b.r1, b.c0, b.c1, b.dirty),
                "bbox mismatch {}x{}",
                bw,
                bh
            );
        }
    }

    #[test]
    fn mirror_rle_errors() {
        let slot = 11usize;
        let rgb = |n: usize, c: [u8; 3]| -> Vec<u8> {
            std::iter::repeat(c).take(n).flatten().collect()
        };
        // 4x4 solid red, delta (full clear).
        let good = build_rle_block(64, 64, false, &[(0, 0, 4, 4, rgb(16, [255, 0, 0]))]);
        reset_slot(slot);
        assert!(apply_mirror_block(slot, &good).unwrap());

        // Truncated run stream.
        reset_slot(slot);
        let mut cut = good.clone();
        cut.pop();
        assert!(apply_mirror_block(slot, &cut).is_err());

        // Truncated rect header.
        reset_slot(slot);
        let mut hdr = good[..20].to_vec();
        hdr[16..18].copy_from_slice(&1u16.to_le_bytes());
        hdr[14..16].copy_from_slice(&1u16.to_le_bytes());
        assert!(apply_mirror_block(slot, &hdr).is_err());

        // Zero count in a run.
        reset_slot(slot);
        let mut zero = good.clone();
        let p = 16 + 8;
        zero[p..p + 2].copy_from_slice(&0u16.to_le_bytes());
        assert!(apply_mirror_block(slot, &zero).is_err());

        // Run produces more pixels than the rects hold (2x2 = 4 px, count 5).
        reset_slot(slot);
        let over = build_rle_block(64, 64, false, &[(0, 0, 2, 2, rgb(4, [1, 2, 3]))]);
        let mut over = over;
        let p = 16 + 8;
        over[p..p + 2].copy_from_slice(&5u16.to_le_bytes());
        assert!(apply_mirror_block(slot, &over).is_err());

        // Two runs overflow the total pixel count.
        reset_slot(slot);
        let mut two = Vec::new();
        two.extend_from_slice(&0x1111_2222u32.to_le_bytes());
        two.extend_from_slice(&MIRROR_MAGIC.to_le_bytes());
        two.extend_from_slice(&64u16.to_le_bytes());
        two.extend_from_slice(&64u16.to_le_bytes());
        two.push(MIRROR_FLAG_RGB24 | MIRROR_FLAG_RLE);
        two.push(0);
        two.extend_from_slice(&1u16.to_le_bytes());
        two.extend_from_slice(&0u16.to_le_bytes());
        two.extend_from_slice(&0u16.to_le_bytes());
        two.extend_from_slice(&2u16.to_le_bytes());
        two.extend_from_slice(&2u16.to_le_bytes());
        two.extend_from_slice(&3u16.to_le_bytes());
        two.extend_from_slice(&[9, 9, 9]);
        two.extend_from_slice(&3u16.to_le_bytes());
        two.extend_from_slice(&[8, 8, 8]);
        assert!(apply_mirror_block(slot, &two).is_err());

        // Trailing bytes after the stream is complete.
        reset_slot(slot);
        let mut trail = good.clone();
        trail.extend_from_slice(&[0, 0, 0, 0, 0]);
        assert!(apply_mirror_block(slot, &trail).is_err());

        // Out-of-range RLE rect is skipped (no pixels applied), like raw path.
        reset_slot(slot);
        let oob = build_rle_block(64, 64, false, &[(64, 0, 1, 1, rgb(1, [7, 7, 7]))]);
        assert_eq!(apply_mirror_block(slot, &oob).unwrap(), false);
        let g = slots_ensure();
        assert!(!g[slot].dirty);
        drop(g);

        // Valid RLE with two rects and a run split at the rect boundary.
        reset_slot(slot);
        let split = build_rle_block(
            64,
            64,
            true,
            &[
                (0, 0, 2, 2, rgb(4, [5, 6, 7])),
                (2, 0, 2, 2, rgb(4, [5, 6, 7])),
            ],
        );
        // Both rects share one colour: a single run of 8 pixels.
        assert_eq!(split[16 + 16..16 + 18], 8u16.to_le_bytes());
        assert!(apply_mirror_block(slot, &split).unwrap());
    }
}
