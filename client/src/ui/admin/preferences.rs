//! Small preference illustrations use the real palette, without creating an
//! editor, a second workspace or a screenshot cache.
use super::*;
use crate::ui::navigation::Placement;
use gpui::{Bounds, canvas, fill, point, size};

#[derive(Clone, Copy)]
enum Example {
    Theme(ThemePreference),
    Layout(Placement),
}

fn diagram(example: Example) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let w = bounds.size.width;
            let h = bounds.size.height;
            let rect = |x: f32, y: f32, dx: f32, dy: f32, color: u32, window: &mut Window| {
                window.paint_quad(fill(
                    Bounds::new(bounds.origin + point(w * x, h * y), size(w * dx, h * dy)),
                    rgb(color),
                ));
            };
            if let Example::Layout(place) = example {
                let t = theme();
                rect(0., 0., 1., 1., t.panel, window);
                rect(0., 0., 0.28, 1., t.chrome, window);
                rect(0.28, 0., 0.01, 1., t.border, window);
                rect(0.76, 0., 0.24, 1., t.sidebar_bg, window);
                rect(0., 0., 1., 0.16, t.border, window);
                match place {
                    Placement::Below => rect(0., 0.56, 0.28, 0.44, t.brand, window),
                    Placement::Beside => rect(0.29, 0.16, 0.2, 0.84, t.brand, window),
                    Placement::Hidden => {}
                }
                return;
            }
            // Clip at the center of the system swatch. No texture/offscreen pass.
            let halves = matches!(example, Example::Theme(ThemePreference::System));
            for right in [false, true] {
                if !halves && right {
                    break;
                }
                let t = if right || matches!(example, Example::Theme(ThemePreference::Dark)) {
                    &DARK_PALETTE
                } else {
                    &LIGHT_PALETTE
                };
                let (lo, hi) = if !halves {
                    (0., 1.)
                } else if right {
                    (0.5, 1.)
                } else {
                    (0., 0.5)
                };
                let mut draw = |x: f32, y: f32, width: f32, height: f32, color: u32| {
                    let start = x.max(lo);
                    let end = (x + width).min(hi);
                    if end > start {
                        rect(start, y, end - start, height, color, window)
                    }
                };
                draw(0., 0., 1., 1., t.panel);
                draw(0., 0., 1., 0.21, t.chrome);
                draw(0., 0.21, 0.29, 0.79, t.sidebar_bg);
                draw(0.34, 0.055, 0.25, 0.155, t.panel);
                draw(0.34, 0.195, 0.25, 0.022, t.brand);
                for i in 0..3 {
                    draw(
                        0.045 + i as f32 * 0.048,
                        0.09,
                        0.026,
                        0.045,
                        t.border_strong,
                    );
                }
                draw(0.29, 0.415, 0.71, 0.175, t.active);
                draw(0.354, 0.29, 0.009, 0.64, t.brand);
                for (idx, len) in [0.32, 0.5, 0.39, 0.27].into_iter().enumerate() {
                    let y = 0.31 + idx as f32 * 0.17;
                    let ink = if idx == 1 { t.brand } else { t.border_strong };
                    draw(0.05, y, 0.16, 0.047, ink);
                    draw(0.345, y - 0.005, 0.028, 0.060, t.brand);
                    draw(0.425, y, len, 0.047, ink);
                }
            }
        },
    )
    .w_full()
    .h(px(78.))
    .flex_shrink_0()
}

fn tile(
    id: (&'static str, usize),
    label: &'static str,
    active: bool,
    example: Example,
) -> gpui::Stateful<Div> {
    let t = theme();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .aria_selected(active)
        .tab_index(0)
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .border_1()
        .rounded(px(10.))
        .p(px(9.))
        .gap(px(9.))
        .border_color(rgb(if active { t.brand } else { t.border }))
        .bg(rgb(if active { t.brand_bg } else { t.card }))
        .text_color(rgb(if active { t.brand_text } else { t.text }))
        .hover(|s| s.border_color(rgb(t.brand)))
        .focus_visible(|s| s.border_color(rgb(t.link)))
        .child(
            div()
                .w_full()
                .overflow_hidden()
                .rounded(px(5.))
                .border_1()
                .border_color(rgb(t.border))
                .child(diagram(example)),
        )
        .child(
            div()
                .flex()
                .gap(px(4.))
                .items_center()
                .justify_between()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .child(elide(label).min_w_0())
                .child(radio_dot(active)),
        )
        .tooltip(tooltip(label.to_owned()))
}

impl SettingsSection {
    pub(super) fn matches(self, label: &str, query: &str) -> bool {
        if query.is_empty() || label.to_lowercase().contains(query) {
            return true;
        }
        let fields: &[&str] = match self {
            Self::Appearance => &[
                tr!(SETTINGS_THEME),
                tr!(SETTINGS_LIGHT),
                tr!(SETTINGS_DARK),
                tr!(SETTINGS_INTERFACE_SCALE),
                tr!(SETTINGS_DISPLAY_LANGUAGE),
            ],
            Self::CodeAndDiff => &[
                tr!(SETTINGS_CODE_FONT_FAMILY),
                tr!(COMMON_CODE_FONT_SIZE),
                tr!(SETTINGS_LINE_HEIGHT),
                tr!(SETTINGS_TAB_WIDTH),
                tr!(SETTINGS_DIFF_VIEWER),
                tr!(SETTINGS_SOFT_WRAP_DEFAULT),
                tr!(SETTINGS_SHOW_LINE_NUMBERS_DEFAULT),
                tr!(SETTINGS_INLINE_GIT_BLAME_DEFAULT),
                tr!(SETTINGS_RENDER_SUBTLE_MARKERS_SPACES_TABS_TRAILING_SPACES),
            ],
            Self::General => &[
                tr!(SETTINGS_DEFAULT_PULL_STRATEGY),
                tr!(SETTINGS_AUTOMATIC_FETCH),
                tr!(SETTINGS_FETCH_INTERVAL),
                tr!(SETTINGS_FETCH_BACKGROUND),
                tr!(SETTINGS_FETCH_ON_FOCUS),
                tr!(SETTINGS_FETCH_SCOPE),
                tr!(PREFERENCE_ACTIVE_REPOSITORY_ONLY),
                tr!(PREFERENCE_ACTIVE_EXPANDED_TOP_LEVEL_REPOSITORIES),
                tr!(PREFERENCE_ACTIVE_ALL_TOP_LEVEL_REPOSITORIES),
                tr!(PREFERENCE_FETCH_ALL_TOP_LEVEL),
                tr!(SETTINGS_DEFAULT_REPOSITORY_DIRECTORY),
                tr!(SETTINGS_GIT_EXECUTABLE),
                tr!(SETTINGS_CONFIGURE_PULL_STRATEGY_AUTO_FETCH_DEFAULT_REPOSITORY),
            ],
            Self::NetworkProxy => &[
                tr!(SETTINGS_MANAGE_HTTP_HTTPS_SOCKS5_PROXIES),
                tr!(SETTINGS_GLOBAL_NETWORK_PROXY),
            ],
            Self::Workspace => &[
                tr!(TERMINAL_SETTINGS),
                tr!(TERMINAL_DEFAULT_TITLE),
                tr!(WORKTREE_OPEN_TERMINAL),
                tr!(SETTINGS_WORKSPACE_LAYOUT),
                tr!(SETTINGS_LOCATION),
                tr!(SETTINGS_COMMIT_TIME_FORMAT),
                tr!(SETTINGS_COMMIT_DETAILS_POSITION),
                tr!(SETTINGS_REMEMBER_SIDEBAR_WIDTH),
                tr!(SETTINGS_PRIORITIZE_CHANGED_CHILDREN),
                tr!(NAV_NO_MOTION),
            ],
            Self::Updates => &[
                tr!(SETTINGS_CURRENT_VERSION),
                tr!(SETTINGS_AUTOMATICALLY_CHECK_UPDATES),
            ],
            Self::Shortcuts => &[
                tr!(SETTINGS_KEYBOARD_SHORTCUTS),
                tr!(SETTINGS_QUICK_REFERENCE_NAVIGATION_GIT_ACTIONS_EDITOR_SHORTCUTS),
            ],
        };
        fields.iter().any(|v| v.to_lowercase().contains(query))
            || (self == Self::Updates && Self::matches_download_settings(query))
    }

    fn matches_download_settings(query: &str) -> bool {
        !query.is_empty()
            && [
                tr!(SETTINGS_ADVANCED_DOWNLOADS),
                tr!(SETTINGS_USE_CUSTOM_MIRROR),
                tr!(SETTINGS_UPDATE_DOWNLOAD_SOURCE),
                tr!(SETTINGS_UPDATE_MIRROR_URL),
                tr!(SETTINGS_UPDATE_SOURCE_GITHUB),
                tr!(SETTINGS_UPDATE_SOURCE_CUSTOM),
            ]
            .iter()
            .any(|v| v.to_lowercase().contains(query))
    }
}

impl DesktopView {
    pub(super) fn select_settings_section(
        &mut self,
        section: SettingsSection,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if section == SettingsSection::Updates
            && SettingsSection::matches_download_settings(
                &self.settings_filter.read(cx).text().trim().to_lowercase(),
            )
        {
            self.advanced_downloads_open = true;
        }
        if section != SettingsSection::Updates {
            self.mirror_probe = None;
        }
        self.settings_section = section;
        self.settings_filter.update(cx, |s, cx| s.clear(w, cx));
        if section == SettingsSection::CodeAndDiff {
            self.ensure_monospace_fonts_cached(cx)
        }
        if section == SettingsSection::General
            && self.git_probe_cache.is_none()
            && !self.git_probing
        {
            self.refresh_global_git_probe(cx);
        }
        cx.notify();
    }

    pub(super) fn auto_fetch_settings(&self, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let enabled = self.auto_fetch_interval != AutoFetchInterval::Off;
        let choices = [
            AutoFetchScope::ActiveRepo,
            AutoFetchScope::ActiveAndVisibleTopLevel,
            AutoFetchScope::ActiveAndAllTopLevel,
        ];
        let interval = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(14.))
            .py(px(11.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr!(SETTINGS_FETCH_INTERVAL)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(3.))
                            .rounded(px(6.))
                            .bg(rgb(t.sidebar_bg))
                            .p(px(3.))
                            .children(AUTO_FETCH_INTERVALS.into_iter().enumerate().map(
                                |(i, interval)| {
                                    let active = self.auto_fetch_interval == interval;
                                    text_button(
                                        ("settings-auto-fetch-interval", i),
                                        interval.label(),
                                        active,
                                    )
                                    .aria_selected(active)
                                    .on_click(cx.listener(
                                        move |view, _, _, cx| {
                                            view.set_auto_fetch_interval(interval, cx)
                                        },
                                    ))
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .text_color(rgb(t.subtle))
                    .child(if enabled {
                        tr!(SETTINGS_FETCH_INTERVAL_HINT)
                    } else {
                        tr!(SETTINGS_FETCH_OFF_HINT)
                    }),
            );
        let count = self.workspace.auto_fetch_scope_count();
        let scope_title = if enabled && count > 0 {
            tr_format!(SettingsFetchScopeCount, count)
        } else {
            tr!(SETTINGS_FETCH_SCOPE).to_owned()
        };
        let scopes = div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .border_t_1()
            .border_color(rgb(t.border))
            .p(px(7.))
            .child(
                div()
                    .px(px(7.))
                    .py(px(3.))
                    .text_size(px(11.5))
                    .text_color(rgb(t.subtle))
                    .child(scope_title),
            )
            .children(choices.into_iter().enumerate().map(|(i, scope)| {
                let selected = self.auto_fetch_scope == scope;
                div()
                    .id(("settings-auto-fetch-scope", i))
                    .role(Role::RadioButton)
                    .aria_label(scope.label())
                    .aria_description(scope.description())
                    .aria_selected(selected)
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .px(px(8.))
                    .py(px(7.))
                    .rounded(px(6.))
                    .when(selected && enabled, |r| r.bg(rgb(t.brand_bg)))
                    .when(!enabled, |r| r.opacity(0.5))
                    .when(enabled, |r| {
                        r.tab_index(0)
                            .hover(move |s| s.bg(rgb(if selected { t.brand_bg } else { t.hover })))
                            .focus_visible(|s| s.border_1().border_color(rgb(t.brand)))
                            .on_click(
                                cx.listener(move |v, _, _, cx| v.set_auto_fetch_scope(scope, cx)),
                            )
                    })
                    .child(div().pt(px(2.)).child(radio_dot(selected)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(7.))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(if selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .text_color(rgb(if selected && enabled {
                                                t.brand_text
                                            } else {
                                                t.text
                                            }))
                                            .child(scope.label()),
                                    )
                                    .when(scope == AutoFetchScope::ActiveRepo, |r| {
                                        r.child(pill(
                                            tr!(COMMON_RECOMMENDED),
                                            t.panel,
                                            t.brand_border,
                                            t.brand_text,
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .line_height(px(16.))
                                    .text_color(rgb(t.subtle))
                                    .child(scope.description()),
                            ),
                    )
            }));
        let background = div()
            .id("settings-auto-fetch-background")
            .role(Role::CheckBox)
            .aria_label(tr!(SETTINGS_FETCH_BACKGROUND))
            .aria_description(tr!(SETTINGS_FETCH_BACKGROUND_DESC))
            .aria_toggled(if self.auto_fetch_background {
                Toggled::True
            } else {
                Toggled::False
            })
            .border_t_1()
            .border_color(rgb(t.border))
            .px(px(14.))
            .py(px(11.))
            .flex()
            .items_center()
            .gap(px(12.))
            .when(!enabled, |r| r.opacity(0.5))
            .when(enabled, |r| {
                r.tab_index(0)
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(t.hover)))
                    .focus_visible(|s| s.bg(rgb(t.hover)))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.auto_fetch_background = !view.auto_fetch_background;
                        view.apply_auto_fetch_settings(cx);
                    }))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr!(SETTINGS_FETCH_BACKGROUND)),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(rgb(t.subtle))
                            .child(tr!(SETTINGS_FETCH_BACKGROUND_DESC)),
                    ),
            )
            .child(toggle_switch(self.auto_fetch_background));
        let on_focus = settings_toggle_row(
            "settings-fetch-on-focus",
            tr!(SETTINGS_FETCH_ON_FOCUS),
            tr_format!(SettingsFetchOnFocusDesc, count = self.workspace.repos.len()),
            None,
            self.auto_fetch_on_focus,
            true,
            cx.listener(|view, _, _, cx| view.toggle_focus_fetch(cx)),
        )
        .cursor_pointer()
        .focus_visible(|s| s.bg(rgb(t.active)));
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(settings_section_label(tr!(SETTINGS_AUTOMATIC_FETCH)))
            .child(
                settings_card()
                    .child(interval)
                    .child(scopes)
                    .child(background)
                    .child(on_focus),
            )
    }

    pub(super) fn theme_choices(&self, cx: &mut Context<Self>) -> Div {
        let themes = [
            (ThemePreference::System, tr!(SYSTEM)),
            (ThemePreference::Light, tr!(SETTINGS_LIGHT)),
            (ThemePreference::Dark, tr!(SETTINGS_DARK)),
        ];
        div()
            .flex()
            .gap(px(12.))
            .children(themes.into_iter().enumerate().map(|(i, (value, label))| {
                tile(
                    ("settings-theme", i),
                    label,
                    self.theme_pref == value,
                    Example::Theme(value),
                )
                .on_click(cx.listener(move |v, _, w, cx| v.set_theme(value, w, cx)))
            }))
    }

    pub(super) fn layout_choices(&self, cx: &mut Context<Self>) -> Div {
        let places = [
            (Placement::Below, tr!(SETTINGS_PLACE_BELOW)),
            (Placement::Beside, tr!(SETTINGS_PLACE_BESIDE)),
            (Placement::Hidden, tr!(SETTINGS_PLACE_HIDDEN)),
        ];
        let current = if self.show_branches_panel {
            Placement::Beside
        } else if self.show_branches_drawer {
            Placement::Below
        } else {
            Placement::Hidden
        };
        div()
            .flex()
            .gap(px(12.))
            .children(places.into_iter().enumerate().map(|(i, (value, label))| {
                tile(
                    ("settings-placement", i),
                    label,
                    current == value,
                    Example::Layout(value),
                )
                .on_click(cx.listener(move |v, _, _, cx| v.set_branch_preference(value, cx)))
            }))
    }

    pub(super) fn font_picker(&self, cx: &mut Context<Self>) -> Div {
        let count = self.monospace_fonts_cache.as_ref().map_or(0, Vec::len);
        let t = theme();
        div()
            .flex()
            .flex_col()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(t.border))
            .bg(rgb(t.panel))
            .overflow_hidden()
            .child(
                text_button(
                    "settings-code-font-system",
                    tr!(COMMON_SYSTEM_DEFAULT),
                    self.code_font_family.trim().is_empty(),
                )
                .h(px(27.))
                .text_size(px(12.))
                .on_click(cx.listener(|v, _, _, cx| v.set_code_font_family(String::new(), cx))),
            )
            .when(self.fonts_loading, |d| {
                d.child(
                    elide(tr!(SETTINGS_FONT_LOADING))
                        .text_color(rgb(t.muted))
                        .p(px(6.)),
                )
            })
            .when(count > 0, |d| {
                d.child(
                    uniform_list(
                        "settings-code-font-list",
                        count,
                        cx.processor(|v, range: Range<usize>, _, cx| {
                            let Some(fonts) = v.monospace_fonts_cache.as_deref() else {
                                return Vec::new();
                            };
                            range
                                .filter_map(|i| {
                                    let name = fonts.get(i)?;
                                    let active =
                                        v.code_font_family.trim().eq_ignore_ascii_case(name);
                                    let name = SharedString::from(name.clone());
                                    Some(
                                        div()
                                            .id(("settings-code-font-opt", i))
                                            .role(Role::Button)
                                            .tab_index(0)
                                            .aria_selected(active)
                                            .aria_label(name.clone())
                                            .h(px(28.))
                                            .px(px(10.))
                                            .flex()
                                            .items_center()
                                            .text_size(px(12.))
                                            .font_family(name.clone())
                                            .bg(rgb(if active {
                                                theme().active
                                            } else {
                                                theme().panel
                                            }))
                                            .hover(|s| s.bg(rgb(theme().hover)))
                                            .focus_visible(|s| s.bg(rgb(theme().active)))
                                            .child(elide(name.clone()))
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                view.set_code_font_family(name.to_string(), cx)
                                            })),
                                    )
                                })
                                .collect()
                        }),
                    )
                    .w_full()
                    .h(px(count.min(4) as f32 * 28.))
                    .flex_shrink_0(),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_preferences_are_searchable_under_workspace_only() {
        for field in [
            tr!(TERMINAL_SETTINGS),
            tr!(TERMINAL_DEFAULT_TITLE),
            tr!(WORKTREE_OPEN_TERMINAL),
        ] {
            let query = field.to_lowercase();
            assert!(SettingsSection::Workspace.matches(tr!(SETTINGS_WORKSPACE), &query));
            assert!(!SettingsSection::General.matches(tr!(SETTINGS_GIT), &query));
        }
        let layout = tr!(SETTINGS_WORKSPACE_LAYOUT).to_lowercase();
        assert!(SettingsSection::Workspace.matches(tr!(SETTINGS_WORKSPACE), &layout));
    }

    #[test]
    fn section_search_includes_options_and_empty_query_restores_navigation() {
        let label = tr!(SETTINGS_CODE_DIFF);
        let key = tr!(SETTINGS_LINE_HEIGHT).to_lowercase();
        assert!(SettingsSection::CodeAndDiff.matches(label, &key));
        assert!(!SettingsSection::Appearance.matches(tr!(SETTINGS_APPEARANCE_LANGUAGE), &key));
        assert!(SettingsSection::Appearance.matches(tr!(SETTINGS_APPEARANCE_LANGUAGE), ""));
        for field in [
            tr!(SETTINGS_ADVANCED_DOWNLOADS),
            tr!(SETTINGS_UPDATE_MIRROR_URL),
        ] {
            let query = field.to_lowercase();
            assert!(SettingsSection::Updates.matches(tr!(SETTINGS_SOFTWARE_UPDATES), &query));
            assert!(SettingsSection::matches_download_settings(&query));
        }
        assert!(!SettingsSection::matches_download_settings(""));
    }
}
