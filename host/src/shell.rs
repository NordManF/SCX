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
fn validate_url(url: &str) -> Result<&str, String> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("only http:// and https:// URLs can be opened".into());
    }
    if trimmed.len() > 4096 || trimmed.chars().any(|c| c.is_control()) {
        return Err("bad URL".into());
    }
    Ok(trimmed)
}

pub fn open_url(url: &str) -> Result<bool, String> {
    let trimmed = validate_url(url)?;
    let verb = wide("open");
    let file = wide(trimmed);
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

#[cfg(test)]
mod tests {
    use super::validate_url;

    #[test]
    fn validate_url_checks_scheme_and_controls() {
        assert_eq!(validate_url("  https://example.com/a  ").unwrap(), "https://example.com/a");
        assert!(validate_url("http://example.com").is_ok());
        assert!(validate_url("file:///C:/Windows/System32/cmd.exe").is_err());
        assert!(validate_url("javascript:alert(1)").is_err());
        assert!(validate_url("https://example.com/\0bad").is_err());
        assert!(validate_url("https://example.com/\r\nbad").is_err());
        assert!(validate_url("https://example.com/\nbad").is_err());
        let long = format!("https://example.com/{}", "a".repeat(4100));
        assert!(validate_url(&long).is_err());
    }
}
