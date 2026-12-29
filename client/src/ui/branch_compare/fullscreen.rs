//! Fullscreen is a child of a comparison, including a comparison reached
//! through a pull review. Suspend its dialog instead of dismissing the review.
use super::*;
use crate::ui::admin::CompareRevisionsDialog;
use gpui::{FocusHandle, Pixels};

enum Source {
    Revisions(Box<CompareRevisionsDialog>, u64),
    Branch(Box<BranchComparison>),
}

pub(in crate::ui) struct ComparisonOrigin {
    source: Source,
    previous_focus: Option<FocusHandle>,
    focus: FocusHandle,
    width: Pixels,
    auto_opened: Vec<usize>,
    ignore_whitespace: bool,
    tab_size: u8,
}

impl DesktopView {
    // A page of the commit list can finish loading while its dialog is hidden.
    pub(super) fn comparison_for_page(&mut self) -> Option<&mut BranchComparison> {
        if let Some(side) = &mut self.comparison_sidebar
            && let Source::Branch(c) = &mut side.origin.source
        {
            return (self.workspace.active_target() == Some(&c.pair.target)).then_some(c);
        }
        let c = match &mut self.overlay {
            Some(Overlay::Dialog(Dialog::BranchCompare(c))) => c,
            Some(Overlay::Dialog(Dialog::Archive(form))) => {
                let Some(Dialog::BranchCompare(c)) = &mut form.origin else {
                    return None;
                };
                c
            }
            _ => return None,
        };
        (self.workspace.active_target() == Some(&c.pair.target)).then_some(c)
    }

    pub(in crate::ui) fn expand_compare_file(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.fullscreen_diff.is_some() || self.comparison_sidebar.is_some() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let (from_oid, to_oid, from_label, to_label, to_working_tree, files, tree, nav) =
            match &mut self.overlay {
                Some(Overlay::Dialog(Dialog::CompareRevisions(d))) if d.target == target => {
                    let Some(data) = &mut self.workspace.repo_ops.compare else {
                        return;
                    };
                    let (from_label, to_label) = d.labels();
                    (
                        d.from_oid.clone(),
                        d.to_oid.clone(),
                        from_label,
                        to_label,
                        d.to_working_tree,
                        data.files.clone(),
                        &mut data.tree,
                        &d.navigator,
                    )
                }
                Some(Overlay::Dialog(Dialog::BranchCompare(c)))
                    if c.pair.target == target && c.listing.is_none() && c.reading.is_none() =>
                {
                    let Some(f) = &mut c.files else { return };
                    let (from, to, working) = match &f.range {
                        DiffRange::Between(a, b) => (a.clone(), b.clone(), false),
                        DiffRange::Tree(a) => (a.clone(), String::new(), true),
                        DiffRange::Commit(_) => return,
                    };
                    let from_label = from[..8].to_owned();
                    let to_label = if working {
                        tr!(SETTINGS_WORKING_TREE).to_owned()
                    } else {
                        to[..8].to_owned()
                    };
                    (
                        from,
                        to,
                        from_label,
                        to_label,
                        working,
                        f.list.clone(),
                        &mut f.tree,
                        &f.navigator,
                    )
                }
                _ => return,
            };
        let Some(index) = nav.selected else { return };
        let Some(file) = files.get(index).cloned() else {
            return;
        };
        // The fullscreen button can take focus on mouse-down. On return the
        // file list must accept arrow keys without an extra click.
        let focus = nav.focus.clone();
        // Move only the index. Keep the dialog's viewport, patch, in-flight page
        // task and nested confirmation intact. Fullscreen has its own scroll handle.
        let mut tree = std::mem::take(tree);
        let mut auto_opened = Vec::new();
        let navigator = FileNavigator::for_fullscreen(index, &mut tree, &mut auto_opened, cx);
        let source = match self.overlay.take() {
            Some(Overlay::Dialog(Dialog::CompareRevisions(d))) => {
                Source::Revisions(Box::new(d), self.workspace.repo_ops.compare_list_request())
            }
            Some(Overlay::Dialog(Dialog::BranchCompare(c))) => Source::Branch(c),
            _ => unreachable!("validated comparison"),
        };
        let origin = ComparisonOrigin {
            source,
            focus,
            auto_opened,
            previous_focus: self.previous_focus.take(),
            width: self.comparison_file_column_width,
            ignore_whitespace: self.diff_ignore_whitespace,
            tab_size: githalo::code_style::tab_size(),
        };
        self.comparison_sidebar = Some(Box::new(ComparisonSidebar {
            target,
            from_oid,
            to_oid,
            from_label,
            to_label,
            to_working_tree,
            files,
            tree,
            navigator,
            tab_id: 0,
            origin,
        }));
        self.select_fullscreen_comparison_file(file, w, cx);
    }

    pub(in crate::ui) fn discard_comparison(&mut self, cx: &mut Context<Self>) {
        let Some(side) = self.comparison_sidebar.take() else {
            return;
        };
        self.comparison_file_column_width = side.origin.width;
        self.custom_tabs.finish_comparison();
        if matches!(&side.origin.source, Source::Branch(c) if c.has_preview())
            && self.workspace.daily.has_review()
        {
            self.dispatch_daily(githalo::workspace::DailyAction::CancelReview, cx);
        }
    }

    pub(in crate::ui) fn resume_comparison(
        &mut self,
        id: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(side) = self.comparison_sidebar.as_ref() else {
            return false;
        };
        let valid = side.tab_id == id
            && side
                .navigator
                .selected
                .is_some_and(|index| index < side.files.len())
            && self.active_worktree() == Some(&side.target)
            && self.overlay.is_none()
            && match &side.origin.source {
                Source::Revisions(_, request) => {
                    self.workspace.repo_ops.compare_list_request() == *request
                        && self
                            .workspace
                            .repo_ops
                            .compare
                            .as_ref()
                            .is_some_and(|data| Arc::ptr_eq(&data.files, &side.files))
                }
                Source::Branch(c) => c.files.is_some(),
            };
        if !valid {
            self.discard_comparison(cx);
            return false;
        }
        let Some(mut side) = self.comparison_sidebar.take() else {
            return false;
        };
        self.custom_tabs.finish_comparison();
        let index = side
            .navigator
            .selected
            .expect("active comparison has a file");
        let origin = side.origin;
        let refresh = origin.ignore_whitespace != self.diff_ignore_whitespace
            || origin.tab_size != githalo::code_style::tab_size();
        self.comparison_file_column_width = origin.width;
        self.previous_focus = origin.previous_focus;
        match origin.source {
            Source::Revisions(mut d, _) => {
                d.navigator.resume(
                    &mut side.tree,
                    index,
                    side.navigator.tree_changed,
                    &origin.auto_opened,
                );
                self.workspace
                    .repo_ops
                    .compare
                    .as_mut()
                    .expect("validated revision")
                    .tree = side.tree;
                self.overlay = Some(Overlay::Dialog(Dialog::CompareRevisions(*d)));
                self.select_revision_file(index, refresh, cx);
            }
            Source::Branch(mut c) => {
                let files = c.files.as_mut().expect("validated file list");
                files.navigator.resume(
                    &mut side.tree,
                    index,
                    side.navigator.tree_changed,
                    &origin.auto_opened,
                );
                files.tree = side.tree;
                if files.tree.has_directories() {
                    c.files_grouped = files.tree.is_grouped();
                }
                c.ignore_whitespace = self.diff_ignore_whitespace;
                c.select_file(
                    index,
                    c.ignore_whitespace,
                    refresh || side.to_working_tree,
                    cx,
                );
                self.overlay = Some(Overlay::Dialog(Dialog::BranchCompare(c)));
            }
        }
        origin.focus.focus(w, cx);
        cx.notify();
        true
    }
}
