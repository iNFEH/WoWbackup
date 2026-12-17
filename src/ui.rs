//! The GPUI backup form and its background task.

use std::{path::PathBuf, thread};

use gpui_kit::{
    App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathPromptOptions, Render, StatefulInteractiveElement, Styled,
    Window,
    component::{
        ActiveTheme, Disableable, Theme,
        button::{Button, ButtonVariants},
        h_flex,
        input::{Input, InputEvent, InputState},
        progress::Progress,
        radio::{Radio, RadioGroup},
        v_flex,
    },
    div,
    prelude::FluentBuilder,
    px, relative,
};

use crate::{
    backup::{
        BackupError, BackupProgress, BackupRequest, BackupWarning, GameVersion,
        perform_backup,
    },
    settings::{Settings, expand_path},
};

mod archive_browser;
use archive_browser::ArchiveBrowser;

enum BackupStatus {
    Ready,
    Preparing,
    Archiving {
        total: usize,
        archived: usize,
        file: Option<PathBuf>,
    },
    Complete(PathBuf),
    Failed(String),
}

impl BackupStatus {
    fn is_running(&self) -> bool {
        matches!(self, Self::Preparing | Self::Archiving { .. })
    }
}

enum WorkerEvent {
    Progress(BackupProgress),
    SettingsWarning(String),
    Finished(Result<PathBuf, BackupError>),
}

#[derive(Clone, Copy)]
enum FolderField {
    Source,
    Destination,
}

impl FolderField {
    fn label(self) -> &'static str {
        match self {
            Self::Source => "World of Warcraft folder",
            Self::Destination => "Backup destination",
        }
    }

    fn browse_label(self) -> &'static str {
        match self {
            Self::Source => "Browse for the World of Warcraft folder",
            Self::Destination => "Browse for the backup destination",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Source => "Parent of the version folder",
            Self::Destination => "Where ZIP backups will be saved",
        }
    }

    fn browse_id(self) -> &'static str {
        match self {
            Self::Source => "browse-source",
            Self::Destination => "browse-destination",
        }
    }
}

/// The GPUI window for creating and managing backups.
pub(crate) struct BackupWindow {
    source: Entity<InputState>,
    destination: Entity<InputState>,
    version: GameVersion,
    status: BackupStatus,
    warnings: Vec<BackupWarning>,
    notice: Option<String>,
    browsing: bool,
    close_blocked: bool,
    archives: ArchiveBrowser,
}

impl BackupWindow {
    /// Builds the form from saved settings and registers its close handler.
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (settings, notice) = match Settings::load() {
            Ok(settings) => (settings, None),
            Err(error) => (
                Settings::default(),
                Some(format!("Could not load your settings: {error}")),
            ),
        };
        let version = settings.game_version();
        let source = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(FolderField::Source.placeholder())
                .default_value(settings.source)
        });
        let destination = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(FolderField::Destination.placeholder())
                .default_value(settings.destination)
        });
        cx.subscribe(&destination, |view, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                view.refresh_archives(cx);
            }
        })
        .detach();
        Theme::sync_system_appearance(Some(window), cx);
        cx.observe_window_appearance(window, |_, window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
        })
        .detach();

        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            view.update(cx, Self::should_close).unwrap_or(true)
        });

        let mut view = Self {
            source,
            destination,
            version,
            status: BackupStatus::Ready,
            warnings: Vec::new(),
            notice,
            browsing: false,
            close_blocked: false,
            archives: ArchiveBrowser::default(),
        };
        view.refresh_archives(cx);
        view
    }

    fn current_settings(&self, cx: &App) -> Settings {
        Settings::new(
            self.source.read(cx).value().trim().to_owned(),
            self.destination.read(cx).value().trim().to_owned(),
            self.version,
        )
    }

    fn should_close(&mut self, cx: &mut Context<Self>) -> bool {
        // Keep filesystem operations alive until they finish or roll back.
        if self.status.is_running() || self.archives.activity.is_some() {
            self.close_blocked = true;
            cx.notify();
            return false;
        }
        if self.browsing {
            return false;
        }
        if let Err(error) = self.current_settings(cx).save() {
            eprintln!("Could not save your settings: {error}");
        }
        true
    }

    fn field(&self, field: FolderField) -> &Entity<InputState> {
        match field {
            FolderField::Source => &self.source,
            FolderField::Destination => &self.destination,
        }
    }

    fn controls_disabled(&self) -> bool {
        self.status.is_running() || self.browsing || self.archives.activity.is_some()
    }

    fn browse(
        &mut self,
        field: FolderField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.controls_disabled() {
            return;
        }
        self.browsing = true;
        self.notice = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let selection = picker.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.browsing = false;
                match selection {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.first() {
                            if let Some(path) = path.to_str() {
                                view.field(field).update(cx, |state, cx| {
                                    state.set_value(path.to_owned(), window, cx);
                                });
                                if matches!(field, FolderField::Destination) {
                                    view.refresh_archives(cx);
                                }
                            } else {
                                view.notice = Some(
                                    "The selected path could not be read as text."
                                        .into(),
                                );
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => {
                        view.notice =
                            Some(format!("Could not open the folder picker: {error}"));
                    }
                    Err(_) => {
                        view.notice =
                            Some("The folder picker closed unexpectedly.".into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.controls_disabled() {
            return;
        }
        let settings = self.current_settings(cx);
        self.warnings.clear();
        self.notice = None;
        self.close_blocked = false;
        if settings.source.is_empty() || settings.destination.is_empty() {
            self.status = BackupStatus::Failed(
                "Choose both folders before you start a backup.".into(),
            );
            cx.notify();
            return;
        }
        let request = BackupRequest {
            source: expand_path(&settings.source),
            destination: expand_path(&settings.destination),
            version: self.version,
        };

        let (sender, receiver) = async_channel::bounded(32);
        let worker = thread::Builder::new().name("backup".into()).spawn(move || {
            if let Err(error) = settings.save() {
                let _ = sender.send_blocking(WorkerEvent::SettingsWarning(format!(
                    "Could not save your settings: {error}"
                )));
            }
            let result = perform_backup(request, |progress| {
                let _ = sender.send_blocking(WorkerEvent::Progress(progress));
            });
            let _ = sender.send_blocking(WorkerEvent::Finished(result));
        });
        if let Err(error) = worker {
            self.status =
                BackupStatus::Failed(format!("Could not start the backup: {error}"));
            cx.notify();
            return;
        }

        self.status = BackupStatus::Preparing;
        cx.notify();
        // The worker does filesystem work off the UI thread; GPUI owns view updates.
        cx.spawn_in(window, async move |view, cx| {
            while let Ok(event) = receiver.recv().await {
                if view
                    .update(cx, |view, cx| view.worker_event(event, cx))
                    .is_err()
                {
                    return;
                }
            }
            let _ = view.update(cx, |view, cx| {
                if view.status.is_running() {
                    view.status =
                        BackupStatus::Failed("The backup stopped unexpectedly.".into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn worker_event(&mut self, event: WorkerEvent, cx: &mut Context<Self>) {
        match event {
            WorkerEvent::Progress(BackupProgress::Planned { total, warnings }) => {
                self.status = BackupStatus::Archiving {
                    total,
                    archived: 0,
                    file: None,
                };
                self.warnings = warnings;
            }
            WorkerEvent::Progress(BackupProgress::Archived { count, path }) => {
                if let BackupStatus::Archiving { archived, file, .. } = &mut self.status
                {
                    *archived = count;
                    *file = Some(path);
                }
            }
            WorkerEvent::SettingsWarning(message) => self.notice = Some(message),
            WorkerEvent::Finished(result) => {
                self.status = match result {
                    Ok(path) => BackupStatus::Complete(path),
                    Err(error) => BackupStatus::Failed(error.to_string()),
                };
                self.refresh_archives(cx);
            }
        }
        cx.notify();
    }

    fn path_row(&self, field: FolderField, cx: &Context<Self>) -> impl IntoElement {
        let disabled = self.controls_disabled();
        v_flex()
            .gap_1()
            .child(div().font_weight(FontWeight::MEDIUM).child(field.label()))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(self.field(field))
                                .aria_label(field.label())
                                .cleanable(true)
                                .disabled(disabled),
                        ),
                    )
                    .child(
                        Button::new(field.browse_id())
                            .outline()
                            .label("Browse…")
                            .accessibility_label(field.browse_label())
                            .disabled(disabled)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.browse(field, window, cx);
                            })),
                    ),
            )
    }

    fn status_panel(&self, cx: &App) -> impl IntoElement {
        let (title, detail, percent, indeterminate) = match &self.status {
            BackupStatus::Ready => ("Ready to back up", None, 0., false),
            BackupStatus::Preparing => ("Preparing backup…", None, 0., true),
            BackupStatus::Archiving { total: 0, .. } => {
                ("Creating ZIP archive…", None, 0., true)
            }
            BackupStatus::Archiving {
                total, archived, ..
            } if total == archived => ("Finishing ZIP archive…", None, 100., false),
            BackupStatus::Archiving {
                total,
                archived,
                file,
            } => (
                "Archiving files…",
                Some(match file {
                    Some(path) => {
                        format!("{archived} of {total} files · {}", path.display())
                    }
                    None => format!("0 of {total} files"),
                }),
                100. * *archived as f32 / *total as f32,
                false,
            ),
            BackupStatus::Complete(destination) => (
                if self.warnings.is_empty() {
                    "Backup complete"
                } else {
                    "Backup complete with warnings"
                },
                Some(format!("Saved to {}", destination.display())),
                100.,
                false,
            ),
            BackupStatus::Failed(message) => {
                ("Backup failed", Some(message.clone()), 0., false)
            }
        };
        let theme = &cx.theme().tokens;
        v_flex()
            .w_full()
            .gap_2()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(matches!(self.status, BackupStatus::Failed(_)), |title| {
                        title.text_color(theme.danger)
                    })
                    .child(title),
            )
            .child(
                Progress::new("backup-progress")
                    .accessibility_label("Backup progress")
                    .loading(indeterminate)
                    .value(percent),
            )
            .when_some(detail, |panel, detail| {
                panel.child(div().text_color(theme.muted_foreground).child(detail))
            })
            .children(self.warnings.iter().map(|warning| {
                div()
                    .text_color(theme.muted_foreground)
                    .child(warning.to_string())
            }))
            .when_some(self.notice.clone(), |panel, notice| {
                panel.child(div().text_color(theme.muted_foreground).child(notice))
            })
            .when(self.close_blocked && self.controls_disabled(), |panel| {
                panel.child("Wait for the current operation to finish before closing.")
            })
    }
}

impl Render for BackupWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let disabled = self.controls_disabled();
        let selected_version = GameVersion::ALL
            .iter()
            .position(|version| *version == self.version);
        let theme = &cx.theme().tokens;
        let header = v_flex()
            .gap_1()
            .child(
                div()
                    .text_2xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::APP_NAME),
            )
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child("Back up your addons, settings and custom fonts."),
            );
        let version = RadioGroup::horizontal("game-version")
            .children(GameVersion::ALL.map(|version| {
                let tooltip = match version {
                    GameVersion::Retail => "World of Warcraft: Retail",
                    GameVersion::Forever => "World of Warcraft: Forever",
                    GameVersion::Classic => "Mists of Pandaria Classic",
                    GameVersion::ClassicEra => {
                        "Classic Era, Hardcore, Season of Discovery"
                    }
                    GameVersion::Anniversary => "Burning Crusade Classic Anniversary",
                };
                Radio::from(version.name()).tooltip(tooltip)
            }))
            .selected_index(selected_version)
            .disabled(disabled)
            .on_change(cx.listener(|view, index, _, cx| {
                view.version = GameVersion::ALL[*index];
                cx.notify();
            }));
        let backup_label = if self.status.is_running() {
            "Backing up…"
        } else {
            "Back up"
        };
        let actions = h_flex()
            .w_full()
            .justify_end()
            .gap_2()
            .px_6()
            .py_3()
            .child(
                Button::new("start-backup")
                    .primary()
                    .label(backup_label)
                    .disabled(disabled)
                    .on_click(
                        cx.listener(|view, _, window, cx| view.start(window, cx)),
                    ),
            )
            .child(
                Button::new("exit")
                    .outline()
                    .label("Exit")
                    .disabled(disabled)
                    .on_click(cx.listener(|view, _, window, cx| {
                        if view.should_close(cx) {
                            window.remove_window();
                        }
                    })),
            );

        h_flex()
            .size_full()
            .items_stretch()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .w(px(530.))
                    .max_w(relative(0.55))
                    .min_w(px(340.))
                    .child(
                        div()
                            .id("backup-form")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .p_5()
                                    .gap_5()
                                    .child(header)
                                    .child(
                                        v_flex()
                                            .gap_2()
                                            .child("Game version")
                                            .child(version),
                                    )
                                    .child(self.path_row(FolderField::Source, cx))
                                    .child(self.path_row(FolderField::Destination, cx))
                                    .child(self.status_panel(cx)),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .border_t_1()
                            .border_color(theme.border)
                            .child(actions),
                    ),
            )
            .child(self.archive_browser(cx))
    }
}
