use std::{
    io::Read,
    sync::Barrier,
    thread,
    time::{Duration, UNIX_EPOCH},
};

use zip::{ExtraField, ZipArchive};

use super::*;

struct Fixture {
    _root: tempfile::TempDir,
    source: PathBuf,
    destination: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("World of Warcraft");
        let destination = root.path().join("Backups");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination).unwrap();
        Self {
            _root: root,
            source,
            destination,
        }
    }

    fn request(&self, version: GameVersion) -> BackupRequest {
        BackupRequest {
            source: self.source.clone(),
            destination: self.destination.clone(),
            version,
        }
    }

    fn version_folder(&self, version: GameVersion) -> PathBuf {
        self.source.join(version.folder())
    }
}

fn backup_time() -> NaiveDateTime {
    NaiveDateTime::parse_from_str("2026-11-25 18:45:55", "%Y-%m-%d %H:%M:%S").unwrap()
}

#[test]
fn backs_up_each_version_with_a_distinct_archive_name_at_the_same_time() {
    let fixture = Fixture::new();
    let versions = [
        (
            GameVersion::Retail,
            "_retail_",
            "retail-2026-11-25_184555.zip",
        ),
        (
            GameVersion::Forever,
            "_forever_",
            "forever-2026-11-25_184555.zip",
        ),
        (
            GameVersion::Classic,
            "_classic_",
            "classic-2026-11-25_184555.zip",
        ),
        (
            GameVersion::ClassicEra,
            "_classic_era_",
            "classic_era-2026-11-25_184555.zip",
        ),
        (
            GameVersion::Anniversary,
            "_anniversary_",
            "anniversary-2026-11-25_184555.zip",
        ),
    ];
    for (_, folder, _) in versions {
        let wtf = fixture.source.join(folder).join("WTF");
        fs::create_dir_all(&wtf).unwrap();
        fs::write(wtf.join("version.txt"), folder).unwrap();
    }

    for (version, folder, filename) in versions {
        let (plan, _) = build_plan(fixture.request(version)).unwrap();
        let backup = create_backup(plan, backup_time(), &mut |_| {}).unwrap();
        assert_eq!(backup, fixture.destination.join(filename));
        let mut archive = ZipArchive::new(File::open(backup).unwrap()).unwrap();
        let mut contents = String::new();
        archive
            .by_name("WTF/version.txt")
            .unwrap()
            .read_to_string(&mut contents)
            .unwrap();
        assert_eq!(contents, folder);
    }
}

#[test]
fn plans_valid_folders_and_warns_about_missing_and_non_folder_paths() {
    let fixture = Fixture::new();
    let version = fixture.version_folder(GameVersion::Classic);
    fs::create_dir_all(version.join("WTF")).unwrap();
    fs::write(version.join("WTF/config.wtf"), "setting=value").unwrap();
    fs::write(version.join("Fonts"), "not a directory").unwrap();

    let (plan, warnings) = build_plan(fixture.request(GameVersion::Classic)).unwrap();
    assert_eq!(plan.directories, [PathBuf::from("WTF")]);
    assert_eq!(plan.files, [PathBuf::from("WTF").join("config.wtf")]);
    assert!(matches!(
        warnings.as_slice(),
        [BackupWarning::MissingFolder("Interface"), BackupWarning::NotAFolder(path)]
        if path == &version.join("Fonts")
    ));
}

#[test]
fn skips_filtered_extensions_before_counting_files_and_preserves_folders() {
    let fixture = Fixture::new();
    let version = fixture.version_folder(GameVersion::Retail);
    for folder in ["WTF/Account", "Interface/AddOns.old", "Fonts"] {
        fs::create_dir_all(version.join(folder)).unwrap();
    }
    for file in [
        "WTF/Account/config.BAK",
        "WTF/Account/config.old",
        "Interface/AddOns.old/addon.Slug",
        "Fonts/font.slugo",
        "Interface/AddOns.old/config.bak.lua",
        "WTF/Account/config",
    ] {
        fs::write(version.join(file), "data").unwrap();
    }

    let mut totals = Vec::new();
    let destination = perform_backup(fixture.request(GameVersion::Retail), |event| {
        if let BackupProgress::Planned { total, .. } = event {
            totals.push(total);
        }
    })
    .unwrap();
    assert_eq!(totals, [2]);

    let archive = ZipArchive::new(File::open(destination).unwrap()).unwrap();
    let mut names: Vec<_> = archive.file_names().collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "Fonts/",
            "Interface/",
            "Interface/AddOns.old/",
            "Interface/AddOns.old/config.bak.lua",
            "WTF/",
            "WTF/Account/",
            "WTF/Account/config",
        ]
    );
}

#[test]
fn archives_top_level_folders_contents_and_timestamps_and_reports_progress() {
    let fixture = Fixture::new();
    let version = fixture.version_folder(GameVersion::Retail);
    let account = PathBuf::from("WTF").join("Account");
    let empty = version.join("Interface/AddOns/EmptyAddon");
    fs::create_dir_all(version.join(&account)).unwrap();
    fs::create_dir_all(&empty).unwrap();
    fs::create_dir(version.join("Fonts")).unwrap();
    let relative = account.join("café.wtf");
    let source_file = version.join(&relative);
    fs::write(&source_file, "graphics=10").unwrap();
    let modified = UNIX_EPOCH + Duration::from_secs(1_700_000_001);
    fs::set_times(&source_file, fs::FileTimes::new().set_modified(modified)).unwrap();

    let mut events = Vec::new();
    let destination = perform_backup(fixture.request(GameVersion::Retail), |event| {
        events.push(event);
    })
    .unwrap();
    assert_eq!(destination.parent(), Some(fixture.destination.as_path()));
    assert_eq!(destination.extension().unwrap(), "zip");
    let mut archive = ZipArchive::new(File::open(destination).unwrap()).unwrap();
    let mut names: Vec<_> = archive.file_names().collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "Fonts/",
            "Interface/",
            "Interface/AddOns/",
            "Interface/AddOns/EmptyAddon/",
            "WTF/",
            "WTF/Account/",
            "WTF/Account/café.wtf"
        ]
    );
    assert!(
        archive
            .by_name("Interface/AddOns/EmptyAddon/")
            .unwrap()
            .is_dir()
    );
    let mut file = archive.by_name("WTF/Account/café.wtf").unwrap();
    let mut contents = String::new();
    file.read_to_string(&mut contents).unwrap();
    assert_eq!(contents, "graphics=10");
    assert!(file.extra_data_fields().any(|field| matches!(
        field,
        ExtraField::ExtendedTimestamp(time) if time.mod_time() == Some(1_700_000_001)
    )));
    assert!(matches!(
        events.as_slice(),
        [BackupProgress::Planned { total: 1, .. }, BackupProgress::Archived { count: 1, path }]
        if path == &relative
    ));
}

#[test]
fn rejects_a_missing_version_and_a_version_with_no_backup_folders() {
    let fixture = Fixture::new();
    assert!(matches!(
        build_plan(fixture.request(GameVersion::Classic)),
        Err(BackupError::InvalidFolder {
            kind: "Game version folder",
            ..
        })
    ));
    fs::create_dir(fixture.version_folder(GameVersion::Classic)).unwrap();
    assert!(matches!(
        build_plan(fixture.request(GameVersion::Classic)),
        Err(BackupError::NoBackupFolders(_))
    ));
}

#[test]
fn rejects_a_destination_inside_the_tree_being_copied() {
    let fixture = Fixture::new();
    let nested = fixture
        .version_folder(GameVersion::Retail)
        .join("WTF/Backups");
    fs::create_dir_all(&nested).unwrap();
    let request = BackupRequest {
        destination: nested,
        ..fixture.request(GameVersion::Retail)
    };
    assert!(matches!(
        build_plan(request),
        Err(BackupError::DestinationInSource(_))
    ));
}

#[test]
fn failed_read_does_not_publish_a_partial_archive() {
    let fixture = Fixture::new();
    let folder = fixture.version_folder(GameVersion::Retail).join("WTF");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("first"), "1").unwrap();
    fs::write(folder.join("second"), "2").unwrap();
    let backup = perform_backup(fixture.request(GameVersion::Retail), |event| {
        if matches!(event, BackupProgress::Archived { count: 1, .. }) {
            fs::remove_file(folder.join("second")).unwrap();
        }
    });
    assert!(backup.is_err());
    assert_eq!(fs::read_dir(fixture.destination).unwrap().count(), 0);
}

#[test]
fn concurrent_backups_with_the_same_timestamp_never_overwrite_an_archive() {
    let fixture = Fixture::new();
    let folder = fixture.version_folder(GameVersion::Retail).join("WTF");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("config.wtf"), "setting=value").unwrap();
    let existing = fixture.destination.join("retail-2026-11-25_184555.zip");
    fs::write(&existing, "keep me").unwrap();
    fs::create_dir(fixture.destination.join("b1")).unwrap();
    let barrier = Barrier::new(2);

    let mut results = thread::scope(|scope| {
        let run = || {
            let (plan, _) = build_plan(fixture.request(GameVersion::Retail)).unwrap();
            create_backup(plan, backup_time(), &mut |event| {
                if matches!(event, BackupProgress::Archived { .. }) {
                    barrier.wait();
                }
            })
            .unwrap()
        };
        let left = scope.spawn(run);
        let right = scope.spawn(run);
        [left.join().unwrap(), right.join().unwrap()]
    });
    results.sort();
    assert_eq!(
        results,
        [
            fixture.destination.join("retail-2026-11-25_184555-2.zip"),
            fixture.destination.join("retail-2026-11-25_184555-3.zip")
        ]
    );
    assert_eq!(fs::read_to_string(existing).unwrap(), "keep me");
    assert!(fixture.destination.join("b1").is_dir());
}

#[test]
fn gives_a_folder_only_archive_the_requested_timestamped_name() {
    let fixture = Fixture::new();
    let previous_name = fixture.destination.join("WoW-Backup-2026-11-25_184555.zip");
    fs::write(&previous_name, "keep me").unwrap();
    fs::create_dir_all(fixture.version_folder(GameVersion::Retail).join("Fonts"))
        .unwrap();
    let (plan, _) = build_plan(fixture.request(GameVersion::Retail)).unwrap();
    let path = create_backup(plan, backup_time(), &mut |_| {}).unwrap();
    assert_eq!(
        path,
        fixture.destination.join("retail-2026-11-25_184555.zip")
    );
    assert_eq!(fs::read_to_string(previous_name).unwrap(), "keep me");
    let mut archive = ZipArchive::new(File::open(path).unwrap()).unwrap();
    assert_eq!(archive.len(), 1);
    assert!(archive.by_name("Fonts/").unwrap().is_dir());
}
