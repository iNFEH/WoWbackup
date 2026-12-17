//! Lists backup archives and restores their folders into a game installation.

use std::{
    cmp::Reverse,
    fs::{self, File, Metadata},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chrono::{Local, NaiveDateTime, TimeZone};
use tempfile::TempDir;
use thiserror::Error;
use zip::{ExtraField, ZipArchive, read::ZipFile, result::ZipError};

use crate::backup::{BACKUP_FOLDERS, GameVersion};

/// A recognized backup in the selected destination directory.
#[derive(Clone)]
pub(crate) struct Archive {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) version: Option<GameVersion>,
    pub(crate) size: u64,
    modified: Option<SystemTime>,
}

/// A failure to list, delete or restore a backup.
#[derive(Debug, Error)]
pub(crate) enum ArchiveError {
    #[error("Could not {operation} {path}: {source}")]
    Io {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("Could not read the backup ZIP: {0}")]
    Zip(#[from] ZipError),
    #[error("The ZIP contains an unsupported or unsafe path: {0}")]
    InvalidEntry(String),
    #[error("The ZIP has no WTF, Interface or Fonts folders to restore.")]
    Empty,
    #[error("This backup name does not identify a game version.")]
    UnknownVersion,
    #[error("Expected a regular {kind}, without a symlink or junction: {path}")]
    UnexpectedPath { kind: &'static str, path: PathBuf },
    #[error("Move the ZIP outside the folders being restored: {0}")]
    ArchiveInTarget(PathBuf),
    #[error(
        "The backup changed since it was listed. Refresh the list and try again: {0}"
    )]
    ArchiveChanged(PathBuf),
    #[error(
        "A restore is already running or was interrupted. Check {0} before trying again."
    )]
    RestoreLocked(PathBuf),
    #[error(
        "{source}. Automatic rollback failed: {rollback}. Original folders that could not be put back are in {originals}"
    )]
    Recovery {
        originals: PathBuf,
        #[source]
        source: io::Error,
        rollback: io::Error,
    },
}

/// Lists recognized ZIP files by game version and newest first within each group.
///
/// Older names have no known game version and sort in their own group.
///
/// # Errors
///
/// Returns [`ArchiveError`] if the destination cannot be read.
pub(crate) fn list_archives(root: &Path) -> Result<Vec<Archive>, ArchiveError> {
    let root = fs::canonicalize(root).map_err(|error| io_error("open", root, error))?;
    let entries =
        fs::read_dir(&root).map_err(|error| io_error("list", &root, error))?;
    let mut archives = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| io_error("list", &root, error))?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some((version, time, sequence)) = parse_archive_name(&name) else {
            continue;
        };
        let path = entry.path();
        let Some(metadata) = metadata_if_present(&path)? else {
            continue;
        };
        if metadata.is_file() && !is_link(&metadata) {
            let key = (
                version.map(GameVersion::archive_prefix),
                Reverse(time),
                Reverse(sequence),
            );
            archives.push((
                key,
                Archive {
                    path,
                    name,
                    version,
                    size: metadata.len(),
                    modified: metadata.modified().ok(),
                },
            ));
        }
    }
    archives.sort_unstable_by(|(left_key, left), (right_key, right)| {
        left_key
            .cmp(right_key)
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(archives.into_iter().map(|(_, archive)| archive).collect())
}

fn parse_archive_name(name: &str) -> Option<(Option<GameVersion>, NaiveDateTime, u64)> {
    let stem = name.strip_suffix(".zip")?;
    let (before_last_dash, after_last_dash) = stem.rsplit_once('-')?;
    // The final dash may precede a collision suffix rather than the time.
    let (stem, sequence) = if after_last_dash.bytes().all(|byte| byte.is_ascii_digit())
    {
        let suffix: u64 = after_last_dash.parse().ok()?;
        if suffix < 2 {
            return None;
        }
        (before_last_dash, suffix)
    } else {
        (stem, 1)
    };
    let (prefix, date) = stem.split_at_checked(stem.len().checked_sub(17)?)?;
    let prefix = prefix.strip_suffix('-')?;
    let time = NaiveDateTime::parse_from_str(date, "%Y-%m-%d_%H%M%S").ok()?;
    if time.format("%Y-%m-%d_%H%M%S").to_string() != date {
        return None;
    }
    let version = if prefix == "WoW-Backup" {
        None
    } else {
        Some(
            GameVersion::ALL
                .into_iter()
                .find(|version| version.archive_prefix() == prefix)?,
        )
    };
    Some((version, time, sequence))
}

impl Archive {
    /// Permanently removes this archive if it is still a regular file.
    ///
    /// # Errors
    ///
    /// Returns [`ArchiveError`] if the archive is missing or cannot be deleted.
    pub(crate) fn delete(&self) -> Result<(), ArchiveError> {
        self.check_current_file()?;
        fs::remove_file(&self.path)
            .map_err(|error| io_error("delete", &self.path, error))
    }

    fn check_current_file(&self) -> Result<(), ArchiveError> {
        let metadata = match metadata_if_present(&self.path)? {
            Some(metadata) if metadata.is_file() && !is_link(&metadata) => metadata,
            _ => {
                return Err(ArchiveError::UnexpectedPath {
                    kind: "file",
                    path: self.path.clone(),
                });
            }
        };
        if metadata.len() != self.size || metadata.modified().ok() != self.modified {
            return Err(ArchiveError::ArchiveChanged(self.path.clone()));
        }
        Ok(())
    }
}

/// A validated ZIP extracted beside the live folders, ready for confirmation.
pub(crate) struct PreparedRestore {
    pub(crate) target: PathBuf,
    pub(crate) folders: Vec<&'static str>,
    staging: TempDir,
}

/// The outcome of installing restored folders.
pub(crate) struct RestoredBackup {
    pub(crate) target: PathBuf,
    /// The workspace left behind if cleanup could not remove its contents.
    pub(crate) cleanup_needed: Option<PathBuf>,
}

impl PreparedRestore {
    /// Extracts the archive without changing any of the live backup folders.
    ///
    /// # Errors
    ///
    /// Returns [`ArchiveError`] if the archive or destination is invalid or if
    /// extraction fails.
    pub(crate) fn prepare(
        archive: &Archive,
        wow_root: &Path,
    ) -> Result<Self, ArchiveError> {
        let version = archive.version.ok_or(ArchiveError::UnknownVersion)?;
        let root = fs::canonicalize(wow_root)
            .map_err(|error| io_error("open", wow_root, error))?;
        let target = root.join(version.folder());
        require_directory(&target, false)?;
        archive.check_current_file()?;
        let file = File::open(&archive.path)
            .map_err(|error| io_error("open", &archive.path, error))?;
        let mut zip = ZipArchive::new(file)?;
        let staging = tempfile::Builder::new()
            .prefix(".wow-restore-")
            .tempdir_in(&target)
            .map_err(|error| io_error("prepare a restore in", &target, error))?;
        let incoming = staging.path().join("incoming");
        create_directory(&incoming)?;
        let folders = extract_archive(&mut zip, &incoming)?;
        for folder in &folders {
            let live = target.join(folder);
            if require_directory(&live, true)? {
                let resolved = fs::canonicalize(&live)
                    .map_err(|error| io_error("resolve", &live, error))?;
                if archive.path.starts_with(resolved) {
                    return Err(ArchiveError::ArchiveInTarget(archive.path.clone()));
                }
            }
        }
        Ok(Self {
            target,
            folders,
            staging,
        })
    }

    /// Replaces the archived folders, rolling back if any move fails.
    ///
    /// # Errors
    ///
    /// Returns [`ArchiveError`] if the destination changed or replacement fails.
    /// If rollback also fails, the error identifies the saved originals.
    pub(crate) fn install(self) -> Result<RestoredBackup, ArchiveError> {
        self.install_with(|source, destination| fs::rename(source, destination))
    }

    fn install_with(
        self,
        mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
    ) -> Result<RestoredBackup, ArchiveError> {
        require_directory(&self.target, false)?;
        let _lock = RestoreLock::acquire(&self.target)?;
        require_directory(self.staging.path(), false)?;
        require_directory(&self.staging.path().join("incoming"), false)?;
        let mut moves = Vec::new();
        for folder in self.folders {
            moves.push(FolderMove {
                name: folder,
                exists: require_directory(&self.target.join(folder), true)?,
                saved: false,
                installed: false,
            });
        }
        create_directory(&self.staging.path().join("originals"))?;
        // Once the first live folder moves, a dropped guard must not delete it.
        let workspace = self.staging.keep();
        let result = replace_folders(&self.target, &workspace, &mut moves, &mut rename);
        if let Err(source) = result {
            if let Err(rollback) =
                rollback_folders(&self.target, &workspace, &moves, &mut rename)
            {
                return Err(ArchiveError::Recovery {
                    originals: workspace.join("originals"),
                    source,
                    rollback,
                });
            }
            let _ = fs::remove_dir_all(&workspace);
            return Err(io_error("restore folders in", &self.target, source));
        }
        let cleanup_needed = fs::remove_dir_all(&workspace).err().map(|_| workspace);
        Ok(RestoredBackup {
            target: self.target,
            cleanup_needed,
        })
    }
}

fn extract_archive(
    zip: &mut ZipArchive<File>,
    incoming: &Path,
) -> Result<Vec<&'static str>, ArchiveError> {
    let mut folders = Vec::new();
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        let (folder, relative) = restore_path(&entry)?;
        if !folders.contains(&folder) {
            folders.push(folder);
        }
        let destination = incoming.join(relative);
        if entry.is_dir() {
            create_directory(&destination)?;
        } else {
            extract_file(&mut entry, &destination)?;
        }
    }
    if folders.is_empty() {
        return Err(ArchiveError::Empty);
    }
    folders.sort_unstable_by_key(|folder| {
        BACKUP_FOLDERS.iter().position(|name| name == folder)
    });
    Ok(folders)
}

fn restore_path(
    entry: &ZipFile<'_, File>,
) -> Result<(&'static str, PathBuf), ArchiveError> {
    let name = entry.name();
    let invalid = || ArchiveError::InvalidEntry(name.into());
    if entry.is_symlink() || entry.enclosed_name().is_none() {
        return Err(invalid());
    }
    let path = name.strip_suffix('/').unwrap_or(name);
    let mut parts = path.split('/');
    let root = parts.next().ok_or_else(invalid)?;
    let folder = BACKUP_FOLDERS
        .into_iter()
        .find(|folder| *folder == root)
        .ok_or_else(invalid)?;
    if !entry.is_dir() && !path.contains('/') {
        return Err(invalid());
    }
    let mut relative = PathBuf::from(folder);
    for part in parts {
        if !valid_component(part) {
            return Err(invalid());
        }
        relative.push(part);
    }
    Ok((folder, relative))
}

fn valid_component(part: &str) -> bool {
    if part.is_empty() || matches!(part, "." | "..") || part.contains(['\\', '\0']) {
        return false;
    }
    #[cfg(windows)]
    {
        let base = part
            .split('.')
            .next()
            .unwrap_or(part)
            .trim_end()
            .to_ascii_uppercase();
        let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (base.starts_with("COM") || base.starts_with("LPT"))
                && matches!(
                    &base[3..],
                    "1" | "2"
                        | "3"
                        | "4"
                        | "5"
                        | "6"
                        | "7"
                        | "8"
                        | "9"
                        | "¹"
                        | "²"
                        | "³"
                );
        if reserved
            || part.ends_with(['.', ' '])
            || part.contains(['<', '>', ':', '"', '|', '?', '*'])
            || part.bytes().any(|byte| byte < 32)
        {
            return false;
        }
    }
    true
}

fn extract_file(
    entry: &mut ZipFile<'_, File>,
    destination: &Path,
) -> Result<(), ArchiveError> {
    create_directory(destination.parent().expect("staged file has a parent"))?;
    let mut output = File::create_new(destination)
        .map_err(|error| io_error("create", destination, error))?;
    io::copy(entry, &mut output)
        .map_err(|error| io_error("extract", destination, error))?;
    let timestamp = entry
        .extra_data_fields()
        .find_map(|field| match field {
            ExtraField::ExtendedTimestamp(time) => time.mod_time(),
            _ => None,
        })
        .map(|time| {
            let seconds = i32::from_le_bytes(time.to_le_bytes());
            let duration = Duration::from_secs(u64::from(seconds.unsigned_abs()));
            if seconds < 0 {
                UNIX_EPOCH - duration
            } else {
                UNIX_EPOCH + duration
            }
        })
        .or_else(|| {
            let local = NaiveDateTime::try_from(entry.last_modified()?).ok()?;
            Local.from_local_datetime(&local).earliest().map(Into::into)
        });
    if let Some(timestamp) = timestamp {
        output
            .set_modified(timestamp)
            .map_err(|error| io_error("set the timestamp on", destination, error))?;
    }
    Ok(())
}

struct FolderMove {
    name: &'static str,
    exists: bool,
    saved: bool,
    installed: bool,
}

struct RestoreLock(PathBuf);

impl RestoreLock {
    fn acquire(target: &Path) -> Result<Self, ArchiveError> {
        let path = target.join(".wow-restore-lock");
        match fs::create_dir(&path) {
            Ok(()) => Ok(Self(path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                Err(ArchiveError::RestoreLocked(path))
            }
            Err(error) => Err(io_error("lock", &path, error)),
        }
    }
}

impl Drop for RestoreLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

fn replace_folders(
    target: &Path,
    workspace: &Path,
    moves: &mut [FolderMove],
    rename: &mut impl FnMut(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    for folder in moves {
        let live = target.join(folder.name);
        if folder.exists {
            rename(&live, &workspace.join("originals").join(folder.name))?;
            folder.saved = true;
        }
        rename(&workspace.join("incoming").join(folder.name), &live)?;
        folder.installed = true;
    }
    Ok(())
}

fn rollback_folders(
    target: &Path,
    workspace: &Path,
    moves: &[FolderMove],
    rename: &mut impl FnMut(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let mut result = Ok(());
    for folder in moves.iter().rev() {
        let live = target.join(folder.name);
        let rollback = (|| {
            if folder.installed {
                rename(&live, &workspace.join("incoming").join(folder.name))?;
            }
            if folder.saved {
                rename(&workspace.join("originals").join(folder.name), &live)?;
            }
            Ok(())
        })();
        result = result.and(rollback);
    }
    result
}

fn create_directory(path: &Path) -> Result<(), ArchiveError> {
    fs::create_dir_all(path).map_err(|error| io_error("create", path, error))
}

fn require_directory(path: &Path, allow_missing: bool) -> Result<bool, ArchiveError> {
    match metadata_if_present(path)? {
        Some(metadata) if metadata.is_dir() && !is_link(&metadata) => Ok(true),
        None if allow_missing => Ok(false),
        _ => Err(ArchiveError::UnexpectedPath {
            kind: "folder",
            path: path.into(),
        }),
    }
}

fn metadata_if_present(path: &Path) -> Result<Option<Metadata>, ArchiveError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error("inspect", path, error)),
    }
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

fn io_error(operation: &'static str, path: &Path, source: io::Error) -> ArchiveError {
    ArchiveError::Io {
        operation,
        path: path.into(),
        source,
    }
}

#[cfg(test)]
mod tests;
