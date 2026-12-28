//! Text to and from the Windows clipboard.

use windows::core::Result;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};

/// The clipboard's number for UTF-16 text.
const UNICODE_TEXT: u32 = 13;

/// Holds the clipboard open for as long as it lives.
struct Opened;

impl Opened {
    fn new(owner: HWND) -> Result<Self> {
        unsafe { OpenClipboard(Some(owner))? };
        Ok(Self)
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

/// Text as the clipboard holds it, up to its closing zero, with plain `\n` line
/// ends.
fn from_units(units: &[u16]) -> String {
    let end = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end]).replace("\r\n", "\n").replace('\r', "\n")
}

/// The reverse: Windows' line ends and a closing zero.
fn to_units(words: &str) -> Vec<u16> {
    words.replace('\n', "\r\n").encode_utf16().chain([0]).collect()
}

/// The text on the clipboard, with plain `\n` line ends.
pub fn get(owner: HWND) -> Option<String> {
    let _opened = Opened::new(owner).ok()?;
    unsafe {
        let memory = HGLOBAL(GetClipboardData(UNICODE_TEXT).ok()?.0);
        let start = GlobalLock(memory) as *const u16;
        if start.is_null() {
            return None;
        }
        let words = from_units(std::slice::from_raw_parts(start, GlobalSize(memory) / 2));
        let _ = GlobalUnlock(memory);
        Some(words)
    }
}

pub fn set(owner: HWND, words: &str) -> Result<()> {
    let wide = to_units(words);
    let _opened = Opened::new(owner)?;
    unsafe {
        EmptyClipboard()?;
        let memory = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)?;
        let start = GlobalLock(memory) as *mut u16;
        if start.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err(windows::core::Error::from_thread());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), start, wide.len());
        let _ = GlobalUnlock(memory);
        // The clipboard owns the memory once it has taken it.
        if let Err(error) = SetClipboardData(UNICODE_TEXT, Some(HANDLE(memory.0))) {
            let _ = GlobalFree(Some(memory));
            return Err(error);
        }
    }
    Ok(())
}

/// The clipboard itself is the user's, so only the conversion is tried.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ends_are_turned_both_ways() {
        let units = to_units("one\ntwo é😀");
        assert_eq!(units.last(), Some(&0));
        assert_eq!(String::from_utf16_lossy(&units[..5]), "one\r\n");
        assert_eq!(from_units(&units), "one\ntwo é😀");
    }

    #[test]
    fn reading_stops_at_the_zero_and_tidies_old_line_ends() {
        let units: Vec<u16> = "a\rb\r\nc\0left over".encode_utf16().collect();
        assert_eq!(from_units(&units), "a\nb\nc");
        assert_eq!(from_units(&[]), "");
    }
}
