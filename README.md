# WoW Backup

WoW Backup is a Windows and Linux desktop tool for backing up your World of 
Warcraft UI (addons, settings and fonts). It's written in Rust using the GPUI framework.

Originally developed as a Windows-only C# tool many years ago, it has now effectively 
been "vibe coded" into Rust with added Linux support.

1. Select **Retail**, **Forever**, **Classic**, **Classic Era** or **Anniversary**.
2. Choose your World of Warcraft installation folder, which contains the version
   folder (such as `_retail_` or `_classic_era_`).
3. Choose a suitable destination folder where your backups will be placed.
4. Select **Back up**. The app saves the available `WTF`, `Interface` and
   `Fonts` folders in a ZIP archive. The name starts with the game version 
   (`retail`, `forever`, `classic`, `classic_era` or `anniversary`)
   followed by the local start time, such as `retail-2026-11-25_184555.zip`.

The app remembers your source folder, destination and game version in it's
settings file `settings.toml`. This file is placed in the OS per-user 
application configuration directory.

## Preview

![Preview](docs/images/demo.png)

## Restore or delete a backup

The **Backups** pane lists all archives in the selected backup folder.

- **Restore:** Close World of Warcraft, right-click an archive and choose
  **Restore…**. Review the target and folders in the confirmation. The archive
  name determines the game version. Only folders in the ZIP are replaced, but
  any current files missing from those folders in the ZIP will be removed.
- **Delete:** Right-click an archive and choose **Delete…** to permanently
  remove that ZIP after confirmation.

## Manual build

Build on the platform you are using:

```sh
cargo build --release --locked
```
