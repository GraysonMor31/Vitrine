//! Windows' own file and folder pickers. They run their own message loop, so
//! call these with no app state borrowed.

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_NODEREFERENCELINKS, FOS_PICKFOLDERS,
    SIGDN_FILESYSPATH,
};

#[derive(Clone, Copy)]
pub enum Pick {
    Folder,
    /// A program, shortcut or any other file.
    File,
    Picture,
}

fn show(owner: HWND, pick: Pick, title: PCWSTR) -> Result<String> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM;
        match pick {
            Pick::Folder => options |= FOS_PICKFOLDERS,
            // A shortcut is pinned as itself, with its own name and arguments.
            Pick::File => options |= FOS_NODEREFERENCELINKS,
            Pick::Picture => dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: w!("Pictures"),
                pszSpec: w!("*.jpg;*.jpeg;*.png;*.bmp;*.gif;*.webp;*.heic"),
            }])?,
        }
        dialog.SetOptions(options)?;
        dialog.SetTitle(title)?;
        dialog.Show(Some(owner))?;
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let copy = path.to_string().unwrap_or_default();
        CoTaskMemFree(Some(path.0 as *const _));
        Ok(copy)
    }
}

/// The chosen path, or `None` if the picker was closed or could not open.
pub fn pick(owner: HWND, pick: Pick, title: PCWSTR) -> Option<String> {
    show(owner, pick, title).ok().filter(|path| !path.is_empty())
}
