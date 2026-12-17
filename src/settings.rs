//! Loads and saves user settings in a TOML file.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::backup::GameVersion;

/// The paths and selected game version saved between runs.
#[derive(Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    pub(crate) source: String,
    pub(crate) destination: String,
    version: String,
}

impl Settings {
    /// Creates settings from the current form values.
    pub(crate) fn new(
        source: String,
        destination: String,
        version: GameVersion,
    ) -> Self {
        Self {
            source,
            destination,
            version: version.name().into(),
        }
    }

    /// Resolves the saved version name, defaulting to Retail if it is unrecognized.
    pub(crate) fn game_version(&self) -> GameVersion {
        GameVersion::ALL
            .into_iter()
            .find(|version| version.name() == self.version)
            .unwrap_or_default()
    }

    /// Loads the TOML settings file.
    ///
    /// Returns defaults if the file is absent. Missing values default to empty
    /// paths and the Retail game version.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError`] if the configuration directory cannot be located
    /// or the file cannot be read or parsed.
    pub(crate) fn load() -> Result<Self, SettingsError> {
        Self::load_from(&settings_path(&config_home()?))
    }

    /// Saves these settings to the TOML settings file.
    ///
    /// Writes and syncs a temporary file before replacing the previous settings.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError`] if the configuration directory cannot be located
    /// or the settings cannot be serialized or saved.
    pub(crate) fn save(&self) -> Result<(), SettingsError> {
        self.save_to(&settings_path(&config_home()?))
    }

    fn load_from(path: &Path) -> Result<Self, SettingsError> {
        match fs::read_to_string(path) {
            Ok(text) => Ok(toml::from_str(&text)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(Self::default())
            }
            Err(error) => Err(error.into()),
        }
    }

    fn save_to(&self, path: &Path) -> Result<(), SettingsError> {
        let parent = path.parent().expect("settings path has a parent");
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(toml::to_string(self)?.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|error| error.error)?;
        Ok(())
    }
}

/// A failure to locate, read, parse or save settings.
#[derive(Debug, Error)]
pub(crate) enum SettingsError {
    #[error("Your configuration folder could not be located.")]
    NoConfigFolder,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Read(#[from] toml::de::Error),
    #[error(transparent)]
    Write(#[from] toml::ser::Error),
}

fn config_home() -> Result<PathBuf, SettingsError> {
    #[cfg(windows)]
    let base = dirs::data_local_dir();
    #[cfg(not(windows))]
    let base = dirs::config_dir();
    base.or_else(|| dirs::home_dir().map(|home| home.join(".config")))
        .ok_or(SettingsError::NoConfigFolder)
}

fn settings_path(base: &Path) -> PathBuf {
    base.join("wow-backup/settings.toml")
}

/// Trims the input and replaces a leading `~` component with the home directory.
///
/// Leaves the `~` in place if the home directory cannot be determined.
pub(crate) fn expand_path(text: &str) -> PathBuf {
    let path = Path::new(text.trim());
    match (path.strip_prefix("~"), dirs::home_dir()) {
        (Ok(relative), Some(home)) => home.join(relative),
        _ => path.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_restores_paths_and_each_game_version() {
        let root = tempfile::tempdir().unwrap();
        let path = settings_path(root.path());
        for version in GameVersion::ALL {
            let settings = Settings::new(
                r"C:\Games\World of Warcraft".into(),
                "/backups/ゲーム & addons".into(),
                version,
            );
            settings.save_to(&path).unwrap();
            let restored = Settings::load_from(&path).unwrap();
            assert_eq!(restored, settings);
            assert_eq!(restored.game_version(), version);
        }
    }

    #[test]
    fn absent_settings_and_unknown_versions_default_to_retail() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.toml");
        let settings = Settings::load_from(&path).unwrap();
        assert_eq!(settings.game_version(), GameVersion::Retail);
        assert!(settings.source.is_empty() && settings.destination.is_empty());

        fs::write(&path, "version = 'Unknown'").unwrap();
        assert_eq!(
            Settings::load_from(&path).unwrap().game_version(),
            GameVersion::Retail
        );
    }
}
