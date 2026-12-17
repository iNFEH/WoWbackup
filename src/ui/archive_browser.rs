//! The backup list and its restore and delete actions.

use std::time::Duration;

use gpui_kit::{
    App, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Task, Window,
    component::{
        ActiveTheme, Disableable, WindowExt,
        button::{Button, ButtonVariant},
        h_flex,
        menu::{ContextMenuExt, PopupMenuItem},
        v_flex,
    },
    div,
    prelude::FluentBuilder,
    px,
};

use super::BackupWindow;
use crate::{
    archives::{Archive, PreparedRestore, list_archives},
    settings::expand_path,
};

#[derive(Default)]
pub(super) struct ArchiveBrowser {
    entries: Vec<Archive>,
    list_error: Option<String>,
    refresh: Option<Task<()>>,
    message: Option<Result<String, String>>,
    pub(super) activity: Option<&'static str>,
}

impl BackupWindow {
    pub(super) fn refresh_archives(&mut self, cx: &mut Context<Self>) {
        self.archives.entries.clear();
        self.archives.list_error = None;
        self.archives.refresh = None;
        let text = self.destination.read(cx).value();
        if !text.trim().is_empty() {
            let path = expand_path(text.as_ref());
            let executor = cx.background_executor().clone();
            self.archives.refresh = Some(cx.spawn(async move |view, cx| {
                // Typing in the path field can trigger several changes in quick succession.
                executor.timer(Duration::from_millis(180)).await;
                let result = executor.spawn(async move { list_archives(&path) }).await;
                let _ = view.update(cx, |view, cx| {
                    match result {
                        Ok(entries) => view.archives.entries = entries,
                        Err(error) => {
                            view.archives.list_error = Some(error.to_string())
                        }
                    }
                    view.archives.refresh = None;
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    fn begin_archive_action(
        &mut self,
        archive: &Archive,
        activity: &'static str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.controls_disabled()
            || !self
                .archives
                .entries
                .iter()
                .any(|entry| entry.path == archive.path)
        {
            return false;
        }
        self.close_blocked = false;
        self.archives.message = None;
        self.archives.activity = Some(activity);
        cx.notify();
        true
    }

    fn finish_archive_action(
        &mut self,
        message: Option<Result<String, String>>,
        cx: &mut Context<Self>,
    ) {
        self.archives.activity = None;
        self.archives.message = message;
        self.refresh_archives(cx);
    }

    fn delete_archive(
        &mut self,
        archive: Archive,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.begin_archive_action(&archive, "Confirm deletion…", cx) {
            return;
        }
        let prompt = confirm(
            window,
            cx,
            "Permanently delete this backup?",
            archive.path.display().to_string(),
            "Delete",
        );
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = if prompt.recv().await == Ok(true) {
                Some(
                    executor
                        .spawn(async move {
                            archive
                                .delete()
                                .map(|()| format!("Deleted {}", archive.name))
                                .map_err(|error| error.to_string())
                        })
                        .await,
                )
            } else {
                None
            };
            let _ = view.update(cx, |view, cx| view.finish_archive_action(result, cx));
        })
        .detach();
    }

    fn restore_archive(
        &mut self,
        archive: Archive,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if archive.version.is_none()
            || !self.begin_archive_action(
                &archive,
                "Checking and extracting backup…",
                cx,
            )
        {
            return;
        }
        let source = self.source.read(cx).value();
        if source.trim().is_empty() {
            self.finish_archive_action(
                Some(Err(
                    "Choose your World of Warcraft folder before restoring.".into(),
                )),
                cx,
            );
            return;
        }
        let root = expand_path(source.as_ref());
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let prepared = executor.spawn(async move { PreparedRestore::prepare(&archive, &root) }).await;
            let result = match prepared {
                Ok(prepared) => {
                    let confirm = view.update_in(cx, |view, window, cx| {
                        view.archives.activity = Some("Confirm restore…");
                        cx.notify();
                        let detail = format!(
                            "Target: {}\nFolders to replace: {}\n\nClose World of Warcraft before continuing. Current files missing from the archive, including files skipped during backup, will be removed from these folders.",
                            prepared.target.display(), prepared.folders.join(", "),
                        );
                        confirm(
                            window,
                            cx,
                            "Replace your game folders?",
                            detail,
                            "Restore",
                        )
                    });
                    let accepted = match confirm {
                        Ok(confirm) => confirm.recv().await == Ok(true),
                        Err(_) => false,
                    };
                    if accepted {
                        let _ = view.update(cx, |view, cx| {
                            view.archives.activity = Some("Replacing game folders…");
                            cx.notify();
                        });
                        Some(executor.spawn(async move { install_restore(prepared) }).await)
                    } else {
                        executor.spawn(async move { drop(prepared) }).await;
                        None
                    }
                }
                Err(error) => Some(Err(error.to_string())),
            };
            let _ = view.update(cx, |view, cx| view.finish_archive_action(result, cx));
        }).detach();
    }

    pub(super) fn archive_browser(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = &cx.theme().tokens;
        let disabled = self.controls_disabled() || self.archives.refresh.is_some();
        let listing = v_flex()
            .id("archives-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .children(
                self.archives
                    .entries
                    .iter()
                    .map(|entry| self.archive_row(entry, disabled, cx)),
            );
        let hint = if self.archives.refresh.is_some() {
            Some("Reading the backup folder…")
        } else if self.destination.read(cx).value().trim().is_empty() {
            Some("Choose a backup destination to see its archives.")
        } else if self.archives.list_error.is_none() && self.archives.entries.is_empty()
        {
            Some("No backup archives found.")
        } else {
            None
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .border_l_1()
            .border_color(theme.border)
            .p_4()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Backups"),
                    )
                    .child(
                        Button::new("refresh-archives")
                            .outline()
                            .label("Refresh")
                            .disabled(disabled)
                            .on_click(
                                cx.listener(|view, _, _, cx| view.refresh_archives(cx)),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .px_2()
                    .child(div().flex_1().min_w_0().child("Name"))
                    .child(div().w(px(85.)).child("Version"))
                    .child(div().w(px(65.)).text_right().child("Size")),
            )
            .when_some(hint, |pane, hint| {
                pane.child(div().px_2().text_color(theme.muted_foreground).child(hint))
            })
            .when_some(self.archives.list_error.clone(), |pane, error| {
                pane.child(div().px_2().text_color(theme.danger).child(error))
            })
            .child(listing)
            .when(
                !self.archives.entries.is_empty() && self.archives.activity.is_none(),
                |pane| {
                    pane.child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Right-click a backup to restore or delete it."),
                    )
                },
            )
            .when_some(self.archives.activity, |pane, activity| {
                pane.child(activity)
            })
            .when_some(self.archives.message.clone(), |pane, message| {
                pane.child(match message {
                    Ok(text) => div().child(text),
                    Err(text) => div().text_color(theme.danger).child(text),
                })
            })
    }

    fn archive_row(
        &self,
        archive: &Archive,
        disabled: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = &cx.theme().tokens;
        let name = archive.name.clone();
        let version = archive.version.map_or("Unknown", |version| version.name());
        let selected = archive.clone();
        let view = cx.weak_entity();
        h_flex()
            .id(name.clone())
            .gap_2()
            .rounded_sm()
            .px_2()
            .py_1()
            .text_sm()
            .hover(|row| row.bg(theme.muted))
            .child(div().flex_1().truncate().child(name))
            .child(div().w(px(85.)).child(version))
            .child(
                div()
                    .w(px(65.))
                    .text_right()
                    .child(display_size(archive.size)),
            )
            .context_menu(move |menu, _, _| {
                let restore_view = view.clone();
                let delete_view = view.clone();
                let restore = selected.clone();
                let delete = selected.clone();
                menu.item(
                    PopupMenuItem::new("Restore…")
                        .disabled(disabled || selected.version.is_none())
                        .on_click(move |_, window, cx| {
                            let _ = restore_view.update(cx, |view, cx| {
                                view.restore_archive(restore.clone(), window, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new("Delete…").disabled(disabled).on_click(
                        move |_, window, cx| {
                            let _ = delete_view.update(cx, |view, cx| {
                                view.delete_archive(delete.clone(), window, cx);
                            });
                        },
                    ),
                )
            })
    }
}

fn confirm(
    window: &mut Window,
    cx: &mut App,
    title: &'static str,
    detail: String,
    action: &'static str,
) -> async_channel::Receiver<bool> {
    let (respond, answer) = async_channel::bounded(1);
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let accept = respond.clone();
        let cancel = respond.clone();
        dialog
            .confirm()
            .centered()
            .width(px(520.))
            .title(title)
            .description(div().w_full().whitespace_normal().child(detail.clone()))
            .ok_text(action)
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, _| {
                let _ = accept.try_send(true);
                true
            })
            .on_close(move |_, _, _| {
                let _ = cancel.try_send(false);
            })
    });
    answer
}

fn install_restore(prepared: PreparedRestore) -> Result<String, String> {
    let restored = prepared.install().map_err(|error| error.to_string())?;
    let mut message = format!("Restored to {}", restored.target.display());
    if let Some(path) = restored.cleanup_needed {
        message.push_str(&format!(
            ". Could not remove temporary files at {}",
            path.display()
        ));
    }
    Ok(message)
}

fn display_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;
    match bytes {
        GIB.. => format!("{:.1} GiB", bytes as f64 / GIB as f64),
        MIB.. => format!("{:.1} MiB", bytes as f64 / MIB as f64),
        KIB.. => format!("{:.1} KiB", bytes as f64 / KIB as f64),
        _ => format!("{bytes} B"),
    }
}
