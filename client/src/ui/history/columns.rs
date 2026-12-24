//! History presentation is separate from history loading and selection.
use super::*;
use crate::ui::{
    Dismiss,
    daily::check_indicator,
    overlay::{Overlay, menu_item, popup_shadow},
};
use githalo::i18n::HistoryDisplay;
use gpui::{Anchor, Entity, Toggled, anchored};
use std::time::Duration;

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Layout {
    pub graph: f32,
    pub author: Option<Pixels>,
    pub time: Option<Pixels>,
    pub hash: Option<Pixels>,
    pub avatars: bool,
    pub mark_merges: bool,
    subject_room: f32,
    compact_refs: bool,
}

impl Layout {
    pub fn new(width: Pixels, natural_graph: f32, scale: u16, display: HistoryDisplay) -> Self {
        let scale = f32::from(scale) / 100.;
        let width = f32::from(width);
        let graph_limit = if display.hash {
            // Even a dense graph leaves room for the hash and a short subject
            // in the smallest log pane at 130% zoom.
            (width / 3.2).min(width - 36. - (80. * scale).ceil() - 68. * scale)
        } else {
            width / 3.2
        };
        let graph = natural_graph.min(graph_limit).max(38. * scale);
        // The header and every visible row use the very same geometry. The
        // 20px of padding and 8px gaps are fixed even at a different zoom.
        let mut remaining = width - graph - 28.;
        let mut reserve = |enabled: bool, size: f32, minimum_subject: f32| {
            let size = (size * scale).ceil();
            if !enabled || remaining - size - 8. + 0.01 < minimum_subject * scale {
                return None;
            }
            remaining -= size + 8.;
            Some(px(size))
        };
        let hash = reserve(display.hash, 80., 68.);
        let time = reserve(display.time, 118., 185.);
        let author = reserve(
            display.author,
            if display.avatars { 110. } else { 94. },
            214.,
        );
        Self {
            graph,
            hash,
            time,
            author,
            subject_room: remaining / scale,
            compact_refs: display.compact_refs,
            avatars: display.avatars,
            mark_merges: display.mark_merges,
        }
    }

    pub(super) fn ref_limit(self, count: usize) -> Option<usize> {
        if count == 0 || self.subject_room < 148. {
            return None;
        }
        // A lone tag needs no overflow counter. Keep it readable at smaller widths.
        let room = if count == 1 { 214. } else { 258. };
        Some(usize::from(!self.compact_refs && self.subject_room >= room))
    }
}

#[derive(Clone, Copy)]
enum Setting {
    Hash,
    Author,
    Time,
    Avatars,
    OnlineAvatars,
    CompactRefs,
    Merges,
}

impl Setting {
    fn label(self) -> &'static str {
        match self {
            Self::Hash => tr!(LOG_HASH),
            Self::Author => tr!(COMMON_AUTHOR),
            Self::Time => tr!(LOG_WHEN),
            Self::Avatars => tr!(LOG_DISPLAY_AVATARS),
            Self::OnlineAvatars => tr!(LOG_AVATAR_ONLINE),
            Self::CompactRefs => tr!(LOG_DISPLAY_COMPACT_REFS),
            Self::Merges => tr!(LOG_DISPLAY_MERGES),
        }
    }

    fn field(self, options: &mut HistoryDisplay) -> &mut bool {
        match self {
            Self::Hash => &mut options.hash,
            Self::Author => &mut options.author,
            Self::Time => &mut options.time,
            Self::Avatars => &mut options.avatars,
            Self::OnlineAvatars => &mut options.online_avatars,
            Self::CompactRefs => &mut options.compact_refs,
            Self::Merges => &mut options.mark_merges,
        }
    }

    fn hidden(self, layout: Layout) -> bool {
        match self {
            Self::Hash => layout.hash.is_none(),
            Self::Author => layout.author.is_none(),
            Self::Time => layout.time.is_none(),
            _ => false,
        }
    }
}

impl DesktopView {
    pub(super) fn history_display_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = matches!(self.overlay, Some(Overlay::HistoryDisplay { .. }));
        let t = theme();
        div()
            .id("history-display")
            .role(Role::Button)
            .aria_label(tr!(LOG_DISPLAY))
            .aria_expanded(open)
            .tab_index(0)
            .tooltip(tooltip(tr!(LOG_DISPLAY).into()))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(px(2.))
            .px(px(5.))
            .h(rems(1.55))
            .rounded(px(5.))
            .child(icon(Icon::Eye, if open { t.brand_text } else { t.muted }))
            .child(icon_sized(Icon::ChevronDown, t.subtle, 11.))
            .cursor_pointer()
            .when(open, |b| b.bg(rgb(t.active)))
            .hover(|b| b.bg(rgb(t.hover)))
            .focus_visible(|b| b.bg(rgb(t.active)))
            .on_click(cx.listener(|view, event: &gpui::ClickEvent, window, cx| {
                let anchor = point(
                    window.viewport_size().width - px(8.),
                    event.position().y + window.rem_size(),
                );
                view.open_history_display(anchor, window, cx)
            }))
    }

    pub(super) fn open_history_display(
        &mut self,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_hovered_hint(None, cx);
        self.remember_focus(window, cx);
        self.overlay = Some(Overlay::HistoryDisplay {
            anchor,
            avatar_settings: false,
        });
        self.overlay_focus.focus(window, cx);
        cx.notify();
    }

    fn show_avatar_settings(&mut self, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Overlay::HistoryDisplay {
            avatar_settings, ..
        }) = &mut self.overlay
        {
            *avatar_settings = show;
            self.overlay_focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(in crate::ui) fn history_display_panel(
        &self,
        anchor: Point<Pixels>,
        avatar_settings: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme();
        let panel = div()
            .id(if avatar_settings {
                "avatar-settings-panel"
            } else {
                "history-display-panel"
            })
            .role(Role::Group)
            .aria_label(if avatar_settings {
                tr!(LOG_AVATAR_SETTINGS)
            } else {
                tr!(LOG_DISPLAY)
            })
            .track_focus(&self.overlay_focus)
            .tab_group()
            .occlude()
            .w((window.rem_size() * 17.).min(window.viewport_size().width - px(20.)))
            .max_h(window.viewport_size().height - px(18.))
            .overflow_y_scroll()
            .p(px(6.))
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(t.border_strong))
            .shadow(popup_shadow())
            .bg(rgb(t.popup))
            .text_color(rgb(t.text));
        let panel = if avatar_settings {
            panel
                .on_action(cx.listener(|view, _: &Dismiss, window, cx| {
                    view.show_avatar_settings(false, window, cx);
                }))
                .child(self.avatar_settings_page(cx))
        } else {
            panel.child(self.history_display_page(cx))
        };
        anchored()
            .anchor(Anchor::TopRight)
            .position(anchor)
            .snap_to_window_with_margin(px(8.))
            .child(panel)
            .into_any_element()
    }

    fn history_display_page(&self, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let sample = self
            .workspace
            .selected_commit
            .as_deref()
            .and_then(|oid| self.workspace.commit_position(oid))
            .and_then(|idx| self.workspace.commits.get(idx))
            .or_else(|| self.workspace.commits.first());
        let reset = text_button("history-display-reset", tr!(LOG_DISPLAY_RESET), false)
            .h(rems(1.45))
            .text_size(rems(0.69))
            .cursor_pointer()
            .on_click(cx.listener(|view, _, _, cx| {
                let defaults = display_defaults(view.history_display);
                if view.history_display != defaults {
                    view.history_display = defaults;
                    view.save_preferences();
                    cx.notify();
                }
            }));
        let settings = div()
            .id("history-avatar-settings")
            .role(Role::Button)
            .aria_label(tr!(LOG_AVATAR_SETTINGS))
            .tab_index(0)
            .cursor_pointer()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(3.))
            .h(rems(1.65))
            .px(px(6.))
            .rounded(px(5.))
            .text_size(rems(0.72))
            .text_color(rgb(t.muted))
            .hover(|s| s.bg(rgb(t.hover)).text_color(rgb(t.brand_text)))
            .focus_visible(|s| s.bg(rgb(t.active)))
            .child(tr!(LOG_AVATAR_SETTINGS_LINK))
            .child(icon_sized(Icon::ChevronRight, t.subtle, 12.))
            .on_click(cx.listener(|view, e: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                if e.click_count() <= 1 {
                    view.show_avatar_settings(true, window, cx);
                }
            }));
        let heading = |label| {
            div()
                .px(px(9.))
                .py(px(5.))
                .text_size(rems(0.69))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(t.subtle))
                .child(label)
        };
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pr(px(5.))
                    .pt(px(2.))
                    .child(heading(tr!(LOG_DISPLAY_COLUMNS)))
                    .child(reset),
            )
            .child(self.history_option(Setting::Hash, sample, cx))
            .child(self.history_option(Setting::Author, sample, cx))
            .child(self.history_option(Setting::Time, sample, cx))
            .child(
                div()
                    .mt(px(5.))
                    .border_t_1()
                    .border_color(rgb(t.border))
                    .pt(px(3.))
                    .child(heading(tr!(LOG_DISPLAY_STYLE))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .child(
                        self.history_option(Setting::Avatars, None, cx)
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(settings),
            )
            .child(self.history_option(Setting::CompactRefs, None, cx))
            .child(self.history_option(Setting::Merges, None, cx))
            .when(
                self.history_display.hash && self.history_details.columns.get().hash.is_some(),
                |page| {
                    page.child(
                        div()
                            .mt(px(5.))
                            .border_t_1()
                            .border_color(rgb(t.border))
                            .px(px(9.))
                            .py(px(7.))
                            .line_height(rems(1.02))
                            .text_size(rems(0.69))
                            .text_color(rgb(t.muted))
                            .child(tr!(LOG_DISPLAY_COPY_HINT)),
                    )
                },
            )
    }

    fn avatar_settings_page(&self, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let clearing = self.portraits.clearing;
        let clear_label = if clearing {
            tr!(LOG_AVATAR_CLEARING)
        } else if self.history_display.online_avatars {
            tr!(LOG_AVATAR_CLEAR)
        } else {
            tr!(LOG_AVATAR_CLEAR_CACHE)
        };
        let provider = |name: &'static str, detail: &'static str| {
            div()
                .flex()
                .gap(px(6.))
                .text_size(rems(0.72))
                .line_height(rems(1.08))
                .child(
                    div()
                        .w(rems(3.55))
                        .flex_shrink_0()
                        .font_weight(FontWeight::MEDIUM)
                        .child(name),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(rgb(t.muted))
                        .child(detail),
                )
        };
        div()
            .child(
                div()
                    .id("avatar-settings-back")
                    .role(Role::Button)
                    .aria_label(tr!(LOG_AVATAR_BACK))
                    .tab_index(0)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(7.))
                    .h(rems(1.95))
                    .rounded(px(5.))
                    .hover(|s| s.bg(rgb(t.hover)))
                    .focus_visible(|s| s.bg(rgb(t.active)))
                    .child(icon(Icon::ChevronLeft, t.muted))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(rems(0.8))
                            .child(tr!(LOG_AVATAR_SETTINGS)),
                    )
                    .on_click(cx.listener(|view, _, window, cx| {
                        cx.stop_propagation();
                        view.show_avatar_settings(false, window, cx);
                    })),
            )
            .child(div().my(px(4.)).border_t_1().border_color(rgb(t.border)))
            .child(self.history_option(Setting::OnlineAvatars, None, cx))
            .child(
                div()
                    .pl(px(32.))
                    .pr(px(9.))
                    .pb(px(5.))
                    .text_size(rems(0.69))
                    .line_height(rems(1.03))
                    .text_color(rgb(t.muted))
                    .child(tr!(LOG_AVATAR_SCOPE)),
            )
            .when_some(self.workspace.selected, |panel, id| {
                let local = self.local_avatar_repos.contains(&id.get());
                panel.child(
                    div()
                        .id("local-avatar-repo")
                        .role(Role::CheckBox)
                        .aria_label(tr!(LOG_AVATAR_LOCAL_REPO))
                        .aria_toggled(if local { Toggled::True } else { Toggled::False })
                        .tab_index(0)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .px(px(9.))
                        .py(px(6.))
                        .rounded(px(4.))
                        .hover(|s| s.bg(rgb(t.hover)))
                        .focus_visible(|s| s.bg(rgb(t.active)))
                        .child(check_indicator(local))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(rems(0.79))
                                .child(tr!(LOG_AVATAR_LOCAL_REPO)),
                        )
                        .on_click(cx.listener(move |view, e: &gpui::ClickEvent, _, cx| {
                            cx.stop_propagation();
                            if e.click_count() > 1 || view.workspace.selected != Some(id) {
                                return;
                            }
                            if !view.local_avatar_repos.remove(&id.get()) {
                                view.local_avatar_repos.insert(id.get());
                            }
                            view.portraits.invalidate(cx);
                            view.save_preferences();
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .mx(px(9.))
                    .mt(px(7.))
                    .p(px(9.))
                    .rounded(px(6.))
                    .bg(rgb(t.card))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(rems(0.69))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(t.subtle))
                            .child(tr!(LOG_AVATAR_PRIVACY)),
                    )
                    .child(provider(
                        tr!(LOG_AVATAR_GITHUB),
                        tr!(LOG_AVATAR_GITHUB_DATA),
                    ))
                    .child(provider(
                        tr!(LOG_AVATAR_GRAVATAR),
                        tr!(LOG_AVATAR_GRAVATAR_DATA),
                    )),
            )
            .child(
                div()
                    .px(px(9.))
                    .pt(px(12.))
                    .pb(px(5.))
                    .child(
                        command_button("avatar-clear", clear_label, false, !clearing)
                            .text_size(rems(0.73))
                            .w_full()
                            .when(!clearing, |b| {
                                b.on_click(cx.listener(|view, e: &gpui::ClickEvent, _, cx| {
                                    if e.click_count() <= 1 {
                                        view.disable_and_clear_avatars(cx)
                                    }
                                }))
                            }),
                    )
                    .child(
                        div()
                            .pt(px(5.))
                            .text_size(rems(0.69))
                            .line_height(rems(1.02))
                            .text_color(rgb(t.subtle))
                            .child(tr!(LOG_AVATAR_KEEP_LOCAL)),
                    ),
            )
    }

    fn history_option(
        &self,
        setting: Setting,
        sample: Option<&Commit>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = theme();
        let layout = self.history_details.columns.get();
        let mut options = self.history_display;
        let checked = *setting.field(&mut options);
        let label = setting.label();
        let hidden = checked && setting.hidden(layout);
        let sample = if hidden {
            Some(tr!(LOG_DISPLAY_AUTO_HIDDEN).to_owned())
        } else {
            sample.filter(|_| checked).and_then(|commit| match setting {
                Setting::Hash => Some(short(&commit.oid)),
                Setting::Author => Some(commit.author.chars().take(42).collect()),
                Setting::Time => Some(format_commit_time(
                    commit,
                    &chrono::Local::now(),
                    self.commit_time_format,
                )),
                _ => None,
            })
        };
        let enabled = !matches!(setting, Setting::OnlineAvatars) || !self.portraits.clearing;
        div()
            .id(("history-option", setting as usize))
            .role(Role::CheckBox)
            .aria_label(label)
            .aria_toggled(if checked {
                Toggled::True
            } else {
                Toggled::False
            })
            .when(hidden, |r| r.aria_description(tr!(LOG_DISPLAY_AUTO_HIDDEN)))
            .when(matches!(setting, Setting::OnlineAvatars), |r| {
                r.aria_description(tr_format!(
                    LogAvatarOnlineDescription,
                    scope = tr!(LOG_AVATAR_SCOPE),
                    github = tr!(LOG_AVATAR_GITHUB_DATA),
                    gravatar = tr!(LOG_AVATAR_GRAVATAR_DATA)
                ))
            })
            .when(enabled, |row| row.tab_index(0).cursor_pointer())
            .when(!enabled, |row| row.opacity(0.55))
            .flex()
            .items_center()
            .gap(px(9.))
            .px(px(9.))
            .h(rems(1.9))
            .rounded(px(5.))
            .hover(|s| s.bg(rgb(t.hover)))
            .focus_visible(|s| s.bg(rgb(t.active)))
            .child(check_indicator(checked))
            .child(elide(label).flex_shrink_0().text_size(rems(0.79)))
            .child(div().flex_1())
            .when_some(sample, |r, text| {
                r.child(
                    elide(text)
                        .when(!hidden && matches!(setting, Setting::Hash), |d| {
                            d.font_family(mono_font())
                        })
                        .text_color(rgb(t.subtle))
                        .text_size(rems(0.69)),
                )
            })
            .on_click(cx.listener(move |view, e: &gpui::ClickEvent, _, cx| {
                cx.stop_propagation();
                if e.click_count() > 1 {
                    return;
                }
                if matches!(setting, Setting::OnlineAvatars) && view.portraits.clearing {
                    return;
                }
                let value = setting.field(&mut view.history_display);
                *value = !*value;
                if matches!(setting, Setting::OnlineAvatars) {
                    view.portraits.invalidate(cx);
                }
                view.save_preferences();
                cx.notify();
            }))
    }
}

fn display_defaults(current: HistoryDisplay) -> HistoryDisplay {
    // Reset only the visible column and style choices, never network consent.
    HistoryDisplay {
        online_avatars: current.online_avatars,
        ..HistoryDisplay::default()
    }
}

// A row number alone is unsafe: a refresh can reuse it for a different commit.
#[derive(Clone)]
pub(in crate::ui) struct HashTarget {
    page: Weak<Vec<Commit>>,
    source: usize,
}

#[derive(Clone, Copy)]
enum CopyKind {
    Full,
    Short,
    Summary,
}

impl CopyKind {
    fn hash(short: bool) -> Self {
        if short { Self::Short } else { Self::Full }
    }

    fn payload(self, commit: &Commit) -> (String, String) {
        let short = short_oid(&commit.oid);
        match self {
            CopyKind::Full => (commit.oid.clone(), tr_format!(LogHashCopied, short)),
            CopyKind::Short => (short.to_owned(), tr_format!(LogHashCopiedShort, short)),
            CopyKind::Summary => (
                format!("{short} {}", commit.subject),
                tr_format!(LogHashCopiedSummary, short),
            ),
        }
    }
}

impl HashTarget {
    fn resolve<'a>(&self, commits: &'a Arc<Vec<Commit>>) -> Option<&'a Commit> {
        if !std::ptr::eq(self.page.as_ptr(), Arc::as_ptr(commits)) {
            return None;
        }
        commits.get(self.source)
    }

    fn copy(&self, view: &DesktopView, kind: CopyKind, cx: &mut Context<DesktopView>) {
        let Some(commit) = self.resolve(&view.workspace.commits) else {
            return;
        };
        let (value, feedback) = kind.payload(commit);
        view.copy_history_text(value, feedback, cx);
    }

    pub(in crate::ui) fn menu(&self, cx: &mut Context<DesktopView>) -> Vec<AnyElement> {
        [
            (CopyKind::Full, tr!(LOG_COPY_FULL_COMMIT_HASH)),
            (CopyKind::Short, tr!(LOG_HASH_SHORT_COPY)),
            (CopyKind::Summary, tr!(LOG_HASH_SUMMARY_COPY)),
        ]
        .into_iter()
        .map(|(kind, label)| {
            let target = self.clone();
            menu_item(
                ("log-hash-copy", kind as usize),
                label,
                None,
                cx,
                move |view, _, w, cx| {
                    view.close_overlay(w, cx);
                    target.copy(view, kind, cx);
                },
            )
        })
        .collect()
    }
}

pub(super) fn hash_cell(
    page: &Arc<Vec<Commit>>,
    source: usize,
    width: Pixels,
    entity: &Entity<DesktopView>,
    window: &Window,
) -> impl IntoElement {
    let target = HashTarget {
        page: Arc::downgrade(page),
        source,
    };
    let hover = target.clone();
    let menu = target.clone();
    let oid = &page[source].oid;
    let t = theme();
    div()
        .id(("log-hash", target.page.as_ptr() as usize))
        .group("log-hash")
        .role(Role::Button)
        .aria_label(tr!(LOG_COPY_FULL_COMMIT_HASH))
        .aria_description(oid.clone())
        .tab_index(0)
        .cursor_pointer()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_end()
        .w(width)
        .h(rems(1.45))
        .pr(px(3.))
        .gap(px(3.))
        .rounded(px(4.))
        .text_color(rgb(t.muted))
        .font_family(mono_font())
        .text_size(rems(0.735))
        .whitespace_nowrap()
        .hover(|s| s.bg(rgb(t.brand_bg)).text_color(rgb(t.brand_text)))
        .focus_visible(|s| s.bg(rgb(t.active)).text_color(rgb(t.brand_text)))
        .child(
            div()
                .opacity(0.)
                .group_hover("log-hash", |s| s.opacity(1.))
                .child(icon_sized(Icon::Copy, t.brand_text, 12.)),
        )
        .child(short(oid))
        .on_hover(
            window.listener_for(entity, move |view, over: &bool, _, cx| {
                let hint = over
                    .then(|| hover.resolve(&view.workspace.commits))
                    .flatten()
                    .map(|c| tr_format!(LogHashHover, oid = c.oid));
                view.hover_status_row(("log-hash", source), hint, cx);
            }),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(
            MouseButton::Right,
            window.listener_for(entity, move |view, e: &MouseDownEvent, w, cx| {
                cx.stop_propagation();
                if view.overlay.is_none() && menu.resolve(&view.workspace.commits).is_some() {
                    view.open_menu(MenuKind::HistoryHash(menu.clone()), e.position, w, cx);
                }
            }),
        )
        .on_click(
            window.listener_for(entity, move |view, e: &gpui::ClickEvent, _, cx| {
                cx.stop_propagation();
                if view.overlay.is_none() && e.click_count() == 1 {
                    target.copy(view, CopyKind::hash(e.modifiers().shift), cx);
                }
            }),
        )
}

impl DesktopView {
    fn copy_history_text(&self, text: String, feedback: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        // Use the independent hint bar. Copying must not displace Git errors,
        // invalidate the log, or schedule a new detail read.
        self.hovered_hint_bar.update(cx, |bar, cx| {
            bar.feedback = Some((
                feedback,
                cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(1400))
                        .await;
                    let _ = weak.update(cx, |bar, cx| {
                        bar.feedback = None;
                        cx.notify();
                    });
                }),
            ));
            cx.notify();
        });
    }

    pub(super) fn copy_log_selection(&self, short: bool, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return;
        }
        // A selection can outlive the search that made it visible. Never copy
        // hidden rows accidentally or fall back to the detail pane's old frame.
        let visible = self.visible_commit_indices(cx);
        let oids: Vec<&str> = self
            .workspace
            .selected_commits
            .iter()
            .filter(|oid| {
                self.workspace
                    .commit_position(oid)
                    .is_some_and(|index| visible.binary_search(&index).is_ok())
            })
            .map(String::as_str)
            .collect();
        let count = oids.len();
        let (text, feedback) = match oids.as_slice() {
            [] => return,
            [oid] => {
                let Some(commit) = self
                    .workspace
                    .commit_position(oid)
                    .and_then(|i| self.workspace.commits.get(i))
                else {
                    return;
                };
                CopyKind::hash(short).payload(commit)
            }
            _ if short => (
                oids.iter()
                    .map(|s| short_oid(s))
                    .collect::<Vec<_>>()
                    .join(" "),
                tr_format!(CherryPickDialogCopiedShortHashes, count),
            ),
            _ => (
                oids.join("\n"),
                tr_format!(CherryPickDialogCopiedCommitHashes, count),
            ),
        };
        self.copy_history_text(text, feedback, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resetting_visible_columns_does_not_change_online_avatar_consent() {
        for online_avatars in [true, false] {
            let default = HistoryDisplay {
                online_avatars,
                ..Default::default()
            };
            let customized = HistoryDisplay {
                avatars: false,
                hash: true,
                author: false,
                mark_merges: true,
                ..default
            };
            assert_eq!(display_defaults(customized), default);
        }
    }

    #[test]
    fn hash_and_subject_survive_narrow_panes_dense_graphs_and_zoom() {
        let options = HistoryDisplay {
            hash: true,
            ..Default::default()
        };
        for zoom in githalo::i18n::UI_SCALE_PRESETS {
            let scale = f32::from(zoom) / 100.;
            for graph in [18., 80., 640.] {
                for width in [280., 360., 475., 625., 720., 1080., 1600.] {
                    let layout = Layout::new(px(width), graph, zoom, options);
                    assert!(
                        layout.hash.is_some(),
                        "width={width} graph={graph} zoom={zoom}"
                    );
                    assert!(layout.subject_room >= 67.99);
                    let used = [layout.hash, layout.time, layout.author]
                        .into_iter()
                        .flatten()
                        .map(|w| f32::from(w) + 8.)
                        .sum::<f32>();
                    assert!(
                        (width - 28. - layout.graph - used - layout.subject_room * scale).abs()
                            < 0.01
                    );
                }
            }
        }
    }

    #[test]
    fn narrow_windows_do_not_rewrite_preferences_or_hide_all_ref_access() {
        let mut options = HistoryDisplay {
            hash: true,
            ..Default::default()
        };
        let regular = Layout::new(px(625.), 44., 100, options);
        assert!(regular.author.is_some() && regular.time.is_some());
        assert_eq!(regular.ref_limit(0), None);
        assert_eq!(regular.ref_limit(1), Some(1));
        assert_eq!(regular.ref_limit(5000), Some(0));
        let medium = Layout::new(px(500.), 44., 100, options);
        assert!(medium.author.is_none() && medium.time.is_some());
        let narrow = Layout::new(px(332.), 44., 100, options);
        assert!(narrow.author.is_none() && narrow.time.is_none());
        let wide = Layout::new(px(980.), 44., 100, options);
        assert!(wide.author.is_some() && wide.time.is_some());
        assert_eq!(wide.ref_limit(3), Some(1));
        options.compact_refs = true;
        options.time = false;
        options.hash = false;
        let custom = Layout::new(px(500.), 44., 100, options);
        assert!(custom.author.is_some() && custom.hash.is_none() && custom.time.is_none());
        assert_eq!(custom.ref_limit(3), Some(0));
    }

    fn sample(oid: String) -> Commit {
        Commit {
            oid,
            subject: "fix: 保留选择".into(),
            parents: vec![],
            author: "Dev".into(),
            author_email: String::new(),
            date: String::new(),
            timestamp: None,
            refs: vec![],
        }
    }

    #[test]
    fn copy_targets_follow_page_and_source_instead_of_selection_or_display_position() {
        let page = Arc::new(vec![sample("1".repeat(40)), sample("deadbeef".repeat(8))]);
        let target = HashTarget {
            page: Arc::downgrade(&page),
            source: 1,
        };
        let commit = target.resolve(&page).unwrap();
        assert_eq!(CopyKind::Full.payload(commit).0, "deadbeef".repeat(8));
        assert_eq!(CopyKind::Short.payload(commit).0, "deadbeef");
        assert_eq!(
            CopyKind::Summary.payload(commit).0,
            "deadbeef fix: 保留选择"
        );
        let replaced = Arc::new(page.as_ref().clone());
        assert!(target.resolve(&replaced).is_none());
        drop(page);
        assert!(target.page.upgrade().is_none());
        assert!(target.resolve(&replaced).is_none());
    }
}
