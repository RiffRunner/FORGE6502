//! MMC3 projects can be placed directly in a user-selected, empty folder.
//! In a populated folder, let the user name a new directory instead.
use super::{R, Window};
use std::{fs, path::PathBuf};
use windows::{
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
        },
        UI::Shell::{
            FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_NOTESTFILECREATE,
            FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog,
            FileSaveDialog, IFileDialog, IShellItem, SIGDN_FILESYSPATH,
        },
    },
    core::{HSTRING, w},
};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: created only after CoInitializeEx returned S_OK or S_FALSE,
        // local to the UI thread and dropped after the two shell dialogs.
        unsafe { CoUninitialize() }
    }
}

fn selection(dialog: &IFileDialog, owner: HWND) -> R<Option<(IShellItem, PathBuf)>> {
    // SAFETY: Show is modal. The window and COM apartment remain alive.
    // A successful SIGDN_FILESYSPATH returns a task-allocated UTF-16 string.
    // Copy before freeing, even when decoding fails.
    unsafe {
        if let Err(e) = dialog.Show(owner) {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(None);
            }
            return Err(e.into());
        }
        let item = dialog.GetResult()?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = String::from_utf16(raw.as_wide());
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(Some((item, PathBuf::from(path?))))
    }
}

impl Window {
    pub fn mmc3_folder(&self) -> R<Option<PathBuf>> {
        let owner = HWND(self.handle as isize);
        let flags = FOS_FORCEFILESYSTEM | FOS_DONTADDTORECENT | FOS_NOCHANGEDIR | FOS_PATHMUSTEXIST;
        // SAFETY: these interfaces are obtained and released in one UI-thread
        // apartment. The shell receives live, nul-terminated strings and no
        // Rust callbacks. Neither dialog creates files on the user's behalf.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
            let _apartment = Apartment;
            let picker: IFileDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            picker.SetOptions(picker.GetOptions()? | flags | FOS_PICKFOLDERS)?;
            picker.SetTitle(w!("MMC3 Starter - Select or create a project folder"))?;
            picker.SetOkButtonLabel(w!("Choose folder"))?;
            let Some((folder, path)) = selection(&picker, owner)? else {
                return Ok(None);
            };
            if fs::read_dir(&path)?.next().transpose()?.is_none() {
                return Ok(Some(path));
            }
            let name: IFileDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            name.SetOptions(
                (name.GetOptions()? | flags | FOS_NOTESTFILECREATE) & !FOS_OVERWRITEPROMPT,
            )?;
            name.SetFolder(&folder)?;
            name.SetTitle(w!(
                "MMC3 Starter - This folder has files. Name a new subfolder."
            ))?;
            name.SetFileNameLabel(w!("New folder name"))?;
            name.SetOkButtonLabel(w!("Create project"))?;
            let mut suggestion = "My MMC3 Game".to_owned();
            let mut next = 2_u64;
            while path.join(&suggestion).try_exists()? {
                suggestion = format!("My MMC3 Game {next}");
                next += 1;
            }
            name.SetFileName(&HSTRING::from(suggestion))?;
            let Some((_, target)) = selection(&name, owner)? else {
                return Ok(None);
            };
            if target.try_exists()? {
                return Err("That name is already taken. Choose a new name for the game.".into());
            }
            Ok(Some(target))
        }
    }
}
