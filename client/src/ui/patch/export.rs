use super::*;

#[derive(Clone)]
struct Entry {
    oid: String,
    subject: String,
    author: String,
    merge: bool,
}

pub(in crate::ui) struct Export {
    target: WorktreeTarget,
    entries: Arc<[Entry]>,
    work: Owner,
    bytes: Option<Arc<[u8]>>,
    keep_subject: bool,
    error: Option<String>,
    saving: bool,
    replace: Option<PathBuf>,
    saved: Option<PathBuf>,
    scroll: UniformListScrollHandle,
    scrollbar: ListScrollbar,
}

pub(in crate::ui) fn export_item<'a>(
    target: WorktreeTarget,
    commits: impl Iterator<Item = &'a Commit>,
    cx: &mut Context<DesktopView>,
) -> AnyElement {
    let entries: Arc<[_]> = commits
        .take(patch::MAX_COMMITS + 1)
        .map(|c| Entry {
            oid: c.oid.clone(),
            subject: c.subject.clone(),
            author: c.author.clone(),
            merge: c.parents.len() > 1,
        })
        .collect();
    let label = if entries.len() > 1 && entries.len() <= patch::MAX_COMMITS {
        tr_format!(PatchExportMany, count = entries.len())
    } else {
        tr!(PATCH_EXPORT_MENU).to_owned()
    };
    menu_item(
        "context-export-patch",
        label,
        None,
        cx,
        move |v, _, w, cx| {
            if v.active_worktree() != Some(&target) {
                v.close_overlay(w, cx);
                return;
            }
            if entries.len() > patch::MAX_COMMITS || entries.is_empty() {
                v.notice = Some(tr!(PATCH_TOO_MANY).into());
                v.close_overlay(w, cx);
                return;
            }
            let issue = entries
                .iter()
                .any(|c| c.merge)
                .then(|| tr!(PATCH_NO_MERGE).to_owned());
            let form = Export {
                target: target.clone(),
                entries: entries.clone(),
                work: Owner::default(),
                bytes: None,
                keep_subject: false,
                error: issue.clone(),
                saving: false,
                replace: None,
                saved: None,
                scroll: UniformListScrollHandle::new(),
                scrollbar: Default::default(),
            };
            let token = form.work.0.clone();
            v.open_confirmation(Dialog::ExportPatch(Box::new(form)), w, cx);
            if issue.is_some() {
                return;
            }
            let ids: Vec<_> = entries.iter().map(|c| c.oid.clone()).collect();
            let target = target.clone();
            cx.spawn(async move |weak, cx| {
                let cancel = token.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let bytes = patch::export(&target, &ids, &cancel)?;
                        let keep = patch::requires_keep(&bytes);
                        Ok::<_, String>((Arc::<[u8]>::from(bytes), keep))
                    })
                    .await;
                let _ = weak.update(cx, |v, cx| {
                    if let Some(Overlay::Dialog(Dialog::ExportPatch(f))) = &mut v.overlay
                        && f.work.owns(&token)
                    {
                        match result {
                            Ok((bytes, keep)) => {
                                f.keep_subject = keep;
                                f.bytes = Some(bytes);
                            }
                            Err(e) => f.error = Some(e),
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        },
    )
}
impl DesktopView {
    fn save_commit_patch(&mut self, cx: &mut Context<Self>) {
        if self.path_prompt_open {
            return;
        }
        let Some(Overlay::Dialog(Dialog::ExportPatch(form))) = &mut self.overlay else {
            return;
        };
        if form.saving {
            return;
        }
        let Some(bytes) = form.bytes.clone() else {
            return;
        };
        let count = form.entries.len();
        let short = |i: usize| &form.entries[i].oid[..8];
        let filename = if count == 1 {
            format!("{}.patch", short(0))
        } else {
            format!("{}-{}.patch", short(count - 1), short(0))
        };
        let token = form.work.0.clone();
        let existing = form.replace.take();
        let prompt = existing.is_none().then(|| {
            cx.prompt_for_new_path(
                form.target.root.parent().unwrap_or(&form.target.root),
                Some(&filename),
            )
        });
        self.path_prompt_open = prompt.is_some();
        form.saving = true;
        form.error = None;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let replace = existing.is_some();
            let chosen = if let Some(prompt) = prompt {
                match prompt.await {
                    Ok(Ok(path)) => Ok(path),
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(_) => Ok(None),
                }
            } else {
                Ok(existing)
            };
            let dest = weak.update(cx, |v, cx| {
                v.path_prompt_open = false;
                v.suppress_activation_reload(Duration::from_millis(1500));
                let Some(Overlay::Dialog(Dialog::ExportPatch(f))) = &mut v.overlay else {
                    return None;
                };
                if !f.work.owns(&token) {
                    return None;
                }
                cx.notify();
                match chosen {
                    Ok(Some(path)) => Some(path),
                    other => {
                        f.saving = false;
                        f.error = other.err();
                        None
                    }
                }
            });
            let Ok(Some(dest)) = dest else { return };
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    if !dest
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("patch"))
                    {
                        return Err(tr!(PATCH_SAVE_EXTENSION).to_owned());
                    }
                    match std::fs::symlink_metadata(&dest) {
                        Ok(m) if !m.is_file() => return Err(tr!(PATCH_BAD_PATH).to_owned()),
                        Ok(_) if !replace => return Ok((dest, false)),
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                            return Err(e.to_string());
                        }
                        _ => {}
                    }
                    patch::save(&dest, &bytes, replace)?;
                    Ok((dest, true))
                })
                .await;
            let _ = weak.update(cx, |v, cx| {
                if let Some(Overlay::Dialog(Dialog::ExportPatch(f))) = &mut v.overlay
                    && f.work.owns(&token)
                {
                    f.saving = false;
                    match outcome {
                        Ok((dest, false)) => f.replace = Some(dest),
                        Ok((dest, true)) => {
                            f.saved = Some(dest);
                            f.bytes = None;
                        }
                        Err(error) => f.error = Some(error),
                    }
                    cx.notify();
                } else if let Err(e) = outcome {
                    v.notice = Some(e);
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(in crate::ui) fn export_patch_dialog(
        &self,
        f: &Export,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let count = f.entries.len();
        let entries = f.entries.clone();
        let list = uniform_list(
            "mail-export-commits",
            count,
            move |range: Range<usize>, _, _| {
                range
                    .map(|i| {
                        let e = &entries[count - i - 1];
                        let tip = format!("{}\n{}\n{}", e.subject, e.author, e.oid);
                        render::line()
                            .id(("export-patch-commit", i))
                            .tooltip(tooltip(tip))
                            .h(px(47.))
                            .px(px(10.))
                            .child(pill(
                                e.oid[..8].to_owned(),
                                t.accent_bg,
                                t.accent_border,
                                t.link,
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(elide(e.subject.clone()).font_weight(FontWeight::MEDIUM))
                                    .child(
                                        elide(e.author.clone())
                                            .text_size(px(12.))
                                            .text_color(rgb(t.muted)),
                                    ),
                            )
                    })
                    .collect()
            },
        )
        .track_scroll(&f.scroll)
        .flex_1()
        .h_full()
        .min_w_0();
        let (status, color) = if let Some(saved) = &f.saved {
            (tr_format!(PatchSaved, path = saved.display()), t.brand_text)
        } else if let Some(msg) = &f.error {
            (msg.clone(), t.error)
        } else if let Some(path) = &f.replace {
            (tr_format!(PatchReplace, path = path.display()), t.warning)
        } else if f.saving {
            (tr!(PATCH_SAVING).to_owned(), t.muted)
        } else if let Some(bytes) = &f.bytes {
            (
                crate::ui::file_viewer::format_bytes(bytes.len() as u64),
                t.muted,
            )
        } else {
            (tr!(PATCH_PREPARING).to_owned(), t.muted)
        };
        let enabled = f.bytes.is_some() && !f.saving;
        let summary = if count == 1 {
            tr!(PATCH_EXPORT_SINGLE).to_owned()
        } else {
            tr_format!(PatchExportSequence, count)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                render::line()
                    .child(icon(Icon::DownloadTray, t.brand_text))
                    .child(dialog_heading(tr!(PATCH_EXPORT_TITLE)))
                    .child(div().flex_1())
                    .child(render::close(cx)),
            )
            .child(
                render::line()
                    .child(elide(render::repo_name(&f.target)).font_weight(FontWeight::MEDIUM))
                    .child(elide(summary).text_color(rgb(t.muted))),
            )
            .child(
                render::panel()
                    .h(px(47. * count.min(6) as f32 + 2.).min((height - px(272.)).max(px(49.))))
                    .child(with_vertical_scrollbar(
                        list,
                        &f.scroll,
                        &f.scrollbar,
                        "patch-export-scroll",
                    )),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(rgb(t.muted))
                    .child(if f.keep_subject {
                        tr!(PATCH_EXPORT_KEEP_HINT)
                    } else {
                        tr!(PATCH_EXPORT_HINT)
                    }),
            )
            .child(
                render::line()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(rgb(t.border))
                    .child(
                        elide(status.clone())
                            .text_ellipsis_middle()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(rgb(color))
                            .id("patch-export-info")
                            .tooltip(tooltip(status)),
                    )
                    .child(
                        text_button(
                            "patch-export-cancel",
                            if f.saved.is_some() || f.error.is_some() {
                                tr!(COMMON_CLOSE)
                            } else {
                                tr!(COMMON_CANCEL)
                            },
                            false,
                        )
                        .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                    )
                    .when_some(f.saved.clone(), |bar, path| {
                        bar.child(
                            text_button(
                                "patch-export-show",
                                if cfg!(target_os = "macos") {
                                    tr!(COMMON_REVEAL_FINDER)
                                } else {
                                    tr!(COMMON_REVEAL_FILE_MANAGER)
                                },
                                true,
                            )
                            .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&path))),
                        )
                    })
                    .when(f.saved.is_none(), |bar| {
                        bar.child(
                            command_button(
                                "patch-export-save",
                                if f.replace.is_some() {
                                    tr!(PATCH_REPLACE_ACTION)
                                } else {
                                    tr!(PATCH_EXPORT_ACTION)
                                },
                                true,
                                enabled,
                            )
                            .when(enabled, |b| {
                                b.on_click(cx.listener(|v, _, _, cx| v.save_commit_patch(cx)))
                            }),
                        )
                    }),
            )
    }
}
