//! A read-only comparison, scoped to the exact two commits the user opened.
//! The review (and its scroll/strategy) stays parked, never authorizing reads
//! as writes. Dismissing the comparison drops its pending task handles.
mod render;
mod tree;

pub(super) use render::{
    CompareFileHeaderActions, compare_dir_row, compare_file_header, compare_tree_file_row,
    with_vertical_scrollbar,
};
pub(super) use tree::{CompareFileRow, CompareFileTree};

use super::admin::{CompareLines, compare_lines};
use super::components::*;
use super::overlay::{Dialog, Overlay};
use super::scrollbar::ListScrollbar;
use super::{ComparisonSidebar, DesktopView};
use githalo::branch_ops::{
    INCOMING_LIMIT, IncomingCommits, IncomingRange, RemotePreview, sync::BranchDelta,
};
use githalo::history::{self, ChangedFile, DiffQueryOptions};
use githalo::image_diff::{Request, Version};
use githalo::tr;
use githalo::workspace::Incoming;
use githalo::worktree::WorktreeTarget;
use gpui::{Context, Div, Task, UniformListScrollHandle, Window, div, prelude::*, px, rgb};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
pub(super) struct BranchPair {
    target: WorktreeTarget,
    range: IncomingRange,
    local: String,
    other: String,
}

pub(super) fn upstream_name(p: &RemotePreview) -> String {
    let name = p.remote_ref().to_string_lossy();
    let name = name.trim_start_matches("refs/heads/");
    if p.remote() == "." {
        name.to_owned()
    } else {
        format!("{}/{name}", p.remote().to_string_lossy())
    }
}

impl BranchPair {
    pub(super) fn pull(p: &RemotePreview) -> Option<Self> {
        Some(Self {
            target: p.worktree().clone(),
            range: p.incoming_range()?,
            local: p
                .branch_ref()
                .to_string_lossy()
                .trim_start_matches("refs/heads/")
                .into(),
            other: upstream_name(p),
        })
    }

    pub(super) fn picker(target: WorktreeTarget, entry: &BranchDelta) -> Option<Self> {
        Some(Self {
            target,
            range: entry.incoming_range()?,
            local: entry.name.clone(),
            other: entry.pull.as_ref()?.label.clone(),
        })
    }
}

pub(super) fn route(from: String, to: String) -> Div {
    let t = theme();
    let chip = |id: &'static str, name: String, bg, ink| {
        div()
            .id(id)
            .tooltip(tooltip(name.clone()))
            .min_w_0()
            .rounded(px(4.))
            .bg(rgb(bg))
            .text_color(rgb(ink))
            .text_size(px(11.5))
            .px(px(7.))
            .py(px(2.))
            .child(elide(name).text_ellipsis_middle())
    };
    div()
        .flex()
        .min_w_0()
        .items_center()
        .gap(px(7.))
        .child(chip("compare-from", from, t.remote_bg, t.remote_text))
        .child(div().text_color(rgb(t.muted)).child("→"))
        .child(chip("compare-to", to, t.brand_bg, t.brand_text))
}

pub(super) fn comparison_link(
    pair: Option<BranchPair>,
    cx: &mut Context<DesktopView>,
) -> impl IntoElement {
    let t = theme();
    div()
        .id("review-compare")
        .role(gpui::Role::Button)
        .aria_label(tr!(COMPARE_FULL))
        .flex()
        .gap(px(4.))
        .items_center()
        .text_size(px(11.5))
        .text_color(rgb(t.brand_text))
        .child(icon(Icon::Compare, t.brand_text))
        .child(tr!(COMPARE_FULL))
        .when(pair.is_none(), |b| b.opacity(0.45))
        .when_some(pair, |b, p| {
            b.tab_index(0)
                .cursor_pointer()
                .hover(|b| b.underline())
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.compare_pull(p.clone(), ReviewFocus::All, window, cx)
                }))
        })
}

pub(super) enum ReviewFocus {
    All,
    Commit(String),
    Tree,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Other,
    Local,
    Tips,
    Tree,
}

impl Scope {
    fn direction(self) -> Option<usize> {
        match self {
            Self::Other => Some(0),
            Self::Local => Some(1),
            _ => None,
        }
    }
    fn hint(self) -> &'static str {
        match self {
            Self::Other => tr!(COMPARE_UPSTREAM_HINT),
            Self::Local => tr!(COMPARE_LOCAL_HINT),
            Self::Tips => tr!(COMPARE_TIPS_HINT),
            Self::Tree => tr!(COMPARE_TREE_HINT),
        }
    }
}

#[derive(Default)]
struct Page {
    offset: usize,
    data: Option<Arc<IncomingCommits>>,
    more: bool,
    error: Option<String>,
    task: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    scrollbar: ListScrollbar,
}

// Resolve the merge base only on demand. In particular a commit remains
// inspectable even when its branch has no common ancestor with the other tip.
#[derive(Clone, Debug, Eq, PartialEq)]
enum DiffRange {
    Commit(String),
    Between(String, String),
    Tree(String),
}
impl DiffRange {
    fn files(&self, root: &Path) -> Result<Vec<ChangedFile>, String> {
        match self {
            Self::Commit(id) => history::changed_files(root, id),
            Self::Between(a, b) => history::compare_revisions(root, a, b),
            Self::Tree(id) => history::compare_with_working_tree(root, id),
        }
    }
    fn patch(
        &self,
        root: &Path,
        file: &ChangedFile,
        options: DiffQueryOptions,
    ) -> Result<String, String> {
        match self {
            Self::Commit(id) => history::file_diff_with_options(root, id, file, options),
            Self::Between(a, b) => {
                history::compare_file_diff_with_options(root, a, b, file, options)
            }
            Self::Tree(id) => {
                history::compare_working_tree_file_diff_with_options(root, id, file, options)
            }
        }
    }
    fn image(&self, target: &WorktreeTarget, file: &ChangedFile, revision: u64) -> Option<Request> {
        let (from, to) = match self {
            Self::Commit(id) => (Version::Parent(id.clone(), 1), Version::Commit(id.clone())),
            Self::Between(a, b) => (Version::Commit(a.clone()), Version::Commit(b.clone())),
            Self::Tree(id) => (Version::Commit(id.clone()), Version::Worktree),
        };
        Request::between(target, file, Some(from), to, revision)
    }
}

enum Patch {
    Lines(Rc<CompareLines>),
    Image(Request),
    Error(String),
}
impl Patch {
    fn text(result: Result<CompareLines, String>) -> Self {
        match result {
            Ok(lines) => Self::Lines(Rc::new(lines)),
            Err(e) => Self::Error(e),
        }
    }
}

struct Files {
    range: DiffRange,
    list: Arc<[ChangedFile]>,
    tree: CompareFileTree,
    scroll: UniformListScrollHandle,
    files_scrollbar: ListScrollbar,
    selected: usize,
    shown: usize,
    patch: Option<Patch>,
    diff_scroll: UniformListScrollHandle,
    diff_scrollbar: ListScrollbar,
}

pub(super) struct BranchComparison {
    pair: BranchPair,
    ignore_whitespace: bool,
    files_grouped: bool,
    preview: Option<Box<Dialog>>,
    scope: Scope,
    commit: Option<String>,
    pages: [Page; 2],
    ancestor: Option<String>,
    files: Option<Files>,
    error: Option<String>,
    listing: Option<Task<()>>,
    reading: Option<Task<()>>,
}

impl BranchComparison {
    pub(super) fn has_preview(&self) -> bool {
        self.preview.is_some()
    }

    fn load_page(&mut self, index: usize, offset: usize, cx: &mut Context<DesktopView>) {
        let target = self.pair.target.clone();
        let range = if index == 0 {
            self.pair.range.clone()
        } else {
            self.pair.range.reversed()
        };
        let page = &mut self.pages[index];
        page.error = None;
        page.task = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { range.page(&target, offset) })
                .await;
            let _ = view.update(cx, |v, cx| {
                let Some(c) = v.comparison_mut() else { return };
                let page = &mut c.pages[index];
                page.task = None;
                match result {
                    Ok((latest, more)) => {
                        let total = if more {
                            page.data.as_ref().and_then(|d| d.total)
                        } else {
                            Some((offset + latest.len()) as u64)
                        };
                        page.data = Some(Arc::new(IncomingCommits { latest, total }));
                        page.offset = offset;
                        page.more = more;
                        page.scroll = UniformListScrollHandle::new();
                        page.scrollbar = ListScrollbar::default();
                    }
                    Err(e) => page.error = Some(e),
                }
                cx.notify();
            });
        }));
    }

    fn select(&mut self, scope: Scope, commit: Option<String>, cx: &mut Context<DesktopView>) {
        if scope == self.scope
            && self.commit == commit
            && self.files.is_some()
            && self.listing.is_none()
            && scope != Scope::Tree
            && self.error.is_none()
        {
            return;
        }

        if let Some(i) = scope.direction()
            && self.pages[i].data.is_none()
            && self.pages[i].task.is_none()
        {
            self.load_page(i, 0, cx);
        }
        self.scope = scope;
        self.commit = commit.clone();
        self.error = None;
        self.reading = None;
        let pair = self.pair.clone();
        let ancestor = self.ancestor.clone();
        let grouped = self.files_grouped;
        let warm = self.files.is_some();
        let debounce = warm || self.listing.is_some();
        let options = DiffQueryOptions {
            full_context: false,
            ignore_whitespace: self.ignore_whitespace,
        };
        self.listing = Some(cx.spawn(async move |view, cx| {
            // Rapid selections replace this task before queuing any Git work.
            if debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(28))
                    .await;
            }
            let result = cx
                .background_executor()
                .spawn(async move {
                    let range = &pair.range;
                    let mut ancestor = ancestor;
                    let diff = if let Some(id) = commit {
                        DiffRange::Commit(id)
                    } else {
                        match scope {
                            Scope::Tips => {
                                DiffRange::Between(range.base().into(), range.tip().into())
                            }
                            Scope::Tree => DiffRange::Tree(range.tip().into()),
                            Scope::Local | Scope::Other => {
                                let base = match &ancestor {
                                    Some(base) => base.clone(),
                                    None => range.common_ancestor(&pair.target)?,
                                };
                                ancestor = Some(base.clone());
                                let to = if scope == Scope::Other {
                                    range.tip()
                                } else {
                                    range.base()
                                };
                                DiffRange::Between(base, to.into())
                            }
                        }
                    };
                    let files = diff.files(&pair.target.root)?;
                    let tree = CompareFileTree::new(&files, grouped);
                    let first = tree.first_file_index().unwrap_or(0);
                    // Keep a readable selection together until both parts are ready.
                    // Cold opens can publish the file list independently.
                    let patch = files
                        .get(first)
                        .filter(|f| warm && !githalo::image_diff::supports_change(f))
                        .map(|file| {
                            diff.patch(&pair.target.root, file, options)
                                .map(|d| compare_lines(&d))
                        });
                    Ok::<_, String>((
                        ancestor,
                        diff,
                        Arc::<[ChangedFile]>::from(files),
                        tree,
                        first,
                        patch,
                    ))
                })
                .await;
            let _ = view.update(cx, |v, cx| {
                let ignore = v.diff_ignore_whitespace;
                let Some(c) = v.comparison_mut() else { return };
                c.listing = None;
                match result {
                    Ok((ancestor, range, list, mut tree, mut first, mut patch)) => {
                        if tree.set_grouped(c.files_grouped) {
                            let next = tree.first_file_index().unwrap_or(0);
                            if next != first {
                                first = next;
                                patch = None;
                            }
                        }
                        c.ancestor = ancestor;
                        c.files = Some(Files {
                            range,
                            list,
                            tree,
                            selected: first,
                            shown: first,
                            patch: patch.map(Patch::text),
                            scroll: UniformListScrollHandle::new(),
                            files_scrollbar: ListScrollbar::default(),
                            diff_scroll: UniformListScrollHandle::new(),
                            diff_scrollbar: ListScrollbar::default(),
                        });
                        c.select_file(first, ignore, cx);
                    }
                    Err(e) => {
                        c.error = Some(e);
                        c.files = None;
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn select_file(
        &mut self,
        index: usize,
        ignore_whitespace: bool,
        cx: &mut Context<DesktopView>,
    ) {
        if self.listing.is_some() {
            return;
        }
        let Some(f) = &mut self.files else { return };
        let Some(file) = f.list.get(index).cloned() else {
            return;
        };
        f.selected = index;
        let replacing = self.reading.take().is_some();
        cx.notify();
        if f.shown == index && f.patch.is_some() {
            return;
        }
        let revision = if matches!(f.range, DiffRange::Tree(_)) {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 63);
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        } else {
            0
        };
        if let Some(image) = f.range.image(&self.pair.target, &file, revision) {
            f.shown = index;
            f.patch = Some(Patch::Image(image));
            return;
        }
        let range = f.range.clone();
        let root = self.pair.target.root.clone();
        let warm = replacing || f.patch.is_some();
        let options = DiffQueryOptions {
            full_context: false,
            ignore_whitespace,
        };
        self.reading = Some(cx.spawn(async move |view, cx| {
            if warm {
                cx.background_executor()
                    .timer(Duration::from_millis(24))
                    .await;
            }
            let patch = cx
                .background_executor()
                .spawn(async move {
                    range
                        .patch(&root, &file, options)
                        .map(|diff| compare_lines(&diff))
                })
                .await;
            let _ = view.update(cx, |v, cx| {
                let Some(c) = v.comparison_mut() else { return };
                let Some(f) = &mut c.files else { return };
                if f.selected != index {
                    return;
                }
                c.reading = None;
                f.shown = index;
                f.patch = Some(Patch::text(patch));
                f.diff_scroll = UniformListScrollHandle::new();
                f.diff_scrollbar = ListScrollbar::default();
                cx.notify();
            });
        }));
    }

    fn toggle_file_dir(&mut self, path: &str, cx: &mut Context<DesktopView>) {
        if self.listing.is_some() {
            return;
        }
        let Some(f) = &mut self.files else { return };
        f.tree.toggle_dir(path);
        cx.notify();
    }

    fn expand_all_file_dirs(&mut self, cx: &mut Context<DesktopView>) {
        if self.listing.is_some() {
            return;
        }
        let Some(f) = &mut self.files else { return };
        if f.tree.expand_all() {
            cx.notify();
        }
    }

    fn collapse_all_file_dirs(&mut self, cx: &mut Context<DesktopView>) {
        if self.listing.is_some() {
            return;
        }
        let Some(f) = &mut self.files else { return };
        if f.tree.collapse_all() {
            cx.notify();
        }
    }

    fn set_files_grouped(&mut self, grouped: bool, cx: &mut Context<DesktopView>) {
        if self.listing.is_some() {
            return;
        }
        self.files_grouped = grouped;
        if let Some(f) = &mut self.files
            && f.tree.set_grouped(grouped)
        {
            f.files_scrollbar = ListScrollbar::default();
            if let Some(row) = f.tree.row_for_file(f.selected) {
                f.scroll.scroll_to_item(row, gpui::ScrollStrategy::Nearest);
            }
            cx.notify();
        }
    }
}

impl DesktopView {
    fn comparison_mut(&mut self) -> Option<&mut BranchComparison> {
        let Some(Overlay::Dialog(Dialog::BranchCompare(c))) = &mut self.overlay else {
            return None;
        };
        (self.workspace.active_target() == Some(&c.pair.target)).then_some(c)
    }

    pub(super) fn return_to_pull(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(dialog) = self.comparison_mut().and_then(|c| c.preview.take()) else {
            return false;
        };
        self.open_confirmation(*dialog, w, cx);
        true
    }

    pub(super) fn compare_pull(
        &mut self,
        pair: BranchPair,
        focus: ReviewFocus,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_worktree() != Some(&pair.target)
            || !matches!(&self.overlay, Some(Overlay::Dialog(Dialog::GitReview { target, .. })) if *target == pair.target)
        {
            return;
        }
        let Some(Overlay::Dialog(review)) = self.overlay.take() else {
            return;
        };
        // Replacing a review must not overwrite the original return focus.
        let previous_focus = self.previous_focus.take();
        self.show_comparison(pair, Some(Box::new(review)), focus, w, cx);
        self.previous_focus = previous_focus;
    }

    pub(super) fn compare_history_tree(
        &mut self,
        oid: &str,
        label: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // History can become interactive before the branch snapshot arrives.
        // A missing/unborn HEAD must never block the single-commit comparison.
        if let Some(snapshot) = self.active_branch_snapshot()
            && let Some(head) = snapshot.head_oid()
            && let Some(range) = IncomingRange::between(head, oid)
        {
            let local = snapshot
                .branch_ref()
                .map(|r| {
                    r.to_string_lossy()
                        .trim_start_matches("refs/heads/")
                        .to_owned()
                })
                .unwrap_or_else(|| "HEAD".into());
            self.show_comparison(
                BranchPair {
                    target: snapshot.worktree().clone(),
                    range,
                    local,
                    other: label.to_owned(),
                },
                None,
                ReviewFocus::Tree,
                w,
                cx,
            );
        } else {
            self.open_compare_working_tree_dialog(oid.to_owned(), label.to_owned(), w, cx);
        }
    }

    pub(super) fn compare_branch_tips(
        &mut self,
        base: &str,
        tip: &str,
        local: String,
        other: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let Some(range) = IncomingRange::between(base, tip) else {
            return;
        };
        self.show_comparison(
            BranchPair {
                target,
                range,
                local,
                other,
            },
            None,
            ReviewFocus::All,
            w,
            cx,
        );
    }

    fn show_comparison(
        &mut self,
        pair: BranchPair,
        preview: Option<Box<Dialog>>,
        focus: ReviewFocus,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (scope, commit) = match focus {
            ReviewFocus::All => (Scope::Other, None),
            ReviewFocus::Commit(id) => (Scope::Other, Some(id)),
            ReviewFocus::Tree => (Scope::Tree, None),
        };
        let mut pages = [Page::default(), Page::default()];
        if let Some(Incoming::Ready(data)) = self.workspace.daily.incoming_range(&pair.range) {
            pages[0].more = data.total.is_none_or(|n| n > data.latest.len() as u64);
            if let Some(id) = &commit
                && let Some(i) = data.latest.iter().position(|r| &r.oid == id)
            {
                pages[0]
                    .scroll
                    .scroll_to_item(i, gpui::ScrollStrategy::Center);
            }
            pages[0].data = Some(data.clone());
        }
        let mut state = Box::new(BranchComparison {
            pair,
            ignore_whitespace: self.diff_ignore_whitespace,
            files_grouped: true,
            preview,
            scope: Scope::Other,
            commit: None,
            pages,
            ancestor: None,
            files: None,
            error: None,
            listing: None,
            reading: None,
        });
        state.select(scope, commit, cx);
        self.open_confirmation(Dialog::BranchCompare(state), w, cx);
    }

    fn expand_compare_file(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.comparison_mut() else {
            return;
        };
        if c.listing.is_some() || c.reading.is_some() {
            return;
        }
        let Some(f) = &c.files else { return };
        let Some(file) = f.list.get(f.selected).cloned() else {
            return;
        };
        let (from, to, tree_flag) = match &f.range {
            DiffRange::Between(a, b) => (a.clone(), b.clone(), false),
            DiffRange::Tree(a) => (a.clone(), String::new(), true),
            DiffRange::Commit(_) => return,
        };
        let target = c.pair.target.clone();
        let mut tree = f.tree.clone();
        let files_scroll = UniformListScrollHandle::new();
        if let Some(row) = tree.reveal(f.selected, &file.path) {
            files_scroll.scroll_to_item(row, gpui::ScrollStrategy::Center);
        }
        self.comparison_sidebar = Some(ComparisonSidebar {
            target: target.clone(),
            from_oid: from.clone(),
            to_oid: to.clone(),
            from_label: from[..8].to_owned(),
            to_label: if tree_flag {
                tr!(SETTINGS_WORKING_TREE).into()
            } else {
                to[..8].to_owned()
            },
            to_working_tree: tree_flag,
            files: f.list.clone(),
            tree,
            files_scroll,
            files_scrollbar: ListScrollbar::default(),
            selected_file: Some(file.clone()),
            tab_id: 0,
        });
        self.close_overlay(w, cx);
        self.select_fullscreen_comparison_file(target, from, to, tree_flag, file, w, cx);
    }
}
