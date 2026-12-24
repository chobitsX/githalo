//! A read-only, lazy view of one commit. Keep its rows and scroll handle
//! separate from the diff's selection, file actions and scroll position.
use super::*;
use githalo::commit_tree::{self, Directory, Failure, Kind};
use githalo::history_ops::FileVersion;
use githalo::worktree::WorktreeTarget;
use gpui::UniformListScrollHandle;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

mod reveal;

const MAX_FRAMES: usize = 3;
const MAX_FOLDERS: usize = 96;
const MAX_MEMORY: usize = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 48;
const MAX_READS: usize = 3;

struct Folder {
    dir: Directory,
    expanded: BTreeMap<usize, PathBuf>,
}

// A run of adjacent entries in one folder. Reindex only on expand/collapse,
// visiting the expanded folders, never every file in a large directory.
struct Run {
    parent: PathBuf,
    depth: usize,
    first: usize,
    end: usize,
}

#[derive(Default)]
struct Tree {
    folders: BTreeMap<PathBuf, Folder>,
    runs: Vec<Run>,
    bytes: usize,
}

impl Tree {
    fn len(&self) -> usize {
        self.runs.last().map_or(0, |run| run.end)
    }

    fn reindex(&mut self) {
        self.runs.clear();
        self.append(Path::new(""), 0);
    }

    fn append(&mut self, parent: &Path, depth: usize) {
        let Some(folder) = self.folders.get(parent) else {
            return;
        };
        let count = folder.dir.len();
        let branches = folder.expanded.clone();
        let mut first = 0;
        for (index, path) in branches {
            self.runs.push(Run {
                parent: parent.into(),
                depth,
                first,
                end: self.len() + (index + 1 - first),
            });
            self.append(&path, depth + 1);
            first = index + 1;
        }
        if first < count {
            self.runs.push(Run {
                parent: parent.into(),
                depth,
                first,
                end: self.len() + (count - first),
            });
        }
    }

    fn row(&self, index: usize) -> Option<(&Run, &Folder, usize)> {
        let n = self.runs.partition_point(|run| run.end <= index);
        let run = self.runs.get(n)?;
        let offset = if n == 0 { 0 } else { self.runs[n - 1].end };
        Some((
            run,
            self.folders.get(&run.parent)?,
            run.first + (index - offset),
        ))
    }

    fn install(&mut self, request: &Request, dir: Directory) -> Result<(), Failure> {
        if self.folders.len() >= MAX_FOLDERS || self.bytes + dir.memory_usage() > MAX_MEMORY {
            // A collapsed subtree is a cache, not a reason to reject a new folder.
            let visible: HashSet<_> = self.runs.iter().map(|run| run.parent.as_path()).collect();
            self.folders.retain(|path, folder| {
                let keep = path.as_os_str().is_empty() || visible.contains(path.as_path());
                if !keep {
                    self.bytes -= folder.dir.memory_usage();
                }
                keep
            });
            if self.folders.len() >= MAX_FOLDERS || self.bytes + dir.memory_usage() > MAX_MEMORY {
                return Err(Failure::Limit);
            }
        }
        if let Some(index) = request.index {
            let parent = request.path.parent().ok_or(Failure::Invalid)?;
            let Some(folder) = self.folders.get_mut(parent) else {
                return Ok(());
            };
            folder.expanded.insert(index, request.path.clone());
        }
        self.bytes += dir.memory_usage();
        self.folders.insert(
            request.path.clone(),
            Folder {
                dir,
                expanded: BTreeMap::new(),
            },
        );
        self.reindex();
        Ok(())
    }
}

#[derive(Clone)]
struct Request {
    path: PathBuf,
    index: Option<usize>,
    oid: String,
}

struct Read {
    request: Request,
    live: Arc<AtomicBool>,
    slow: bool,
}

impl Drop for Read {
    fn drop(&mut self) {
        self.live.store(false, Ordering::Relaxed);
    }
}

struct Frame {
    oid: String,
    tree: Tree,
    scroll: UniformListScrollHandle,
    scrollbar: ListScrollbar,
    selected: Option<PathBuf>,
}

#[derive(Default)]
pub(in crate::ui) struct Snapshot {
    enabled: bool,
    reveal: Option<reveal::Pending>,
    pub(in crate::ui) saving: Option<Arc<FileVersion>>,
    target: Option<WorktreeTarget>,
    requested: String,
    frames: VecDeque<Frame>,
    reads: Vec<Read>,
    error: Option<(Request, Failure)>,
}

impl Snapshot {
    fn cancel(&mut self) {
        self.cancel_reveal();
        self.reads.clear();
        self.requested.clear();
        self.error = None;
    }

    fn ready(&self) -> bool {
        self.frames.front().is_some_and(|f| f.oid == self.requested)
    }

    fn restore(&mut self, oid: &str) -> bool {
        let Some(index) = self.frames.iter().position(|f| f.oid == oid) else {
            return false;
        };
        if let Some(frame) = self.frames.remove(index) {
            self.frames.push_front(frame);
        }
        true
    }
}

impl DesktopView {
    pub(in crate::ui) fn accepts_snapshot(&self, oid: &str) -> bool {
        let state = &self.snapshot;
        state.enabled
            && !self.history_details.holding
            && self.workspace.selected_commits.len() == 1
            && self.workspace.selected_commit.as_deref() == Some(oid)
            && state.requested == oid
            && state.target.as_ref() == self.active_worktree()
    }

    pub(super) fn toggle_snapshot(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.snapshot.reveal.is_some() {
            self.snapshot.cancel_reveal();
            cx.notify();
        }
        if self.snapshot.enabled == enabled
            || (enabled && self.workspace.selected_commits.len() != 1)
        {
            return;
        }
        self.snapshot.cancel();
        self.snapshot.enabled = enabled;
        self.sync_snapshot(cx);
        cx.notify();
    }

    pub(in crate::ui) fn sync_snapshot(&mut self, cx: &mut Context<Self>) {
        if self.snapshot.target.is_some() && self.snapshot.target.as_ref() != self.active_worktree()
        {
            self.snapshot = Snapshot::default();
        }
        if self
            .snapshot
            .reveal
            .as_ref()
            .is_some_and(|request| !self.can_reveal_snapshot(&request.target, &request.commit))
        {
            self.snapshot.cancel_reveal();
        }
        if !self.snapshot.enabled {
            return;
        }
        if self.workspace.selected_commits.len() != 1 {
            self.snapshot.cancel();
            self.snapshot.enabled = false;
            return;
        }
        let Some(oid) = self.workspace.selected_commit.as_deref() else {
            return;
        };
        if self.snapshot.requested == oid {
            return;
        }
        self.snapshot.cancel();
        if self.history_details.holding {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let oid = oid.to_owned();
        self.snapshot.target = Some(target);
        self.snapshot.requested.clone_from(&oid);
        if !self.snapshot.restore(&oid) {
            let debounce = !self.snapshot.frames.is_empty();
            self.read_snapshot(
                Request {
                    path: PathBuf::new(),
                    index: None,
                    oid,
                },
                debounce,
                cx,
            );
        }
    }

    fn read_snapshot(&mut self, request: Request, debounce: bool, cx: &mut Context<Self>) {
        let Some(target) = self.snapshot.target.clone() else {
            return;
        };
        let state = &mut self.snapshot;
        if request.path.components().count() > MAX_DEPTH || request.path.as_os_str().len() > 4096 {
            state.error = Some((request, Failure::Limit));
            return;
        }
        if state.reads.iter().any(|r| r.request.path == request.path) {
            return;
        }
        if state.reads.len() >= MAX_READS {
            state.error = Some((request, Failure::Busy));
            return;
        }
        let live = Arc::new(AtomicBool::new(true));
        let oid = request.oid.clone();
        state.error = None;
        state.reads.push(Read {
            request,
            live: live.clone(),
            slow: false,
        });
        // Never flash a spinner for an ordinary local read.
        let pending = Arc::downgrade(&live);
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            if let Some(token) = pending.upgrade() {
                let _ = weak.update(cx, |view, cx| {
                    if let Some(read) = view
                        .snapshot
                        .reads
                        .iter_mut()
                        .find(|r| Arc::ptr_eq(&r.live, &token))
                    {
                        read.slow = true;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.spawn(async move |weak, cx| {
            if debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(55))
                    .await;
            }
            if !live.load(Ordering::Relaxed) {
                return;
            }
            let active = live.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    commit_tree::read_directory(&target.root, &oid, || {
                        active.load(Ordering::Relaxed)
                    })
                })
                .await;
            let _ = weak.update(cx, |view, cx| {
                if view.active_worktree() != view.snapshot.target.as_ref()
                    || view.workspace.selected_commit.as_deref()
                        != Some(view.snapshot.requested.as_str())
                {
                    return;
                }
                let state = &mut view.snapshot;
                let Some(i) = state
                    .reads
                    .iter()
                    .position(|read| Arc::ptr_eq(&read.live, &live))
                else {
                    return;
                };
                let request = state.reads.swap_remove(i).request.clone();
                if state.requested.is_empty() || !state.enabled {
                    return;
                }
                let outcome = result.and_then(|dir| {
                    if request.index.is_none() {
                        let mut tree = Tree::default();
                        tree.install(&request, dir)?;
                        state.frames.push_front(Frame {
                            oid: state.requested.clone(),
                            tree,
                            scroll: UniformListScrollHandle::new(),
                            scrollbar: ListScrollbar::default(),
                            selected: None,
                        });
                        state.frames.truncate(MAX_FRAMES);
                    } else if state.ready()
                        && let Some(frame) = state.frames.front_mut()
                    {
                        frame.tree.install(&request, dir)?;
                    }
                    Ok(())
                });
                if let Err(error) = outcome {
                    state.error = Some((request, error));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn snapshot_entry(&mut self, oid: &str, parent: &Path, index: usize, cx: &mut Context<Self>) {
        if !self.accepts_snapshot(oid) || !self.snapshot.ready() {
            return;
        }
        let state = &mut self.snapshot;
        let Some(frame) = state.frames.front_mut() else {
            return;
        };
        let Some(folder) = frame.tree.folders.get(parent) else {
            return;
        };
        let Some(entry) = folder.dir.entry(index) else {
            return;
        };
        let path = parent.join(&entry.name);
        if entry.kind != Kind::Tree {
            if entry.kind != Kind::Submodule
                && let Some(target) = state.target.clone()
            {
                let blob = (entry.oid.to_owned(), entry.kind);
                frame.selected = Some(path.clone());
                self.open_version_tab(target, oid.to_owned(), path, Some(blob), cx);
            }
            return;
        }
        let request = Request {
            path: path.clone(),
            index: Some(index),
            oid: entry.oid.into(),
        };
        state.error = None;
        if let Some(i) = state.reads.iter().position(|r| r.request.path == path) {
            state.reads.swap_remove(i);
        } else if frame.tree.folders.contains_key(&path) {
            let folder = frame.tree.folders.get_mut(parent).unwrap();
            if folder.expanded.remove(&index).is_none() {
                folder.expanded.insert(index, path);
            } else {
                state.reads.retain(|r| !r.request.path.starts_with(&path));
            }
            frame.tree.reindex();
        } else {
            self.read_snapshot(request, false, cx);
        }
        cx.notify();
    }
}

impl DesktopView {
    pub(in crate::ui) fn current_snapshot_path<'a>(
        &self,
        tab: &'a crate::ui::change_menu::CustomMainTab,
    ) -> Option<&'a Path> {
        if self.workspace.selected_commits.len() != 1 {
            return None;
        }
        tab.snapshot_path(
            self.active_worktree()?,
            self.workspace.selected_commit.as_deref()?,
        )
    }

    pub(in crate::ui) fn restore_snapshot_tab(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self
            .custom_tabs
            .active()
            .and_then(|tab| self.current_snapshot_path(tab))
            .map(Path::to_owned)
        else {
            return;
        };
        self.toggle_snapshot(true, cx);
        if self.snapshot.ready()
            && let Some(frame) = self.snapshot.frames.front_mut()
        {
            frame.selected = Some(path);
        }
    }

    pub(super) fn show_snapshot(&self) -> bool {
        // The left-hand diff may stay selected while browsing the entire tree.
        self.snapshot.enabled && self.workspace.selected_commits.len() == 1
    }

    pub(super) fn file_scope_header(
        &self,
        width: Pixels,
        count: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let snapshot = self.show_snapshot();
        let narrow = width < px(300. * self.ui_scale as f32 / 100.);
        let changes = if narrow {
            tr!(LOG_SNAPSHOT_CHANGES)
        } else {
            tr!(LOG_CHANGED_FILES)
        };
        let state = &self.snapshot;
        let oid = if state.error.is_some() {
            &state.requested
        } else {
            state.frames.front().map_or(&state.requested, |f| &f.oid)
        };
        let mut header = div()
            .h(rems(1.9375))
            .px(px(6.))
            .gap(px(2.))
            .flex()
            .items_center()
            .min_w_0()
            .flex_shrink_0()
            .overflow_hidden()
            .border_b_1()
            .border_color(rgb(theme().border));
        for (mode, label, hint) in [
            (false, changes, tr!(LOG_CLICK_PREVIEW_DBL_CLICK)),
            (true, tr!(LOG_SNAPSHOT_TREE), tr!(LOG_SNAPSHOT_HINT)),
        ] {
            let active = snapshot == mode;
            let button = div()
                .id(("history-file-scope", mode as usize))
                .role(Role::Tab)
                .aria_label(label)
                .aria_selected(active)
                .tooltip(tooltip(hint.to_owned()))
                .tab_index(0)
                .flex()
                .items_center()
                .gap(px(4.))
                .h(rems(1.45))
                .px(px(6.))
                .flex_shrink_0()
                .rounded(px(5.))
                .text_size(rems(0.74))
                .when(active, |s| {
                    s.bg(rgb(theme().brand_bg))
                        .text_color(rgb(theme().brand_text))
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(!active, |s| {
                    s.text_color(rgb(theme().muted))
                        .hover(|s| s.bg(rgb(theme().hover)))
                })
                .focus_visible(|s| s.border_1().border_color(rgb(theme().brand)))
                .child(label)
                .when(
                    !mode
                        && (!self.history_details.selection.changes_loading
                            || self.history_details.holding),
                    |s| s.child(div().text_size(rems(0.68)).child(count.to_string())),
                )
                .on_click(cx.listener(move |view, _, _, cx| view.toggle_snapshot(mode, cx)));
            header = header.child(button);
        }
        header
            .child(div().flex_1())
            .when(state.reveal.as_ref().is_some_and(|p| p.slow), |s| {
                s.child(
                    elide(tr!(LOG_SNAPSHOT_LOCATING))
                        .text_size(rems(0.71))
                        .text_color(rgb(theme().muted)),
                )
            })
            .when(snapshot && !oid.is_empty(), |s| {
                s.child(
                    elide(short(oid))
                        .font_family(mono_font())
                        .min_w_0()
                        .text_size(rems(0.68))
                        .text_color(rgb(theme().subtle))
                        .id("snapshot-id")
                        .tooltip(tooltip(oid.to_owned())),
                )
            })
    }

    pub(super) fn snapshot_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.snapshot;
        let mut area = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden();
        if let Some((request, failure)) = &state.error {
            let msg = match failure {
                Failure::Limit => tr!(LOG_SNAPSHOT_LIMIT),
                Failure::Busy => tr!(LOG_SNAPSHOT_BUSY),
                Failure::Timeout => tr!(LOG_SNAPSHOT_TIMEOUT),
                Failure::Invalid => tr!(LOG_SNAPSHOT_INVALID),
                Failure::Unavailable | Failure::Cancelled => tr!(LOG_SNAPSHOT_UNAVAILABLE),
            };
            let root = request.index.is_none();
            let retry = request.clone();
            let oid = state.requested.clone();
            area = area.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(9.))
                    .py(px(6.))
                    .bg(rgb(theme().warn_bg))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.73))
                            .text_color(rgb(theme().warning))
                            .when(!root, |s| {
                                s.child(elide(request.path.display().to_string()))
                            })
                            .child(msg),
                    )
                    .child(
                        text_button("retry-snapshot", tr!(COMMON_RETRY), false).on_click(
                            cx.listener(move |view, _, _, cx| {
                                if view.accepts_snapshot(&oid) {
                                    view.read_snapshot(retry.clone(), false, cx);
                                    cx.notify();
                                }
                            }),
                        ),
                    ),
            );
            if root {
                return area.into_any_element();
            }
        }
        let Some(frame) = state.frames.front() else {
            return area.child(pending_rows(5)).into_any_element();
        };
        let current = self.accepts_snapshot(&frame.oid);
        if frame.tree.len() == 0 {
            return area
                .child(empty(tr!(LOG_SNAPSHOT_EMPTY)))
                .into_any_element();
        }
        area.relative()
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(
                        uniform_list(
                            "snapshot-tree",
                            frame.tree.len(),
                            cx.processor(|view, range: Range<usize>, _, cx| {
                                range
                                    .filter_map(|i| view.snapshot_row(i, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&frame.scroll)
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .px(px(4.))
                        .py(px(4.)),
                    )
                    .when(current, |list| {
                        list.child(
                            frame.scrollbar.render(
                                div()
                                    .id("snapshot-scrollbar")
                                    .w(px(10.))
                                    .flex_shrink_0()
                                    .h_full(),
                                frame.scroll.clone(),
                                |_, _| {},
                                |_| None,
                            ),
                        )
                    })
                    .when(!current, |list| {
                        list.child(div().w(px(10.)).flex_shrink_0())
                    }),
            )
            .when(!current, |s| s.child(div().absolute().inset_0().occlude()))
            .when(!current && state.reads.iter().any(|r| r.slow), |s| {
                s.child(
                    div()
                        .absolute()
                        .bottom(px(4.))
                        .right(px(6.))
                        .px(px(7.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .bg(rgb(theme().panel))
                        .text_color(rgb(theme().muted))
                        .text_size(rems(0.72))
                        .child(tr!(COMMON_LOADING_ACTION)),
                )
            })
            .into_any_element()
    }

    fn snapshot_row(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = &self.snapshot;
        let frame = state.frames.front()?;
        let (run, folder, local) = frame.tree.row(index)?;
        let entry = folder.dir.entry(local)?;
        let path = run.parent.join(&entry.name);
        let name = entry
            .name
            .to_string_lossy()
            .replace(['\r', '\n', '\t'], " ");
        let expanded = folder.expanded.contains_key(&local);
        let loading = state.reads.iter().any(|r| r.slow && r.request.path == path);
        let is_dir = entry.kind == Kind::Tree;
        let clickable = entry.kind != Kind::Submodule && self.accepts_snapshot(&frame.oid);
        let oid = frame.oid.clone();
        let parent = run.parent.clone();
        let note = match entry.kind {
            Kind::Submodule => Some(tr_format!(LogSnapshotSubmodule, oid = short_oid(entry.oid))),
            Kind::Link => Some(tr!(LOG_SNAPSHOT_LINK).to_owned()),
            Kind::Executable => Some(tr!(LOG_SNAPSHOT_EXECUTABLE).to_owned()),
            _ if loading => Some(tr!(COMMON_LOADING_ACTION).to_owned()),
            _ => None,
        };
        // Use the already indexed change set, never scan the tree or read Git for badges.
        let details = &self.history_details;
        let order = &details.changes.order;
        let changed = details
            .frame
            .primary()
            .filter(|commit| commit.oid == frame.oid && !is_dir)
            .and_then(|_| order.positions.get(&path))
            .and_then(|&pos| order.at(&details.frame.files, pos));
        let selected = match &self.overlay {
            Some(crate::ui::overlay::Overlay::Menu {
                kind: MenuKind::SnapshotFile(file),
                ..
            }) => file.path == path && file.commit == oid,
            _ => frame.selected.as_ref() == Some(&path),
        };
        let tip = format!("{} @ {}", path.display(), short_oid(&oid));
        let row = file_row(run.depth)
            .id(("snapshot-entry", index))
            .role(Role::TreeItem)
            .aria_label(tip.clone())
            .aria_level(run.depth + 1)
            .aria_selected(selected)
            .tooltip(tooltip(tip))
            .tab_index(0)
            .tab_stop(clickable)
            .when(selected, |s| {
                s.relative().bg(rgb(theme().active)).child(selection_bar())
            })
            .when(is_dir, |s| {
                s.aria_expanded(expanded)
                    .child(icon(
                        if expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        theme().subtle,
                    ))
                    .child(folder_type_icon(&name, expanded))
            })
            .when(!is_dir, |s| {
                s.child(div().w(rems(1.)).flex_shrink_0())
                    .child(file_type_icon(&path))
            })
            .child(
                elide(name)
                    .text_ellipsis_middle()
                    .flex_1()
                    .min_w_0()
                    .text_size(rems(0.78)),
            )
            .when_some(changed, |s, file| s.child(change_badge(file)))
            .when_some(note, |s, n| {
                s.child(
                    div()
                        .flex_shrink_0()
                        .text_size(rems(0.68))
                        .text_color(rgb(theme().muted))
                        .child(n),
                )
            })
            .when(
                clickable && matches!(entry.kind, Kind::File | Kind::Executable),
                |s| {
                    let commit = oid.clone();
                    s.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            if !view.accepts_snapshot(&commit) || !view.snapshot.ready() {
                                return;
                            }
                            let Some(frame) = view.snapshot.frames.front() else {
                                return;
                            };
                            let Some((run, folder, local)) = frame.tree.row(index) else {
                                return;
                            };
                            let Some(entry) = folder.dir.entry(local) else {
                                return;
                            };
                            if run.parent.join(&entry.name) != path
                                || !matches!(entry.kind, Kind::File | Kind::Executable)
                            {
                                return;
                            }
                            let Some(target) = view.snapshot.target.clone() else {
                                return;
                            };
                            let file = FileVersion {
                                target,
                                commit: commit.clone(),
                                path: path.clone(),
                                blob: entry.oid.into(),
                                executable: entry.kind == Kind::Executable,
                            };
                            view.open_menu(
                                MenuKind::SnapshotFile(Arc::new(file)),
                                event.position,
                                window,
                                cx,
                            );
                        }),
                    )
                },
            )
            .when(clickable, |s| {
                s.hover(|s| s.bg(rgb(theme().hover)))
                    .focus_visible(|s| s.bg(rgb(theme().hover)))
                    .on_click(
                        cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                            if event.click_count() <= 1 {
                                view.focus.focus(window, cx);
                                view.snapshot_entry(&oid, &parent, local, cx);
                            }
                        }),
                    )
            });
        Some(row.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_scope_cancels_even_when_a_request_id_is_revisited() {
        let live = Arc::new(AtomicBool::new(true));
        let mut state = Snapshot {
            enabled: true,
            requested: "a".into(),
            reads: vec![Read {
                request: Request {
                    path: PathBuf::new(),
                    index: None,
                    oid: "a".into(),
                },
                live: live.clone(),
                slow: false,
            }],
            ..Snapshot::default()
        };
        state.cancel();
        assert!(!live.load(Ordering::Relaxed));
        assert!(state.reads.is_empty());
        assert!(!state.ready());
    }

    #[test]
    fn returning_to_a_commit_restores_only_its_own_selection() {
        let mut state = Snapshot::default();
        for id in ["one", "two"] {
            state.frames.push_back(Frame {
                oid: id.into(),
                tree: Tree::default(),
                scroll: UniformListScrollHandle::new(),
                scrollbar: ListScrollbar::default(),
                selected: Some(id.into()),
            });
        }
        state.requested = "two".into();
        assert!(!state.ready());
        assert!(!state.restore("unknown"));
        assert!(state.restore("two"));
        assert!(state.ready());
        assert_eq!(state.frames[0].selected.as_deref(), Some(Path::new("two")));
        assert!(state.restore("one"));
        assert_eq!(state.frames[0].selected.as_deref(), Some(Path::new("one")));
    }
}
