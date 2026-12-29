use super::*;
use crate::ui::{file_viewer::format_bytes, overlay::popup_shadow};
use githalo::archive::Report;

pub(in crate::ui) struct Job {
    progress: Arc<Progress>,
    picker: Option<Entity<Picker>>,
    path: PathBuf,
    result: Option<Result<Report, String>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Ordering::Release);
    }
}
impl Job {
    pub(super) fn running(&self) -> bool {
        self.result.is_none()
    }
}

impl Picker {
    pub(super) fn save(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.ready(cx) {
            return;
        }
        let req = self.request();
        let filename = format!(
            "{}{}",
            self.page.name.read(cx).text(),
            self.format.extension()
        );
        let entity = cx.entity();
        let replace = self.existing.take();
        let dir = self
            .target
            .root
            .parent()
            .unwrap_or(&self.target.root)
            .to_owned();
        self.save_error = None;
        self.prompting = true;
        cx.notify();
        let _ = self.owner.update(cx, |view, cx| {
            if let Some(path) = replace {
                view.start_archive(entity, req, path, true, w, cx);
            } else {
                view.choose_archive_target(entity, req, dir, filename, w, cx);
            }
        });
    }
}

fn existing_file(dest: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(dest) {
        Ok(m) if m.is_file() => Ok(true),
        Ok(_) => Err(tr!(ARCHIVE_BAD_NAME).to_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

impl DesktopView {
    fn choose_archive_target(
        &mut self,
        picker: Entity<Picker>,
        req: Request,
        dir: PathBuf,
        filename: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.path_prompt_open = true;
        let prompt = cx.prompt_for_new_path(&dir, Some(&filename));
        cx.spawn_in(w, async move |weak, cx| {
            let choice = match prompt.await {
                Ok(Ok(Some(dest))) => {
                    cx.background_executor()
                        .spawn(
                            async move { existing_file(&dest).map(|exists| Some((dest, exists))) },
                        )
                        .await
                }
                Ok(Ok(None)) | Err(_) => Ok(None),
                Ok(Err(e)) => Err(e.to_string()),
            };
            let _ = weak.update_in(cx, |view, w, cx| {
                view.path_prompt_open = false;
                view.suppress_activation_reload(Duration::from_millis(1500));
                let dest = picker.update(cx, |p, cx| {
                    p.prompting = false;
                    cx.notify();
                    let (dest, exists) = match choice {
                        Ok(Some(pair)) => pair,
                        Ok(None) => return None,
                        Err(e) => {
                            p.save_error = Some(e);
                            return None;
                        }
                    };
                    if let Err(e) = req.stem(&dest) {
                        p.save_error = Some(e);
                        return None;
                    }
                    // Portals do not uniformly ask about overwrites. A new
                    // destination is always published with no-clobber semantics.
                    if exists {
                        p.existing = Some(dest);
                        return None;
                    }
                    Some(dest)
                });
                if let Some(dest) = dest {
                    view.start_archive(picker, req, dest, false, w, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn start_archive(
        &mut self,
        picker: Entity<Picker>,
        req: Request,
        path: PathBuf,
        replace: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Overlay::Dialog(Dialog::Archive(form))) = &self.overlay else {
            return;
        };
        if form.picker != picker
            || self.active_worktree() != Some(&form.target)
            || self.archive_job.as_ref().is_some_and(Job::running)
        {
            return;
        }
        let root = form.target.root.clone();
        let progress = Arc::new(Progress::default());
        let observer = progress.clone();
        self.archive_job = Some(Job {
            picker: Some(picker),
            path: path.clone(),
            progress: progress.clone(),
            result: None,
        });
        self.close_overlay(w, cx);
        cx.spawn(async move |weak, cx| {
            let mut last = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                if !weak
                    .update(cx, |v, cx| {
                        if !v
                            .archive_job
                            .as_ref()
                            .is_some_and(|j| j.running() && Arc::ptr_eq(&j.progress, &observer))
                        {
                            return false;
                        }
                        let n = observer.written.load(Ordering::Relaxed);
                        if n != last {
                            last = n;
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
        // GPUI may tear down the last window before a worker has unwound.
        // Keep an application-level barrier just for the lifetime of this job.
        let (finished, drain) = async_channel::bounded::<()>(1);
        let stop = progress.clone();
        let quit_guard = App::on_app_quit(cx, move |_| {
            stop.cancel.store(true, Ordering::Release);
            let drain = drain.clone();
            async move {
                let _ = drain.recv().await;
            }
        });
        cx.spawn(async move |weak, cx| {
            let work = progress.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let result = req.write(&root, &path, replace, &work);
                    drop(finished);
                    result
                })
                .await;
            drop(quit_guard);
            let _ = weak.update(cx, |v, cx| {
                if let Some(job) = &mut v.archive_job
                    && Arc::ptr_eq(&job.progress, &progress)
                {
                    if result.is_ok() {
                        // The result banner needs no manifest or directory index.
                        job.picker = None;
                    } else if let Some(picker) = &job.picker {
                        picker.update(cx, |p, cx| {
                            p.prompting = false;
                            p.save_error = result
                                .as_ref()
                                .err()
                                .filter(|_| !progress.cancel.load(Ordering::Acquire))
                                .cloned();
                            cx.notify();
                        });
                    }
                    job.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(in crate::ui) fn archive_toast(&self, cx: &mut Context<Self>) -> Option<Div> {
        let job = self.archive_job.as_ref()?;
        if !matches!(
            &self.overlay,
            None | Some(Overlay::Dialog(
                Dialog::CompareRevisions(_) | Dialog::BranchCompare(_)
            ))
        ) {
            return None;
        }
        let t = theme();
        let name = job.path.file_name()?.to_string_lossy();
        let cancelled = job.progress.cancel.load(Ordering::Acquire);
        let n = job.progress.written.load(Ordering::Relaxed);
        let (title, detail, icon_kind, color) = match &job.result {
            Some(Ok(report)) => (
                tr_format!(ArchiveComplete, name),
                tr_format!(
                    ArchiveWritten,
                    count = report.files,
                    size = format_bytes(report.bytes)
                ),
                Icon::Check,
                t.brand_text,
            ),
            Some(Err(_)) if cancelled => (
                tr!(ARCHIVE_CANCELLED).into(),
                name.to_string(),
                Icon::DownloadTray,
                t.muted,
            ),
            Some(Err(e)) => (
                tr!(ARCHIVE_FAILED).to_string(),
                e.clone(),
                Icon::Close,
                t.error,
            ),
            None => (
                tr_format!(ArchiveWriting, name),
                if cancelled {
                    tr!(ARCHIVE_CANCELLING).to_owned()
                } else {
                    tr_format!(ArchiveProgress, count = n)
                },
                Icon::DownloadTray,
                t.brand_text,
            ),
        };
        let path = job.path.clone();
        let can_retry = job
            .picker
            .as_ref()
            .is_some_and(|p| self.active_worktree() == Some(&p.read(cx).target));
        Some(
            div()
                .absolute()
                .bottom(px(32.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("archive-job")
                        .occlude()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .max_w_full()
                        .w(px(536.))
                        .px(px(14.))
                        .py(px(10.))
                        .rounded(px(10.))
                        .bg(rgb(t.panel))
                        .border_1()
                        .border_color(rgb(t.border_strong))
                        .shadow(popup_shadow())
                        .child(icon(icon_kind, color))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(elide(title).font_weight(FontWeight::MEDIUM))
                                .child(
                                    elide(detail.clone())
                                        .text_size(px(12.))
                                        .text_color(rgb(t.muted))
                                        .id("archive-detail")
                                        .tooltip(tooltip(detail)),
                                ),
                        )
                        .when(job.running(), |row| {
                            row.child(
                                command_button(
                                    "archive-stop",
                                    tr!(COMMON_CANCEL),
                                    false,
                                    !cancelled,
                                )
                                .when(!cancelled, |b| {
                                    b.on_click(cx.listener(|v, _, _, cx| {
                                        if let Some(j) = &v.archive_job {
                                            j.progress.cancel.store(true, Ordering::Release);
                                            cx.notify();
                                        }
                                    }))
                                }),
                            )
                        })
                        .when(matches!(job.result, Some(Ok(_))), |row| {
                            row.child(
                                text_button(
                                    "archive-reveal",
                                    if cfg!(target_os = "macos") {
                                        tr!(COMMON_REVEAL_FINDER)
                                    } else {
                                        tr!(COMMON_REVEAL_FILE_MANAGER)
                                    },
                                    false,
                                )
                                .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&path))),
                            )
                        })
                        .when(can_retry && matches!(job.result, Some(Err(_))), |row| {
                            row.child(
                                text_button("archive-return", tr!(ARCHIVE_RETRY), false).on_click(
                                    cx.listener(|v, _, w, cx| {
                                        if let Some(mut job) = v.archive_job.take()
                                            && let Some(picker) = job.picker.take()
                                        {
                                            v.show_archive(picker, w, cx);
                                        }
                                    }),
                                ),
                            )
                        })
                        .when(!job.running(), |row| {
                            row.child(
                                icon_button("archive-job-close", Icon::Close, tr!(COMMON_CLOSE))
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.archive_job = None;
                                        cx.notify();
                                    })),
                            )
                        }),
                ),
        )
    }
}
