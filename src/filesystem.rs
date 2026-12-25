//! Reads directory listings independently of the interface.

use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

pub(crate) struct Directory {
    pub(crate) path: PathBuf,
    pub(crate) entries: Vec<Entry>,
}

pub(crate) struct Entry {
    pub(crate) path: PathBuf,
    pub(crate) name: OsString,
    pub(crate) kind: EntryKind,
}

pub(crate) enum EntryKind {
    Folder,
    File,
    Unavailable(io::Error),
}

pub(crate) fn read_directory(
    path: &Path,
    is_cancelled: impl Fn() -> bool,
) -> io::Result<Directory> {
    let path = path.canonicalize()?;
    let mut entries = Vec::new();

    for entry in fs::read_dir(&path)? {
        if is_cancelled() {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let entry = entry?;
        let entry_path = entry.path();
        let file_type = entry.file_type().and_then(|kind| {
            if kind.is_symlink() {
                fs::metadata(&entry_path).map(|metadata| metadata.file_type())
            } else {
                Ok(kind)
            }
        });
        let kind = match file_type {
            Ok(kind) if kind.is_dir() => EntryKind::Folder,
            Ok(kind) if kind.is_file() => EntryKind::File,
            Ok(_) => continue,
            Err(error) => EntryKind::Unavailable(error),
        };
        entries.push(Entry {
            path: entry_path,
            name: entry.file_name(),
            kind,
        });
    }

    entries.sort_unstable_by(|left, right| {
        let left_is_folder = matches!(left.kind, EntryKind::Folder);
        let right_is_folder = matches!(right.kind, EntryKind::Folder);
        right_is_folder
            .cmp(&left_is_folder)
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(Directory { path, entries })
}
