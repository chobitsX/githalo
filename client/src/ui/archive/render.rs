use super::*;
use crate::ui::branch_compare::with_vertical_scrollbar;
use gpui::AnyElement;
use std::ops::Range;

fn row() -> Div {
    div().flex().items_center().min_w_0().gap(px(8.))
}
fn secondary(text: impl Into<gpui::SharedString>) -> Div {
    elide(text)
        .text_size(px(12.))
        .text_color(rgb(theme().muted))
}
fn block() -> Div {
    div().flex().flex_col().min_w_0().gap(px(6.))
}
fn caption(text: &'static str) -> Div {
    elide(text)
        .w(px(72.))
        .flex_shrink_0()
        .text_color(rgb(theme().muted))
        .font_weight(FontWeight::MEDIUM)
}
fn label(change: Change) -> (&'static str, u32) {
    let t = theme();
    match change {
        Change::Snapshot => ("", t.muted),
        Change::Added => (tr!(COMMIT_ADDED), t.success),
        Change::Modified => (tr!(COMMIT_MODIFIED), t.link),
        Change::Renamed => (tr!(COMMIT_RENAMED), t.remote_text),
        Change::Deleted => (tr!(COMMIT_DELETED), t.error),
        Change::Excluded => (tr!(ARCHIVE_EXCLUDED), t.muted),
    }
}
fn small(id: &'static str, text: &'static str, enabled: bool) -> Control {
    command_button(id, text, false, enabled)
        .h(px(24.))
        .px(px(6.))
        .text_size(px(12.))
}

impl Picker {
    fn source(&self, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let (base, oid) = self.ends(self.page.reversed);
        let base = base.or_else(|| self.page.list.as_ref()?.manifest.base.as_deref());
        let before = base.map(short).unwrap_or_else(|| {
            if self.page.list.is_some() {
                tr!(ARCHIVE_EMPTY_TREE)
            } else {
                tr!(ARCHIVE_PARENT)
            }
        });
        let hash = oid.to_owned();
        let reversed = self.page.reversed;
        row()
            .w_full()
            .child(icon(Icon::RepoBook, t.muted))
            .child(
                elide(self.repo.clone())
                    .max_w(px(160.))
                    .text_ellipsis_middle()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(secondary("/"))
            .when(self.page.changes, |r| {
                r.child(pill(
                    before.to_owned(),
                    t.remote_bg,
                    t.remote_border,
                    t.remote_text,
                ))
                .child(secondary("→"))
                .child(secondary(tr!(ARCHIVE_TARGET)))
            })
            .child(pill(
                short(oid).to_owned(),
                t.accent_bg,
                t.accent_border,
                t.link,
            ))
            .when(self.base.is_some() && self.page.changes, |r| {
                r.child(
                    icon_button("archive-swap", Icon::Compare, tr!(ARCHIVE_SWAP))
                        .size(px(22.))
                        .on_click(cx.listener(move |v, _, _, cx| v.switch(true, !reversed, cx))),
                )
            })
            .child(div().flex_1())
            .child(
                icon_button("archive-copy", Icon::Copy, tr!(SETTINGS_COPY_HASH))
                    .size(px(23.))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(hash.clone()))
                    })),
            )
    }

    fn scope(&self, cx: &mut Context<Self>) -> Div {
        let p = &self.page;
        let reversed = p.reversed;
        let summary = if let Some(l) = &p.list {
            let m = &l.manifest;
            if p.changes {
                tr_format!(
                    ArchiveOverview,
                    added = m.added,
                    modified = m.selectable - m.added - m.renamed,
                    renamed = m.renamed,
                    deleted = m.deleted
                )
            } else {
                tr_format!(CommonFiles, count = m.selectable)
            }
        } else if p.changes && !p.reversed && !self.preview.is_empty() {
            tr_format!(CommonFiles, count = self.preview.len())
        } else if p.changes {
            tr!(ARCHIVE_CHANGES).into()
        } else {
            tr!(ARCHIVE_ALL).into()
        };
        let tabs = diff_toggle_group()
            .flex_1()
            .min_w_0()
            .children([false, true].into_iter().map(|changes| {
                let text = if changes {
                    tr!(ARCHIVE_CHANGES)
                } else {
                    tr!(ARCHIVE_SNAPSHOT)
                };
                diff_toggle_option(
                    ("archive-mode", changes as usize),
                    p.changes == changes,
                    true,
                )
                .aria_label(text)
                .flex_1()
                .justify_center()
                .h(px(26.))
                .child(text)
                .on_click(cx.listener(move |v, _, _, cx| v.switch(changes, reversed, cx)))
            }));
        let info = if p.changes {
            tr!(ARCHIVE_CHANGES_HINT)
        } else {
            tr!(ARCHIVE_FULL_HINT)
        };
        block()
            .child(row().child(caption(tr!(ARCHIVE_SCOPE))).child(tabs))
            .child(
                block()
                    .pl(px(80.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(rgb(theme().muted))
                            .child(info),
                    )
                    .child(
                        row().justify_between().child(secondary(summary)).child(
                            icon_text_button(
                                "archive-expand",
                                if p.expanded {
                                    Icon::ChevronUp
                                } else {
                                    Icon::ChevronDown
                                },
                                if p.expanded {
                                    tr!(ARCHIVE_COLLAPSE)
                                } else {
                                    tr!(ARCHIVE_EXPAND)
                                },
                                false,
                                true,
                            )
                            .text_size(px(12.))
                            .text_color(rgb(theme().brand_text))
                            .px(px(6.))
                            .h(px(24.))
                            .on_click(cx.listener(|v, _, _, cx| v.expand(cx))),
                        ),
                    ),
            )
    }

    fn file_row(&self, i: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let list = self.page.list.as_ref()?;
        let t = theme();
        let enabled = self.page.pending.is_none();
        let base = || {
            row()
                .id(("archive-item", i))
                .w_full()
                .h(px(27.))
                .px(px(8.))
                .gap(px(7.))
                .overflow_hidden()
        };
        let (local, depth, idx) = match list.tree.row(i) {
            Some(CompareFileRow::Directory {
                id,
                label,
                path,
                depth,
                expanded,
                file_count,
            }) => {
                let selected = list.selection.folders[id];
                let state = if selected == file_count {
                    CheckState::Checked
                } else if selected == 0 {
                    CheckState::Unchecked
                } else {
                    CheckState::Partial
                };
                let name = path.to_owned();
                let fold = icon_button(
                    ("archive-fold", id),
                    if expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    label,
                )
                .size(px(18.))
                .on_click(cx.listener(move |v, _, _, cx| {
                    cx.stop_propagation();
                    if let Some(l) = &mut v.page.list
                        && v.page.pending.is_none()
                    {
                        l.tree.toggle_dir(id);
                        cx.notify();
                    }
                }));
                let r = base()
                    .role(Role::CheckBox)
                    .aria_label(name.clone())
                    .tooltip(tooltip(name))
                    .pl(px(6. + 14. * depth.min(10) as f32))
                    .child(fold)
                    .child(tri_check_indicator(state))
                    .child(folder_type_icon(label, expanded))
                    .child(elide(label.to_owned()).flex_1())
                    .child(secondary(format!("{selected}/{file_count}")));
                return Some(
                    Control::row(r, false, enabled)
                        .when(enabled, |r| {
                            r.on_click(cx.listener(move |v, _, _, cx| v.bulk(Bulk::Folder(id), cx)))
                        })
                        .into_any_element(),
                );
            }
            Some(CompareFileRow::File {
                source_index,
                depth,
            }) => (
                Some(source_index),
                depth,
                *list.index.ids.get(source_index)?,
            ),
            None => (None, 0, *list.index.excluded.get(i - list.tree.len())?),
        };
        let f = &list.manifest.files[idx];
        let selected = list.selection.marks.get(idx).copied().unwrap_or(false);
        let (status, color) = label(f.change);
        let path = &f.path;
        let tip = f
            .previous
            .as_ref()
            .map_or_else(|| path.clone(), |old| format!("{old} → {path}"));
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let grouped = list.tree.is_grouped() && local.is_some();
        let r = base()
            .role(Role::CheckBox)
            .aria_label(tip.clone())
            .tooltip(tooltip(tip))
            .pl(px(if grouped {
                31. + 14. * depth.min(10) as f32
            } else {
                9.
            }))
            .child(check_indicator(selected).when(local.is_none(), |b| b.opacity(0.35)))
            .child(file_type_icon(Path::new(path)))
            .child(
                row()
                    .flex_1()
                    .overflow_hidden()
                    .child(
                        elide(name.to_owned())
                            .max_w_full()
                            .text_ellipsis_middle()
                            .text_color(rgb(if local.is_some() {
                                t.text
                            } else {
                                t.ignored_fg
                            })),
                    )
                    .when(!grouped && !parent.is_empty(), |r| {
                        r.child(secondary(parent.to_owned()).text_ellipsis_middle())
                    }),
            )
            .child(
                elide(status)
                    .text_color(rgb(color))
                    .flex_shrink_0()
                    .text_size(px(11.)),
            );
        Some(if let Some(id) = local {
            Control::row(r, false, enabled)
                .when(enabled, |r| {
                    r.on_click(cx.listener(move |v, _, _, cx| v.toggle(id, cx)))
                })
                .into_any_element()
        } else {
            r.into_any_element()
        })
    }
    fn file_list(&self, height: Pixels, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let page = &self.page;
        let Some(l) = &page.list else {
            // The original comparison is a read-only preview while the target
            // tree and export attributes are checked. It never authorizes a write.
            let show = page.changes && !page.reversed && !self.preview.is_empty();
            let list = block()
                .gap(px(0.))
                .h(height + px(40.))
                .border_1()
                .border_color(rgb(t.border))
                .overflow_hidden()
                .rounded(px(7.));
            if show {
                let cap = (f32::from(height) / 27.) as usize;
                return list
                    .child(
                        row()
                            .h(px(38.))
                            .px(px(10.))
                            .bg(rgb(t.chrome))
                            .child(secondary(tr!(ARCHIVE_VERIFYING))),
                    )
                    .children(self.preview.iter().take(cap).map(|f| {
                        row()
                            .h(px(27.))
                            .px(px(10.))
                            .child(file_type_icon(&f.path))
                            .child(secondary(f.path.display().to_string()).flex_1())
                            .child(secondary(f.status.clone()))
                    }));
            }
            return list
                .justify_center()
                .items_center()
                .bg(rgb(t.chrome))
                .child(secondary(if page.pending.is_some() {
                    tr!(ARCHIVE_READING)
                } else {
                    tr!(ARCHIVE_READ_ERROR)
                }));
        };
        let enabled = page.pending.is_none();
        let selectable = enabled && !l.index.ids.is_empty();
        let filtering = !l.query.is_empty();
        let other = l.selection.count - l.selection.visible;
        let tools = row()
            .w_full()
            .gap(px(5.))
            .p(px(5.))
            .bg(rgb(t.chrome))
            .border_b_1()
            .border_color(rgb(t.border))
            .child(div().min_w_0().flex_1().child(page.filter.clone()))
            .child(
                diff_toggle_group().children([true, false].into_iter().map(|grouped| {
                    let (icon_kind, tip) = if grouped {
                        (Icon::FolderHierarchy, tr!(ARCHIVE_TREE))
                    } else {
                        (Icon::FlatList, tr!(ARCHIVE_FLAT))
                    };
                    let active = grouped == l.tree.is_grouped();
                    let can = enabled && l.tree.has_directories();
                    available_icon_button(("archive-layout", grouped as usize), icon_kind, tip, can)
                        .size(px(24.))
                        .selected(active)
                        .when(can, |b| {
                            b.on_click(cx.listener(move |v, _, _, cx| {
                                if let Some(list) = &mut v.page.list {
                                    list.tree.set_grouped(grouped, None);
                                    v.page.grouped = grouped;
                                    v.page.scroll = UniformListScrollHandle::new();
                                    cx.notify();
                                }
                            }))
                        })
                })),
            )
            .child(
                small(
                    "archive-all",
                    if filtering {
                        tr!(ARCHIVE_ALL_MATCHES)
                    } else {
                        tr!(COMMON_SELECT_ALL)
                    },
                    selectable,
                )
                .when(selectable, |b| {
                    b.on_click(cx.listener(|v, _, _, cx| v.bulk(Bulk::All, cx)))
                }),
            )
            .child(
                small(
                    "archive-clear",
                    if filtering {
                        tr!(ARCHIVE_CLEAR_MATCHES)
                    } else {
                        tr!(CROSS_CLEAR)
                    },
                    selectable,
                )
                .when(selectable, |b| {
                    b.on_click(cx.listener(|v, _, _, cx| v.bulk(Bulk::Clear, cx)))
                }),
            );
        let len = l.tree.len() + l.index.excluded.len();
        let view = if len > 0 {
            let list = uniform_list(
                "archive-items",
                len,
                cx.processor(|v, range: Range<usize>, _, cx| {
                    range.filter_map(|i| v.file_row(i, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&page.scroll)
            .w_full()
            .h_full()
            .flex_1()
            .min_w_0();
            with_vertical_scrollbar(list, &page.scroll, &page.scrollbar, "archive-scrollbar")
        } else {
            row()
                .justify_center()
                .h_full()
                .child(secondary(if filtering {
                    tr!(ARCHIVE_NO_MATCH)
                } else {
                    tr!(ARCHIVE_NO_FILES)
                }))
        };
        let hidden = filtering && other > 0;
        div()
            .flex()
            .flex_col()
            .w_full()
            .min_h_0()
            .border_1()
            .border_color(rgb(t.border))
            .rounded(px(7.))
            .overflow_hidden()
            .child(tools)
            .child(
                div()
                    .w_full()
                    .h(if hidden { height - px(28.) } else { height })
                    .min_h_0()
                    .child(view),
            )
            .when(hidden, |r| {
                r.child(
                    row()
                        .justify_between()
                        .h(px(28.))
                        .px(px(8.))
                        .bg(rgb(t.chrome))
                        .child(secondary(tr_format!(ArchiveHidden, count = other)))
                        .child(
                            small("archive-only", tr!(ARCHIVE_ONLY), selectable)
                                .when(selectable, |b| {
                                    b.on_click(cx.listener(|v, _, _, cx| v.bulk(Bulk::Only, cx)))
                                }),
                        ),
                )
            })
    }
    fn warning(&self, cx: &mut Context<Self>) -> Option<Div> {
        let l = self.page.list.as_ref()?;
        let m = &l.manifest;
        let skipped = m.files.len() - m.selectable - m.deleted;
        let mut msg = Vec::new();
        if m.deleted > 0 {
            msg.push(tr_format!(ArchiveDeletions, count = m.deleted));
        } else if m.renamed > 0 {
            msg.push(tr!(ARCHIVE_RENAMES).into());
        }
        if skipped > 0 {
            msg.push(tr_format!(ArchiveExcludedHint, count = skipped));
        }
        if msg.is_empty() {
            return None;
        }
        let t = theme();
        Some(
            row()
                .bg(rgb(t.warn_bg))
                .px(px(10.))
                .py(px(6.))
                .border_1()
                .border_color(rgb(t.warn_border))
                .rounded(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(rgb(t.warning))
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .child(msg.join(" ")),
                )
                .when(m.deleted + skipped > 0, |r| {
                    r.child(small("archive-skipped", tr!(ARCHIVE_VIEW), true).on_click(
                        cx.listener(|v, _, _, cx| {
                            v.page.expanded = true;
                            if let Some(l) = &v.page.list {
                                if !l.query.is_empty() {
                                    v.page.filter.update(cx, |f, cx| f.reset(cx));
                                    v.page.jump_after_filter = true;
                                } else {
                                    v.page
                                        .scroll
                                        .scroll_to_item(l.tree.len(), ScrollStrategy::Top);
                                }
                            }
                            cx.notify();
                        }),
                    ))
                }),
        )
    }
    fn destination(&self, cx: &mut Context<Self>) -> Div {
        let p = &self.page;
        let name = p.name.read(cx).text().to_owned();
        let format =
            diff_toggle_group().children([Format::Zip, Format::TarGz].into_iter().map(|f| {
                let ext = f.extension();
                diff_toggle_option(("archive-format", f as usize), self.format == f, true)
                    .aria_label(ext)
                    .px(px(7.))
                    .h(px(24.))
                    .child(ext)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.format = f;
                        v.save_error = None;
                        v.existing = None;
                        cx.notify();
                    }))
            }));
        let folder = Control::row(
            row()
                .id("archive-folder")
                .role(Role::CheckBox)
                .aria_label(tr!(ARCHIVE_FOLDER))
                .rounded(px(4.))
                .py(px(2.))
                .child(check_indicator(self.folder))
                .child(
                    elide(tr!(ARCHIVE_FOLDER))
                        .flex_shrink_0()
                        .text_size(px(12.)),
                )
                .when(self.folder, |r| {
                    r.child(secondary(format!("{name}/")).text_ellipsis_middle())
                }),
            false,
            true,
        )
        .on_click(cx.listener(|v, _, _, cx| {
            v.folder = !v.folder;
            v.existing = None;
            cx.notify();
        }));
        block()
            .child(
                row()
                    .child(caption(tr!(ARCHIVE_NAME)))
                    .child(div().flex_1().min_w_0().child(p.name.clone()))
                    .child(format),
            )
            .child(row().pl(px(80.)).child(folder))
    }
    fn footer(&self, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let p = &self.page;
        let enabled = self.ready(cx);
        let status = if p.pending.is_some() {
            if p.list.is_none() {
                tr!(ARCHIVE_VERIFYING)
            } else {
                tr!(ARCHIVE_PENDING)
            }
            .to_owned()
        } else if let Some(l) = &p.list {
            let count = l.selection.count;
            let total = l.manifest.selectable;
            if total == 0 {
                tr!(ARCHIVE_NO_FILES).to_owned()
            } else if count == total {
                tr_format!(ArchiveCount, count)
            } else {
                tr_format!(ArchiveSelected, count, total)
            }
        } else {
            tr!(ARCHIVE_HINT).to_owned()
        };
        let replace = self.existing.is_some();
        let format = if self.format == Format::Zip {
            tr!(ARCHIVE_ZIP)
        } else {
            tr!(ARCHIVE_GZIP)
        };
        let action = if replace {
            tr!(ARCHIVE_REPLACE_BUTTON).to_owned()
        } else {
            tr_format!(ArchiveSave, format)
        };
        row()
            .px(px(18.))
            .py(px(13.))
            .border_t_1()
            .border_color(rgb(t.border))
            .child(
                elide(status)
                    .flex_1()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM),
            )
            .child(
                text_button("archive-cancel", tr!(COMMON_CANCEL), false).on_click(cx.listener(
                    |v, _, w, cx| {
                        if v.existing.take().is_some() {
                            cx.notify();
                        } else {
                            v.close(w, cx)
                        }
                    },
                )),
            )
            .child(
                icon_text_button("archive-save", Icon::DownloadTray, action, true, enabled)
                    .when(enabled, |b| {
                        b.on_click(cx.listener(|v, _, w, cx| v.save(w, cx)))
                    }),
            )
    }
}
impl Render for Picker {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme();
        let p = &self.page;
        let error = if let Some(path) = &self.existing {
            Some(tr_format!(ArchiveReplace, path = path.display()))
        } else if !archive::valid_name(p.name.read(cx).text()) {
            Some(tr!(ARCHIVE_BAD_NAME).to_string())
        } else {
            self.save_error.as_ref().or(p.error.as_ref()).cloned()
        };
        let subtitle = match &self.labels {
            Some((from, to)) => {
                let (base, tip) = if p.reversed { (to, from) } else { (from, to) };
                if p.changes {
                    format!("{base} → {tip}")
                } else {
                    tip.clone()
                }
            }
            None => self.subject.clone(),
        };
        let show_subject = !subtitle.is_empty();
        let warning = self.warning(cx);
        let height = w.viewport_size().height;
        let compact = height < px(694.);
        let extra = if warning.is_some() && !p.expanded {
            48.
        } else {
            0.
        } + if error.is_some() { 34. } else { 0. }
            + if show_subject { 24. } else { 0. };
        let list_h =
            (height - px(if compact { 391. } else { 466. }) - px(extra)).clamp(px(72.), px(266.));
        let gap = if compact { 6. } else { 12. };
        let list_h = if warning.is_some() {
            (list_h - px(38. + gap)).max(px(64.))
        } else {
            list_h
        };
        let header = row()
            .child(
                row()
                    .rounded(px(7.))
                    .size(px(30.))
                    .justify_center()
                    .bg(rgb(t.brand_bg))
                    .child(icon(Icon::DownloadTray, t.brand)),
            )
            .child(dialog_heading(tr!(ARCHIVE_TITLE)))
            .child(div().flex_1())
            .child(
                icon_button("archive-close", Icon::Close, tr!(COMMON_CLOSE))
                    .on_click(cx.listener(|v, _, w, cx| v.close(w, cx))),
            );
        let source = block()
            .bg(rgb(t.chrome))
            .border_1()
            .border_color(rgb(t.border))
            .rounded(px(7.))
            .px(px(12.))
            .py(px(if compact { 5. } else { 9. }))
            .child(self.source(cx))
            .when(show_subject, |b| {
                b.child(
                    secondary(subtitle.clone())
                        .id("archive-subject")
                        .tooltip(tooltip(subtitle)),
                )
            });
        let content = block()
            .gap(px(gap))
            .p(px(if compact { 12. } else { 18. }))
            .child(header)
            .child(source)
            .child(self.scope(cx))
            .when(p.expanded, |r| r.child(self.file_list(list_h, cx)))
            .children(warning)
            .child(self.destination(cx))
            .when_some(error, |r, msg| {
                r.child(
                    row()
                        .justify_between()
                        .child(
                            elide(msg.clone())
                                .id("archive-error")
                                .tooltip(tooltip(msg))
                                .text_size(px(12.))
                                .text_color(rgb(if self.existing.is_some() {
                                    t.warning
                                } else {
                                    t.error
                                })),
                        )
                        .when(p.error.is_some(), |r| {
                            r.child(
                                small("archive-refresh", tr!(COMMON_RETRY), true)
                                    .on_click(cx.listener(|v, _, _, cx| v.load(false, cx))),
                            )
                        }),
                )
            });
        div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .min_h_0()
            .max_h(height - px(36.))
            .child(
                div()
                    .id("archive-content")
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(content),
            )
            .child(self.footer(cx).flex_shrink_0())
    }
}
