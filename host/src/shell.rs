//! Small Windows shell helpers exposed to scripts (open a URL in the
//! default browser).

use std::ffi::c_void;
use std::ptr;

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: *mut c_void,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> *mut c_void;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Opens `url` in the user's default browser. Only http(s) URLs are allowed.
pub fn open_url(url: &str) -> Result<bool, String> {
    let lower = url.trim().to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("only http:// and https:// URLs can be opened".into());
    }
    if url.len() > 4096 || url.contains('\0') {
        return Err("bad URL".into());
    }
    let verb = wide("open");
    let file = wide(url.trim());
    unsafe {
        let h = ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            ptr::null(),
            ptr::null(),
            1,
        );
        let code = h as isize;
        if code > 32 {
            Ok(true)
        } else {
            Err(format!("ShellExecuteW failed ({})", code))
        }
    }
}
