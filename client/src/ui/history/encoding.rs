//! Per-comparison display settings. The source stays immutable, so changing the
//! display cannot authorize a write, trigger a Git read or poison another tab.
use super::*;
use crate::ui::change_menu::{CustomMainTabKind, DiffTabSource};
use crate::ui::overlay::{menu_item, menu_label, menu_rule};
use githalo::diff_encoding::{DiffText, EncodingInfo};
use githalo::project_files::TextEncoding;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum Target {
    Working,
    History,
    Tab(u64),
    Stash,
    Shelf,
}

#[derive(Default)]
pub(super) struct Display {
    pub choice: Cell<Option<(TextEncoding, EncodingInfo)>>,
    job: RefCell<Option<(Arc<()>, gpui::Task<()>)>>,
}

impl ParsedPatch {
    pub(in crate::ui) fn manual_encoding(&self) -> Option<TextEncoding> {
        self.encoding.choice.get().map(|(c, _)| c)
    }
    pub(in crate::ui) fn encoding_editable(&self) -> bool {
        !self.encoding_blocked()
            && self
                .encoding
                .choice
                .get()
                .is_none_or(|(e, _)| e.is_editable())
    }
    pub(in crate::ui) fn encoding_invalid(&self, source: &DiffText) -> bool {
        let info = self.encoding.choice.get().map_or(source.info, |(_, i)| i);
        info.invalid || info.limited
    }
    pub(in crate::ui) fn encoding_busy(&self) -> bool {
        self.encoding.job.borrow().is_some()
    }
    pub(in crate::ui) fn encoding_blocked(&self) -> bool {
        self.encoding_busy()
            || self
                .encoding
                .choice
                .get()
                .is_some_and(|(_, i)| i.invalid || i.limited)
    }
}

impl Target {
    fn source(self, v: &DesktopView) -> Option<(&DiffText, &Rc<ParsedPatch>)> {
        match self {
            Self::Working => {
                let p = v.daily_ui.patch.as_ref()?;
                let diff = v.workspace.daily.display_diff()?;
                if !Arc::ptr_eq(diff, &p.diff) {
                    return None;
                }
                Some((&p.diff.text, &p.patch))
            }
            Self::History => {
                let d = &v.history_details;
                if d.holding
                    || v.workspace.diff_loading
                    || v.reader_pending()
                    || d.patch_loader.pending()
                {
                    return None;
                }
                Some((v.workspace.diff.as_deref()?, d.patch.as_ref()?))
            }
            Self::Tab(id) => {
                let CustomMainTabKind::Diff {
                    loading: false,
                    raw_diff: Some(raw),
                    patch: Some(patch),
                    ..
                } = &v.custom_tabs.find(id)?.kind
                else {
                    return None;
                };
                Some((raw, patch))
            }
            Self::Shelf => {
                let (raw, patch) = v.shelf_ui.patch.as_ref()?;
                if !Arc::ptr_eq(raw, v.workspace.shelves.diff.as_ref()?) {
                    return None;
                }
                Some((raw, patch))
            }
            Self::Stash => {
                let (raw, patch) = v.stash_ui.patch.as_ref()?;
                if !Arc::ptr_eq(raw, v.workspace.stashes.diff.as_ref()?) {
                    return None;
                }
                Some((raw, patch))
            }
        }
    }
    fn install(self, v: &mut DesktopView, next: Rc<ParsedPatch>, cx: &mut Context<DesktopView>) {
        match self {
            Self::Working => {
                if let Some(p) = v.daily_ui.patch.as_mut() {
                    p.patch = next;
                }
            }
            Self::History => {
                v.history_details.patch = Some(next);
                v.sync_commit_reader(cx);
            }
            Self::Tab(id) => {
                if let Some(entry) = v.custom_tabs.find_mut(id)
                    && let CustomMainTabKind::Diff { patch, .. } = &mut entry.kind
                {
                    *patch = Some(next);
                }
            }
            Self::Shelf => {
                if let Some((_, p)) = v.shelf_ui.patch.as_mut() {
                    *p = next;
                }
            }
            Self::Stash => {
                if let Some((_, p)) = v.stash_ui.patch.as_mut() {
                    *p = next;
                }
            }
        }
    }
}

impl DesktopView {
    pub(in crate::ui) fn encoding_button(
        &self,
        target: Target,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (source, patch) = target.source(self)?;
        if patch.lines.is_empty() || patch.compact.is_some() || patch.context_busy.get().is_some() {
            return None;
        }
        let choice = patch.encoding.choice.get();
        let info = choice.map_or(source.info, |(_, i)| i);
        let error = info.invalid || info.limited;
        let busy = patch.encoding_busy();
        if matches!(target, Target::Working | Target::History)
            && choice.is_none()
            && !error
            && !busy
            && !info.mixed
            && info.old == TextEncoding::Utf8
            && info.new == TextEncoding::Utf8
        {
            return None;
        }
        let sides = if info.mixed {
            tr!(DIFF_ENCODING_MIXED).to_owned()
        } else if info.old == info.new {
            info.old.label().to_owned()
        } else {
            format!("{} → {}", info.old.label(), info.new.label())
        };
        let name = if busy {
            tr!(DIFF_ENCODING_LOADING).to_owned()
        } else if error {
            tr!(DIFF_ENCODING_INVALID).to_owned()
        } else if let Some((manual, _)) = choice {
            manual.label().to_owned()
        } else if compact && info.old != info.new {
            sides.clone()
        } else {
            tr_format!(DiffEncodingAutomatic, encoding = sides.clone())
        };
        let hint = if info.limited {
            tr!(DIFF_DECODE_LIMIT)
        } else if error {
            tr!(DIFF_ENCODING_INCOMPLETE)
        } else {
            tr!(DIFF_ENCODING_HINT)
        };
        let title = format!("{} · {sides}\n{hint}", tr!(DIFF_DISPLAY_ENCODING));
        let kind = MenuKind::DiffEncoding(target);
        Some(
            command_button("diff-encoding", format!("{name} ▾"), false, true)
                .h(px(23.))
                .px(px(6.))
                .text_size(px(11.))
                .aria_label(title.clone())
                .tooltip(tooltip(title))
                .when(error, |b| b.text_color(rgb(theme().warning)))
                .when(!error, |b| b.text_color(rgb(theme().link)))
                .menu_trigger(self.menu_open(&kind))
                .on_click(cx.listener(move |v, e: &gpui::ClickEvent, w, cx| {
                    v.open_menu(kind.clone(), e.position(), w, cx)
                }))
                .into_any_element(),
        )
    }

    pub(in crate::ui) fn encoding_entry(
        &self,
        target: Target,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (_, patch) = target.source(self)?;
        if patch.lines.is_empty() || patch.compact.is_some() {
            return None;
        }
        Some(menu_item(
            "diff-encoding-options",
            format!("{}  ›", tr!(DIFF_DISPLAY_ENCODING)),
            None,
            cx,
            move |v, e, w, cx| {
                v.close_overlay(w, cx);
                v.open_menu(MenuKind::DiffEncoding(target), e.position(), w, cx);
            },
        ))
    }

    pub(in crate::ui) fn encoding_items(
        &self,
        target: Target,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some((_, patch)) = target.source(self) else {
            return Vec::new();
        };
        let mut items = vec![
            menu_label(
                tr!(DIFF_DISPLAY_ENCODING),
                Some(tr!(DIFF_ENCODING_HINT).to_owned()),
            ),
            menu_rule(),
        ];
        for (id, label, option) in [
            ("diff-auto", tr!(DIFF_AUTO), None),
            (
                "diff-utf8",
                tr!(EDITOR_ENCODING_UTF8),
                Some(TextEncoding::Utf8),
            ),
            (
                "diff-gbk",
                tr!(EDITOR_ENCODING_GBK),
                Some(TextEncoding::Gbk),
            ),
            (
                "diff-gb18030",
                tr!(EDITOR_ENCODING_GB18030),
                Some(TextEncoding::Gb18030),
            ),
        ] {
            let weak = Rc::downgrade(patch);
            items.push(menu_item(
                id,
                crate::ui::checked_option(
                    option == patch.encoding.choice.get().map(|(c, _)| c),
                    label,
                ),
                (option == Some(TextEncoding::Gb18030))
                    .then(|| tr!(DIFF_ENCODING_COMPATIBLE).to_owned()),
                cx,
                move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    if let Some(p) = weak.upgrade() {
                        v.change_encoding(target, &p, option, cx);
                    }
                },
            ));
        }
        items
    }

    pub(in crate::ui) fn change_encoding(
        &mut self,
        target: Target,
        shown: &Rc<ParsedPatch>,
        choice: Option<TextEncoding>,
        cx: &mut Context<Self>,
    ) {
        let Some((source, current)) = target.source(self) else {
            return;
        };
        if !Rc::ptr_eq(current, shown)
            || shown.context_busy.get().is_some()
            || shown.compact.is_some()
        {
            return;
        }
        shown.encoding.job.borrow_mut().take();
        let old = shown.encoding.choice.get();
        let previous = old.map_or(source.info, |(_, i)| i);
        let effective = |c| {
            if c == TextEncoding::Gbk {
                TextEncoding::Gb18030
            } else {
                c
            }
        };
        let same = choice.map_or_else(
            || old.is_none(),
            |c| {
                !previous.mixed
                    && effective(c) == effective(previous.old)
                    && effective(c) == effective(previous.new)
            },
        );
        if same {
            shown.encoding.choice.set(choice.map(|c| (c, previous)));
            cx.notify();
            return;
        }
        let (path, file) = match target {
            Target::Working => (
                self.workspace
                    .daily
                    .display_diff()
                    .map(|d| d.file.path.clone()),
                None,
            ),
            Target::History => (
                self.workspace.selected_file.clone(),
                self.history_details
                    .selected_change(&self.workspace)
                    .cloned(),
            ),
            Target::Stash | Target::Shelf => (None, None),
            Target::Tab(id) => {
                let Some(entry) = self.custom_tabs.find(id) else {
                    return;
                };
                let CustomMainTabKind::Diff { path, source, .. } = &entry.kind else {
                    return;
                };
                let file = match source.as_ref() {
                    DiffTabSource::CommitFile {
                        file,
                        contiguous: true,
                        ..
                    } => Some(file.clone()),
                    _ => None,
                };
                (Some(path.clone()), file)
            }
        };
        let input = source.clone();
        let weak = Rc::downgrade(shown);
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        let tab = code_style::tab_size();
        let parse = cx.background_executor().spawn(async move {
            let live = || token.strong_count() > 0;
            let (text, info) = input.display(choice, &live)?;
            if !live() {
                return None;
            }
            let data = match file {
                Some(file) => PatchData::parse_commit_while(&text, &file, tab, &live),
                None => PatchData::parse_while(&text, path.as_deref(), tab, &live),
            }?;
            Some((data, info))
        });
        let job = cx.spawn(async move |view, cx| {
            let result = parse.await;
            let Some(previous) = weak.upgrade() else {
                return;
            };
            let _ = view.update(cx, |v, cx| {
                previous.encoding.job.borrow_mut().take();
                if code_style::tab_size() != tab
                    || !target
                        .source(v)
                        .is_some_and(|(_, p)| Rc::ptr_eq(p, &previous))
                {
                    return;
                }
                let Some((data, info)) = result else {
                    cx.notify();
                    return;
                };
                let (patch, highlight) = data.finish();
                patch.h_scroll.0.borrow_mut().offset_x = previous.h_scroll.offset();
                patch.encoding.choice.set(choice.map(|c| (c, info)));
                v.schedule_patch_highlight(&patch, highlight, cx);
                target.install(v, Rc::new(patch), cx);
                cx.notify();
            });
        });
        *shown.encoding.job.borrow_mut() = Some((owner, job));
        cx.notify();
    }
}
