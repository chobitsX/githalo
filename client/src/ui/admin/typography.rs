//! The settings popup owns its search, highlighted choice and transient font.
//! Only explicit confirmation passes a value to the global code style.
use super::*;
use crate::ui::{PaletteDown, PaletteUp};
use gpui::{Task, anchored, deferred, point};

const VISIBLE_FONTS: usize = 6;
const ROW: f32 = 28.;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Choice {
    System,
    Family(SharedString),
    Size(u16),
}

impl Choice {
    fn label(&self) -> SharedString {
        match self {
            Self::System => tr!(COMMON_SYSTEM_DEFAULT).into(),
            Self::Family(name) => name.clone(),
            Self::Size(size) if *size == DEFAULT_CODE_FONT_SIZE => {
                tr_format!(SettingsFontDefaultSize, size).into()
            }
            Self::Size(size) => tr_format!(SettingsFontSizeValue, size).into(),
        }
    }

    fn family(&self) -> Option<SharedString> {
        match self {
            Self::System => Some(mono_font().into()),
            Self::Family(name) => Some(name.clone()),
            Self::Size(_) => None,
        }
    }
}

pub(in crate::ui) struct FontCatalog {
    entries: Vec<(SharedString, String)>,
}

impl FontCatalog {
    fn new(names: Vec<String>) -> Self {
        Self {
            entries: names
                .into_iter()
                .map(|name| {
                    let key = name.to_lowercase();
                    (name.into(), key)
                })
                .collect(),
        }
    }

    fn search(&self, query: &str, system: &str, saved: &Choice) -> (Vec<Choice>, usize) {
        let mut matches = Vec::new();
        if query.is_empty() || system.to_lowercase().contains(query) {
            matches.push(Choice::System);
        }
        matches.extend(
            self.entries
                .iter()
                .filter(|(_, key)| key.contains(query))
                .map(|(name, _)| Choice::Family(name.clone())),
        );
        let selected = if query.is_empty() {
            matches.iter().position(|x| x == saved).unwrap_or_default()
        } else {
            0
        };
        (matches, selected)
    }
}

fn sizes(current: u16) -> (Vec<Choice>, usize) {
    let mut sizes = code_style::CODE_FONT_SIZE_PRESETS.to_vec();
    sizes.extend([DEFAULT_CODE_FONT_SIZE, current]);
    sizes.sort_unstable();
    sizes.dedup();
    let selected = sizes.partition_point(|size| *size < current);
    (sizes.into_iter().map(Choice::Size).collect(), selected)
}

pub(in crate::ui) struct TypographyMenu {
    input: Option<Entity<TextField>>,
    visible_rows: usize,
    restore_focus: Option<gpui::FocusHandle>,
    rows: Vec<Choice>,
    selected: usize,
    scroll: UniformListScrollHandle,
    trial: Option<SharedString>,
    hovering: bool,
    preview_job: Option<Task<()>>,
    filter_job: Option<Task<()>>,
}

impl TypographyMenu {
    fn new(input: Option<Entity<TextField>>) -> Self {
        Self {
            input,
            visible_rows: VISIBLE_FONTS,
            restore_focus: None,
            rows: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            trial: None,
            hovering: false,
            preview_job: None,
            filter_job: None,
        }
    }

    fn replace(&mut self, (rows, selected): (Vec<Choice>, usize)) {
        self.selected = selected;
        self.rows = rows;
        if !self.rows.is_empty() {
            self.scroll
                .scroll_to_item(self.selected, ScrollStrategy::Top);
        }
    }

    fn pending(&self) -> bool {
        self.filter_job.is_some()
    }

    fn current(&self) -> Option<&Choice> {
        if self.pending() {
            None
        } else {
            self.rows.get(self.selected)
        }
    }

    fn step(&self, down: bool) -> Option<usize> {
        self.current()?;
        let n = self.rows.len();
        Some(if down {
            (self.selected + 1) % n
        } else {
            (self.selected + n - 1) % n
        })
    }
}

impl DesktopView {
    fn typography_menu(&self) -> Option<&TypographyMenu> {
        match &self.overlay {
            Some(Overlay::Dialog(Dialog::Typography(m))) => Some(m),
            _ => None,
        }
    }
    fn typography_menu_mut(&mut self) -> Option<&mut TypographyMenu> {
        match &mut self.overlay {
            Some(Overlay::Dialog(Dialog::Typography(m))) => Some(m),
            _ => None,
        }
    }

    fn saved_font(&self) -> Choice {
        if self.code_font_family.is_empty() {
            Choice::System
        } else {
            Choice::Family(self.code_font_family.clone().into())
        }
    }

    pub(in crate::ui) fn dismiss_typography_menu(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(menu) = self.typography_menu() else {
            return false;
        };
        let focus = menu.restore_focus.clone();
        self.overlay = Some(Overlay::Dialog(Dialog::Settings));
        focus.as_ref().unwrap_or(&self.overlay_focus).focus(w, cx);
        cx.notify();
        true
    }

    fn open_typography_menu(&mut self, fonts: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.tooltip_scope.invalidate();
        let restore_focus = w.focused(cx);
        let input = fonts.then(|| {
            let field =
                cx.new(|cx| TextField::search(msg::SETTINGS_FONT_SEARCH, cx).with_char_limit(80));
            cx.subscribe(&field, |v, field, _: &text_field::Changed, cx| {
                if v.typography_menu().and_then(|m| m.input.as_ref()) == Some(&field) {
                    v.filter_fonts(cx);
                }
            })
            .detach();
            field.focus_handle(cx).focus(w, cx);
            field
        });
        let mut menu = TypographyMenu::new(input);
        menu.restore_focus = restore_focus;
        // Keep the popup below its field in short windows. The anchor itself
        // follows the control when the window is resized.
        let height = f32::from(w.viewport_size().height);
        menu.visible_rows = if height < 565. {
            3
        } else if height < 650. {
            5
        } else {
            VISIBLE_FONTS
        };
        if !fonts {
            menu.replace(sizes(self.code_font_size));
            self.overlay_focus.focus(w, cx);
        }
        self.overlay = Some(Overlay::Dialog(Dialog::Typography(Box::new(menu))));
        if fonts {
            self.filter_fonts(cx);
            if self.monospace_fonts_cache.is_none() && !self.fonts_loading {
                self.fonts_loading = true;
                let system = cx.text_system().clone();
                let scan = cx.background_spawn(async move {
                    Arc::new(FontCatalog::new(code_style::filter_monospace_fonts(
                        &system.all_font_names(),
                    )))
                });
                cx.spawn(async move |weak, cx| {
                    let fonts = scan.await;
                    let _ = weak.update(cx, |v, cx| {
                        v.fonts_loading = false;
                        v.monospace_fonts_cache = Some(fonts);
                        v.filter_fonts(cx);
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn filter_fonts(&mut self, cx: &mut Context<Self>) {
        let catalog = self.monospace_fonts_cache.clone();
        let saved = self.saved_font();
        let Some(menu) = self.typography_menu_mut() else {
            return;
        };
        let Some(input) = menu.input.clone() else {
            return;
        };
        let query = input.read(cx).text().trim().to_lowercase();
        menu.preview_job = None;
        menu.hovering = false;
        menu.trial = None;
        menu.filter_job = None;
        let Some(catalog) = catalog else {
            return;
        };
        let system = tr!(COMMON_SYSTEM_DEFAULT);
        if catalog.entries.len() <= 128 {
            menu.replace(catalog.search(&query, system, &saved));
        } else {
            // Dropping a job on the next edit or dismissal cancels the debounce.
            // Existing results remain visible but cannot be committed meanwhile.
            menu.filter_job = Some(cx.spawn(async move |weak, cx| {
                if !query.is_empty() {
                    cx.background_executor()
                        .timer(Duration::from_millis(45))
                        .await;
                }
                let rows = cx
                    .background_executor()
                    .spawn(async move { catalog.search(&query, system, &saved) })
                    .await;
                let _ = weak.update(cx, |v, cx| {
                    if let Some(menu) = v.typography_menu_mut()
                        && menu.input.as_ref() == Some(&input)
                    {
                        menu.replace(rows);
                        menu.filter_job = None;
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }

    fn highlight_type(&mut self, index: usize, keyboard: bool, cx: &mut Context<Self>) {
        let Some(menu) = self.typography_menu_mut() else {
            return;
        };
        if menu.pending()
            || index >= menu.rows.len()
            || (!keyboard
                && menu.selected == index
                && (menu.input.is_none()
                    || menu.preview_job.is_some()
                    || menu.trial == menu.current().and_then(Choice::family)))
        {
            return;
        }
        menu.selected = index;
        menu.hovering = !keyboard;
        if keyboard {
            menu.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
        cx.notify();
        menu.preview_job = None;
        let Some(name) = menu.current().and_then(Choice::family) else {
            return;
        };
        if menu.trial.as_ref() == Some(&name) {
            return;
        }
        let system = cx.text_system().clone();
        let input = menu.input.clone();
        menu.preview_job = Some(cx.spawn(async move |weak, cx| {
            let delay = if keyboard { 80 } else { 170 };
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let family = name.clone();
            cx.background_executor()
                .spawn(async move {
                    system.prewarm_fonts(&[gpui::font(family)]);
                })
                .await;
            let _ = weak.update(cx, |v, cx| {
                if let Some(m) = v.typography_menu_mut()
                    && m.input == input
                    && m.current().and_then(Choice::family).as_ref() == Some(&name)
                {
                    m.trial = Some(name);
                    cx.notify();
                }
            });
        }));
    }

    fn step_typography(&mut self, down: bool, cx: &mut Context<Self>) {
        if let Some(menu) = self.typography_menu()
            && !menu
                .input
                .as_ref()
                .is_some_and(|i| i.read(cx).is_composing())
            && let Some(next) = menu.step(down)
        {
            self.highlight_type(next, true, cx);
        }
    }

    fn commit_typography(
        &mut self,
        choice: Option<Choice>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.typography_menu() else {
            return;
        };
        if menu.pending()
            || menu
                .input
                .as_ref()
                .is_some_and(|i| i.read(cx).is_composing())
        {
            return;
        }
        let Some(choice) = choice.or_else(|| menu.current().cloned()) else {
            return;
        };
        self.dismiss_typography_menu(w, cx);
        match choice {
            Choice::Size(size) => self.set_code_font_size(size, cx),
            Choice::System => self.set_code_font_family(String::new(), cx),
            Choice::Family(name) => self.set_code_font_family(name.to_string(), cx),
        }
    }
}

impl DesktopView {
    fn typography_option(
        m: &TypographyMenu,
        idx: usize,
        saved: &Choice,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let row = m.rows.get(idx)?;
        let picked = saved == row;
        let selected = idx == m.selected && !m.pending();
        let name = row.label();
        let t = theme();
        let item = div()
            .id(("type-choice", idx))
            .role(Role::MenuItemRadio)
            .aria_label(name.clone())
            .aria_selected(picked)
            .w_full()
            .h(px(ROW))
            .px(px(8.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(12.5))
            .text_color(rgb(if m.pending() { t.subtle } else { t.text }))
            .when(selected, |d| d.bg(rgb(t.active)))
            .when(matches!(row, Choice::System), |d| {
                d.border_b_1().border_color(rgb(t.border))
            })
            .child(elide(name).flex_1())
            .when(picked, |d| {
                d.child(icon_sized(Icon::Check, t.brand_text, 15.))
            })
            .when(!m.pending(), |d| {
                let value = row.clone();
                d.cursor_pointer()
                    .on_mouse_move(cx.listener(move |v, _, _, cx| v.highlight_type(idx, false, cx)))
                    .on_hover(cx.listener(move |v, over: &bool, _, _| {
                        if !*over
                            && let Some(menu) = v.typography_menu_mut()
                            && menu.hovering
                            && menu.selected == idx
                        {
                            menu.preview_job = None;
                        }
                    }))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.commit_typography(Some(value.clone()), w, cx)
                    }))
            });
        Some(item)
    }

    fn typography_popup(&self, menu: &TypographyMenu, cx: &mut Context<Self>) -> impl IntoElement {
        let fonts = menu.input.is_some();
        let count = menu.rows.len();
        // Size the font popup for the unfiltered catalog. The search field and
        // popup edges stay put while discovery or a new query completes.
        let capacity = if fonts {
            self.monospace_fonts_cache
                .as_ref()
                .map_or(menu.visible_rows, |catalog| catalog.entries.len() + 1)
        } else {
            count
        };
        let list_height = px(capacity.min(menu.visible_rows) as f32 * ROW);
        let t = theme();
        let panel = div()
            .id("typography-menu")
            .key_context("TypographyMenu")
            .role(Role::Dialog)
            .aria_label(if fonts {
                tr!(SETTINGS_CODE_FONT_FAMILY)
            } else {
                tr!(SETTINGS_PRESETS)
            })
            .track_focus(&self.overlay_focus)
            .tab_group()
            .occlude()
            .flex()
            .flex_col()
            .bg(rgb(t.popup))
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(t.border_strong))
            .shadow(crate::ui::overlay::popup_shadow())
            .w(px(if fonts { 294. } else { 148. }))
            .p(px(6.))
            .gap(px(5.))
            .on_action(cx.listener(|v, _: &PaletteUp, _, cx| v.step_typography(false, cx)))
            .on_action(cx.listener(|v, _: &PaletteDown, _, cx| v.step_typography(true, cx)))
            .on_action(cx.listener(|v, _: &Confirm, w, cx| v.commit_typography(None, w, cx)))
            .when_some(menu.input.clone(), |d, input| d.child(input))
            .when(count == 0, |d| {
                d.child(
                    elide(if self.fonts_loading || menu.pending() {
                        tr!(SETTINGS_FONT_LOADING)
                    } else {
                        tr!(SETTINGS_FONT_NO_RESULTS)
                    })
                    .h(list_height)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(rgb(t.muted)),
                )
            })
            .when(count > 0, |d| {
                d.child(
                    uniform_list(
                        "type-choices",
                        count,
                        cx.processor(|v, range: Range<usize>, _, cx| {
                            let Some(m) = v.typography_menu() else {
                                return Vec::new();
                            };
                            let saved = if m.input.is_some() {
                                v.saved_font()
                            } else {
                                Choice::Size(v.code_font_size)
                            };
                            range
                                .filter_map(|idx| Self::typography_option(m, idx, &saved, cx))
                                .collect()
                        }),
                    )
                    .track_scroll(&menu.scroll)
                    .occlude()
                    .on_scroll_wheel(cx.listener(|v, _, _, _| {
                        if let Some(m) = v.typography_menu_mut() {
                            m.preview_job = None;
                        }
                    }))
                    .w_full()
                    .h(list_height),
                )
            });
        deferred(
            anchored()
                .offset(point(px(0.), px(4.)))
                .snap_to_window_with_margin(px(8.))
                .child(panel),
        )
        .with_priority(4)
    }

    fn typography_selector(&self, fonts: bool, cx: &mut Context<Self>) -> Div {
        let menu = self
            .typography_menu()
            .filter(|m| m.input.is_some() == fonts);
        let t = theme();
        let size = self.code_font_size;
        let label = if fonts {
            self.saved_font().label()
        } else {
            tr_format!(SettingsFontSizeValue, size).into()
        };
        let title = if fonts {
            tr!(SETTINGS_CODE_FONT_FAMILY)
        } else {
            tr!(SETTINGS_PRESETS)
        };
        let field = div()
            .id(if fonts {
                "settings-font"
            } else {
                "settings-size"
            })
            .role(Role::Button)
            .aria_label(title)
            .aria_description(label.clone())
            .when(menu.is_none(), |d| {
                d.tooltip(tooltip(if fonts {
                    tr!(SETTINGS_INSTALLED_MONOSPACE_FONTS_DETECTED_SYSTEM).to_owned()
                } else {
                    tr!(SETTINGS_PRESETS).to_owned()
                }))
            })
            .tab_index(0)
            .cursor_pointer()
            .w_full()
            .h(px(29.))
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.))
            .px(px(9.))
            .text_size(px(12.5))
            .text_color(rgb(t.text))
            .bg(rgb(t.panel))
            .border_1()
            .border_color(rgb(if menu.is_some() {
                t.brand
            } else {
                t.border_strong
            }))
            .when(fonts, |d| d.rounded(px(5.)))
            .focus_visible(|s| s.border_color(rgb(t.brand)))
            .hover(|s| s.border_color(rgb(t.brand)))
            .child(elide(label).flex_1())
            .child(icon_sized(Icon::ChevronDown, t.muted, 12.))
            .on_click(cx.listener(move |v, _, w, cx| v.open_typography_menu(fonts, w, cx)));
        div()
            .relative()
            .min_w_0()
            .when(fonts, |d| d.flex_1())
            .when(!fonts, |d| d.w(px(77.)))
            .child(field)
            .when_some(menu, |d, menu| d.child(self.typography_popup(menu, cx)))
    }

    pub(super) fn typography_controls(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let modified = self.code_font_size != DEFAULT_CODE_FONT_SIZE
            || self.code_line_height != CodeLineHeight::Default
            || !self.code_font_family.is_empty()
            || self.code_tab_size != DEFAULT_TAB_SIZE;
        let label = |text: &'static str| {
            elide(text)
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
        };
        let row = || {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .border_t_1()
                .border_color(rgb(t.border))
                .px(px(14.))
                .py(px(9.))
        };
        let group = || {
            div()
                .flex()
                .flex_shrink_0()
                .gap(px(3.))
                .items_center()
                .bg(rgb(t.sidebar_bg))
                .p(px(2.))
                .rounded(px(6.))
        };
        let font = div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(12.))
            .flex_1()
            .child(label(tr!(SETTINGS_FONT)).w(px(if width < px(800.) { 56. } else { 86. })))
            .child(self.typography_selector(true, cx));
        let step = |increase: bool, cx: &mut Context<Self>| {
            let enabled = if increase {
                self.code_font_size < MAX_CODE_FONT_SIZE
            } else {
                self.code_font_size > MIN_CODE_FONT_SIZE
            };
            let title = if increase {
                tr!(SETTINGS_INCREASE_CODE_FONT_SIZE)
            } else {
                tr!(SETTINGS_DECREASE_CODE_FONT_SIZE)
            };
            command_button(
                if increase {
                    "settings-code-font-inc"
                } else {
                    "settings-code-font-dec"
                },
                if increase { "+" } else { "−" },
                false,
                enabled,
            )
            .h(px(29.))
            .w(px(32.))
            .px(px(0.))
            .bg(rgb(t.panel))
            .when(increase, |b| b.rounded_l_none().border_l_0())
            .when(!increase, |b| b.rounded_r_none().border_r_0())
            .aria_label(title)
            .when(enabled, |b| {
                b.on_click(cx.listener(move |v, _, _, cx| {
                    v.step_code_font_size(if increase { 1 } else { -1 }, cx)
                }))
            })
        };
        let small = width < px(726.);
        let sizes = div()
            .flex()
            .items_center()
            .gap(px(16.))
            .flex_shrink_0()
            .when(small, |d| d.w_full().justify_between())
            .child(label(tr!(SETTINGS_FONT_SIZE)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(step(false, cx))
                    .child(self.typography_selector(false, cx))
                    .child(step(true, cx)),
            );
        let line_heights = [
            (CodeLineHeight::Compact, tr!(SETTINGS_COMPACT_1_45)),
            (CodeLineHeight::Default, tr!(SETTINGS_STANDARD_1_60)),
            (CodeLineHeight::Relaxed, tr!(SETTINGS_RELAXED_1_75)),
        ];
        div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(settings_section_label(tr!(SETTINGS_CODE_TYPOGRAPHY)))
                    .child(
                        command_button("settings-code-reset", tr!(SETTINGS_RESET), false, modified)
                            .h(px(21.))
                            .text_size(px(11.5))
                            .px(px(3.))
                            .border_0()
                            .bg(rgb(t.panel))
                            .text_color(rgb(if modified { t.brand_text } else { t.subtle }))
                            .when(modified, |d| {
                                d.on_click(cx.listener(|v, _, _, cx| v.reset_code_typography(cx)))
                            }),
                    ),
            )
            .child(
                settings_card()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(if small { 10. } else { 28. }))
                            .px(px(14.))
                            .py(px(10.))
                            .when(small, |d| d.flex_col())
                            .child(font.when(small, |d| d.w_full().flex_none()))
                            .child(sizes),
                    )
                    .child(
                        row()
                            .child(label(tr!(SETTINGS_LINE_HEIGHT)))
                            .child(group().children(line_heights.into_iter().enumerate().map(
                                |(i, (lh, text))| {
                                    text_button(
                                        ("settings-code-lh", i),
                                        if width < px(666.) {
                                            format!("{:.2}×", lh.ratio())
                                        } else {
                                            text.to_owned()
                                        },
                                        self.code_line_height == lh,
                                    )
                                    .h(px(24.))
                                    .px(px(if small { 6. } else { 10. }))
                                    .text_size(px(11.5))
                                    .aria_label(text)
                                    .aria_selected(self.code_line_height == lh)
                                    .on_click(cx.listener(
                                        move |v, _, _, cx| v.set_code_line_height(lh, cx),
                                    ))
                                },
                            ))),
                    )
                    .child(row().child(label(tr!(SETTINGS_TAB_WIDTH))).child(
                        group().children(code_style::TAB_SIZE_PRESETS.into_iter().enumerate().map(
                            |(i, sz)| {
                                text_button(
                                    ("settings-code-tab", i),
                                    tr_format!(SettingsSpaces, sz),
                                    self.code_tab_size == sz,
                                )
                                .h(px(24.))
                                .text_size(px(11.5))
                                .aria_selected(self.code_tab_size == sz)
                                .on_click(
                                    cx.listener(move |v, _, _, cx| v.set_code_tab_size(sz, cx)),
                                )
                            },
                        )),
                    )),
            )
    }
}

impl DesktopView {
    pub(super) fn typography_preview(&self) -> Div {
        let t = theme();
        let size = self.code_font_size;
        let active = code_font();
        let trial = self
            .typography_menu()
            .and_then(|m| m.trial.as_ref())
            .filter(|name| **name != active);
        let name = trial.cloned().unwrap_or(active);
        let title = if trial.is_some() {
            tr_format!(SettingsFontTrial, name = name.clone(), size)
        } else {
            tr_format!(SettingsFontSummary, name = name.clone(), size)
        };
        let line_height = code_style::row_height_px();
        let font_px = code_style::font_size_px();
        let show_ws = self.diff_show_whitespace;
        let sp = if show_ws { "·" } else { "\u{a0}" };
        let indent = if show_ws {
            format!(
                "→{}",
                "\u{a0}".repeat(self.code_tab_size.saturating_sub(1) as usize)
            )
        } else {
            "\u{a0}".repeat(self.code_tab_size as usize)
        };
        let ws_color = gpui::rgba(t.code_whitespace_rgba);
        let row = |number: &'static str, marker: &'static str, value: &'static str| {
            let (bg, gutter, color, emphasis) = match marker {
                "−" => (
                    t.diff_removed_bg,
                    t.diff_removed_gutter_bg,
                    t.diff_removed_fg,
                    t.diff_removed_word_bg,
                ),
                "+" => (
                    t.diff_added_bg,
                    t.diff_added_gutter_bg,
                    t.diff_added_fg,
                    t.diff_added_word_bg,
                ),
                _ => (t.panel, t.diff_gutter_bg, t.subtle, t.panel),
            };
            let changed = marker != " ";
            let ws = || div().whitespace_nowrap().text_color(ws_color).child(sp);
            div()
                .w_full()
                .h(px(line_height))
                .flex_shrink_0()
                .bg(rgb(bg))
                .font_family(name.clone())
                .text_size(px(font_px))
                .line_height(px(line_height))
                .flex()
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(
                    div()
                        .w(px(code_style::diff_gutter_num_width_px()))
                        .flex_shrink_0()
                        .h_full()
                        .bg(rgb(gutter))
                        .border_r_1()
                        .border_color(rgb(t.border))
                        .flex()
                        .items_center()
                        .justify_end()
                        .pr(px(8.))
                        .text_color(rgb(t.subtle))
                        .text_size(px((font_px - 1.).max(9.)))
                        .child(number),
                )
                .child(
                    div()
                        .w(px(20.))
                        .flex_shrink_0()
                        .text_center()
                        .text_color(rgb(color))
                        .child(marker),
                )
                .when(changed, |d| {
                    d.child(div().text_color(ws_color).child(indent.clone()))
                })
                .child(
                    div()
                        .text_color(rgb(t.link))
                        .child(tr!(SETTINGS_SAMPLE_KEYWORD)),
                )
                .child(ws())
                .child(if changed { "limit" } else { "id" })
                .child(ws())
                .child("=")
                .child(ws())
                .child(
                    div()
                        .bg(rgb(emphasis))
                        .rounded(px(2.))
                        .text_color(rgb(if changed { t.link } else { t.diff_removed_fg }))
                        .child(value),
                )
                .child(";")
                .when(show_ws && marker == "+", |d| {
                    d.child(
                        div()
                            .text_color(ws_color)
                            .bg(gpui::rgba(t.code_trailing_ws_rgba))
                            .child("··"),
                    )
                })
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(settings_section_label(tr!(SETTINGS_LIVE_PREVIEW)).flex_shrink_0())
                    .child(
                        elide(title)
                            .text_size(px(12.))
                            .text_color(rgb(if trial.is_some() {
                                t.brand_text
                            } else {
                                t.muted
                            })),
                    ),
            )
            .child(
                div()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(rgb(t.border))
                    .bg(rgb(t.panel))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    // A fixed viewport keeps the controls stationary while stepping
                    // through sizes and line heights.
                    .h(px(100.))
                    .flex_shrink_0()
                    .justify_center()
                    .child(row("10", " ", "\"O0Il1\""))
                    .child(row("11", "−", "10"))
                    .child(row("12", "+", "100")),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_results_keep_the_system_option_distinct_and_never_change_the_saved_choice() {
        let list = FontCatalog::new(vec![
            "Menlo".into(),
            "Andale Mono".into(),
            "等宽 Mono".into(),
        ]);
        let saved = Choice::Family("Menlo".into());
        let (all, selected) = list.search("", "System Default", &saved);
        assert_eq!(all[0], Choice::System);
        assert_eq!(all[selected], saved);
        assert_eq!(
            list.search("system", "System Default", &saved),
            (vec![Choice::System], 0)
        );
        let (matched, first) = list.search("mono", "System Default", &saved);
        assert_eq!(matched.len(), 2);
        assert_eq!(matched[first], Choice::Family("Andale Mono".into()));
        assert!(
            list.search("no such family", "System Default", &saved)
                .0
                .is_empty()
        );
        assert_eq!(list.search("", "System Default", &saved).1, selected);
    }

    #[test]
    fn empty_filter_results_cannot_be_confirmed_and_navigation_wraps() {
        let mut menu = TypographyMenu::new(None);
        assert_eq!(menu.step(false), None);
        assert_eq!(menu.current(), None);
        menu.replace((vec![Choice::System, Choice::Family("Menlo".into())], 0));
        assert_eq!(menu.step(false), Some(1));
        menu.selected = 1;
        assert_eq!(menu.step(true), Some(0));
        menu.replace((vec![], 0));
        assert!(menu.current().is_none());
        assert!(menu.step(true).is_none());
    }

    #[test]
    fn size_menu_keeps_presets_and_all_valid_custom_values_once() {
        for size in MIN_CODE_FONT_SIZE..=MAX_CODE_FONT_SIZE {
            let (items, selected) = sizes(size);
            assert_eq!(items[selected], Choice::Size(size));
            assert!(!items.windows(2).any(|p| p[0] == p[1]));
            assert!(items.contains(&Choice::Size(DEFAULT_CODE_FONT_SIZE)));
            for preset in code_style::CODE_FONT_SIZE_PRESETS {
                assert!(items.contains(&Choice::Size(preset)));
            }
        }
    }
}
