use std::io::Write;

use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;

struct Fixture {
    root: TempDir,
    wow: PathBuf,
    retail: PathBuf,
    classic: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let wow = root.path().join("World of Warcraft");
        let retail = wow.join("_retail_");
        let classic = wow.join("_classic_");
        for folder in [&retail, &classic] {
            for name in BACKUP_FOLDERS {
                let path = folder.join(name);
                fs::create_dir_all(&path).unwrap();
                fs::write(path.join("current"), "original").unwrap();
            }
        }
        Self {
            root,
            wow,
            retail,
            classic,
        }
    }

    fn archive(&self, entries: &[(&str, &str)]) -> Archive {
        let path = self.root.path().join("classic-2026-12-10_125826.zip");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        for &(name, contents) in entries {
            if name.ends_with('/') {
                zip.add_directory(name, SimpleFileOptions::default())
                    .unwrap();
            } else {
                zip.start_file(name, SimpleFileOptions::default()).unwrap();
                zip.write_all(contents.as_bytes()).unwrap();
            }
        }
        zip.finish().unwrap();
        list_archives(self.root.path()).unwrap().pop().unwrap()
    }
}

#[test]
fn groups_archives_by_version_newest_first_and_deletes_only_the_selected_zip() {
    let root = tempfile::tempdir().unwrap();
    for name in [
        "retail-2026-12-10_125824.zip",
        "retail-2026-12-11_010203.zip",
        "classic_era-2026-12-10_125826-2.zip",
        "classic_era-2026-12-10_125826.zip",
        "classic_era-2026-12-10_125826-10.zip",
        "classic-2026-12-09_220000.zip",
        "WoW-Backup-2026-12-10_125826.zip",
        "WoW-Backup-2026-12-10_150000.zip",
        "other.zip",
        "retail-2026-12-10_125824.zip.tmp",
    ] {
        fs::write(root.path().join(name), "archive").unwrap();
    }
    let entries = list_archives(root.path()).unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|archive| (archive.name.as_str(), archive.version))
            .collect::<Vec<_>>(),
        [
            ("WoW-Backup-2026-12-10_150000.zip", None),
            ("WoW-Backup-2026-12-10_125826.zip", None),
            ("classic-2026-12-09_220000.zip", Some(GameVersion::Classic)),
            (
                "classic_era-2026-12-10_125826-10.zip",
                Some(GameVersion::ClassicEra)
            ),
            (
                "classic_era-2026-12-10_125826-2.zip",
                Some(GameVersion::ClassicEra)
            ),
            (
                "classic_era-2026-12-10_125826.zip",
                Some(GameVersion::ClassicEra)
            ),
            ("retail-2026-12-11_010203.zip", Some(GameVersion::Retail)),
            ("retail-2026-12-10_125824.zip", Some(GameVersion::Retail)),
        ]
    );
    assert!(matches!(
        PreparedRestore::prepare(&entries[0], root.path()),
        Err(ArchiveError::UnknownVersion)
    ));
    entries[1].delete().unwrap();
    assert!(!entries[1].path.exists());
    assert_eq!(list_archives(root.path()).unwrap().len(), entries.len() - 1);
    assert!(root.path().join("other.zip").is_file());
}

#[test]
fn restores_only_the_archived_folders_in_the_version_named_by_the_zip() {
    let fixture = Fixture::new();
    let archive = fixture.archive(&[
        ("WTF/config.wtf", "restored"),
        ("Interface/AddOns/Empty/", ""),
    ]);
    let prepared = PreparedRestore::prepare(&archive, &fixture.wow).unwrap();
    assert_eq!(prepared.folders, ["WTF", "Interface"]);
    assert!(fixture.classic.join("WTF/current").is_file());
    let restored = prepared.install().unwrap();
    assert_eq!(
        restored.target,
        fs::canonicalize(fixture.classic.parent().unwrap())
            .unwrap()
            .join("_classic_")
    );
    assert!(restored.cleanup_needed.is_none());
    assert_eq!(
        fs::read_to_string(fixture.classic.join("WTF/config.wtf")).unwrap(),
        "restored"
    );
    assert!(fixture.classic.join("Interface/AddOns/Empty").is_dir());
    assert!(!fixture.classic.join("WTF/current").exists());
    assert!(!fixture.classic.join("Interface/current").exists());
    assert!(fixture.classic.join("Fonts/current").is_file());
    assert!(fixture.retail.join("WTF/current").is_file());
}

#[test]
fn cancels_without_replacing_live_files_and_rejects_bad_archive_entries() {
    let fixture = Fixture::new();
    for invalid in [
        "WTF/../../escape",
        "WTF/a/../escape",
        "/WTF/absolute",
        "Other/file",
        "WTF",
    ] {
        let archive = fixture.archive(&[(invalid, "bad")]);
        assert!(
            PreparedRestore::prepare(&archive, &fixture.wow).is_err(),
            "{invalid}"
        );
        assert!(fixture.classic.join("WTF/current").is_file());
    }
    let archive = fixture.archive(&[("WTF/config.wtf", "restored")]);
    let prepared = PreparedRestore::prepare(&archive, &fixture.wow).unwrap();
    drop(prepared);
    assert!(!fixture.classic.join("WTF/config.wtf").exists());
    assert!(fixture.classic.join("WTF/current").is_file());
    assert!(!fs::read_dir(&fixture.classic).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".wow-restore-")
    }));
    fs::write(&archive.path, "not a ZIP").unwrap();
    assert!(matches!(
        archive.delete(),
        Err(ArchiveError::ArchiveChanged(_))
    ));
    let archive = list_archives(fixture.root.path()).unwrap().pop().unwrap();
    assert!(matches!(
        PreparedRestore::prepare(&archive, &fixture.wow),
        Err(ArchiveError::Zip(_))
    ));
}

#[test]
fn rolls_back_all_folder_moves_if_installation_fails() {
    let fixture = Fixture::new();
    let archive =
        fixture.archive(&[("WTF/restored", "new"), ("Interface/restored", "new")]);
    let prepared = PreparedRestore::prepare(&archive, &fixture.wow).unwrap();
    let mut calls = 0;
    let result = prepared.install_with(|source, destination| {
        calls += 1;
        if calls == 4 {
            return Err(io::Error::other("simulated failure"));
        }
        fs::rename(source, destination)
    });
    assert!(matches!(result, Err(ArchiveError::Io { .. })));
    for name in ["WTF", "Interface"] {
        assert!(fixture.classic.join(name).join("current").is_file());
        assert!(!fixture.classic.join(name).join("restored").exists());
    }
}

#[test]
fn rejects_a_concurrent_restore_without_touching_live_folders() {
    let fixture = Fixture::new();
    let archive = fixture.archive(&[("WTF/restored", "new")]);
    let prepared = PreparedRestore::prepare(&archive, &fixture.wow).unwrap();
    let lock = RestoreLock::acquire(&fixture.classic).unwrap();
    assert!(matches!(
        prepared.install(),
        Err(ArchiveError::RestoreLocked(_))
    ));
    assert!(fixture.classic.join("WTF/current").is_file());
    assert!(!fixture.classic.join("WTF/restored").exists());
    drop(lock);
    assert!(!fixture.classic.join(".wow-restore-lock").exists());
}

#[test]
fn keeps_originals_if_rollback_cannot_finish() {
    let fixture = Fixture::new();
    let archive = fixture.archive(&[("WTF/restored", "new")]);
    let prepared = PreparedRestore::prepare(&archive, &fixture.wow).unwrap();
    let mut calls = 0;
    let result = prepared.install_with(|source, destination| {
        calls += 1;
        if calls > 1 {
            return Err(io::Error::other("simulated failure"));
        }
        fs::rename(source, destination)
    });
    let Err(ArchiveError::Recovery { originals, .. }) = result else {
        panic!("expected recovery path");
    };
    assert_eq!(
        fs::read_to_string(originals.join("WTF/current")).unwrap(),
        "original"
    );
}
