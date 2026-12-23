//! Windows shell calls run off the UI thread, including the native picker.
use std::{
    ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, process::Command, ptr, sync::mpsc,
    thread,
};
use windows_sys::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_Downloads, FOLDERID_LocalAppData, SHGetKnownFolderPath},
};

pub enum Action {
    Lookup,
    Browse(Option<PathBuf>),
    Explore(PathBuf),
}

pub type Reply = Result<Option<PathBuf>, &'static str>;
pub type Pending = mpsc::Receiver<Reply>;

pub fn run(action: Action, wake: impl FnOnce() + Send + 'static) -> Result<Pending, &'static str> {
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("ethoria-folders".into())
        .spawn(move || {
            let response = match action {
                Action::Lookup => downloads()
                    .filter(|p| p.is_dir())
                    .map(Some)
                    .ok_or("Choose a destination with Browse."),
                Action::Browse(initial) => {
                    let mut dialog = rfd::FileDialog::new().set_title("Choose download folder");
                    if let Some(folder) = initial {
                        dialog = dialog.set_directory(folder);
                    }
                    let path = dialog.pick_folder();
                    if path
                        .as_ref()
                        .is_some_and(|p| !p.is_dir() || !p.is_absolute())
                    {
                        Err("Select an available folder.")
                    } else {
                        Ok(path)
                    }
                }
                Action::Explore(path) => explore(path),
            };
            let _ = tx.send(response);
            wake();
        })
        .map_err(|_| "Could not start the Windows folder helper.")?;
    Ok(rx)
}

pub fn data_dir() -> Option<PathBuf> {
    known(&FOLDERID_LocalAppData).map(|p| p.join("Ethoria"))
}
fn downloads() -> Option<PathBuf> {
    known(&FOLDERID_Downloads)
}
fn known(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    let mut raw = ptr::null_mut();
    // SAFETY: SHGetKnownFolderPath returns a COM-allocated, NUL-terminated UTF-16
    // string on success. Copy it into an OsString and release the allocation once.
    unsafe {
        let hr = SHGetKnownFolderPath(id, 0, ptr::null_mut(), &mut raw);
        if raw.is_null() {
            return None;
        }
        let path = (hr >= 0).then(|| {
            let mut len = 0;
            while *raw.add(len) != 0 {
                len += 1;
            }
            PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(raw, len)))
        });
        CoTaskMemFree(raw.cast());
        path
    }
}

fn explore(folder: PathBuf) -> Reply {
    if !folder.is_absolute() || !folder.is_dir() {
        return Err("The containing folder is unavailable.");
    }
    let root = std::env::var_os("SystemRoot").ok_or("Cannot locate Windows Explorer.")?;
    // Supply only the directory, never the downloaded filename or a shell command.
    Command::new(PathBuf::from(root).join("explorer.exe"))
        .arg(folder)
        .spawn()
        .map(|_| None)
        .map_err(|_| "Could not open the containing folder.")
}
