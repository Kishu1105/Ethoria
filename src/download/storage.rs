//! On Windows a path may refer to a different file between two calls.
//! Keep one exclusive handle from CREATE_NEW through rename or cleanup.
use super::filename::validate;
use std::{
    fs::{File, OpenOptions},
    io::{self, BufWriter, Write},
    mem::{offset_of, size_of},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_DISPOSITION_INFO, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO,
    FileDispositionInfo, FileRenameInfo, SetFileInformationByHandle,
};

fn explain(err: io::Error, fallback: &'static str) -> &'static str {
    match err.kind() {
        io::ErrorKind::StorageFull => "Not enough disk space. Free space or choose another folder.",
        io::ErrorKind::PermissionDenied => "Permission denied. Choose a writable folder.",
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
            "Destination folder is unavailable."
        }
        _ if err.raw_os_error() == Some(32) => "The file is locked. Close it and retry.",
        _ => fallback,
    }
}

fn write_bytes(writer: &mut impl Write, bytes: &[u8]) -> Result<(), &'static str> {
    writer
        .write_all(bytes)
        .map_err(|e| explain(e, "Could not write to the destination."))
}

pub struct Partial {
    writer: BufWriter<File>,
    folder: PathBuf,
    published: bool,
}

impl Partial {
    pub fn create(folder: &Path, name: &str) -> Result<Self, &'static str> {
        validate(name)?;
        if !folder.is_absolute() {
            return Err("Select an absolute destination folder.");
        }
        let folder = folder
            .canonicalize()
            .map_err(|e| explain(e, "Cannot access the destination folder."))?;
        if !folder.is_dir() {
            return Err("Select a destination folder.");
        }
        for n in 0..10_000 {
            let partial = if n == 0 {
                format!("{name}.part")
            } else {
                format!("{name}.{n}.part")
            };
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .access_mode(FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | DELETE)
                .open(folder.join(partial));
            match file {
                Ok(file) => {
                    return Ok(Self {
                        writer: BufWriter::with_capacity(256 * 1024, file),
                        folder,
                        published: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(explain(e, "Cannot create a partial file here.")),
            }
        }
        Err("Too many partial files with this name.")
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<(), &'static str> {
        write_bytes(&mut self.writer, bytes)
    }

    pub fn finish_writes(&mut self, received: u64) -> Result<(), &'static str> {
        self.writer
            .flush()
            .and_then(|_| self.writer.get_ref().sync_all())
            .map_err(|e| explain(e, "Could not finish writing the file."))?;
        let size = self
            .writer
            .get_ref()
            .metadata()
            .map_err(|e| explain(e, "Unable to verify file length."))?
            .len();
        if size != received {
            return Err("Incomplete file on disk.");
        }
        Ok(())
    }

    pub fn publish(&mut self, name: &str) -> Result<String, &'static str> {
        validate(name)?;
        let (stem, suffix) = name
            .rfind('.')
            .filter(|&i| i > 0)
            .map_or((name, ""), |i| name.split_at(i));
        for n in 0..10_000 {
            let candidate = if n == 0 {
                name.to_owned()
            } else {
                format!("{stem} ({n}){suffix}")
            };
            match rename_exclusive(self.writer.get_ref(), &self.folder.join(&candidate)) {
                Ok(()) => {
                    self.published = true;
                    return Ok(candidate);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(explain(
                        e,
                        "Cannot finalize the file. Check the folder and retry.",
                    ));
                }
            }
        }
        Err("Too many files with this name. Choose another filename.")
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if !self.published {
            let info = FILE_DISPOSITION_INFO { DeleteFile: true };
            // SAFETY: the handle and correctly sized disposition remain live during the call.
            // If Windows refuses, leave the partial in place. Never delete by a guessed path.
            unsafe {
                SetFileInformationByHandle(
                    self.writer.get_ref().as_raw_handle(),
                    FileDispositionInfo,
                    (&raw const info).cast(),
                    size_of::<FILE_DISPOSITION_INFO>() as u32,
                );
            }
        }
    }
}

fn rename_exclusive(file: &File, to: &Path) -> io::Result<()> {
    let wide: Vec<u16> = to.as_os_str().encode_wide().collect();
    let bytes = wide.len() * size_of::<u16>();
    let length = size_of::<FILE_RENAME_INFO>() + bytes;
    // Zero initialization leaves ReplaceIfExists false. An existing target wins the race.
    let mut buffer = vec![0u64; length.div_ceil(size_of::<u64>())];
    let base = buffer.as_mut_ptr().cast::<u8>();
    // SAFETY: on x64 the u64 allocation covers the aligned header, trailing UTF-16
    // name and an extra zero. The OS copies the buffer synchronously.
    let ok = unsafe {
        (*base.cast::<FILE_RENAME_INFO>()).FileNameLength = bytes as u32;
        std::ptr::copy_nonoverlapping(
            wide.as_ptr(),
            base.add(offset_of!(FILE_RENAME_INFO, FileName)).cast(),
            wide.len(),
        );
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            base.cast(),
            length as u32,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FullDisk;
    impl Write for FullDisk {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from_raw_os_error(112))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn disk_full_error_and_partial_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let mut partial = Partial::create(dir.path(), "failure.bin").unwrap();
        partial.write(b"incomplete").unwrap();
        // Inject a full disk without filling a real volume. The same cleanup
        // path runs when write_all fails before publication.
        let result = write_bytes(&mut FullDisk, b"more");
        assert!(result.unwrap_err().contains("disk space"));
        drop(partial);
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }
}
