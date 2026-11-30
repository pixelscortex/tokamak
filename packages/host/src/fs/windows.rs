use std::{
    fs::{self, File, Metadata, OpenOptions},
    io,
    os::windows::{
        fs::{FileTypeExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};

use rquickjs::{Ctx, Exception, Object, TypedArray};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_FLAG_WRITE_THROUGH, FILE_WRITE_ATTRIBUTES, GetFileInformationByHandle,
};

use super::{
    errors::{FsError, Result},
    owned_bytes, path_bytes, time_ms,
};

pub(super) fn path_from_bytes(
    ctx: &Ctx<'_>,
    bytes: &TypedArray<'_, u8>,
) -> rquickjs::Result<PathBuf> {
    String::from_utf8(owned_bytes(ctx, bytes)?)
        .map(PathBuf::from)
        .map_err(|_| Exception::throw_type(ctx, "Expected a UTF-8 Windows path"))
}

pub(super) fn access(path: &Path, mode: u32) -> Result<()> {
    let info = fs::metadata(path)?;
    if mode & 2 != 0 && info.permissions().readonly() {
        return Err(FsError::new("EACCES", "Path is read-only"));
    }
    Ok(())
}

pub(super) fn chmod(path: &Path, mode: u32) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_readonly(mode & 0o200 == 0);
    fs::set_permissions(path, permissions)
}

pub(super) fn open(path: &Path, flags: &str, _mode: Option<u32>) -> Result<File> {
    let mut options = OpenOptions::new();
    let (read, write, append, create, truncate, exclusive, sync) = match flags {
        "r" => (true, false, false, false, false, false, false),
        "r+" => (true, true, false, false, false, false, false),
        "rs" | "sr" => (true, false, false, false, false, false, true),
        "rs+" | "sr+" => (true, true, false, false, false, false, true),
        "w" | "w+" => (flags.contains('+'), true, false, true, true, false, false),
        "wx" | "xw" | "wx+" | "xw+" => (flags.contains('+'), true, false, true, false, true, false),
        "a" | "a+" => (flags.contains('+'), false, true, true, false, false, false),
        "ax" | "xa" | "ax+" | "xa+" => (flags.contains('+'), false, true, true, false, true, false),
        "as" | "sa" | "as+" | "sa+" => (flags.contains('+'), false, true, true, false, false, true),
        _ => return Err(FsError::invalid("Invalid file open flags")),
    };
    Ok(options
        .read(read)
        .write(write)
        .append(append)
        .create(create)
        .truncate(truncate)
        .create_new(exclusive)
        .custom_flags(if sync {
            FILE_FLAG_WRITE_THROUGH
        } else {
            0
        })
        .open(path)?)
}

pub(super) fn mkdtemp(prefix: &Path) -> Result<Vec<u8>> {
    let name = prefix
        .file_name()
        .ok_or_else(|| FsError::invalid("Expected a temporary directory prefix"))?;
    let parent = prefix
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dir = tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(parent)?
        .keep();
    Ok(path_bytes(&dir))
}

pub(super) fn metadata_platform(result: &Object<'_>, info: &Metadata) -> rquickjs::Result<()> {
    let kind = if info.is_dir() {
        0o040000
    } else if info.is_symlink() {
        0o120000
    } else {
        0o100000
    };
    let permission = if info.permissions().readonly() {
        0o444
    } else {
        0o666
    };
    for key in ["dev", "ino", "uid", "gid", "rdev", "blksize", "blocks"] {
        result.set(key, 0)?;
    }
    result.set("mode", kind | permission)?;
    result.set("nlink", 1)?;
    result.set("size", info.len())?;
    result.set("atimeMs", time_ms(info.accessed()))?;
    result.set("mtimeMs", time_ms(info.modified()))?;
    result.set("ctimeMs", time_ms(info.modified()))?;
    Ok(())
}

pub(super) fn symlink(from: &Path, to: &Path) -> io::Result<()> {
    let target = to.with_file_name(from);
    if target.is_dir() {
        std::os::windows::fs::symlink_dir(from, to)
    } else {
        std::os::windows::fs::symlink_file(from, to)
    }
}

pub(super) fn copy_link(from: &Path, link: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(from)?.file_type().is_symlink_dir() {
        std::os::windows::fs::symlink_dir(link, to)
    } else {
        std::os::windows::fs::symlink_file(link, to)
    }
}

pub(super) fn identity(path: &Path, follow: bool) -> io::Result<(u64, u64)> {
    let flags = FILE_FLAG_BACKUP_SEMANTICS
        | if follow {
            0
        } else {
            FILE_FLAG_OPEN_REPARSE_POINT
        };
    let file = OpenOptions::new()
        .access_mode(0)
        .custom_flags(flags)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The open handle and output buffer remain valid through the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    ))
}

pub(super) fn open_for_times(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .open(path)
}
