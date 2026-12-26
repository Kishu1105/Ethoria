//! On Windows a path may refer to a different file between two calls.
//! Keep one exclusive handle from CREATE_NEW through rename or cleanup.
use super::filename::validate;
use std::{
    fs::{File, OpenOptions},
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    mem::{offset_of, size_of},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
    FILE_RENAME_INFO, FileDispositionInfo, FileRenameInfo, GetFileInformationByHandle,
    SetFileInformationByHandle,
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

const BUFFER: usize = 256 * 1024;
const UNAVAILABLE: &str = "Saved file missing, moved or modified. Choose Restart to start over.";

fn identity(file: &File) -> Result<(u32, u32, u32), &'static str> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file remains open for the call and info is a complete writable structure.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return Err(UNAVAILABLE);
    }
    checked_identity(&info)
}

fn checked_identity(info: &BY_HANDLE_FILE_INFORMATION) -> Result<(u32, u32, u32), &'static str> {
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || info.nNumberOfLinks != 1 {
        return Err(UNAVAILABLE);
    }
    Ok((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Stamp {
    path: PathBuf,
    identity: (u32, u32, u32),
    pub(super) digest: [u8; 32],
    // Older, manually paused receipts require exact lengths.
    #[serde(default)]
    pub(super) allow_tail: bool,
}

impl Stamp {
    fn open_exclusive(&self) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&self.path)
    }

    // Probe access without creating, truncating or deleting anything. A sharing
    // violation or permission change can be temporary even on a mounted drive.
    pub(super) fn blocked(&self, folder: &Path, published: Option<&str>) -> bool {
        let Ok(dir) = folder.canonicalize() else {
            return true;
        };
        if !dir.is_dir() || self.path.parent() != Some(dir.as_path()) {
            return true;
        }
        let denied = |e: io::Error| {
            e.kind() == io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(32 | 33))
        };
        match self.open_exclusive() {
            Ok(_) => false,
            Err(e) if e.kind() == io::ErrorKind::NotFound => published
                .filter(|name| validate(name).is_ok())
                .is_some_and(|name| {
                    OpenOptions::new()
                        .read(true)
                        .share_mode(0)
                        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                        .open(dir.join(name))
                        .is_err_and(denied)
                }),
            Err(e) => denied(e),
        }
    }

    // Read exactly the committed prefix, never hash a speculative tail into it.
    fn verify_prefix(
        &self,
        file: &mut File,
        bytes: u64,
        allow_tail: bool,
    ) -> Result<ring::digest::Context, &'static str> {
        let len = file.metadata().map_err(|_| UNAVAILABLE)?.len();
        if identity(file)? != self.identity || len < bytes || (len != bytes && !allow_tail) {
            return Err(UNAVAILABLE);
        }
        let mut digest = hasher();
        let mut buf = vec![0; 64 * 1024];
        let mut remaining = bytes;
        while remaining != 0 {
            let n = remaining.min(buf.len() as u64) as usize;
            file.read_exact(&mut buf[..n]).map_err(|_| UNAVAILABLE)?;
            digest.update(&buf[..n]);
            remaining -= n as u64;
        }
        if digest.clone().finish().as_ref() != self.digest {
            return Err(UNAVAILABLE);
        }
        Ok(digest)
    }
    // Startup inspection is read-only. A publication receipt may point to
    // either the original partial or the recorded final name after a crash.
    pub(super) fn inspect(&self, folder: &Path, final_name: Option<&str>, bytes: u64) -> bool {
        let Ok(dir) = folder.canonicalize() else {
            return false;
        };
        if self.path.parent() != Some(dir.as_path()) {
            return false;
        }
        let path = match final_name {
            Some(name) if validate(name).is_ok() => dir.join(name),
            Some(_) => return false,
            None => self.path.clone(),
        };
        OpenOptions::new()
            .read(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .is_ok_and(|mut f| {
                self.verify_prefix(&mut f, bytes, final_name.is_none() && self.allow_tail)
                    .is_ok()
            })
    }
    pub fn available(&self, folder: &Path, bytes: u64) -> bool {
        if folder.canonicalize().ok().as_deref() != self.path.parent() {
            return false;
        }
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&self.path)
            .is_ok_and(|f| {
                identity(&f) == Ok(self.identity) && f.metadata().is_ok_and(|m| m.len() == bytes)
            })
    }
}
// Best effort only. Other writers may consume space after the check, so
// write, flush and publication errors remain authoritative.
pub fn check_space(folder: &Path, bytes: Option<u64>) -> Result<(), &'static str> {
    let Some(required) = bytes else { return Ok(()) };
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut available = 0;
    // SAFETY: the path is terminated, available is writable, other outputs optional.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok != 0 && required > available {
        return Err("Not enough disk space. Free space or choose another folder.");
    }
    Ok(())
}
fn hasher() -> ring::digest::Context {
    ring::digest::Context::new(&ring::digest::SHA256)
}
pub struct Partial {
    digest: ring::digest::Context,
    parked_digest: Option<ring::digest::Context>,
    preserve: bool,
    writer: BufWriter<File>,
    folder: PathBuf,
    path: PathBuf,
    finalized: bool,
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
            let path = folder.join(partial);
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .access_mode(FILE_GENERIC_WRITE | FILE_GENERIC_READ | FILE_READ_ATTRIBUTES | DELETE)
                .open(&path);
            match file {
                Ok(file) => {
                    return Ok(Self {
                        digest: hasher(),
                        parked_digest: None,
                        preserve: false,
                        writer: BufWriter::with_capacity(BUFFER, file),
                        path,
                        folder,
                        finalized: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(explain(e, "Cannot create a partial file here.")),
            }
        }
        Err("Too many partial files with this name.")
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<(), &'static str> {
        write_bytes(&mut self.writer, bytes)?;
        self.digest.update(bytes);
        Ok(())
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

    // The original handle stays exclusive while paused. No reopening for
    // writing, and no 256 KiB buffer retained for each inactive record.
    fn rebuffer(&mut self, capacity: usize) -> Result<(), &'static str> {
        let copy = self.writer.get_ref().try_clone().map_err(|_| UNAVAILABLE)?;
        let old = std::mem::replace(&mut self.writer, BufWriter::with_capacity(capacity, copy));
        // Callers have either synced all bytes or explicitly requested rollback.
        drop(old.into_parts());
        Ok(())
    }

    pub fn checkpoint(&mut self, folder: &Path, offset: u64) -> Result<Stamp, &'static str> {
        self.verify(folder, offset)?;
        let stamp = Stamp {
            allow_tail: false,
            path: self.path.clone(),
            identity: identity(self.writer.get_ref())?,
            digest: self
                .digest
                .clone()
                .finish()
                .as_ref()
                .try_into()
                .map_err(|_| UNAVAILABLE)?,
        };
        self.preserve = true;
        Ok(stamp)
    }
    // An authenticated receipt is still only a claim. Open without following a
    // substituted link, then verify the exact object and content before mutation.
    pub fn reopen(folder: &Path, stamp: &Stamp, offset: u64) -> Result<Self, &'static str> {
        let folder = folder.canonicalize().map_err(|_| UNAVAILABLE)?;
        let path = &stamp.path;
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or(UNAVAILABLE)?;
        if path.parent() != Some(folder.as_path())
            || !name.ends_with(".part")
            || name.contains(':')
            || !folder.is_dir()
        {
            return Err(UNAVAILABLE);
        }
        let mut file = stamp.open_exclusive().map_err(|_| UNAVAILABLE)?;
        let digest = stamp.verify_prefix(&mut file, offset, stamp.allow_tail)?;
        // Only the verified original handle can be shortened. A failed hash,
        // substituted link, different file ID or short file never reaches here.
        if file.metadata().map_err(|_| UNAVAILABLE)?.len() != offset {
            file.set_len(offset)
                .and_then(|_| file.sync_all())
                .map_err(|_| UNAVAILABLE)?;
        }
        let item = Self {
            writer: BufWriter::with_capacity(0, file),
            folder,
            path: path.clone(),
            finalized: false,
            preserve: true,
            parked_digest: Some(digest.clone()),
            digest,
        };
        item.verify(&item.folder, offset)?;
        Ok(item)
    }

    pub fn remember_digest(&mut self) {
        self.parked_digest = Some(self.digest.clone());
    }
    pub fn park(&mut self, bytes: u64) -> Result<(), &'static str> {
        self.finish_writes(bytes)?;
        self.parked_digest = Some(self.digest.clone());
        self.rebuffer(0)
    }

    pub fn rollback(&mut self, offset: u64) -> Result<(), &'static str> {
        self.rebuffer(0)?;
        if let Some(old) = &self.parked_digest {
            self.digest = old.clone();
        }
        let file = self.writer.get_mut();
        if file.metadata().map_err(|_| UNAVAILABLE)?.len() < offset {
            return Err(UNAVAILABLE);
        }
        file.set_len(offset)
            .and_then(|_| file.seek(SeekFrom::Start(offset)))
            .map_err(|_| UNAVAILABLE)?;
        self.finish_writes(offset)
    }

    pub fn verify(&self, requested: &Path, offset: u64) -> Result<u64, &'static str> {
        if requested.canonicalize().map_err(|_| UNAVAILABLE)? != self.folder {
            return Err(UNAVAILABLE);
        }
        // Metadata-only access is compatible with the existing exclusive writer.
        // OPEN_REPARSE_POINT inspects any substituted link instead of following it.
        let probe = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&self.path)
            .map_err(|_| UNAVAILABLE)?;
        let original = self.writer.get_ref();
        let actual = original.metadata().map_err(|_| UNAVAILABLE)?.len();
        if identity(original)? != identity(&probe)? || actual != offset {
            return Err(UNAVAILABLE);
        }
        Ok(actual)
    }

    pub fn resume_writes(&mut self, requested: &Path, offset: u64) -> Result<(), &'static str> {
        self.verify(requested, offset)?;
        if self
            .writer
            .get_mut()
            .stream_position()
            .map_err(|_| UNAVAILABLE)?
            != offset
        {
            return Err(UNAVAILABLE);
        }
        self.rebuffer(BUFFER)
    }

    pub fn discard(mut self) -> Result<(), &'static str> {
        self.mark_for_deletion()?;
        self.finalized = true;
        Ok(())
    }
    fn mark_for_deletion(&self) -> Result<(), &'static str> {
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: both the exclusive handle and disposition remain live for the call.
        let ok = unsafe {
            SetFileInformationByHandle(
                self.writer.get_ref().as_raw_handle(),
                FileDispositionInfo,
                (&raw const info).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok == 0 {
            Err("Windows could not remove the partial file.")
        } else {
            Ok(())
        }
    }

    pub fn publish(&mut self, name: &str) -> Result<String, &'static str> {
        validate(name)?;
        for n in 0..10_000 {
            let candidate = candidate(name, n);
            if self.try_publish(&candidate)? {
                return Ok(candidate);
            }
        }
        Err("Too many files with this name. Choose another filename.")
    }
    pub fn try_publish(&mut self, candidate: &str) -> Result<bool, &'static str> {
        validate(candidate)?;
        match rename_exclusive(self.writer.get_ref(), &self.folder.join(candidate)) {
            Ok(()) => {
                self.finalized = true;
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(explain(
                e,
                "Cannot finalize the file. Check the folder and retry.",
            )),
        }
    }
}

pub fn candidate(name: &str, n: usize) -> String {
    if n == 0 {
        return name.to_owned();
    }
    let (stem, suffix) = name
        .rfind('.')
        .filter(|&i| i > 0)
        .map_or((name, ""), |i| name.split_at(i));
    format!("{stem} ({n}){suffix}")
}

// The Warp model keeps the exclusive handle but never uses sequential
// buffering, prefix truncation, automatic deletion or publication.
#[cfg(test)]
impl Partial {
    pub(super) fn positional(
        folder: &Path,
        name: &str,
        total: u64,
    ) -> Result<(Self, Stamp), &'static str> {
        validate(name)?;
        if !folder.is_absolute() || !folder.is_dir() {
            return Err(UNAVAILABLE);
        }
        check_space(folder, Some(total))?;
        let mut partial = Self::create(folder, name)?;
        partial.preserve = true;
        partial.rebuffer(0)?;
        let stamp = partial.checkpoint(folder, 0)?;
        Ok((partial, stamp))
    }

    pub(super) fn checked_handle(&mut self, stamp: &Stamp) -> io::Result<&File> {
        let file = self.writer.get_ref();
        if self.path != stamp.path
            || identity(file) != Ok(stamp.identity)
            || self.verify(&self.folder, file.metadata()?.len()).is_err()
        {
            return Err(io::Error::other(UNAVAILABLE));
        }
        Ok(file)
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if !self.finalized && !self.preserve {
            // Never remove a file by path, even if handle-based cleanup fails.
            let _ = self.mark_for_deletion();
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

    #[test]
    fn reject_reparse_and_multiple_links_before_using_a_file_id() {
        let mut info = BY_HANDLE_FILE_INFORMATION {
            nNumberOfLinks: 1,
            ..Default::default()
        };
        assert!(checked_identity(&info).is_ok());
        info.nNumberOfLinks = 2;
        assert!(checked_identity(&info).is_err());
        info.nNumberOfLinks = 1;
        info.dwFileAttributes = FILE_ATTRIBUTE_REPARSE_POINT;
        assert!(checked_identity(&info).is_err());
    }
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
    fn resume_checks_missing_replaced_modified_and_wrong_destination() {
        let dir = tempfile::tempdir().unwrap();
        let mut partial = Partial::create(dir.path(), "safe.zip").unwrap();
        partial.write(b"kept").unwrap();
        partial.park(4).unwrap();
        let path = partial.path.clone();
        assert_eq!(partial.verify(dir.path(), 4), Ok(4));
        // The OS prevents renaming the exclusively held file. Substitute
        // the recorded lookup path to exercise the same failure branches.
        partial.path = dir.path().join("missing.part");
        assert!(partial.verify(dir.path(), 4).is_err());
        std::fs::write(&partial.path, b"also").unwrap();
        assert!(partial.verify(dir.path(), 4).is_err());
        partial.path = path;
        assert!(partial.verify(dir.path().parent().unwrap(), 4).is_err());
        partial.writer.get_ref().set_len(3).unwrap();
        assert!(partial.verify(dir.path(), 4).is_err());
        drop(partial);
        assert_eq!(
            std::fs::read(dir.path().join("missing.part")).unwrap(),
            b"also"
        );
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
