//! Plans and creates World of Warcraft ZIP backups.

use std::{
    fs::{self, File},
    io::{self, BufWriter},
    path::{Component, Path, PathBuf},
};

use chrono::{Local, NaiveDateTime};
use tempfile::NamedTempFile;
use thiserror::Error;
use walkdir::WalkDir;
use zip::{
    CompressionMethod, DateTime, ZipWriter,
    result::ZipError,
    write::{FullFileOptions, SimpleFileOptions},
};

/// The only top-level folders that a backup or restore can operate on.
pub(crate) const BACKUP_FOLDERS: [&str; 3] = ["WTF", "Interface", "Fonts"];
const EXCLUDED_EXTENSIONS: [&str; 5] = ["bak", "old", "slug", "slugo", "md5"];

/// A supported game version with its own installation subfolder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum GameVersion {
    #[default]
    Retail,
    Forever,
    Classic,
    ClassicEra,
    Anniversary,
}

impl GameVersion {
    /// The supported versions in the order shown in the selector.
    pub(crate) const ALL: [Self; 5] = [
        Self::Retail,
        Self::Forever,
        Self::Classic,
        Self::ClassicEra,
        Self::Anniversary,
    ];

    /// Returns the short name used in the selector and in saved settings.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Retail => "Retail",
            Self::Forever => "Forever",
            Self::Classic => "Classic",
            Self::ClassicEra => "Classic Era",
            Self::Anniversary => "Anniversary",
        }
    }

    /// Returns the version subfolder name, such as `_retail_`.
    pub(crate) fn folder(self) -> &'static str {
        match self {
            Self::Retail => "_retail_",
            Self::Forever => "_forever_",
            Self::Classic => "_classic_",
            Self::ClassicEra => "_classic_era_",
            Self::Anniversary => "_anniversary_",
        }
    }

    /// Returns the prefix used in a backup archive name.
    pub(crate) fn archive_prefix(self) -> &'static str {
        self.folder().trim_matches('_')
    }
}

/// The inputs needed to create one ZIP backup.
pub(crate) struct BackupRequest {
    /// The World of Warcraft installation folder containing the version subfolder.
    pub(crate) source: PathBuf,
    /// The existing directory in which to save the ZIP archive.
    pub(crate) destination: PathBuf,
    /// The version whose addons, settings and fonts to back up.
    pub(crate) version: GameVersion,
}

/// A failure that prevents a backup from completing.
#[derive(Debug, Error)]
pub(crate) enum BackupError {
    #[error("{kind} must be an existing folder: {path}")]
    InvalidFolder { kind: &'static str, path: PathBuf },
    #[error("No backup folders were found in {0}. Expected WTF, Interface or Fonts.")]
    NoBackupFolders(PathBuf),
    #[error("Choose a backup destination outside the folders being backed up: {0}")]
    DestinationInSource(PathBuf),
    #[error("This path cannot be stored safely in a ZIP archive: {0}")]
    InvalidEntryPath(PathBuf),
    #[error("Could not write ZIP backup entry {0}: {1}")]
    Archive(PathBuf, #[source] ZipError),
    #[error("Could not find an unused backup name in {0}.")]
    NamesExhausted(PathBuf),
    #[error("Could not scan {0}: {1}")]
    Scan(PathBuf, #[source] walkdir::Error),
    #[error("Could not {operation} {path}: {source}")]
    Io {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// A skipped top-level backup folder that does not prevent the backup from running.
#[derive(Debug)]
pub(crate) enum BackupWarning {
    MissingFolder(&'static str),
    NotAFolder(PathBuf),
}

impl std::fmt::Display for BackupWarning {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingFolder(name) => {
                write!(formatter, "Skipped missing folder: {name}")
            }
            Self::NotAFolder(path) => {
                write!(formatter, "Skipped non-folder path: {}", path.display())
            }
        }
    }
}

/// An update emitted while preparing or writing a backup.
pub(crate) enum BackupProgress {
    /// The source has been scanned and the archive is ready to be written.
    Planned {
        /// The number of eligible files, excluding directories and filtered files.
        total: usize,
        /// The warnings for missing or non-directory backup folders.
        warnings: Vec<BackupWarning>,
    },
    /// A file's contents have been written to the ZIP writer.
    Archived {
        /// The number of files written so far, starting at one.
        count: usize,
        /// The file's path relative to the selected game version folder.
        path: PathBuf,
    },
}

struct BackupPlan {
    source: PathBuf,
    destination: PathBuf,
    version: GameVersion,
    directories: Vec<PathBuf>,
    files: Vec<PathBuf>,
}

/// Backs up one game version and returns the finished ZIP archive's path.
///
/// The available `WTF`, `Interface` and `Fonts` folders appear at the root of
/// the ZIP, including empty directories. Excluded extensions are matched
/// case-insensitively before files are counted.
///
/// `report` receives one [`BackupProgress::Planned`] update after a successful
/// scan, then one [`BackupProgress::Archived`] update per file. The last file
/// update can arrive before the ZIP is finalized. The archive name starts with
/// the game version followed by the local start time. A suffix is added if
/// needed to avoid overwriting an existing archive.
///
/// # Errors
///
/// Returns [`BackupError`] if the inputs are invalid, no backup folders are
/// usable, or scanning, writing or publishing the archive fails.
pub(crate) fn perform_backup(
    request: BackupRequest,
    mut report: impl FnMut(BackupProgress),
) -> Result<PathBuf, BackupError> {
    let started_at = Local::now().naive_local();
    let (plan, warnings) = build_plan(request)?;
    report(BackupProgress::Planned {
        total: plan.files.len(),
        warnings,
    });
    create_backup(plan, started_at, &mut report)
}

fn build_plan(
    request: BackupRequest,
) -> Result<(BackupPlan, Vec<BackupWarning>), BackupError> {
    validate_folder(&request.source, "World of Warcraft folder")?;
    let source = request.source.join(request.version.folder());
    validate_folder(&source, "Game version folder")?;
    validate_folder(&request.destination, "Backup destination")?;
    let destination = fs::canonicalize(&request.destination)
        .map_err(|error| io_error("resolve", &request.destination, error))?;
    let mut directories = Vec::new();
    let mut files = Vec::new();
    let mut warnings = Vec::new();

    for name in BACKUP_FOLDERS {
        let folder = source.join(name);
        match fs::metadata(&folder) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => {
                warnings.push(BackupWarning::NotAFolder(folder));
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                warnings.push(BackupWarning::MissingFolder(name));
                continue;
            }
            Err(error) => return Err(io_error("inspect", &folder, error)),
        }

        let resolved = fs::canonicalize(&folder)
            .map_err(|error| io_error("resolve", &folder, error))?;
        if destination.starts_with(resolved) {
            return Err(BackupError::DestinationInSource(request.destination));
        }

        for entry in WalkDir::new(&folder).sort_by_file_name() {
            let entry =
                entry.map_err(|error| BackupError::Scan(folder.clone(), error))?;
            let path = entry.path();
            let mut file_type = entry.file_type();
            if file_type.is_symlink() {
                match fs::metadata(path) {
                    Ok(metadata) => file_type = metadata.file_type(),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(io_error("inspect", path, error)),
                }
            }
            let relative = path
                .strip_prefix(&source)
                .expect("walk stays under its root");
            if file_type.is_dir() {
                directories.push(relative.to_owned());
            } else if file_type.is_file()
                && !path.extension().is_some_and(|extension| {
                    EXCLUDED_EXTENSIONS
                        .iter()
                        .any(|excluded| extension.eq_ignore_ascii_case(excluded))
                })
            {
                files.push(relative.to_owned());
            }
        }
    }

    if directories.is_empty() {
        return Err(BackupError::NoBackupFolders(source));
    }

    Ok((
        BackupPlan {
            source,
            destination: request.destination,
            version: request.version,
            directories,
            files,
        },
        warnings,
    ))
}

fn validate_folder(path: &Path, kind: &'static str) -> Result<(), BackupError> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(BackupError::InvalidFolder {
            kind,
            path: path.into(),
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err(BackupError::InvalidFolder {
                kind,
                path: path.into(),
            })
        }
        Err(error) => Err(io_error("inspect", path, error)),
    }
}

fn create_backup(
    plan: BackupPlan,
    started_at: NaiveDateTime,
    report: &mut impl FnMut(BackupProgress),
) -> Result<PathBuf, BackupError> {
    // Stage the ZIP in the destination so it only gets its final name once complete.
    let mut staging = tempfile::Builder::new()
        .prefix(".wow-backup-")
        .suffix(".tmp")
        .tempfile_in(&plan.destination)
        .map_err(|error| io_error("prepare a backup in", &plan.destination, error))?;

    {
        let staging_path = staging.path().to_owned();
        let mut archive = ZipWriter::new(BufWriter::new(staging.as_file_mut()));
        for relative in plan.directories {
            archive
                .add_directory(entry_name(&relative)?, SimpleFileOptions::default())
                .map_err(|error| BackupError::Archive(relative, error))?;
        }
        for (index, relative) in plan.files.into_iter().enumerate() {
            let source = plan.source.join(&relative);
            let mut file = File::open(&source)
                .map_err(|error| io_error("open", &source, error))?;
            let options = file_options(&file, &source)?;
            archive
                .start_file(entry_name(&relative)?, options)
                .map_err(|error| BackupError::Archive(relative.clone(), error))?;
            io::copy(&mut file, &mut archive)
                .map_err(|error| io_error("archive", &source, error))?;
            report(BackupProgress::Archived {
                count: index + 1,
                path: relative,
            });
        }
        archive
            .finish()
            .map_err(|error| BackupError::Archive(staging_path.clone(), error))?
            .into_inner()
            .map_err(|error| io_error("flush", &staging_path, error.into_error()))?;
    }
    staging
        .as_file()
        .sync_all()
        .map_err(|error| io_error("save", staging.path(), error))?;

    let prefix = plan.version.archive_prefix();
    let stem = format!("{prefix}-{}", started_at.format("%Y-%m-%d_%H%M%S"));
    publish_archive(staging, &plan.destination, &stem)
}

fn entry_name(relative: &Path) -> Result<String, BackupError> {
    let mut name = String::new();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(BackupError::InvalidEntryPath(relative.into()));
        };
        // A literal backslash on Linux would be a path separator to some readers.
        let part = part
            .to_str()
            .filter(|part| !part.contains('\\'))
            .ok_or_else(|| BackupError::InvalidEntryPath(relative.into()))?;
        if !name.is_empty() {
            name.push('/');
        }
        name.push_str(part);
    }
    Ok(name)
}

fn file_options(
    file: &File,
    source: &Path,
) -> Result<FullFileOptions<'static>, BackupError> {
    let metadata = file
        .metadata()
        .map_err(|error| io_error("inspect", source, error))?;
    let modified = metadata
        .modified()
        .map_err(|error| io_error("read timestamp for", source, error))?;
    let modified = chrono::DateTime::<Local>::from(modified);
    let dos_time = DateTime::try_from(modified.naive_local()).unwrap_or_default();
    let mut options = FullFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(dos_time)
        // Leave room for DEFLATE overhead before reaching the ZIP32 size limit.
        .large_file(metadata.len() >= 1 << 31);

    // The standard extended timestamp stores UTC seconds, including odd seconds
    // that the compatible DOS timestamp rounds down.
    if let Ok(seconds) = i32::try_from(modified.timestamp()) {
        let mut data = [1, 0, 0, 0, 0];
        data[1..].copy_from_slice(&seconds.to_le_bytes());
        options
            .add_extra_data(0x5455, data, false)
            .map_err(|error| BackupError::Archive(source.into(), error))?;
    }
    Ok(options)
}

fn publish_archive(
    mut staging: NamedTempFile,
    destination: &Path,
    stem: &str,
) -> Result<PathBuf, BackupError> {
    for attempt in 1..=u64::MAX {
        let filename = if attempt == 1 {
            format!("{stem}.zip")
        } else {
            format!("{stem}-{attempt}.zip")
        };
        let path = destination.join(filename);
        match staging.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                staging = error.file;
            }
            Err(error) => return Err(io_error("finish backup at", &path, error.error)),
        }
    }
    Err(BackupError::NamesExhausted(destination.into()))
}

fn io_error(operation: &'static str, path: &Path, source: io::Error) -> BackupError {
    BackupError::Io {
        operation,
        path: path.into(),
        source,
    }
}

#[cfg(test)]
mod tests;
