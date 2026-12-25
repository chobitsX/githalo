use super::*;
use crate::ui::admin::segmented_option_tab;
use crate::ui::text_field;
use githalo::nested::{ScanMode, ScanProgress, ScanUpdate};
use githalo::worktree::WorktreeTarget;

struct Request(async_channel::Receiver<ScanUpdate>);

impl Drop for Request {
    fn drop(&mut self) {
        self.0.close();
    }
}

pub(in crate::ui) struct ScanPanel {
    pub(super) parent: WorktreeTarget,
    pub(super) scrollbar: crate::ui::scrollbar::ListScrollbar,
    scope: WorktreeTarget,
    name: String,
    pub(super) suggested: bool,
    mode: ScanMode,
    request: Option<Request>,
    progress: Option<ScanProgress>,
    pub(in crate::ui) filter: Entity<TextField>,
    incomplete: bool,
    stopped: bool,
    failure: Option<String>,
}

impl ScanPanel {
    pub(super) fn busy(&self) -> bool {
        self.request.is_some()
    }

    pub(super) fn valid(&self, view: &DesktopView) -> bool {
        [&self.parent, &self.scope].iter().all(|target| {
            view.workspace
                .repo(target.id)
                .is_some_and(|r| &r.target == *target)
        })
    }

    pub(super) fn ready(&self, view: &DesktopView) -> bool {
        !self.busy() && !self.stopped && self.failure.is_none() && self.valid(view)
    }

    pub(super) fn status(&self, view: &DesktopView) -> Option<String> {
        if !self.valid(view) {
            return Some(tr!(NESTED_RESCAN_CHANGED).into());
        }
        if self.busy() {
            return Some(match self.progress {
                Some(p) => tr_format!(NestedProgress, directories = p.directories, found = p.found),
                None => tr!(NESTED_SCANNING).to_owned(),
            });
        }
        if self.stopped {
            return Some(tr!(NESTED_STOPPED).into());
        }
        self.failure.as_ref().map(|_| tr!(NESTED_FAILED).to_owned())
    }

    pub(super) fn empty_hint(&self) -> bool {
        self.mode == ScanMode::Quick
    }
    pub(super) fn unreadable(&self) -> bool {
        self.incomplete
    }
    pub(super) fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub(super) fn scope(&self) -> WorktreeTarget {
        self.scope.clone()
    }
}

impl DesktopView {
    pub(in crate::ui) fn open_nested_scan(
        &mut self,
        id: WorktreeId,
        parent: Option<WorktreeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_nested_review(id, parent, None, window, cx);
    }

    pub(super) fn open_nested_review(
        &mut self,
        id: WorktreeId,
        parent: Option<WorktreeId>,
        initial: Option<Vec<DiscoveredNestedRepo>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.workspace.repo(id).map(|r| r.target.clone()) else {
            return;
        };
        let owner = self.workspace.scan_owner(id, parent);
        let Some(repo) = self.workspace.repo(owner) else {
            return;
        };
        let filter = cx.new(|cx| TextField::search(msg::NESTED_SEARCH, cx).with_char_limit(128));
        cx.subscribe(&filter, |view, input, _: &text_field::Changed, cx| {
            if let Some(Overlay::Dialog(Dialog::AdoptNested(form))) = &mut view.overlay
                && form.scan().is_some_and(|s| s.filter == input)
            {
                form.choices.refilter(input.read(cx).text());
                view.adopt_nested_scroll = gpui::UniformListScrollHandle::new();
                cx.notify();
            }
        })
        .detach();
        let panel = ScanPanel {
            parent: repo.target.clone(),
            scrollbar: Default::default(),
            scope,
            name: repo.name.clone(),
            suggested: initial.is_some(),
            mode: ScanMode::Quick,
            request: None,
            progress: None,
            filter,
            incomplete: false,
            stopped: false,
            failure: None,
        };
        let group_name = cx.new(|cx| {
            TextField::new(
                msg::UI_NESTED_ENTER_NEW_GROUP_NAME,
                repo.name.clone(),
                false,
                cx,
            )
        });
        let manual = initial.is_none();
        let choices = initial.map(RepoChoices::quick).unwrap_or_default();
        self.adopt_nested_scroll = gpui::UniformListScrollHandle::new();
        self.open_confirmation(
            Dialog::AdoptNested(AdoptNestedDialog {
                source: NestedDialogSource::Parent(Box::new(panel)),
                choices,
                placement: NestedPlacementChoice::Primary,
                group_name,
                truncated: false,
                error: None,
            }),
            window,
            cx,
        );
        if manual {
            self.run_nested_scan(ScanMode::Quick, cx);
        }
    }

    fn run_nested_scan(&mut self, mode: ScanMode, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::AdoptNested(form))) = &mut self.overlay else {
            return;
        };
        let NestedDialogSource::Parent(panel) = &mut form.source else {
            return;
        };
        panel.mode = mode;
        panel.suggested = false;
        panel.request = None;
        panel.progress = None;
        panel.stopped = false;
        panel.failure = None;
        let rx = self
            .workspace
            .scan_nested_for_review(&panel.scope, &panel.parent, mode);
        panel.request = Some(Request(rx.clone()));
        form.error = None;
        cx.notify();
        cx.spawn(async move |view, cx| {
            while let Ok(update) = rx.recv().await {
                let done = matches!(update, ScanUpdate::Finished(_));
                if view
                    .update(cx, |v, cx| {
                        let Some(Overlay::Dialog(Dialog::AdoptNested(form))) = &mut v.overlay
                        else {
                            return;
                        };
                        let NestedDialogSource::Parent(panel) = &mut form.source else {
                            return;
                        };
                        if !panel
                            .request
                            .as_ref()
                            .is_some_and(|request| request.0.same_channel(&rx))
                        {
                            return;
                        }
                        match update {
                            ScanUpdate::Progress(p) => panel.progress = Some(p),
                            ScanUpdate::Finished(result) => {
                                panel.request = None;
                                match result {
                                    Ok(outcome) => {
                                        panel.incomplete = outcome.incomplete;
                                        let filter = panel.filter.clone();
                                        form.truncated = outcome.truncated;
                                        form.choices.replace(
                                            outcome.repos,
                                            mode,
                                            filter.read(cx).text(),
                                        );
                                        v.adopt_nested_scroll =
                                            gpui::UniformListScrollHandle::new();
                                    }
                                    Err(reason) => panel.failure = Some(reason),
                                }
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                    || done
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn scan_heading(
        &self,
        panel: &ScanPanel,
        warning: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let path = crate::ui::abbreviate_home_path(&panel.scope.root.display().to_string());
        let control = |id, mode: ScanMode, label: &'static str| {
            let hint = match mode {
                ScanMode::Quick => tr!(NESTED_QUICK_EXAMPLE),
                ScanMode::Deep => tr!(NESTED_DEEP_EXAMPLE),
            };
            segmented_option_tab(id, label, panel.mode == mode)
                .w(px(86.))
                .aria_description(hint)
                .tooltip(tooltip(hint.to_owned()))
                .on_click(cx.listener(move |v, _, _, cx| {
                    if let Some(Overlay::Dialog(Dialog::AdoptNested(form))) = &v.overlay
                        && form.scan().is_some_and(|p| p.mode != mode)
                    {
                        v.run_nested_scan(mode, cx);
                    }
                }))
        };
        let mode = panel.mode;
        div()
            .flex()
            .flex_col()
            .gap(px(9.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(29.))
                            .rounded(px(7.))
                            .bg(rgb(t.brand_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(Icon::ListTree, t.brand_text)),
                    )
                    .child(dialog_heading(tr!(NESTED_TITLE)))
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex()
                            .gap(px(2.))
                            .rounded(px(7.))
                            .bg(rgb(t.sidebar_bg))
                            .p(px(2.))
                            .child(
                                control("nested-quick", ScanMode::Quick, tr!(NESTED_QUICK))
                                    .flex_none(),
                            )
                            .child(
                                control("nested-deep", ScanMode::Deep, tr!(NESTED_DEEP))
                                    .flex_none(),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(32.))
                    .child(icon(Icon::Folder, t.muted))
                    .child(
                        elide(path.clone())
                            .id("nested-scope")
                            .text_ellipsis_middle()
                            .tooltip(tooltip(path))
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(rgb(t.muted)),
                    )
                    .when(panel.busy(), |r| {
                        r.child(
                            text_button("nested-stop", tr!(NESTED_STOP), false).on_click(
                                cx.listener(|v, _, _, cx| {
                                    if let Some(Overlay::Dialog(Dialog::AdoptNested(form))) =
                                        &mut v.overlay
                                        && let NestedDialogSource::Parent(panel) = &mut form.source
                                    {
                                        panel.request = None;
                                        panel.stopped = true;
                                        cx.notify();
                                    }
                                }),
                            ),
                        )
                    })
                    .when(!panel.busy() && panel.valid(self), |r| {
                        r.child(
                            icon_button("nested-rescan", Icon::Refresh, tr!(NESTED_SCAN_AGAIN))
                                .cursor_pointer()
                                .on_click(
                                    cx.listener(move |v, _, _, cx| v.run_nested_scan(mode, cx)),
                                ),
                        )
                    }),
            )
            .child(
                elide(warning.unwrap_or_else(|| match mode {
                    ScanMode::Quick => tr!(NESTED_QUICK_TIP),
                    ScanMode::Deep => tr!(NESTED_DEEP_TIP),
                }))
                .h(px(16.))
                .text_size(px(11.5))
                .line_height(px(16.))
                .text_color(rgb(if warning.is_some() {
                    t.warning
                } else {
                    t.muted
                })),
            )
    }

    pub(super) fn scan_destination(
        &self,
        panel: &ScanPanel,
        form: &AdoptNestedDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let choice = |id, placement, label: String| {
            segmented_option_tab(id, label, form.placement == placement).on_click(cx.listener(
                move |v, _, window, cx| {
                    if let Some(Overlay::Dialog(Dialog::AdoptNested(form))) = &mut v.overlay {
                        form.placement = placement;
                        form.error = None;
                        if placement == NestedPlacementChoice::NewGroup {
                            use gpui::Focusable;
                            form.group_name.focus_handle(cx).focus(window, cx);
                        }
                        cx.notify();
                    }
                },
            ))
        };
        div()
            .flex()
            .gap(px(8.))
            .min_h(gpui::rems(1.625))
            .items_center()
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(t.muted))
                    .child(tr!(NESTED_ADD_TO)),
            )
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .rounded(px(7.))
                    .bg(rgb(t.sidebar_bg))
                    .p(px(2.))
                    .gap(px(2.))
                    .child(
                        choice(
                            "nested-mode-primary",
                            NestedPlacementChoice::Primary,
                            tr_format!(NestedInParent, name = &panel.name),
                        )
                        .flex_none()
                        .max_w(px(200.))
                        .truncate(),
                    )
                    .child(
                        choice(
                            "nested-mode-new-group",
                            NestedPlacementChoice::NewGroup,
                            tr!(NESTED_NEW_GROUP).into(),
                        )
                        .flex_none(),
                    ),
            )
            .when(form.placement == NestedPlacementChoice::NewGroup, |d| {
                d.child(div().flex_1().min_w_0().child(form.group_name.clone()))
            })
    }
}
