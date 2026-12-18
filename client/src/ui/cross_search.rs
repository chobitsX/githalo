//! Modal read-only history browser. Results own their repository identities.
//! Selection and preview have independent cancellation tokens, and never call
//! into the active workspace's writable preview paths.
use super::*;
use githalo::{
    cross_history::{self, Hit, MAX_HITS, Query, Results},
    history::ChangedFile,
};
use gpui::{Size, uniform_list};
use std::{
    collections::{BTreeSet, HashSet},
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

struct Read(Arc<AtomicBool>);
impl Drop for Read {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
fn begin(slot: &mut Option<Read>) -> Arc<AtomicBool> {
    let id = Arc::new(AtomicBool::new(false));
    *slot = Some(Read(id.clone()));
    id
}
fn live(slot: &Option<Read>, id: &Arc<AtomicBool>) -> bool {
    slot.as_ref().is_some_and(|r| Arc::ptr_eq(&r.0, id))
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Flyout {
    #[default]
    None,
    Scope,
    Dates,
    Failures,
}
struct Entry {
    label: String,
    ids: Vec<WorktreeId>,
    group: bool,
    depth: usize,
    selected: usize,
}
#[derive(Default)]
struct Preview {
    shown: Option<Hit>,
    requested_file: Option<usize>,
    files: Vec<ChangedFile>,
    file: usize,
    lines: Vec<String>,
    error: Option<String>,
    read: Option<Read>,
    files_scroll: UniformListScrollHandle,
    diff_scroll: UniformListScrollHandle,
}
pub(super) struct CrossSearch {
    term: Entity<TextField>,
    start: Entity<TextField>,
    end: Entity<TextField>,
    filter: Entity<TextField>,
    scope: BTreeSet<WorktreeId>,
    applied_scope: BTreeSet<WorktreeId>,
    draft_scope: BTreeSet<WorktreeId>,
    rows: Vec<Entry>,
    flyout: Flyout,
    before_dates: Option<(String, String, bool)>,
    run: Option<Read>,
    applied: Option<Query>,
    dirty: bool,
    warning: Option<String>,
    results: Arc<Results>,
    selected: usize,
    limit: usize,
    repos_hit: usize,
    preview: Preview,
    origin: Option<(WorktreeId, String)>,
    scroll: UniformListScrollHandle,
    scope_scroll: UniformListScrollHandle,
}
impl Preview {
    fn ready_file(&self, hit: &Hit) -> Option<&std::path::Path> {
        let shown = self.shown.as_ref()?;
        if shown.target != hit.target
            || shown.oid != hit.oid
            || self.read.is_some()
            || self.requested_file.is_some()
            || self.error.is_some()
        {
            return None;
        }
        self.files.get(self.file).map(|file| file.path.as_path())
    }
}

impl CrossSearch {
    pub fn new(cx: &mut Context<DesktopView>) -> Self {
        let term = cx.new(|cx| TextField::search(msg::CROSS_TERM, cx));
        let start = cx.new(|cx| TextField::search(msg::CROSS_START, cx));
        let end = cx.new(|cx| TextField::search(msg::CROSS_END, cx));
        let filter = cx.new(|cx| TextField::search(msg::WINDOW_FILTER_REPOSITORIES_ACTION, cx));
        for input in [&term, &start, &end] {
            cx.subscribe(input, |view, _, _: &text_field::Changed, cx| {
                view.cross.mark_dirty();
                cx.notify();
            })
            .detach();
        }
        cx.subscribe(&filter, |view, _, _: &text_field::Changed, cx| {
            view.cross_scope_rows(cx);
            cx.notify();
        })
        .detach();
        Self {
            term,
            start,
            end,
            filter,
            scope: Default::default(),
            applied_scope: Default::default(),
            draft_scope: Default::default(),
            rows: Vec::new(),
            flyout: Flyout::None,
            before_dates: None,
            run: None,
            applied: None,
            dirty: true,
            warning: None,
            results: Default::default(),
            selected: 0,
            limit: 100,
            repos_hit: 0,
            preview: Default::default(),
            origin: None,
            scroll: Default::default(),
            scope_scroll: Default::default(),
        }
    }
    fn count_scope(&mut self) {
        for r in &mut self.rows {
            r.selected = r
                .ids
                .iter()
                .filter(|id| self.draft_scope.contains(id))
                .count();
        }
    }
    fn mark_dirty(&mut self) {
        self.run = None;
        self.dirty = true;
        self.warning = None;
        self.preview.read = None;
        self.preview.requested_file = None;
    }
    fn holds_previous(&self) -> bool {
        self.preview
            .shown
            .as_ref()
            .zip(self.hit())
            .is_some_and(|(old, new)| old.oid != new.oid || old.target != new.target)
    }
    fn ready_file(&self) -> Option<&std::path::Path> {
        if !self.usable() {
            return None;
        }
        self.preview.ready_file(self.hit()?)
    }
    fn usable(&self) -> bool {
        !self.dirty && self.run.is_none() && self.applied.is_some()
    }
    fn hit(&self) -> Option<&Hit> {
        self.results.hits.get(self.selected)
    }
    pub fn dismiss(&mut self) {
        self.run = None;
        self.preview.read = None;
        self.preview.requested_file = None;
        self.flyout = Flyout::None;
    }
    fn dates(&self, q: &Query, cx: &mut Context<DesktopView>) {
        self.start
            .update(cx, |f, cx| f.restore_text(q.start.to_string(), cx));
        self.end
            .update(cx, |f, cx| f.restore_text(q.end.to_string(), cx));
    }
}

impl DesktopView {
    fn cross_group(&self, group: &githalo::workspace::GroupView) -> Vec<WorktreeId> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for &id in &group.members {
            if seen.insert(id) {
                out.push(id)
            }
            if let Some(children) = self.workspace.nested.get(&id) {
                for &child in &children.children {
                    if seen.insert(child) {
                        out.push(child)
                    }
                }
            }
        }
        out
    }
    pub(super) fn cross_from_group(
        &mut self,
        group: Option<GroupId>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(g) = self.workspace.groups.iter().find(|g| g.id == group) {
            let scope = self.cross_group(g);
            self.open_cross(Some(scope), w, cx);
        }
    }
    pub(super) fn open_cross(
        &mut self,
        group: Option<Vec<WorktreeId>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let local = self.search.read(cx).text().trim().to_owned();
        let source = self.workspace.selected.map(|id| (id, local.clone()));
        let first = self.cross.applied.is_none();
        let carry = first || !local.is_empty() && self.cross.origin != source;
        let run = first || carry || group.is_some();
        if first {
            self.cross.dates(&Query::recent(7, String::new()), cx);
            self.cross.scope = self.repo_tabs.ids().iter().copied().collect();
        }
        if let Some(ids) = group {
            self.cross.scope = ids.into_iter().collect()
        }
        if carry {
            self.cross
                .term
                .update(cx, |f, cx| f.restore_text(local, cx));
        }
        self.cross.origin = source;
        self.reopen_cross(window, cx);
        if run {
            self.start_cross(false, false, cx)
        }
    }
    pub(super) fn reopen_cross(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cross.flyout = Flyout::None;
        self.open_confirmation(Dialog::CrossHistory, window, cx);
        self.cross.term.focus_handle(cx).focus(window, cx);
        if self.cross.usable()
            && self.cross.hit().is_some()
            && (self.cross.preview.lines.is_empty() || self.cross.holds_previous())
        {
            self.select_hit(self.cross.selected, cx);
        }
    }
    pub(super) fn dismiss_cross_flyout(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(self.overlay, Some(Overlay::Dialog(Dialog::CrossHistory)))
            || self.cross.flyout == Flyout::None
        {
            return false;
        }
        if self.cross.flyout == Flyout::Dates
            && let Some((start, end, was_dirty)) = self.cross.before_dates.take()
        {
            self.cross
                .start
                .update(cx, |field, cx| field.restore_text(start, cx));
            self.cross
                .end
                .update(cx, |field, cx| field.restore_text(end, cx));
            self.cross.dirty = was_dirty;
        }
        self.cross.flyout = Flyout::None;
        self.cross.term.focus_handle(cx).focus(window, cx);
        cx.notify();
        true
    }
    fn cross_scope_rows(&mut self, cx: &App) {
        let q = self.cross.filter.read(cx).text().trim().to_lowercase();
        let mut rows = Vec::new();
        for group in &self.workspace.groups {
            let ids = self.cross_group(group);
            let top: HashSet<_> = group.members.iter().copied().collect();
            let root = group.name.to_lowercase().contains(&q);
            let start = rows.len();
            rows.push(Entry {
                label: group.name.clone(),
                group: true,
                depth: 0,
                selected: 0,
                ids: ids.clone(),
            });
            for id in ids {
                if let Some(r) = self.workspace.repo(id)
                    && (root || r.name_lower.contains(&q) || r.path_lower.contains(&q))
                {
                    rows.push(Entry {
                        label: r.name.clone(),
                        ids: vec![id],
                        group: false,
                        selected: 0,
                        depth: if top.contains(&id) { 1 } else { 2 },
                    });
                }
            }
            if rows.len() == start + 1 {
                rows.pop();
            }
        }
        self.cross.rows = rows;
        self.cross.count_scope();
        self.cross.scope_scroll = Default::default();
    }
    fn open_scope(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cross.filter.update(cx, TextField::reset);
        self.cross.draft_scope = self.cross.scope.clone();
        self.cross_scope_rows(cx);
        self.cross.flyout = Flyout::Scope;
        self.cross.filter.focus_handle(cx).focus(window, cx);
        cx.notify();
    }
    fn start_cross(&mut self, more: bool, retry: bool, cx: &mut Context<Self>) {
        let state = &mut self.cross;
        state.run = None;
        let query = match Query::parse(
            state.start.read(cx).text(),
            state.end.read(cx).text(),
            state.term.read(cx).text(),
        ) {
            Ok(q) => q,
            Err(e) => {
                state.warning = Some(e);
                cx.notify();
                return;
            }
        };
        let retry = retry && !state.dirty && state.applied.as_ref() == Some(&query);
        let targets = state
            .scope
            .iter()
            .filter(|id| !retry || state.results.failures.contains_key(id))
            .filter_map(|&id| self.workspace.repo(id).map(|r| r.target.clone()))
            .collect::<Vec<_>>();
        if targets.is_empty() {
            state.warning = Some(tr!(CROSS_CHOOSE).into());
            cx.notify();
            return;
        }
        let limit = if more {
            (state.limit * 2).min(MAX_HITS)
        } else if retry {
            state.limit
        } else {
            100
        };
        let prior = retry.then(|| state.results.clone());
        let id = begin(&mut state.run);
        state.preview.read = None;
        state.warning = None;
        state.flyout = Flyout::None;
        let selected = state.hit().map(|h| (h.target.clone(), h.oid.clone()));
        let token = id.clone();
        let task = cx.background_spawn(async move {
            let base = prior
                .map(|r| Results {
                    hits: r.hits.clone(),
                    failures: r.failures.clone(),
                    limited: r.limited,
                })
                .unwrap_or_default();
            let result = base.search(targets, query.clone(), limit, &token);
            let index = selected
                .and_then(|(target, oid)| {
                    result
                        .hits
                        .iter()
                        .position(|h| h.target == target && h.oid == oid)
                })
                .unwrap_or(0);
            let count = result
                .hits
                .iter()
                .map(|h| h.target.id)
                .collect::<HashSet<_>>()
                .len();
            (query, Arc::new(result), index, count)
        });
        cx.spawn(async move |weak, cx| {
            let (query, results, index, count) = task.await;
            let _ = weak.update(cx, |v, cx| {
                let s = &mut v.cross;
                if !live(&s.run, &id) {
                    return;
                }
                s.run = None;
                s.dirty = false;
                s.limit = limit;
                s.results = results;
                s.applied = Some(query);
                s.applied_scope = s.scope.clone();
                s.repos_hit = count;
                s.selected = index;
                if !more {
                    s.scroll.scroll_to_item(index, ScrollStrategy::Top);
                }
                if s.results.hits.is_empty() {
                    s.preview = Preview::default();
                } else if !s.holds_previous()
                    && s.preview.shown.is_some()
                    && s.preview.error.is_none()
                    && !s.preview.lines.is_empty()
                {
                    // The same immutable commit survived a scope change.
                    s.preview.requested_file = None;
                } else {
                    v.select_hit(index, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    fn select_hit(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.cross.usable() {
            return;
        }
        let Some(hit) = self.cross.results.hits.get(index).cloned() else {
            return;
        };
        self.cross.selected = index;
        let state = &mut self.cross;
        if state
            .preview
            .shown
            .as_ref()
            .is_none_or(|old| old.target != hit.target)
        {
            state.preview = Preview::default();
        }
        if self
            .workspace
            .repo(hit.target.id)
            .is_none_or(|r| r.target != *hit.target)
        {
            state.preview = Preview::default();
            state.warning = Some(tr!(CROSS_STALE).into());
            cx.notify();
            return;
        }
        state.warning = None;
        let id = begin(&mut state.preview.read);
        let token = id.clone();
        let delay = cx.background_executor().timer(Duration::from_millis(40));
        let task = cx.background_spawn(async move {
            delay.await;
            let result = cross_history::files(&hit, &token).map(|files| {
                let patch = files
                    .first()
                    .map(|file| cross_history::patch(&hit, file, &token))
                    .transpose();
                (files, patch)
            });
            (hit, result)
        });
        cx.spawn(async move |weak, cx| {
            let (hit, result) = task.await;
            let _ = weak.update(cx, |v, cx| {
                if !live(&v.cross.preview.read, &id) {
                    return;
                }
                let mut ready = Preview {
                    shown: Some(hit),
                    ..Default::default()
                };
                match result {
                    Ok((files, patch)) => {
                        ready.files = files;
                        match patch {
                            Ok(lines) => ready.lines = lines.unwrap_or_default(),
                            Err(err) => ready.error = Some(err),
                        }
                    }
                    Err(error) => ready.error = Some(error),
                }
                v.cross.preview = ready;
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    fn cross_patch(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.cross.usable() || self.cross.holds_previous() {
            return;
        }
        let Some(hit) = self.cross.hit().cloned() else {
            return;
        };
        let preview = &mut self.cross.preview;
        let Some(file) = preview.files.get(index).cloned() else {
            return;
        };
        preview.requested_file = Some(index);
        preview.error = None;
        let id = begin(&mut preview.read);
        let token = id.clone();
        let delay = cx.background_executor().timer(Duration::from_millis(32));
        let task = cx.background_spawn(async move {
            delay.await;
            cross_history::patch(&hit, &file, &token)
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |v, cx| {
                let state = &mut v.cross.preview;
                if !live(&state.read, &id) {
                    return;
                }
                state.read = None;
                state.file = index;
                state.requested_file = None;
                state.lines.clear();
                state.diff_scroll = Default::default();
                match result {
                    Ok(lines) => state.lines = lines,
                    Err(e) => state.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn locate_hit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.locate_cross_result(false, w, cx);
    }
    fn locate_cross_result(&mut self, with_file: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.cross.usable() || self.cross.holds_previous() {
            return;
        }
        let Some(hit) = self.cross.hit().cloned() else {
            return;
        };
        if !self
            .workspace
            .repo(hit.target.id)
            .is_some_and(|r| r.target == *hit.target)
        {
            self.cross.warning = Some(tr!(CROSS_STALE).into());
            cx.notify();
            return;
        }
        // Copy the exact Git path before dismissing the read-only preview.
        // The normal tab guard must still run for unsaved editors and linked trees.
        let file = if with_file {
            let Some(path) = self.cross.ready_file() else {
                return;
            };
            Some(path.to_owned())
        } else {
            None
        };
        self.close_overlay(w, cx);
        self.request_tab(
            hit.target.id,
            None,
            false,
            Some(repo_tabs::SearchLocation { oid: hit.oid, file }),
            w,
            cx,
        );
    }
    fn step_hit(&mut self, down: bool, cx: &mut Context<Self>) {
        if !self.cross.usable() || self.cross.results.hits.is_empty() {
            return;
        }
        let next = if down {
            (self.cross.selected + 1).min(self.cross.results.hits.len() - 1)
        } else {
            self.cross.selected.saturating_sub(1)
        };
        self.cross.scroll.scroll_to_item(next, ScrollStrategy::Top);
        self.select_hit(next, cx)
    }
}

impl DesktopView {
    pub(super) fn cross_dialog(&self, viewport: Size<Pixels>, cx: &mut Context<Self>) -> Div {
        let s = &self.cross;
        let t = theme();
        let scale = self.ui_scale as f32 / 100.;
        let width = (viewport.width - px(28.)).min(px(1170. * scale));
        let height = (viewport.height - px(38.)).min(px(715. * scale));
        let small = width < px(930. * scale);
        let split_query = width < px(635. * scale);
        let count = s.scope.len();
        let results = s.results.hits.len();
        let query = div().flex_1().min_w_0().child(s.term.clone());

        let running = s.run.is_some();
        let button = command_button(
            "cross-submit",
            if running {
                tr!(CROSS_STOP)
            } else {
                tr!(CROSS_SEARCH)
            },
            true,
            running || count > 0,
        )
        .on_click(cx.listener(|v, _, _, cx| {
            if v.cross.run.is_some() {
                v.cross.run = None;
                v.cross.warning = Some(tr!(CROSS_STOPPED).into());
                cx.notify()
            } else {
                v.start_cross(false, false, cx)
            }
        }));
        let scope = text_button("cross-scope", tr_format!(CrossScopeCount, count), false)
            .child(icon(Icon::ChevronDown, t.muted))
            .on_click(cx.listener(|v, _, w, cx| v.open_scope(w, cx)));
        let when = if small {
            tr!(CROSS_DATE).to_owned()
        } else if s.start.read(cx).text().len() <= 10 && s.end.read(cx).text().len() <= 10 {
            format!("{} – {}", s.start.read(cx).text(), s.end.read(cx).text())
        } else {
            tr!(CROSS_CUSTOM_DATE).into()
        };
        let date = text_button("cross-dates", when, false)
            .child(icon(Icon::Calendar, t.muted))
            .on_click(cx.listener(|v, _, w, cx| {
                v.cross.before_dates = Some((
                    v.cross.start.read(cx).text().into(),
                    v.cross.end.read(cx).text().into(),
                    v.cross.dirty,
                ));
                v.cross.flyout = Flyout::Dates;
                v.cross.start.focus_handle(cx).focus(w, cx);
                cx.notify()
            }));
        let title = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .flex_shrink_0()
            .h(rems(2.7))
            .px(px(14.))
            .child(icon(Icon::Search, t.brand))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(rems(1.))
                    .child(tr!(CROSS_TITLE)),
            )
            .child(pill(tr!(CROSS_READ_ONLY), t.chrome, t.border, t.muted))
            .child(div().flex_1())
            .child(
                icon_button("cross-close", Icon::Close, tr!(COMMON_CLOSE))
                    .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
            );
        let query_row = div()
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(12.))
            .pb(px(11.))
            .flex_shrink_0();
        let bar = if split_query {
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .child(div().flex().px(px(12.)).pb(px(5.)).child(query))
                .child(
                    query_row
                        .child(scope)
                        .child(date)
                        .child(div().flex_1())
                        .child(button),
                )
        } else {
            query_row
                .child(scope)
                .child(query)
                .child(date)
                .child(button)
        };
        let mut footer = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(rems(2.85))
            .gap(px(8.))
            .px(px(12.))
            .border_t_1()
            .border_color(rgb(t.border))
            .text_color(rgb(t.muted));
        let repos = s.repos_hit;
        let status = if running {
            tr!(CROSS_RUNNING).to_owned()
        } else if let Some(msg) = &s.warning {
            msg.clone()
        } else if s.dirty {
            tr!(CROSS_PRIOR).into()
        } else if s.results.limited && s.limit == MAX_HITS {
            tr!(CROSS_LIMIT).into()
        } else {
            if results == 0 && s.results.failures.is_empty() {
                tr_format!(CrossNoHits, count)
            } else {
                tr_format!(CrossResultCount, count = results, repos)
            }
        };
        footer = footer.child(
            elide(status.clone())
                .id("cross-status")
                .tooltip(tooltip(status))
                .flex_1()
                .when(s.warning.is_some(), |v| v.text_color(rgb(t.error))),
        );
        if s.dirty && !running && s.applied.is_some() {
            footer = footer.child(
                text_button("cross-restore", tr!(CROSS_REVERT), false).on_click(cx.listener(
                    |v, _, _, cx| {
                        if let Some(q) = v.cross.applied.clone() {
                            v.cross.dates(&q, cx);
                            v.cross.term.update(cx, |f, cx| f.restore_text(q.term, cx));
                            v.cross.scope = v.cross.applied_scope.clone();
                            v.cross.dirty = false;
                            v.cross.warning = None;
                            v.select_hit(v.cross.selected, cx);
                            cx.notify();
                        }
                    },
                )),
            );
        }
        if s.usable() && !s.results.failures.is_empty() {
            let count = s.results.failures.len();
            footer = footer.child(
                text_button("cross-errors", tr_format!(CrossPartial, count), false)
                    .text_color(rgb(t.warning))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.cross.flyout = Flyout::Failures;
                        cx.notify()
                    })),
            );
        }
        if s.usable() && s.results.limited && s.limit < MAX_HITS {
            footer = footer.child(
                text_button("cross-more", tr!(CROSS_MORE), false)
                    .on_click(cx.listener(|v, _, _, cx| v.start_cross(true, false, cx))),
            );
        }
        let enabled = s.usable()
            && !s.holds_previous()
            && s.hit().is_some_and(|h| {
                self.workspace
                    .repo(h.target.id)
                    .is_some_and(|r| r.target == *h.target)
            });
        let file_ready = enabled && s.ready_file().is_some();
        footer = footer
            .child(
                command_button("cross-go", tr!(CROSS_LOCATE), false, enabled).when(enabled, |b| {
                    b.on_click(cx.listener(|v, _, w, cx| v.locate_hit(w, cx)))
                }),
            )
            .child(
                command_button("cross-go-file", tr!(CROSS_LOCATE_FILE), true, file_ready)
                    .when(file_ready, |b| {
                        b.on_click(cx.listener(|v, _, w, cx| v.locate_cross_result(true, w, cx)))
                    }),
            );

        let body = div()
            .flex()
            .flex_1()
            .min_h_0()
            .border_t_1()
            .border_color(rgb(t.border))
            .bg(rgb(t.panel))
            .when(
                s.usable() && results == 0 && s.results.failures.is_empty(),
                |body| {
                    body.child(
                        workspace_empty(Icon::Search, tr!(CROSS_NONE), tr!(CROSS_WIDEN_SEARCH))
                            .child(
                                text_button("cross-expand-scope", tr!(CROSS_SCOPE), false)
                                    .on_click(cx.listener(|v, _, w, cx| v.open_scope(w, cx))),
                            ),
                    )
                },
            )
            .when(
                !s.usable() || results > 0 || !s.results.failures.is_empty(),
                |body| {
                    body.child(self.cross_list(small, cx))
                        .child(self.cross_details(width, height, cx))
                },
            );
        div()
            .relative()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .key_context("CrossHistory")
            .on_action(cx.listener(|v, _: &Confirm, w, cx| v.confirm_cross(w, cx)))
            .on_action(cx.listener(|v, _: &PaletteDown, _, cx| v.step_hit(true, cx)))
            .on_action(cx.listener(|v, _: &PaletteUp, _, cx| v.step_hit(false, cx)))
            .child(title)
            .child(bar)
            .child(body)
            .child(footer)
            .when(s.flyout != Flyout::None, |area| {
                area.child(self.cross_flyout(width, height, cx))
            })
    }
    fn confirm_cross(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if [
            &self.cross.term,
            &self.cross.start,
            &self.cross.end,
            &self.cross.filter,
        ]
        .iter()
        .any(|e| e.read(cx).is_composing())
        {
            return;
        }
        match self.cross.flyout {
            Flyout::Scope => self.apply_scope(w, cx),
            Flyout::None
                if self.cross.term.focus_handle(cx).is_focused(w)
                    && self.cross.ready_file().is_some() =>
            {
                self.locate_cross_result(true, w, cx)
            }
            Flyout::Dates | Flyout::None => {
                self.cross.before_dates = None;
                self.dismiss_cross_flyout(w, cx);
                self.start_cross(false, false, cx)
            }
            Flyout::Failures => self.start_cross(false, true, cx),
        }
    }
    fn apply_scope(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.cross.draft_scope.is_empty() {
            return;
        }
        if self.cross.draft_scope != self.cross.scope {
            self.cross.scope = self.cross.draft_scope.clone();
            self.cross.mark_dirty();
        }
        self.dismiss_cross_flyout(w, cx);
    }
    fn cross_list(&self, small: bool, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let s = &self.cross;
        let count = s.results.hits.len();
        let body = if count == 0 {
            let label = if s.run.is_some() {
                tr!(CROSS_RUNNING)
            } else if !s.results.failures.is_empty() {
                tr!(CROSS_MISSING)
            } else {
                tr!(CROSS_NONE)
            };
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(t.muted))
                .child(label)
                .into_any_element()
        } else {
            uniform_list(
                "cross-results",
                count,
                cx.processor(move |v, range: Range<usize>, _, cx| {
                    let t = theme();
                    range
                        .filter_map(|i| {
                            let hit = v.cross.results.hits.get(i)?;
                            let repo = v.workspace.repo(hit.target.id);
                            let name = repo
                                .map_or_else(|| tr!(CROSS_MISSING).to_owned(), |r| r.name.clone());
                            let selected = v.cross.selected == i;
                            let active = v.cross.usable();
                            let time = if small {
                                hit.time.get(5..).unwrap_or(&hit.time)
                            } else {
                                &hit.time
                            };
                            let tip = format!(
                                "{} · {}\n{}\n{}",
                                hit.target.root.display(),
                                hit.oid,
                                hit.subject,
                                hit.body
                            );
                            Some(
                                div()
                                    .id(("cross-row", i))
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .h(rems(3.65))
                                    .justify_center()
                                    .relative()
                                    .px(px(13.))
                                    .gap(px(3.))
                                    .border_b_1()
                                    .border_color(rgb(t.border))
                                    .tooltip(tooltip(tip))
                                    .when(selected, |row| {
                                        row.bg(rgb(t.brand_bg)).child(selection_bar())
                                    })
                                    .when(!selected && active, |row| {
                                        row.hover(|st| st.bg(rgb(theme().hover)))
                                    })
                                    .when(!active, |row| row.opacity(0.7))
                                    .child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .min_w_0()
                                            .gap(px(7.))
                                            .when(!small, |r| {
                                                r.child(
                                                    elide(name.clone())
                                                        .max_w(rems(8.))
                                                        .text_size(rems(0.72))
                                                        .text_color(rgb(t.brand_text))
                                                        .font_weight(FontWeight::SEMIBOLD),
                                                )
                                            })
                                            .child(
                                                div().flex_1().min_w_0().truncate().child(
                                                    highlight_subject(
                                                        &hit.subject,
                                                        v.cross
                                                            .applied
                                                            .as_ref()
                                                            .map_or("", |q| q.term.as_str()),
                                                    ),
                                                ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .min_w_0()
                                            .items_center()
                                            .gap(px(8.))
                                            .text_color(rgb(t.muted))
                                            .text_size(rems(0.72))
                                            .when(small, |r| {
                                                r.child(
                                                    elide(name)
                                                        .max_w(rems(7.))
                                                        .text_color(rgb(t.brand_text))
                                                        .font_weight(FontWeight::MEDIUM),
                                                )
                                            })
                                            .child(
                                                elide(hit.oid[..8].to_owned())
                                                    .font_family(history::mono_font()),
                                            )
                                            .child(elide(hit.author.clone()).flex_1().min_w_0())
                                            .child(elide(time.to_owned()).flex_shrink_0()),
                                    )
                                    .when(active, |r| {
                                        r.on_click(cx.listener(
                                            move |view, event: &gpui::ClickEvent, w, cx| {
                                                if event.click_count() >= 2
                                                    && view.cross.selected == i
                                                {
                                                    view.locate_hit(w, cx)
                                                } else {
                                                    view.select_hit(i, cx)
                                                }
                                            },
                                        ))
                                    })
                                    .into_any_element(),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&s.scroll)
            .flex_1()
            .min_h_0()
            .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(body)
    }
    fn cross_details(&self, width: Pixels, height: Pixels, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let s = &self.cross;
        let preview = &s.preview;
        let mut pane = div()
            .w((width * 0.39).clamp(px(220.), px(465.)))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .min_h_0()
            .overflow_hidden()
            .bg(rgb(t.sidebar_bg))
            .border_l_1()
            .border_color(rgb(t.border))
            .when(!s.usable(), |p| p.opacity(0.70));
        let Some(h) = preview.shown.as_ref().or_else(|| s.hit()) else {
            return pane.child(empty(if s.run.is_some() {
                tr!(CROSS_RUNNING)
            } else if !s.results.failures.is_empty() {
                tr!(CROSS_MISSING)
            } else {
                tr!(CROSS_PICK)
            }));
        };
        let title = self
            .workspace
            .repo(h.target.id)
            .map(|r| r.name.clone())
            .unwrap_or_else(|| tr!(CROSS_MISSING).into());
        let compact = height < px(560. * self.ui_scale as f32 / 100.);
        pane = pane
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .flex_shrink_0()
                    .p(px(11.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                elide(if preview.read.is_some() {
                                    tr!(CROSS_LOADING)
                                } else {
                                    tr!(LOG_COMMIT_DETAILS)
                                })
                                .text_color(rgb(t.muted)),
                            )
                            .child(div().flex_1())
                            .child(elide(title).text_color(rgb(t.brand_text))),
                    )
                    .child(
                        elide(h.subject.clone())
                            .id("cross-subject")
                            .tooltip(tooltip(format!("{}\n{}", h.subject, h.body)))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when(!compact && !h.body.is_empty(), |d| {
                        d.child(elide(h.body.clone()).text_color(rgb(t.muted)))
                    })
                    .child(
                        elide(format!("{} · {} · {}", &h.oid[..8], h.author, h.time))
                            .text_size(rems(0.73))
                            .text_color(rgb(t.link)),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(10.))
                    .py(px(5.))
                    .border_y_1()
                    .border_color(rgb(t.border))
                    .child(tr_format!(CrossFiles, count = preview.files.len())),
            );
        if !preview.files.is_empty() {
            pane = pane.child(
                uniform_list(
                    "cross-files",
                    preview.files.len(),
                    cx.processor(|v, range: Range<usize>, _, cx| {
                        let p = &v.cross.preview;
                        range
                            .filter_map(|i| {
                                let f = p.files.get(i)?;
                                let t = theme();
                                let path = f.path.to_string_lossy().into_owned();
                                Some(
                                    div()
                                        .id(("cross-file", i))
                                        .w_full()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .flex()
                                        .h(rems(1.65))
                                        .px(px(10.))
                                        .gap(px(6.))
                                        .items_center()
                                        .tooltip(tooltip(path.clone()))
                                        .when(p.requested_file.unwrap_or(p.file) == i, |r| {
                                            r.bg(rgb(t.active))
                                        })
                                        .child(icon(Icon::File, t.link))
                                        .child(elide(path).flex_1())
                                        .child(elide(f.status.clone()).text_color(rgb(t.link)))
                                        .on_click(
                                            cx.listener(move |v, _, _, cx| v.cross_patch(i, cx)),
                                        )
                                        .into_any_element(),
                                )
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&preview.files_scroll)
                .h((height * 0.2).min(px(26.4
                    * (self.ui_scale as f32 / 100.)
                    * preview.files.len().min(6) as f32)))
                .flex_shrink_0(),
            );
        }
        let list = uniform_list(
            "cross-patch",
            preview.lines.len(),
            cx.processor(|view, range: Range<usize>, _, _| {
                let t = theme();
                range
                    .filter_map(|i| {
                        let line = view.cross.preview.lines.get(i)?;
                        let (bg, fg) = match line.as_bytes().first() {
                            Some(b'+') => (t.diff_added_bg, t.diff_added_fg),
                            Some(b'-') => (t.diff_removed_bg, t.diff_removed_fg),
                            Some(b'@') => (t.diff_hunk_bg, t.link),
                            _ => (t.panel, t.muted),
                        };
                        Some(
                            div()
                                .id(("cross-line", i))
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .h(rems(1.35))
                                .px(px(6.))
                                .bg(rgb(bg))
                                .text_color(rgb(fg))
                                .text_size(rems(0.74))
                                .tooltip(tooltip(line.clone()))
                                .child(elide(line.clone()))
                                .into_any_element(),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&preview.diff_scroll)
        .min_h_0()
        .flex_1();
        pane.child(
            div()
                .flex_1()
                .min_h_0()
                .bg(rgb(t.panel))
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(rgb(t.border))
                .when(preview.read.is_some() && preview.lines.is_empty(), |d| {
                    d.child(empty(tr!(CROSS_LOADING)))
                })
                .when_some(preview.error.as_ref(), |d, e| {
                    d.child(
                        elide(e.clone())
                            .id("cross-preview-error")
                            .tooltip(tooltip(e.clone()))
                            .text_color(rgb(t.error)),
                    )
                    .child(
                        text_button("cross-preview-again", tr!(COMMON_RETRY), false).on_click(
                            cx.listener(|v, _, _, cx| v.select_hit(v.cross.selected, cx)),
                        ),
                    )
                })
                .when(
                    preview.read.is_none() && preview.files.is_empty() && preview.error.is_none(),
                    |d| d.child(empty(tr!(CROSS_EMPTY_FILES))),
                )
                .when(!preview.lines.is_empty(), |d| d.child(list)),
        )
    }
}

impl DesktopView {
    fn cross_flyout(&self, width: Pixels, height: Pixels, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let s = &self.cross;
        let mut menu = div()
            .id("cross-popup")
            .occlude()
            .flex()
            .flex_col()
            .gap(px(7.))
            .max_h(height - px(30.))
            .w((width - px(28.)).min(px(352. * (self.ui_scale as f32 / 100.))))
            .p(px(10.))
            .bg(rgb(t.popup))
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(t.border_strong))
            .shadow(overlay::popup_shadow());
        let cancel = text_button("cross-popup-close", tr!(COMMON_CANCEL), false).on_click(
            cx.listener(|v, _, w, cx| {
                v.dismiss_cross_flyout(w, cx);
            }),
        );
        match s.flyout {
            Flyout::Scope => {
                let n = s.rows.len();
                let selected = s.draft_scope.len();
                let mut shortcuts = div().flex().items_center().gap(px(3.));
                for (i, label) in [tr!(CROSS_ALL), tr!(CROSS_OPENED), tr!(CROSS_CLEAR)]
                    .into_iter()
                    .enumerate()
                {
                    shortcuts = shortcuts.child(
                        text_button(("cross-choice", i), label, false)
                            .px(px(6.))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.cross.draft_scope = match i {
                                    0 => v.workspace.repos.iter().map(|r| r.target.id).collect(),
                                    1 => v.repo_tabs.ids().iter().copied().collect(),
                                    _ => BTreeSet::new(),
                                };
                                v.cross.count_scope();
                                cx.notify();
                            })),
                    );
                }
                menu = menu
                    .child(s.filter.clone())
                    .child(shortcuts)
                    .child(
                        uniform_list(
                            "cross-scope-rows",
                            n,
                            cx.processor(|v, range: Range<usize>, _, cx| {
                                let t = theme();
                                range
                                    .filter_map(|i| {
                                        let entry = v.cross.rows.get(i)?;
                                        let selected = entry.selected;
                                        let all = selected == entry.ids.len();
                                        Some(
                                            div()
                                                .id(("cross-scope-item", i))
                                                .w_full()
                                                .min_w_0()
                                                .flex()
                                                .items_center()
                                                .gap(px(7.))
                                                .h(rems(1.75))
                                                .pl(px(5. + entry.depth as f32 * 15.))
                                                .pr(px(6.))
                                                .rounded(px(4.))
                                                .hover(|st| st.bg(rgb(theme().hover)))
                                                .child(
                                                    div()
                                                        .w(px(17.))
                                                        .text_color(rgb(t.brand_text))
                                                        .child(if all {
                                                            "✓"
                                                        } else if selected > 0 {
                                                            "−"
                                                        } else {
                                                            "□"
                                                        }),
                                                )
                                                .child(
                                                    elide(entry.label.clone())
                                                        .flex_1()
                                                        .when(entry.group, |l| {
                                                            l.font_weight(FontWeight::SEMIBOLD)
                                                        }),
                                                )
                                                .when(entry.group, |r| {
                                                    r.child(
                                                        elide(format!(
                                                            "{selected}/{}",
                                                            entry.ids.len()
                                                        ))
                                                        .text_size(rems(0.7))
                                                        .text_color(rgb(t.muted)),
                                                    )
                                                })
                                                .on_click(cx.listener(move |v, _, _, cx| {
                                                    let s = &mut v.cross;
                                                    if let Some(row) = s.rows.get(i) {
                                                        for id in &row.ids {
                                                            if all {
                                                                s.draft_scope.remove(id);
                                                            } else {
                                                                s.draft_scope.insert(*id);
                                                            }
                                                        }
                                                        s.count_scope();
                                                        cx.notify();
                                                    }
                                                }))
                                                .into_any_element(),
                                        )
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&s.scope_scroll)
                        .h((height - px(193.)).clamp(px(72.), px(310.)))
                        .min_h_0(),
                    )
                    .when(n == 0, |d| d.child(elide(tr!(CROSS_SCOPE_EMPTY))))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(elide(tr_format!(CrossScopeCount, count = selected)).flex_1())
                            .child(cancel)
                            .child(
                                command_button("cross-apply", tr!(CROSS_APPLY), true, selected > 0)
                                    .on_click(cx.listener(|v, _, w, cx| v.apply_scope(w, cx))),
                            ),
                    );
            }
            Flyout::Dates => {
                let mut presets = div().flex().items_center().gap(px(4.));
                for (days, label) in [
                    (1, tr!(CROSS_TODAY)),
                    (7, tr!(CROSS_WEEK)),
                    (30, tr!(CROSS_MONTH)),
                ] {
                    presets = presets.child(
                        text_button(("cross-preset", days as usize), label, false)
                            .px(px(6.))
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.cross.before_dates = None;
                                v.cross.dates(&Query::recent(days, String::new()), cx);
                                v.cross.mark_dirty();
                                v.dismiss_cross_flyout(w, cx);
                            })),
                    );
                }
                menu = menu
                    .child(presets)
                    .child(tr!(CROSS_START))
                    .child(s.start.clone())
                    .child(tr!(CROSS_END))
                    .child(s.end.clone())
                    .child(div().flex().gap(px(6.)).justify_end().child(cancel).child(
                        text_button("cross-apply-date", tr!(CROSS_SEARCH), true).on_click(
                            cx.listener(|v, _, w, cx| {
                                v.cross.before_dates = None;
                                v.dismiss_cross_flyout(w, cx);
                                v.start_cross(false, false, cx)
                            }),
                        ),
                    ));
            }
            Flyout::Failures => {
                menu = menu
                    .child(
                        div()
                            .id("cross-errors-list")
                            .max_h(height * 0.55)
                            .overflow_y_scroll()
                            .children(s.results.failures.iter().take(100).map(|(id, err)| {
                                let label = self
                                    .workspace
                                    .repo(*id)
                                    .map(|r| r.name.to_owned())
                                    .unwrap_or_else(|| tr!(CROSS_MISSING).to_owned());
                                div()
                                    .p(px(6.))
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                                    .child(div().text_color(rgb(t.muted)).child(err.clone()))
                            })),
                    )
                    .child(
                        div().flex().justify_end().gap(px(7.)).child(cancel).child(
                            text_button("retry-failed", tr!(CROSS_RETRY), true).on_click(
                                cx.listener(|v, _, _, cx| v.start_cross(false, true, cx)),
                            ),
                        ),
                    );
            }
            Flyout::None => return div(),
        }
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .id("cross-layer")
                    .occlude()
                    .bg(gpui::rgba(t.backdrop_rgba))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|v, _, w, cx| {
                            v.dismiss_cross_flyout(w, cx);
                            cx.stop_propagation();
                        }),
                    ),
            )
            .child(menu)
    }
}

fn highlight_subject(subject: &str, term: &str) -> gpui::StyledText {
    let text = gpui::StyledText::new(subject.to_owned());
    if term.is_empty() {
        return text;
    }
    let t = theme();
    let lower = subject.to_ascii_lowercase();
    text.with_highlights(
        lower
            .match_indices(&term.to_ascii_lowercase())
            .take(16)
            .map(|(i, m)| {
                (
                    i..i + m.len(),
                    gpui::HighlightStyle {
                        color: Some(rgb(t.brand_text).into()),
                        background_color: Some(rgb(t.brand_bg).into()),
                        ..Default::default()
                    },
                )
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cross_file_requires_the_same_revision_target_and_finished_preview() {
        let hit = Hit {
            target: Arc::new(WorktreeTarget {
                id: WorktreeId::new(1).unwrap(),
                root: "/example".into(),
                path_revision: 1,
            }),
            oid: "12345678".into(),
            author: "A".into(),
            subject: String::new(),
            body: String::new(),
            timestamp: 0,
            time: String::new(),
        };
        let mut preview = Preview {
            shown: Some(hit.clone()),
            files: ["a/index.rs", "b/index.rs"]
                .map(|path| ChangedFile {
                    path: path.into(),
                    status: "M".into(),
                    previous_path: None,
                })
                .to_vec(),
            file: 1,
            ..Default::default()
        };
        assert_eq!(
            preview.ready_file(&hit),
            Some(std::path::Path::new("b/index.rs"))
        );
        let mut other = hit.clone();
        Arc::make_mut(&mut other.target).path_revision += 1;
        assert!(preview.ready_file(&other).is_none());
        assert!(
            preview
                .ready_file(&Hit {
                    oid: "deadbeef".into(),
                    ..hit.clone()
                })
                .is_none()
        );
        preview.read = Some(Read(Arc::new(AtomicBool::new(false))));
        assert!(preview.ready_file(&hit).is_none());
        preview.read = None;
        preview.requested_file = Some(0);
        assert!(preview.ready_file(&hit).is_none());
        preview.requested_file = None;
        preview.error = Some("unavailable".into());
        assert!(preview.ready_file(&hit).is_none());
    }
}
