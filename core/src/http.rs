//! A file from GitHub over HTTPS, by Windows itself (WinHTTP: its proxy and certificates). Cargo.toml: windows
//! Win32_Networking_WinHttp.

use std::ffi::c_void;
use std::io::{self, Write};
use std::ptr;
use windows::Win32::Networking::WinHttp::*;
use windows::core::{PCWSTR, w};

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> io::Result<Self> {
        if raw.is_null() { Err(io::Error::last_os_error()) } else { Ok(Self(raw)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns one handle returned by WinHTTP and closes it once.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn address(url: &str) -> io::Result<(&str, &str)> {
    let bad = || io::Error::new(io::ErrorKind::InvalidInput, "Некорректный адрес загрузки");
    let (host, tail) = url.strip_prefix("https://").and_then(|url| url.split_once('/')).ok_or_else(bad)?;
    if !matches!(host, "raw.githubusercontent.com" | "github.com" | "release-assets.githubusercontent.com")
        || tail.chars().any(|c| c.is_control() || c == '\\' || c == '#')
        || url.len() > 8192
    {
        return Err(bad());
    }
    Ok((host, &url[url.len() - tail.len() - 1..]))
}

pub fn download(url: &str, limit: u64, mut output: impl Write) -> io::Result<u64> {
    let (host, path) = address(url)?;
    let host: Vec<u16> = host.encode_utf16().chain([0]).collect();
    let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let null = PCWSTR::null();
    let invalid = |error| io::Error::other(error);
    // SAFETY: WinHTTP takes synchronous calls. Strings and out buffers are live throughout each call.
    unsafe {
        let session = Handle::new(WinHttpOpen(w!("Silentium/1.0"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null, null, 0))?;
        WinHttpSetTimeouts(session.0, 5_000, 8_000, 10_000, 15_000).map_err(invalid)?;
        let connection = Handle::new(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), 443, 0))?;
        let request =
            Handle::new(WinHttpOpenRequest(connection.0, w!("GET"), PCWSTR(path.as_ptr()), null, null, ptr::null(), WINHTTP_FLAG_SECURE))?;
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP.to_ne_bytes();
        WinHttpSetOption(Some(request.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&policy)).map_err(invalid)?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(invalid)?;
        WinHttpReceiveResponse(request.0, ptr::null_mut()).map_err(invalid)?;
        let mut status = 0u32;
        let mut len = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null,
            Some((&mut status as *mut u32).cast()),
            &mut len,
            ptr::null_mut(),
        )
        .map_err(invalid)?;
        if status != 200 {
            return Err(io::Error::other(format!("Сервер ответил {status}")));
        }
        let mut total = 0u64;
        let mut bytes = [0u8; 64 * 1024];
        loop {
            let mut count = 0u32;
            WinHttpReadData(request.0, bytes.as_mut_ptr().cast(), bytes.len() as u32, &mut count).map_err(invalid)?;
            if count == 0 {
                break;
            }
            total += u64::from(count);
            if total > limit {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Файл больше, чем должен быть"));
            }
            output.write_all(&bytes[..count as usize])?;
        }
        Ok(total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn download_addresses_use_https_and_github_origins() {
        assert!(address("https://github.com/x").is_ok());
        assert!(address("http://github.com/x").is_err());
        assert!(address("https://github.com.attacker.invalid/a").is_err());
        assert!(address("https://github.com@attacker.invalid/a").is_err());
    }
}
