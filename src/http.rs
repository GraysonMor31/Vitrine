//! Fetching over HTTPS, through Windows' own WinHTTP. It waits on the network,
//! so it belongs on a background thread.

use std::ffi::c_void;

use windows::core::{w, Error, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

/// Closes a WinHTTP handle when it goes.
struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self> {
        if raw.is_null() {
            Err(Error::from_thread())
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// What is at `path` on `host`, following any redirection that stays on HTTPS.
/// More than `limit` bytes is an error, never a part of the answer.
pub fn get(host: &str, path: &str, limit: usize) -> Result<Vec<u8>> {
    unsafe {
        // GitHub refuses a request that does not say what is asking.
        let session = Handle::new(WinHttpOpen(
            w!("Vitrine"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 10_000)?;
        let connection = Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), 443, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;

        let (mut status, mut length) = (0u32, size_of::<u32>() as u32);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut length,
            std::ptr::null_mut(),
        )?;
        if status != 200 {
            return Err(Error::new(E_FAIL, format!("{host} answered {status}")));
        }

        let mut body = Vec::new();
        loop {
            let mut waiting = 0;
            WinHttpQueryDataAvailable(request.0, &mut waiting)?;
            if waiting == 0 {
                return Ok(body);
            }
            let at = body.len();
            if at + waiting as usize > limit {
                return Err(Error::new(E_FAIL, format!("{host} sent more than {limit} bytes")));
            }
            body.resize(at + waiting as usize, 0);
            let mut read = 0;
            WinHttpReadData(
                request.0,
                body[at..].as_mut_ptr() as *mut c_void,
                waiting,
                &mut read,
            )?;
            body.truncate(at + read as usize);
        }
    }
}
