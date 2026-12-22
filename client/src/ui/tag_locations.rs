//! Tag presence is display data. Only the current local branch snapshot can
//! authorize ref operations. Visible tag lists share a single deferred read.
use super::{
    DesktopView,
    components::*,
    overlay::{MenuKind, menu_item},
};
use githalo::{
    branch_ops::{
        BranchSnapshot,
        tag_locations::{RemoteOnly, RemoteTags, TagReadError, TagSource},
    },
    tr, tr_format,
    workspace::Action,
    worktree::WorktreeTarget,
};
use gpui::{
    AnyElement, Context, Div, MouseButton, Role, ScrollStrategy, div, prelude::*, px, rems, rgb,
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_AGE: Duration = Duration::from_secs(300);
const VISIBLE_DELAY: Duration = Duration::from_millis(250);
const MAX_SAVED_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
struct Checked {
    tags: Arc<RemoteTags>,
    at: Instant,
    invalidated: std::collections::HashSet<String>,
    time: String,
}

struct Saved {
    source: TagSource,
    remote: String,
    checked: Option<Checked>,
    local_version: [u8; 32],
    extra: Option<Arc<RemoteOnly>>,
    failed: Option<(TagReadError, Instant)>,
}

#[derive(Default)]
pub(super) struct TagLocations {
    snapshot: Option<Arc<BranchSnapshot>>,
    remote: String,
    selections: VecDeque<(WorktreeTarget, String)>,
    recent: VecDeque<Saved>,
    checked: Option<Checked>,
    pub(super) extra: Option<Arc<RemoteOnly>>,
    failed: Option<(TagReadError, Instant)>,
    visible: Cell<bool>,
    wake: RefCell<Option<gpui::Task<()>>>,
    request: Option<Arc<()>>,
    projecting: Option<Arc<()>>,
    progress: bool,
    pushed: Option<(WorktreeTarget, String)>,
}

fn default_remote(names: &[String], previous: Option<&str>) -> String {
    previous
        .and_then(|s| names.iter().find(|n| *n == s))
        .or_else(|| names.iter().find(|n| *n == "origin"))
        .or_else(|| {
            if names.len() == 1 {
                names.first()
            } else {
                None
            }
        })
        .cloned()
        .unwrap_or_default()
}

impl TagLocations {
    pub(super) fn begin_frame(&self) {
        self.visible.set(false);
    }

    fn leave(&mut self, cx: &mut Context<DesktopView>) {
        self.wake.take();
        self.visible.set(false);
        self.request = None;
        let projection_ready = self.projecting.take().is_none();
        self.progress = false;
        let mut old = self.extra.take();
        if let Some(snap) = &self.snapshot
            && (self.checked.is_some() || self.failed.is_some())
        {
            self.recent.push_front(Saved {
                source: snap.tag_source(),
                local_version: snap.tag_version(),
                extra: if projection_ready { old.take() } else { None },
                remote: self.remote.clone(),
                checked: self.checked.take(),
                failed: self.failed,
            });
        }
        self.failed = None;
        let mut bytes = 0;
        let keep = self
            .recent
            .iter()
            .take(8)
            .take_while(|e| {
                bytes += e.checked.as_ref().map_or(0, |c| c.tags.weight)
                    + e.extra.as_ref().map_or(0, |x| x.weight);
                bytes <= MAX_SAVED_BYTES
            })
            .count();
        let evicted = self.recent.split_off(keep);
        let previous = self.snapshot.take();
        if old.is_none() && evicted.is_empty() && previous.is_none() {
            return;
        }
        cx.background_executor()
            .spawn(async move { drop((old, evicted, previous)) })
            .detach();
    }

    fn stale(&self) -> bool {
        self.failed.is_some()
            || self
                .checked
                .as_ref()
                .is_some_and(|c| c.at.elapsed() >= MAX_AGE)
    }

    fn auto_delay(&self) -> Option<Duration> {
        if self.remote.is_empty() || self.request.is_some() {
            return None;
        }
        // Failed checks, including those without a previous result, must not
        // turn repaints or rapid revisits into retries. Manual checks bypass this.
        let last = self.failed.map(|(_, at)| at).or_else(|| {
            self.checked
                .as_ref()
                .filter(|c| c.invalidated.is_empty())
                .map(|c| c.at)
        });
        let remaining = last.map_or(Duration::ZERO, |at| MAX_AGE.saturating_sub(at.elapsed()));
        Some(remaining.max(VISIBLE_DELAY))
    }

    pub(super) fn has_remote(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|s| !s.tag_remotes().is_empty())
    }

    pub(super) fn rebuilding_remote_only(&self) -> bool {
        self.projecting.is_some() && self.extra.as_ref().is_some_and(|e| !e.names.is_empty())
    }

    pub(super) fn marker(&self, name: &str) -> Option<TagMarker> {
        let snapshot = self.snapshot.as_ref()?;
        if !self.has_remote() {
            return None;
        }
        let remote = &self.remote;
        if remote.is_empty() {
            return Some(TagMarker {
                icon: Some(Icon::TagUnknown),
                hint: tr!(TAG_CHOOSE).into(),
            });
        }
        let Some(checked) = &self.checked else {
            // One progress indicator in the heading is enough. Reserve the
            // column and keep the accessible description while the list loads.
            let (icon, hint) = if self.progress {
                (None, tr_format!(TagChecking, remote))
            } else if let Some((error, _)) = self.failed {
                (Some(Icon::TagUnknown), failure(error, remote))
            } else {
                (None, tr_format!(TagUnknown, remote))
            };
            return Some(TagMarker { icon, hint });
        };
        let local = snapshot.local_tag(name);
        let other = checked.tags.get(name);
        let short = |oid: &str| oid[..8].to_owned();
        let (icon, status, oid) = match (local, other) {
            (Some(a), Some(b)) if a.raw_oid == b.raw => {
                (Icon::TagBoth, tr_format!(TagSame, remote), short(&a.oid))
            }
            (Some(a), Some(b)) if a.oid == b.target() => (
                Icon::TagDifferent,
                tr_format!(
                    TagObjectsDiffer,
                    local = short(&a.raw_oid),
                    remote,
                    other = short(&b.raw)
                ),
                short(&a.oid),
            ),
            (Some(a), Some(b)) => (
                Icon::TagDifferent,
                tr_format!(
                    TagDifferent,
                    local = short(&a.oid),
                    remote,
                    other = short(b.target())
                ),
                String::new(),
            ),
            (Some(a), None) => (
                Icon::TagLocal,
                tr_format!(TagLocalOnly, remote),
                short(&a.oid),
            ),
            (None, Some(b)) => (
                Icon::TagRemote,
                tr_format!(TagRemoteOnly, remote),
                short(b.target()),
            ),
            (None, None) => return None,
        };
        let time = &checked.time;
        let status = if oid.is_empty() {
            tr_format!(TagCheckedPair, status, time)
        } else {
            tr_format!(TagChecked, status, oid, time)
        };
        let invalidated = checked.invalidated.contains(name);
        let hint = if self.stale() || invalidated {
            tr_format!(TagStale, status)
        } else {
            status
        };
        Some(TagMarker {
            icon: Some(if invalidated {
                Icon::HistoryClock
            } else {
                icon
            }),
            hint,
        })
    }
}

fn failure(error: TagReadError, remote: &str) -> String {
    match error {
        TagReadError::Unavailable => tr_format!(TagFailed, remote),
        TagReadError::Timeout => tr!(TAG_TIMEOUT).into(),
        TagReadError::Limit => tr!(TAG_LIMIT).into(),
        TagReadError::Invalid => tr!(TAG_INVALID).into(),
    }
}

pub(super) struct TagMarker {
    icon: Option<Icon>,
    hint: String,
}

impl TagMarker {
    pub(super) fn accessible(&self, name: &str) -> String {
        tr_format!(TagAria, name, status = &self.hint)
    }

    pub(super) fn render(self, index: usize, pill: bool) -> impl IntoElement {
        let t = theme();
        let color = if matches!(self.icon, Some(Icon::TagDifferent)) || pill {
            t.warning
        } else {
            t.subtle
        };
        div()
            .id((
                if pill {
                    "detail-tag-location"
                } else {
                    "tree-tag-location"
                },
                index,
            ))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .w(px(if pill { 18. } else { 24. }))
            .h(if pill { rems(0.95) } else { rems(1.5) })
            .rounded(px(3.))
            .when_some(self.icon, |slot, icon| {
                slot.hover(|s| s.bg(rgb(t.hover)))
                    .tooltip(tooltip(self.hint))
                    .tooltip_show_delay(Duration::from_millis(300))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(icon_sized(icon, color, if pill { 14. } else { 15. }))
            })
    }
}

impl DesktopView {
    // The tree and commit details may both be on screen. Arm at most one
    // timer and recheck visibility after scrolling, collapsing or switching tabs.
    pub(super) fn observe_visible_tags(&self, cx: &mut Context<Self>) {
        let ui = &self.tag_locations;
        if ui.visible.replace(true)
            || !self.window_active
            || ui.snapshot.is_none()
            || ui.wake.borrow().is_some()
        {
            return;
        }
        let Some(delay) = ui.auto_delay() else {
            return;
        };
        ui.wake.replace(Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(delay).await;
            let _ = weak.update(cx, |view, cx| {
                view.tag_locations.wake.take();
                if view.window_active
                    && view.tag_locations.visible.get()
                    && !view.workspace.daily.branches_loading
                    && !view
                        .workspace
                        .selected
                        .and_then(|id| view.workspace.repo(id))
                        .is_some_and(|r| r.fetching)
                {
                    view.check_remote_tags(cx);
                }
            });
        })));
    }

    pub(super) fn sync_tag_locations(&mut self, cx: &mut Context<Self>) {
        let fetched = !self.workspace.daily.branches_loading
            && std::mem::take(&mut self.workspace.daily.recheck_tags_after_fetch);
        let active = self.active_worktree();
        let current = self.active_branch_snapshot();
        if !fetched
            && self.workspace.last_tag_push.is_none()
            && self.tag_locations.pushed.is_none()
            && current
                .as_ref()
                .zip(self.tag_locations.snapshot.as_ref())
                .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
        {
            return;
        }
        let active = active.cloned();
        let ui = &mut self.tag_locations;
        if let Some((target, remote, name)) = self.workspace.last_tag_push.take() {
            if let Some(i) = ui
                .recent
                .iter()
                .position(|e| e.source.matches_target(&target) && e.remote == remote)
            {
                let old = ui.recent.remove(i);
                cx.background_executor()
                    .spawn(async move { drop(old) })
                    .detach();
            }
            // Invalidate only the affected remote, including during the local
            // branch reload. A push URL may differ from the read URL.
            if ui.remote == remote
                && ui
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.worktree() == &target)
                && let Some(checked) = ui.checked.as_mut()
            {
                checked.invalidated.insert(name);
            }
            if active.as_ref() == Some(&target) {
                ui.pushed = Some((target, remote));
                ui.request = None;
                ui.progress = false;
            }
        }
        if ui
            .pushed
            .as_ref()
            .is_some_and(|p| Some(&p.0) != active.as_ref())
        {
            ui.pushed = None;
        }
        let Some(snapshot) = current else {
            if ui.snapshot.as_ref().is_some_and(|s| {
                Some(s.worktree()) != active.as_ref() || !self.workspace.daily.branches_loading
            }) {
                ui.leave(cx);
            }
            return;
        };
        if let Some((_, remote)) = ui.pushed.take()
            && snapshot.tag_remotes().contains(&remote)
        {
            self.set_tag_remote(snapshot, remote, true, cx);
            return;
        }
        if let Some(prev) = &ui.snapshot
            && prev.same_tag_source(&snapshot)
        {
            let changed = !prev.same_local_tags(&snapshot);
            let old = ui.snapshot.replace(snapshot);
            if old.as_ref().is_some_and(|s| s.tags().len() > 512) {
                cx.background_executor()
                    .spawn(async move { drop(old) })
                    .detach();
            }
            if changed {
                self.project_remote_tags(cx);
            }
            if fetched {
                // An in-flight advertisement may predate the fetch.
                self.tag_locations.request = None;
                self.tag_locations.progress = false;
                self.check_remote_tags(cx);
            }
            return;
        }
        let remembered = ui
            .selections
            .iter()
            .find(|(t, _)| t == snapshot.worktree())
            .map(|(_, r)| r.as_str());
        let remote = default_remote(snapshot.tag_remotes(), remembered);
        self.set_tag_remote(snapshot, remote, fetched, cx);
    }

    fn set_tag_remote(
        &mut self,
        snapshot: Arc<BranchSnapshot>,
        remote: String,
        query: bool,
        cx: &mut Context<Self>,
    ) {
        let ui = &mut self.tag_locations;
        ui.leave(cx);
        ui.selections.retain(|(t, _)| t != snapshot.worktree());
        ui.selections
            .push_front((snapshot.worktree().clone(), remote.clone()));
        ui.selections.truncate(32);
        let source = snapshot.tag_source();
        ui.snapshot = Some(snapshot);
        ui.remote = remote;
        if let Some(i) = ui
            .recent
            .iter()
            .position(|e| e.source == source && e.remote == ui.remote)
            && let Some(saved) = ui.recent.remove(i)
        {
            ui.checked = saved.checked;
            ui.failed = saved.failed;
            if ui
                .snapshot
                .as_ref()
                .is_some_and(|s| s.tag_version() == saved.local_version)
            {
                ui.extra = saved.extra;
            } else {
                cx.background_executor()
                    .spawn(async move { drop(saved.extra) })
                    .detach();
            }
            if ui.extra.is_none() {
                self.project_remote_tags(cx);
            }
        }
        if query {
            self.check_remote_tags(cx)
        }
        cx.notify();
    }

    fn project_remote_tags(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.tag_locations;
        ui.projecting = None;
        let Some(snap) = ui.snapshot.clone() else {
            return;
        };
        let Some(checked) = ui.checked.clone() else {
            return;
        };
        let token = Arc::new(());
        let live = Arc::downgrade(&token);
        ui.projecting = Some(token);
        let job = cx.background_executor().spawn(async move {
            checked
                .tags
                .local_projection(&snap, || live.strong_count() > 0)
                .map(|extra| (live, extra))
        });
        cx.spawn(async move |weak, cx| {
            if let Some((live, projection)) = job.await {
                let _ = weak.update(cx, |view, cx| {
                    if live.strong_count() == 0 {
                        return;
                    }
                    let ui = &mut view.tag_locations;
                    ui.projecting = None;
                    let old = ui.extra.replace(Arc::new(projection));
                    cx.background_executor()
                        .spawn(async move { drop(old) })
                        .detach();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn check_remote_tags(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.active_branch_snapshot() else {
            return;
        };
        let ui = &mut self.tag_locations;
        let remote = ui.remote.clone();
        if remote.is_empty()
            || ui.request.is_some()
            || ui
                .snapshot
                .as_ref()
                .is_none_or(|s| !s.same_tag_source(&snapshot))
        {
            return;
        }
        ui.wake.take();
        let token = Arc::new(());
        let progress = Arc::downgrade(&token);
        let live = progress.clone();
        ui.request = Some(token);
        let delay = cx.background_executor().timer(Duration::from_millis(160));
        cx.spawn(async move |weak, cx| {
            delay.await;
            if progress.strong_count() != 0 {
                let _ = weak.update(cx, |view, cx| {
                    if progress.strong_count() != 0 {
                        view.tag_locations.progress = true;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        let previous = ui
            .checked
            .as_ref()
            .zip(ui.extra.as_ref())
            .filter(|_| ui.projecting.is_none())
            .map(|(old, extra)| (old.tags.clone(), extra.clone()));
        let debounce = cx.background_executor().timer(Duration::from_millis(40));
        let job = cx.background_executor().spawn(async move {
            debounce.await;
            let active = || live.strong_count() > 0;
            let result = snapshot.read_remote_tags(&remote, active).and_then(|tags| {
                // Preserve the row/measurement cache on an unchanged refresh.
                let extra = if let Some((prior, extra)) = previous
                    && prior.same_entries(&tags)
                {
                    extra
                } else {
                    Arc::new(
                        tags.local_projection(&snapshot, active)
                            .ok_or(TagReadError::Unavailable)?,
                    )
                };
                let checked = Checked {
                    tags: Arc::new(tags),
                    at: Instant::now(),
                    invalidated: Default::default(),
                    time: chrono::Local::now().format("%H:%M").to_string(),
                };
                Ok((checked, extra))
            });
            (live, snapshot, result)
        });
        cx.spawn(async move |weak, cx| {
            let (live, snapshot, result) = job.await;
            let _ = weak.update(cx, |view, cx| {
                let ui = &mut view.tag_locations;
                if live.strong_count() == 0 {
                    cx.background_executor()
                        .spawn(async move { drop(result) })
                        .detach();
                    return;
                }
                ui.progress = false;
                ui.request = None;
                match result {
                    Ok((checked, extra)) => {
                        ui.failed = None;
                        ui.projecting = None;
                        let old = (ui.checked.replace(checked), ui.extra.replace(extra));
                        cx.background_executor()
                            .spawn(async move { drop(old) })
                            .detach();
                        if ui
                            .snapshot
                            .as_ref()
                            .is_some_and(|s| !s.same_local_tags(&snapshot))
                        {
                            view.project_remote_tags(cx);
                        }
                    }
                    Err(error) => ui.failed = Some((error, Instant::now())),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn tag_remote_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(snap) = self.active_branch_snapshot() else {
            return Vec::new();
        };
        snap.tag_remotes()
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let label = if *name == self.tag_locations.remote {
                    format!("✓  {name}")
                } else {
                    name.clone()
                };
                let name = name.clone();
                let source = snap.tag_source();
                menu_item(
                    ("tag-remote", i),
                    label,
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        if let Some(snap) = view.active_branch_snapshot()
                            && snap.tag_source() == source
                        {
                            if name != view.tag_locations.remote {
                                view.set_tag_remote(snap, name.clone(), false, cx);
                            }
                            if view
                                .tag_locations
                                .checked
                                .as_ref()
                                .is_none_or(|c| !c.invalidated.is_empty())
                                || view.tag_locations.stale()
                            {
                                view.check_remote_tags(cx);
                            }
                        }
                    },
                )
            })
            .collect()
    }

    pub(super) fn tag_controls(&self, pill: bool, cx: &mut Context<Self>) -> Option<Div> {
        let ui = &self.tag_locations;
        let snapshot = ui.snapshot.as_ref()?;
        let remotes = snapshot.tag_remotes();
        if remotes.is_empty() {
            return None;
        }
        let remote = &ui.remote;
        let menu = if remote.is_empty() {
            tr!(TAG_CHOOSE).to_owned()
        } else {
            tr_format!(TagScope, remote)
        };
        let scope = if remote.is_empty() {
            tr!(TAG_CHOOSE).to_owned()
        } else {
            remote.clone()
        };
        let mut row = div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(2.))
            .text_size(rems(0.70))
            .text_color(rgb(theme().subtle));
        if remotes.len() > 1 {
            row = row.child(
                div()
                    .id(if pill {
                        "detail-tag-remote"
                    } else {
                        "tree-tag-remote"
                    })
                    .role(Role::Button)
                    .aria_label(menu.clone())
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .min_w_0()
                    .max_w(px(100.))
                    .rounded(px(3.))
                    .px(px(3.))
                    .hover(|s| s.bg(rgb(theme().hover)))
                    .child(elide(scope))
                    .child(icon_sized(Icon::ChevronDown, theme().subtle, 12.))
                    .tooltip(tooltip(menu))
                    .on_click(cx.listener(|view, e: &gpui::ClickEvent, w, cx| {
                        cx.stop_propagation();
                        if view.active_branch_snapshot().is_some() {
                            view.open_menu(MenuKind::TagRemotes, e.position(), w, cx);
                        }
                    })),
            );
        }
        if !remote.is_empty()
            && (!pill
                || !self.show_branches_drawer && !self.show_branches_panel
                || ui.checked.is_none()
                || ui.stale()
                || ui.progress)
        {
            let (icon, tip) = if ui.progress {
                (Icon::HistoryClock, tr_format!(TagChecking, remote))
            } else if let Some((error, _)) = ui.failed {
                (Icon::TagDifferent, failure(error, remote))
            } else if let Some(saved) = &ui.checked
                && ui.stale()
            {
                (
                    Icon::HistoryClock,
                    tr_format!(TagExpired, time = &saved.time),
                )
            } else {
                (Icon::Refresh, tr_format!(TagCheck, remote))
            };
            let color = if ui.failed.is_some() {
                theme().warning
            } else {
                theme().subtle
            };
            row = row.child(
                div()
                    .id(if pill {
                        "detail-tag-check"
                    } else {
                        "tree-tag-check"
                    })
                    .role(Role::Button)
                    .aria_label(tip.clone())
                    .tooltip(tooltip(tip))
                    .tab_index(0)
                    .flex_shrink_0()
                    .rounded(px(3.))
                    .size(rems(1.2))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(rgb(theme().hover)))
                    .child(icon_sized(icon, color, 14.))
                    .on_click(cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.check_remote_tags(cx);
                    })),
            );
        }
        Some(row)
    }

    pub(super) fn locate_remote_tag(&mut self, name: &str, cx: &mut Context<Self>) {
        let ui = &self.tag_locations;
        let Some(tag) = ui.checked.as_ref().and_then(|c| c.tags.get(name)) else {
            return;
        };
        let oid = tag.target();
        if ui.stale()
            || ui
                .checked
                .as_ref()
                .is_some_and(|c| c.invalidated.contains(name))
            || ui.projecting.is_some()
            || ui.request.is_some()
            || self.history_details.holding
            || self.active_branch_snapshot().is_none()
        {
            self.notice = Some(tr!(TAG_RECHECK_FIRST).into());
        } else if let Some(i) = self.workspace.commit_position(oid) {
            self.dispatch(Action::SelectCommit(oid.to_owned()), cx);
            self.log_scroll.scroll_to_item(i, ScrollStrategy::Center);
        } else {
            self.notice = Some(tr_format!(TagNotInLog, oid = &oid[..8]));
        }
        cx.notify();
    }
}

// A single tab stop per visible tag. Keep the focus handle only while the
// virtualized row is mounted and let the keyboard use the same information.
#[derive(gpui::IntoElement)]
struct FocusTag {
    row: gpui::Stateful<Div>,
    key: gpui::ElementId,
    text: String,
}

impl gpui::RenderOnce for FocusTag {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        let state = window.use_keyed_state(self.key, cx, |_, cx| {
            cx.focus_handle().tab_index(0).tab_stop(true)
        });
        let focus = state.read(cx);
        let visible = window.last_input_was_keyboard() && focus.is_focused(window);
        self.row.track_focus(focus).when(visible, |r| {
            let hint = tooltip(self.text)(window, cx);
            r.child(
                gpui::deferred(
                    gpui::anchored()
                        .offset(gpui::point(px(0.), px(23.)))
                        .child(hint),
                )
                .with_priority(1),
            )
        })
    }
}

pub(super) fn keyboard_hint(
    row: gpui::Stateful<Div>,
    index: usize,
    detail: bool,
    text: String,
) -> AnyElement {
    FocusTag {
        row,
        text,
        key: (
            if detail {
                "tag-focus-detail"
            } else {
                "tag-focus-row"
            },
            index,
        )
            .into(),
    }
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_reads_reserve_space_and_expired_reads_keep_the_last_location() {
        let (_dir, snap) = crate::ui::branches::tests::make_tree_repo();
        let tags = snap.read_remote_tags("origin", || true).unwrap();
        let mut ui = TagLocations {
            snapshot: Some(Arc::new(snap)),
            remote: "origin".into(),
            ..Default::default()
        };
        let icon = |ui: &TagLocations| ui.marker("v1.0.0").unwrap().icon;
        assert!(icon(&ui).is_none());
        ui.failed = Some((TagReadError::Unavailable, Instant::now()));
        assert!(matches!(icon(&ui), Some(Icon::TagUnknown)));
        ui.failed = None;
        ui.checked = Some(Checked {
            tags: Arc::new(tags),
            at: Instant::now(),
            invalidated: Default::default(),
            time: "12:00".into(),
        });
        assert!(ui.auto_delay().unwrap() > MAX_AGE / 2);
        assert!(matches!(icon(&ui), Some(Icon::TagLocal)));
        ui.checked.as_mut().unwrap().at -= MAX_AGE;
        assert!(ui.stale());
        assert_eq!(ui.auto_delay(), Some(VISIBLE_DELAY));
        ui.request = Some(Arc::new(()));
        assert!(matches!(icon(&ui), Some(Icon::TagLocal)));
        ui.request = None;
        ui.failed = Some((TagReadError::Timeout, Instant::now()));
        assert!(matches!(icon(&ui), Some(Icon::TagLocal)));
        assert!(ui.auto_delay().unwrap() > MAX_AGE / 2);
    }

    #[test]
    fn automatic_checks_debounce_cold_reads_and_back_off_after_failure() {
        let mut ui = TagLocations::default();
        assert_eq!(ui.auto_delay(), None);
        ui.remote = "origin".into();
        assert_eq!(ui.auto_delay(), Some(VISIBLE_DELAY));
        ui.request = Some(Arc::new(()));
        assert_eq!(ui.auto_delay(), None);
        ui.request = None;
        ui.failed = Some((TagReadError::Timeout, Instant::now()));
        assert!(ui.auto_delay().unwrap() > MAX_AGE / 2);
        ui.failed = Some((TagReadError::Timeout, Instant::now() - MAX_AGE));
        assert_eq!(ui.auto_delay(), Some(VISIBLE_DELAY));
    }

    #[test]
    fn tag_locations_do_not_guess_between_remotes() {
        let mut names = vec!["team".into()];
        assert_eq!(default_remote(&names, None), "team");
        names.push("upstream".into());
        assert_eq!(default_remote(&names, None), "");
        names.push("origin".into());
        assert_eq!(default_remote(&names, Some("missing")), "origin");
        assert_eq!(default_remote(&names, Some("team")), "team");
        assert_eq!(default_remote(&[], None), "");
    }
}
