//! The tree and the read-only version tab share the same menu and restore review.
use super::*;
use crate::ui::history::mono_font;
use crate::ui::operations::review_label;
use crate::ui::overlay::{MenuKind, menu_item};
use githalo::commit_tree::Kind;
use githalo::history_ops::{FileVersion, RestoreReview, RestoreState};
use gpui::{Point, rems};
use std::sync::Arc;
use std::time::Duration;

pub(in crate::ui) struct RestoreDialog {
    file: Arc<FileVersion>,
    request: Arc<()>,
    result: Option<Result<Arc<RestoreReview>, String>>,
}

impl DesktopView {
    fn current_version(&self, file: &FileVersion) -> bool {
        self.active_worktree() == Some(&file.target) && self.accepts_snapshot(&file.commit)
    }

    pub(super) fn open_snapshot_tab_menu(
        &mut self,
        id: u64,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.custom_tabs.active().filter(|t| t.id == id) else {
            return;
        };
        let CustomMainTabKind::RepoVersion {
            target,
            path,
            oid,
            snapshot: Some(source),
            ..
        } = &tab.kind
        else {
            return;
        };
        if !matches!(source.1, Kind::File | Kind::Executable) {
            return;
        }
        let file = Arc::new(FileVersion {
            target: target.clone(),
            commit: oid.clone(),
            path: path.clone(),
            blob: source.0.clone(),
            executable: source.1 == Kind::Executable,
        });
        if self.current_version(&file) {
            self.open_menu(MenuKind::SnapshotFile(file), anchor, window, cx);
        }
    }

    pub(in crate::ui) fn snapshot_file_menu(
        &self,
        file: &Arc<FileVersion>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let save = file.clone();
        let restore = file.clone();
        let copy = file.clone();
        let writable = self.can_start_repo_op();
        vec![
            ctx_item(
                "snapshot-save-as",
                tr!(SNAPSHOT_SAVE_AS),
                None,
                None,
                self.snapshot.saving.is_none() && !self.path_prompt_open,
                None,
                cx,
                move |view, _, window, cx| {
                    if view.current_version(&save) && view.snapshot.saving.is_none() {
                        let file = save.clone();
                        view.begin_path_prompt(window, cx, move |view, cx| {
                            view.save_snapshot(file, cx)
                        });
                    } else {
                        view.close_overlay(window, cx);
                    }
                },
            ),
            ctx_item(
                "snapshot-restore",
                tr!(SNAPSHOT_RESTORE_ACTION),
                None,
                (!writable).then(|| tr!(CHANGE_WORKTREE_BUSY).to_owned()),
                writable,
                None,
                cx,
                move |view, _, window, cx| view.review_file(restore.clone(), window, cx),
            ),
            menu_rule(),
            menu_item(
                "snapshot-copy-path",
                tr!(COMMON_COPY_RELATIVE_PATH),
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        copy.path.to_string_lossy().into_owned(),
                    ));
                    view.notice = Some(tr!(CHANGE_COPIED_RELATIVE_PATH).into());
                    cx.notify();
                },
            ),
        ]
    }

    fn save_snapshot(&mut self, file: Arc<FileVersion>, cx: &mut Context<Self>) {
        if !self.current_version(&file) {
            self.path_prompt_open = false;
            return;
        }
        let name = file_name(&file.path);
        let dir = file.target.root.parent().unwrap_or(&file.target.root);
        let prompt = cx.prompt_for_new_path(dir, Some(&name));
        cx.spawn(async move |weak, cx| {
            let result = prompt.await;
            let Ok(Some(dest)) = weak.update(cx, |view, cx| {
                view.path_prompt_open = false;
                view.suppress_activation_reload(Duration::from_millis(1500));
                if !view.current_version(&file) {
                    return None;
                }
                match result {
                    Ok(Ok(Some(dest))) => {
                        view.snapshot.saving = Some(file.clone());
                        cx.notify();
                        Some(dest)
                    }
                    Ok(Ok(None)) => None,
                    _ => {
                        view.notice = Some(tr!(SNAPSHOT_PROMPT_FAILED).into());
                        cx.notify();
                        None
                    }
                }
            }) else {
                return;
            };
            let job = file.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    job.save_as(&dest)
                        .map(|()| tr_format!(WorkspaceDetailsSavedFile, path = dest.display()))
                })
                .await;
            let _ = weak.update(cx, |view, cx| {
                if view
                    .snapshot
                    .saving
                    .as_ref()
                    .is_some_and(|job| Arc::ptr_eq(job, &file))
                {
                    view.snapshot.saving = None;
                    view.notice = Some(result.unwrap_or_else(|err| err));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn review_file(&mut self, file: Arc<FileVersion>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.current_version(&file) || !self.can_start_repo_op() {
            self.close_overlay(window, cx);
            return;
        }
        let request = Arc::new(());
        let pending = Arc::downgrade(&request);
        let dirty = self.file_viewer_ui.is_dirty(&file.path, cx);
        self.open_confirmation(
            Dialog::RestoreFile(RestoreDialog {
                file: file.clone(),
                request,
                result: dirty.then(|| Err(tr!(EDITOR_SAVE_DRAFT_FIRST).into())),
            }),
            window,
            cx,
        );
        if dirty {
            return;
        }
        cx.spawn(async move |weak, cx| {
            let token = pending.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    file.review_restore(|| token.strong_count() != 0)
                        .map(Arc::new)
                })
                .await;
            let _ = weak.update(cx, |view, cx| {
                if let Some(Overlay::Dialog(Dialog::RestoreFile(form))) = &mut view.overlay
                    && pending.ptr_eq(&Arc::downgrade(&form.request))
                {
                    form.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn submit_file_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::RestoreFile(form))) = &self.overlay else {
            return;
        };
        let Some(Ok(review)) = &form.result else {
            return;
        };
        if !self.current_version(review.file())
            || !self.can_start_repo_op()
            || review.state() == RestoreState::Identical
            || self.file_viewer_ui.is_dirty(&review.file().path, cx)
        {
            return;
        }
        let review = review.clone();
        self.notice = None;
        self.dismiss_overlay_after_submit(window, cx);
        self.dispatch_repo_op(RepoOpAction::RestoreFile(review), cx);
    }

    pub(in crate::ui) fn restore_file_dialog(
        &self,
        form: &RestoreDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let file = &form.file;
        let ready = form.result.as_ref().and_then(|r| r.as_ref().ok());
        let state = ready.map(|review| review.state());
        let warning = matches!(
            state,
            Some(RestoreState::Modified | RestoreState::Untracked)
        );
        let stale = !self.current_version(file);
        let dirty = self.file_viewer_ui.is_dirty(&file.path, cx);
        let busy = !self.can_start_repo_op();
        let enabled =
            ready.is_some() && !stale && !busy && !dirty && state != Some(RestoreState::Identical);
        let error = if stale {
            Some(tr!(SNAPSHOT_CHANGED))
        } else if dirty {
            Some(tr!(EDITOR_SAVE_DRAFT_FIRST))
        } else if busy {
            Some(tr!(CHANGE_WORKTREE_BUSY))
        } else {
            form.result
                .as_ref()
                .and_then(|r| r.as_ref().err())
                .map(String::as_str)
        };
        let message = error.unwrap_or_else(|| match state {
            None => tr!(COMMIT_CHECKING_INDEX_LOCAL_FILES),
            Some(RestoreState::Identical) => tr!(SNAPSHOT_RESTORE_IDENTICAL),
            Some(RestoreState::Missing) => tr!(SNAPSHOT_RESTORE_MISSING),
            Some(RestoreState::Modified) => tr!(SNAPSHOT_RESTORE_DIRTY),
            Some(RestoreState::Untracked) => tr!(SNAPSHOT_RESTORE_UNTRACKED),
            Some(RestoreState::Clean) => tr!(SNAPSHOT_RESTORE_INFO),
        });
        let path = file
            .path
            .display()
            .to_string()
            .replace(['\n', '\r', '\t'], " ");
        let root = githalo::platform::display_path(&file.target.root)
            .display()
            .to_string();
        let action = if warning {
            danger_button("restore-reviewed-file", tr!(SNAPSHOT_REPLACE), enabled)
        } else {
            command_button(
                "restore-reviewed-file",
                tr!(SHELF_PANEL_RESTORE_FILE),
                true,
                enabled,
            )
        };
        let retry = file.clone();
        let failed = matches!(form.result, Some(Err(_))) && !dirty && !stale && !busy;
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_size(rems(0.80))
            .child(dialog_heading(tr!(SNAPSHOT_RESTORE)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .p(px(10.))
                    .rounded(px(6.))
                    .bg(rgb(theme().card))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(file_type_icon(&file.path))
                            .child(
                                elide(path.clone())
                                    .text_ellipsis_middle()
                                    .min_w_0()
                                    .flex_1()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .id("restore-path")
                                    .tooltip(tooltip(path)),
                            )
                            .when_some(ready, |row, review| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(rgb(theme().muted))
                                        .child(format_bytes(review.size() as u64)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(review_label(tr!(REPOSITORY_SOURCE_COMMIT)))
                            .child(
                                div()
                                    .id("restore-revision")
                                    .tooltip(tooltip(file.commit.clone()))
                                    .font_family(mono_font())
                                    .text_color(rgb(theme().brand_text))
                                    .child(short_hash(&file.commit).to_owned()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(review_label(tr!(WORKTREE_TARGET_WORKTREE)))
                            .child(
                                elide(root.clone())
                                    .text_ellipsis_middle()
                                    .min_w_0()
                                    .flex_1()
                                    .id("restore-root")
                                    .tooltip(tooltip(root)),
                            ),
                    ),
            )
            .child(
                div()
                    .min_h(rems(3.625))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .when(warning || error.is_some(), |s| {
                        s.bg(rgb(theme().warn_bg))
                            .rounded(px(5.))
                            .p(px(8.))
                            .text_color(rgb(theme().warning))
                    })
                    .child(message.to_owned())
                    .when(warning && error.is_none(), |s| {
                        s.child(tr!(SNAPSHOT_RESTORE_INFO))
                    }),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button(
                            "cancel-restore-file",
                            if state == Some(RestoreState::Identical) {
                                tr!(COMMON_CLOSE)
                            } else {
                                tr!(COMMON_CANCEL)
                            },
                            false,
                        )
                        .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                    )
                    .when(failed, |row| {
                        row.child(
                            text_button("retry-restore-file", tr!(COMMON_RETRY), true).on_click(
                                cx.listener(move |v, _, w, cx| v.review_file(retry.clone(), w, cx)),
                            ),
                        )
                    })
                    .when(!failed && state != Some(RestoreState::Identical), |row| {
                        row.child(action.when(enabled, |btn| {
                            btn.on_click(cx.listener(|v, _, w, cx| v.submit_file_restore(w, cx)))
                        }))
                    }),
            )
    }
}
