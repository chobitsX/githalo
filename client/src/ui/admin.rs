mod preferences;

use githalo::i18n::msg;
use githalo::tr;
use githalo::tr_format;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use githalo::branch_ops::PullStrategy;
use githalo::code_style::{
    self, CodeLineHeight, DEFAULT_CODE_FONT_SIZE, DEFAULT_TAB_SIZE, MAX_CODE_FONT_SIZE,
    MIN_CODE_FONT_SIZE,
};
use githalo::git_env::{
    GitBinarySettings, GitProbeResult, compile_settings, effective_override_for,
    explicit_override_roots, probe_git_executable, probe_git_executable_for_repo,
};
use githalo::history::ChangedFile;
use githalo::i18n::{
    AUTO_FETCH_INTERVALS, AutoFetchInterval, AutoFetchScope, CommitDetailsPosition,
    CommitTimeFormat, DiffLayout, LanguagePreference, UpdateDownloadSource,
};
use githalo::proxy::{
    EffectiveProxy, EffectiveProxyPolicy, EffectiveProxySource, GlobalProxyMode, ProxyProbeResult,
    ProxySettings, ProxySettingsUpdate, RepoProxyInspection, RepoProxyRule, begin_settings_update,
    compile_settings as compile_proxy_settings, effective_proxy_for,
    explicit_override_roots as explicit_proxy_override_roots, inherited_proxy_for,
    inspect_repo_proxy, probe_proxy_connectivity_cancellable, proxy_url_has_credentials,
    redact_proxy_url, validate_no_proxy, validate_proxy_url,
};
use githalo::syntax::{self, SyntaxSpan};
use githalo::theme::{self as app_theme, ThemePreference};
use githalo::updater::validate_update_mirror_url;
use githalo::workspace::{Action, FileInspectData, GroupId, RepoOpAction, WorktreeId};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, Focusable, FontStyle, FontWeight,
    HighlightStyle, MouseButton, PathPromptOptions, Pixels, Role, ScrollStrategy, SharedString,
    StyledText, Toggled, UniformListScrollHandle, Window, div, prelude::*, px, rgb, uniform_list,
};

use super::components::*;
use super::file_icons::file_type_icon;
use super::history::{code_font, mono_font};
use super::operations::review_detail;
use super::overlay::{Dialog, Overlay, dialog_heading};
use super::{Confirm, DesktopView, TextField, text_field};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum SettingsSection {
    #[default]
    Appearance,
    CodeAndDiff,
    General,
    NetworkProxy,
    Updates,
    Workspace,
    Shortcuts,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum CloneProxyMode {
    #[default]
    Inherit,
    Direct,
    Custom,
}

pub(super) struct CloneRepoForm {
    pub(super) group: Option<GroupId>,
    pub(super) url_input: Entity<TextField>,
    pub(super) dest_input: Entity<TextField>,
    pub(super) branch_input: Entity<TextField>,
    pub(super) note_input: Option<Entity<TextField>>,
    pub(super) proxy_mode: CloneProxyMode,
    pub(super) proxy_url_input: Entity<TextField>,
    pub(super) save_proxy_for_repo: bool,
    /// 最近一次由默认目录自动填入 `dest_input` 的文本，用于区分自动同步与手动修改。
    pub(super) last_auto_dest: Option<String>,
    /// 用户是否已手动编辑或浏览指定目标目录；为 true 时不再随 URL 变动覆写。
    pub(super) dest_customized: bool,
    pub(super) error: Option<SharedString>,
}

pub(super) struct InitRepoForm {
    pub(super) group: Option<GroupId>,
    pub(super) dir_input: Entity<TextField>,
    pub(super) branch_input: Entity<TextField>,
    pub(super) error: Option<SharedString>,
}

pub(super) struct RemotesDialog {
    pending_remove: Option<githalo::repo_admin::RemoteEntry>,
    pub(super) target: WorktreeTarget,
    pub(super) name_input: Entity<TextField>,
    pub(super) url_input: Entity<TextField>,
    pub(super) error: Option<SharedString>,
}

/// 全局默认或按项目独立配置 Git 可执行文件/安装目录的对话框状态。
pub(super) struct GitPathConfigDialog {
    pub(super) repo: Option<(Option<WorktreeId>, String, PathBuf)>,
    pub(super) return_to_settings: bool,
    pub(super) path_input: Entity<TextField>,
    pub(super) probe_seq: u64,
    pub(super) probing: bool,
    pub(super) probe_result: Option<Result<GitProbeResult, String>>,
    pub(super) error: Option<SharedString>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum ProxyDialogMode {
    #[default]
    Default,
    Direct,
    Custom,
}

/// 全局或按项目独立配置网络代理（HTTP / SOCKS5）的对话框状态。
pub(super) struct ProxyConfigDialog {
    pub(super) repo: Option<(Option<WorktreeId>, String, PathBuf)>,
    pub(super) return_to_settings: bool,
    pub(super) mode: ProxyDialogMode,
    pub(super) url_input: Entity<TextField>,
    pub(super) no_proxy_input: Entity<TextField>,
    probe_cancel: Option<Arc<AtomicBool>>,
    pub(super) probe_result: Option<Result<ProxyProbeResult, String>>,
    pub(super) inspecting: bool,
    pub(super) inspection: Option<RepoProxyInspection>,
    pub(super) error: Option<SharedString>,
}

impl ProxyConfigDialog {
    fn cancel_probe(&mut self) {
        if let Some(flag) = self.probe_cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

impl Drop for ProxyConfigDialog {
    fn drop(&mut self) {
        self.cancel_probe();
    }
}

pub(super) struct PrecomputedBlameRow {
    oid: String,
    short_oid: SharedString,
    author: SharedString,
    date: SharedString,
    line_no: usize,
    line_no_str: SharedString,
    display_content: SharedString,
    same_as_prev: bool,
    age_bucket: usize,
}

pub(super) struct BlameCommitSummary {
    short_oid: SharedString,
    author: SharedString,
    date: SharedString,
    summary: SharedString,
    line_count: usize,
}

#[derive(Default)]
struct FileInspectFilterCache {
    query: String,
    blame_indices: Rc<Vec<usize>>,
    history_indices: Rc<Vec<usize>>,
    jumped_line: Option<usize>,
}

pub(super) struct FileInspectViewCache {
    data: std::sync::Weak<FileInspectData>,
    preparing: bool,
    light: bool,
    rows: Vec<PrecomputedBlameRow>,
    commits: HashMap<String, BlameCommitSummary>,
    syntax: Rc<OnceCell<Vec<Vec<SyntaxSpan>>>>,
    filter_cache: RefCell<FileInspectFilterCache>,
}

const MAX_BLAME_DISPLAY_BYTES: usize = 4_096;

fn format_blame_display_line(raw: &str) -> String {
    let mut end = raw.len().min(MAX_BLAME_DISPLAY_BYTES);
    let truncated = raw.len() > MAX_BLAME_DISPLAY_BYTES;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &raw[..end];
    let mut expanded = if slice.contains('\t') {
        slice.replace('\t', "    ")
    } else {
        slice.to_owned()
    };
    if expanded.len() > MAX_BLAME_DISPLAY_BYTES {
        let mut cap = MAX_BLAME_DISPLAY_BYTES;
        while cap > 0 && !expanded.is_char_boundary(cap) {
            cap -= 1;
        }
        expanded.truncate(cap);
        expanded.push_str(" …");
        return expanded;
    }
    if truncated {
        expanded.push_str(" …");
    }
    expanded
}

fn blame_author_initials(name: &str) -> String {
    let parts: Vec<&str> = name.split_whitespace().filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 {
        let mut s = String::new();
        if let Some(c) = parts[0].chars().next() {
            s.extend(c.to_uppercase());
        }
        if let Some(c) = parts[parts.len() - 1].chars().next() {
            s.extend(c.to_uppercase());
        }
        s
    } else {
        name.chars()
            .take(2)
            .flat_map(|c| c.to_uppercase())
            .collect()
    }
}

fn blame_avatar_color(name: &str) -> u32 {
    let palette = theme().avatar_palette;
    let hash = name.bytes().fold(5381usize, |acc, b| {
        acc.wrapping_mul(33).wrapping_add(b as usize)
    });
    palette[hash % palette.len()]
}

type InspectFilterResult = (
    Option<usize>,
    Option<Rc<Vec<usize>>>,
    Option<Rc<Vec<usize>>>,
);

impl FileInspectViewCache {
    fn prepare(
        data: &FileInspectData,
    ) -> (
        Vec<PrecomputedBlameRow>,
        HashMap<String, BlameCommitSummary>,
        Vec<String>,
    ) {
        // Compute age buckets (0 = newest -> 5 = oldest) from sorted distinct dates.
        let distinct_dates: BTreeSet<&str> = data
            .blame
            .iter()
            .map(|l| l.date.as_str())
            .filter(|d| !d.is_empty())
            .collect();
        let date_rank: HashMap<&str, usize> = distinct_dates
            .iter()
            .rev()
            .enumerate()
            .map(|(idx, &date)| {
                let bucket = if distinct_dates.len() <= 1 {
                    0
                } else {
                    (idx * 5) / (distinct_dates.len() - 1)
                };
                (date, bucket.min(5))
            })
            .collect();

        // Seed commit subjects from `file_revisions_at` as fallback alongside porcelain summaries.
        let history_subjects: HashMap<&str, &str> = data
            .history
            .iter()
            .map(|entry| (entry.commit.oid.as_str(), entry.commit.subject.as_str()))
            .collect();

        let mut rows = Vec::with_capacity(data.blame.len());
        let mut highlight_lines = Vec::with_capacity(data.blame.len());
        let mut commits: HashMap<String, BlameCommitSummary> = HashMap::new();
        let mut prev_oid: Option<&str> = None;

        for line in data.blame.iter() {
            let short = line.oid.get(..8).unwrap_or(&line.oid);
            let same_as_prev = prev_oid == Some(line.oid.as_str());
            prev_oid = Some(line.oid.as_str());
            let age_bucket = date_rank.get(line.date.as_str()).copied().unwrap_or(5);
            let display = format_blame_display_line(&line.content);
            highlight_lines.push(display.clone());

            commits
                .entry(line.oid.clone())
                .and_modify(|c| c.line_count += 1)
                .or_insert_with(|| {
                    let summary_text = if !line.summary.is_empty() {
                        line.summary.as_str()
                    } else {
                        history_subjects
                            .get(line.oid.as_str())
                            .copied()
                            .unwrap_or("")
                    };
                    BlameCommitSummary {
                        short_oid: SharedString::from(short.to_owned()),
                        author: SharedString::from(line.author.clone()),
                        date: SharedString::from(line.date.clone()),
                        summary: SharedString::from(summary_text.to_owned()),
                        line_count: 1,
                    }
                });

            rows.push(PrecomputedBlameRow {
                oid: line.oid.clone(),
                short_oid: SharedString::from(short.to_owned()),
                author: SharedString::from(line.author.clone()),
                date: SharedString::from(line.date.clone()),
                line_no: line.line_number,
                line_no_str: SharedString::from(line.line_number.to_string()),
                display_content: SharedString::from(display),
                same_as_prev,
                age_bucket,
            });
        }

        (rows, commits, highlight_lines)
    }

    fn ensure_filter(
        &self,
        raw_query: &str,
        data: &FileInspectData,
        blame_scroll: &UniformListScrollHandle,
    ) -> InspectFilterResult {
        let trimmed = raw_query.trim();
        if trimmed.is_empty() {
            return (None, None, None);
        }
        // `:123` jumps directly to line 123 without filtering out surrounding context.
        if let Some(num_str) = trimmed.strip_prefix(':')
            && let Ok(target_line) = num_str.trim().parse::<usize>()
        {
            let target_idx = self
                .rows
                .binary_search_by_key(&target_line, |r| r.line_no)
                .unwrap_or_else(|i| i.min(self.rows.len().saturating_sub(1)));
            let mut fc = self.filter_cache.borrow_mut();
            if fc.query != trimmed || fc.jumped_line != Some(target_idx) {
                fc.query = trimmed.to_owned();
                fc.blame_indices = Rc::new(Vec::new());
                fc.history_indices = Rc::new(Vec::new());
                fc.jumped_line = Some(target_idx);
                if !self.rows.is_empty() {
                    blame_scroll.scroll_to_item(target_idx, ScrollStrategy::Center);
                }
            }
            return (Some(target_idx), None, None);
        }

        let mut fc = self.filter_cache.borrow_mut();
        if fc.query != trimmed {
            let needle = trimmed.to_lowercase();
            let blame_indices: Vec<usize> = self
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    r.display_content.to_lowercase().contains(&needle)
                        || r.author.to_lowercase().contains(&needle)
                        || r.short_oid.to_lowercase().contains(&needle)
                        || r.date.as_ref().contains(&needle)
                })
                .map(|(i, _)| i)
                .collect();
            let history_indices: Vec<usize> = data
                .history
                .iter()
                .enumerate()
                .filter(|(_, entry)| {
                    let c = &entry.commit;
                    c.subject.to_lowercase().contains(&needle)
                        || c.author.to_lowercase().contains(&needle)
                        || c.oid.to_lowercase().contains(&needle)
                        || c.date.contains(&needle)
                })
                .map(|(i, _)| i)
                .collect();
            fc.query = trimmed.to_owned();
            fc.blame_indices = Rc::new(blame_indices);
            fc.history_indices = Rc::new(history_indices);
            fc.jumped_line = None;
        }
        (
            None,
            Some(Rc::clone(&fc.blame_indices)),
            Some(Rc::clone(&fc.history_indices)),
        )
    }
}

pub(super) struct FileInspectDialog {
    pub(super) target: WorktreeTarget,
    pub(super) revision: String,
    pub(super) path: PathBuf,
    pub(super) show_blame: bool,
    pub(super) filter_input: Entity<TextField>,
    pub(super) selected_oid: Option<String>,
    pub(super) blame_scroll: UniformListScrollHandle,
    pub(super) history_scroll: UniformListScrollHandle,
    pub(super) cache: Rc<RefCell<Option<Rc<FileInspectViewCache>>>>,
}

#[derive(Clone, Copy)]
enum CompareDiffLineKind {
    Hunk,
    Add,
    Del,
    Meta,
    Context,
}

struct CompareDiffLine {
    kind: CompareDiffLineKind,
    text: SharedString,
}

#[derive(Default)]
pub(super) struct CompareLines {
    rows: Vec<CompareDiffLine>,
    longest: usize,
}
impl CompareLines {
    pub(super) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

pub(super) fn compare_lines(diff: &str) -> CompareLines {
    let mut longest = 0;
    let mut max_width = 0;
    let rows = diff
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let kind = if line.starts_with("@@") {
                CompareDiffLineKind::Hunk
            } else if line.starts_with('+') && !line.starts_with("+++") {
                CompareDiffLineKind::Add
            } else if line.starts_with('-') && !line.starts_with("---") {
                CompareDiffLineKind::Del
            } else if line.starts_with("diff ")
                || line.starts_with("index ")
                || line.starts_with("---")
                || line.starts_with("+++")
            {
                CompareDiffLineKind::Meta
            } else {
                CompareDiffLineKind::Context
            };
            let text = if line.is_empty() {
                SharedString::from(" ")
            } else {
                SharedString::from(format_blame_display_line(line))
            };
            if text.len() > max_width {
                max_width = text.len();
                longest = index;
            }
            CompareDiffLine { kind, text }
        })
        .collect();
    CompareLines { rows, longest }
}

pub(super) fn compare_diff_list(
    cached_lines: Rc<CompareLines>,
    scroll: &UniformListScrollHandle,
) -> AnyElement {
    let line_count = cached_lines.rows.len();
    let longest = cached_lines.longest;
    if line_count == 0 {
        return empty(tr!(COMMON_NO_TEXT_DIFF_FILE)).into_any_element();
    }
    uniform_list("compare-diff-lines", line_count, move |range, _, _| {
        let t = theme();
        range
            .filter_map(|idx| {
                let line = cached_lines.rows.get(idx)?;
                let (bg, fg) = match line.kind {
                    CompareDiffLineKind::Hunk => (Some(t.accent_bg), t.link),
                    CompareDiffLineKind::Add => (Some(t.success_bg), t.success),
                    CompareDiffLineKind::Del => (Some(t.danger_bg), t.error),
                    CompareDiffLineKind::Meta => (None, t.subtle),
                    CompareDiffLineKind::Context => (None, t.text),
                };
                Some(
                    div()
                        .h(px(githalo::code_style::row_height_px()))
                        .px(px(6.))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .when_some(bg, |row, color| row.bg(rgb(color)))
                        .text_color(rgb(fg))
                        .child(line.text.clone())
                        .into_any_element(),
                )
            })
            .collect()
    })
    .with_width_from_item(Some(longest))
    .with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
    .track_scroll(scroll)
    .size_full()
    .into_any_element()
}

#[derive(Default)]
struct CompareDiffLinesCache {
    source: Option<std::sync::Weak<str>>,
    pending: Option<gpui::Task<()>>,
    lines: Rc<CompareLines>,
}

pub(super) struct CompareRevisionsDialog {
    pub(super) target: WorktreeTarget,
    pub(super) from_oid: String,
    pub(super) to_oid: String,
    pub(super) from_label: Option<String>,
    pub(super) to_label: Option<String>,
    pub(super) to_working_tree: bool,
    pub(super) files_scroll: UniformListScrollHandle,
    pub(super) diff_scroll: UniformListScrollHandle,
    diff_cache: Rc<RefCell<CompareDiffLinesCache>>,
}

pub(super) struct TagsDialog {
    pub(super) target: WorktreeTarget,
    pub(super) highlight_tag: Option<String>,
    pub(super) selected_remote: Option<String>,
    pub(super) scroll: UniformListScrollHandle,
}

pub(super) struct MirrorProbe {
    cancel: Arc<AtomicBool>,
    result: Option<Result<(), String>>,
}

impl Drop for MirrorProbe {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl DesktopView {
    pub(super) fn open_clone_dialog(
        &mut self,
        group: Option<GroupId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let default_dir = self.default_clone_dir.trim().to_owned();
        let last_auto_dest = (!default_dir.is_empty()).then(|| default_dir.clone());
        let url_input = cx.new(|cx| {
            TextField::new(
                msg::SETTINGS_REPOSITORY_URL_HTTPS_SSH_LOCAL_PATH,
                String::new(),
                false,
                cx,
            )
        });
        let dest_input = cx.new(|cx| {
            TextField::new(
                msg::SETTINGS_EMPTY_DESTINATION_DIRECTORY_ABSOLUTE_PATH,
                default_dir,
                false,
                cx,
            )
        });
        let branch_input = cx.new(|cx| {
            TextField::new(
                msg::SETTINGS_OPTIONAL_BRANCH_CHECKOUT_DEFAULT_EMPTY,
                String::new(),
                false,
                cx,
            )
        });
        let proxy_url_input = cx.new(|cx| {
            TextField::new(
                msg::SETTINGS_HTTP_127_0_0_1_7890_OR,
                String::new(),
                false,
                cx,
            )
        });
        cx.subscribe(&url_input, |view, field, _: &text_field::Changed, cx| {
            view.sync_clone_destination_from_url(&field, cx);
        })
        .detach();
        cx.subscribe(&dest_input, |view, field, _: &text_field::Changed, cx| {
            view.handle_clone_destination_edited(&field, cx);
        })
        .detach();
        cx.subscribe(&proxy_url_input, |view, _, _: &text_field::Changed, cx| {
            if let Some(Overlay::Dialog(Dialog::CloneRepo(form))) = &mut view.overlay
                && form.error.is_some()
            {
                form.error = None;
                cx.notify();
            }
        })
        .detach();
        self.open_confirmation(
            Dialog::CloneRepo(CloneRepoForm {
                group,
                url_input: url_input.clone(),
                dest_input,
                branch_input,
                note_input: None,
                proxy_mode: CloneProxyMode::Inherit,
                proxy_url_input,
                save_proxy_for_repo: true,
                last_auto_dest,
                dest_customized: false,
                error: None,
            }),
            window,
            cx,
        );
        url_input.focus_handle(cx).focus(window, cx);
    }

    fn handle_clone_destination_edited(
        &mut self,
        field: &Entity<TextField>,
        cx: &mut Context<Self>,
    ) {
        let current = field.read(cx).text().to_owned();
        let Some(Overlay::Dialog(Dialog::CloneRepo(form))) = &mut self.overlay else {
            return;
        };
        if form.dest_input != *field {
            return;
        }
        if form.last_auto_dest.as_deref() == Some(current.as_str()) {
            return;
        }
        if current.trim().is_empty() {
            form.dest_customized = false;
            form.last_auto_dest = None;
        } else {
            form.dest_customized = true;
        }
    }

    fn sync_clone_destination_from_url(
        &mut self,
        field: &Entity<TextField>,
        cx: &mut Context<Self>,
    ) {
        let default_dir = self.default_clone_dir.trim().to_owned();
        if default_dir.is_empty() {
            return;
        }
        let url = field.read(cx).text().trim().to_owned();
        let Some(Overlay::Dialog(Dialog::CloneRepo(form))) = &mut self.overlay else {
            return;
        };
        if form.url_input != *field || form.dest_customized {
            return;
        }
        let next_dest = githalo::repo_admin::build_default_clone_destination(&default_dir, &url)
            .unwrap_or(default_dir);
        if form.dest_input.read(cx).text() == next_dest {
            form.last_auto_dest = Some(next_dest);
            return;
        }
        let dest_input = form.dest_input.clone();
        form.last_auto_dest = Some(next_dest.clone());
        dest_input.update(cx, |dest, cx| dest.set_text(next_dest, cx));
    }

    fn browse_clone_destination(&mut self, cx: &mut Context<Self>) {
        if self.path_prompt_open {
            return;
        }
        self.path_prompt_open = true;
        self.suppress_activation_reload(Duration::from_secs(2));
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr!(SETTINGS_SELECT_CLONE_DESTINATION).into()),
        });
        cx.spawn(async move |view, cx| {
            let result = prompt.await;
            let _ = view.update(cx, |view, cx| {
                view.path_prompt_open = false;
                view.suppress_activation_reload(Duration::from_millis(1500));
                if let Ok(Ok(Some(paths))) = result
                    && let Some(picked) = paths.into_iter().next()
                {
                    let url = if let Some(Overlay::Dialog(Dialog::CloneRepo(form))) = &view.overlay
                    {
                        form.url_input.read(cx).text().trim().to_owned()
                    } else {
                        String::new()
                    };
                    if let Some(Overlay::Dialog(Dialog::CloneRepo(form))) = &mut view.overlay {
                        let resolved =
                            githalo::repo_admin::resolve_picked_clone_destination(&picked, &url);
                        let dest_input = form.dest_input.clone();
                        form.dest_customized = true;
                        form.last_auto_dest = None;
                        form.error = None;
                        dest_input.update(cx, |field, cx| {
                            field.set_text(resolved.to_string_lossy().into_owned(), cx);
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn browse_init_directory(&mut self, cx: &mut Context<Self>) {
        if self.path_prompt_open {
            return;
        }
        self.path_prompt_open = true;
        self.suppress_activation_reload(Duration::from_secs(2));
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr!(SETTINGS_SELECT_REPOSITORY_DIRECTORY).into()),
        });
        cx.spawn(async move |view, cx| {
            let result = prompt.await;
            let _ = view.update(cx, |view, cx| {
                view.path_prompt_open = false;
                view.suppress_activation_reload(Duration::from_millis(1500));
                if let Ok(Ok(Some(paths))) = result
                    && let Some(picked) = paths.into_iter().next()
                    && let Some(Overlay::Dialog(Dialog::InitRepo(form))) = &mut view.overlay
                {
                    let dir_input = form.dir_input.clone();
                    form.error = None;
                    dir_input.update(cx, |field, cx| {
                        field.set_text(picked.to_string_lossy().into_owned(), cx);
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_init_dialog(
        &mut self,
        group: Option<GroupId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir_input = cx.new(|cx| {
            TextField::new(
                msg::SETTINGS_NEW_REPOSITORY_DIRECTORY_ABSOLUTE_PATH,
                String::new(),
                false,
                cx,
            )
        });
        let branch_input =
            cx.new(|cx| TextField::new(msg::SETTINGS_INITIAL_BRANCH, "main".to_owned(), false, cx));
        self.open_confirmation(
            Dialog::InitRepo(InitRepoForm {
                group,
                dir_input: dir_input.clone(),
                branch_input,
                error: None,
            }),
            window,
            cx,
        );
        dir_input.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn open_remotes_dialog(
        &mut self,
        target: WorktreeTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name_input = cx.new(|cx| {
            TextField::new(
                msg::SETTINGS_REMOTE_NAME_E_G_ORIGIN_UPSTREAM,
                String::new(),
                false,
                cx,
            )
        });
        let url_input = cx.new(|cx| {
            TextField::new(
                msg::SETTINGS_REMOTE_URL_OR_LOCAL_PATH,
                String::new(),
                false,
                cx,
            )
        });
        self.open_confirmation(
            Dialog::Remotes(RemotesDialog {
                pending_remove: None,
                target: target.clone(),
                name_input,
                url_input,
                error: None,
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(RepoOpAction::LoadRemotes { target }, cx);
    }

    pub(super) fn clone_repo_dialog(
        &self,
        form: &CloneRepoForm,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = !self.workspace.repo_ops.admin_busy;
        let has_default_dir = !self.default_clone_dir.trim().is_empty();
        let gap = px(if viewport_height < px(540.) { 4. } else { 10. });
        let fields = div()
            .flex()
            .flex_col()
            .gap(gap)
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(tr!(COMMON_REMOTE_URL)),
            )
            .child(form.url_input.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr!(SETTINGS_DESTINATION_DIRECTORY)),
                    )
                    .when(has_default_dir && !form.dest_customized, |row| {
                        row.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme().subtle))
                                .child(tr!(SETTINGS_AUTO_FILLED_DEFAULT_DIRECTORY)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().min_w_0().child(form.dest_input.clone()))
                    .child(
                        text_button("clone-browse-dest", tr!(SETTINGS_BROWSE_ACTION), false)
                            .when(!enabled, |btn| btn.opacity(0.5))
                            .on_click(cx.listener(|view, _, _, cx| {
                                if !view.workspace.repo_ops.admin_busy {
                                    view.browse_clone_destination(cx);
                                }
                            })),
                    ),
            )
            .when(!has_default_dir, |col| {
                col.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme().subtle))
                        .child(tr!(
                            SETTINGS_TIP_SET_DEFAULT_REPOSITORY_DIRECTORY_SETTINGS_GIT
                        )),
                )
            })
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(tr!(COMMON_BRANCH_NAME)),
            )
            .child(form.branch_input.clone())
            .child(Self::clone_note_section(form.note_input.as_ref(), cx))
            .child(self.clone_proxy_section(form, cx));

        // A note and a custom proxy can both be expanded on a short display.
        // Scroll the fields while keeping validation and the actions in view.
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .min_h_0()
            .gap(gap)
            .on_action(cx.listener(|view, _: &Confirm, window, cx| view.submit_clone(window, cx)))
            .child(dialog_heading(tr!(SETTINGS_CLONE_REPOSITORY)).flex_shrink_0())
            .child(
                div()
                    .id("clone-fields")
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(fields),
            )
            .children(
                form.error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(self.review_buttons(
                "confirm-clone-repo",
                tr!(SETTINGS_CLONE),
                enabled,
                Self::submit_clone,
                cx,
            ))
    }

    fn clone_proxy_section(&self, form: &CloneRepoForm, cx: &mut Context<Self>) -> Div {
        let inherited_summary = (form.proxy_mode == CloneProxyMode::Inherit).then(|| {
            let dest = githalo::platform::repository_path_input(form.dest_input.read(cx).text());
            if self.proxy_settings_applying {
                tr!(SETTINGS_APPLYING_PROXY_SETTINGS_ACTION).to_owned()
            } else if dest.is_empty() {
                tr!(SETTINGS_ENTER_DESTINATION_SEE_ITS_PROXY_SOURCE).to_owned()
            } else {
                proxy_source_summary(effective_proxy_for(Some(Path::new(dest))))
            }
        });
        let proxy_modes = [
            (CloneProxyMode::Inherit, tr!(SETTINGS_INHERIT_PROXY)),
            (CloneProxyMode::Direct, tr!(COMMON_DIRECT)),
            (CloneProxyMode::Custom, tr!(COMMON_CUSTOM_PROXY)),
        ];
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr!(SETTINGS_NETWORK_PROXY)),
                    )
                    .when_some(inherited_summary, |row, summary| {
                        row.child(
                            elide(summary)
                                .max_w(px(280.))
                                .text_size(px(11.))
                                .text_color(rgb(theme().subtle)),
                        )
                    }),
            )
            .child(
                div()
                    .p(px(3.))
                    .rounded(px(7.))
                    .bg(rgb(theme().sidebar_bg))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .children(
                        proxy_modes
                            .into_iter()
                            .enumerate()
                            .map(|(idx, (mode, label))| {
                                let active = form.proxy_mode == mode;
                                segmented_option_tab(("clone-proxy-mode", idx), label, active)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(Overlay::Dialog(Dialog::CloneRepo(form))) =
                                            &mut view.overlay
                                        {
                                            form.proxy_mode = mode;
                                            form.error = None;
                                            cx.notify();
                                        }
                                    }))
                            }),
                    ),
            )
            .when(form.proxy_mode == CloneProxyMode::Custom, |col| {
                col.child(form.proxy_url_input.clone()).child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(theme().subtle))
                        .child(tr!(
                            SETTINGS_SUPPORTS_HTTP_HTTPS_SOCKS5_SOCKS5H_SOCKS5H_RECOMMENDED
                        )),
                )
            })
            .when(form.proxy_mode != CloneProxyMode::Inherit, |col| {
                let checked = form.save_proxy_for_repo;
                col.child(
                    div()
                        .id("clone-save-proxy-toggle")
                        .role(Role::CheckBox)
                        .aria_toggled(if checked {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                        .tab_index(0)
                        .pt(px(2.))
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .cursor_pointer()
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(Overlay::Dialog(Dialog::CloneRepo(form))) =
                                &mut view.overlay
                            {
                                form.save_proxy_for_repo = !form.save_proxy_for_repo;
                                cx.notify();
                            }
                        }))
                        .child(checkbox_mark(checked))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme().muted))
                                .child(tr!(SETTINGS_SAVE_REPOSITORY_SPECIFIC_PROXY_AFTER_CLONE)),
                        ),
                )
            })
    }

    fn submit_clone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.repo_ops.admin_busy {
            return;
        }
        let Some(Overlay::Dialog(Dialog::CloneRepo(form))) = &mut self.overlay else {
            return;
        };
        if form.url_input.read(cx).is_composing()
            || form.dest_input.read(cx).is_composing()
            || form.branch_input.read(cx).is_composing()
            || form
                .note_input
                .as_ref()
                .is_some_and(|input| input.read(cx).is_composing())
            || form.proxy_url_input.read(cx).is_composing()
        {
            return;
        }
        let url = form.url_input.read(cx).text().trim().to_owned();
        let dest = githalo::platform::repository_path_input(form.dest_input.read(cx).text());
        let branch = form.branch_input.read(cx).text().trim().to_owned();
        if url.is_empty() {
            form.error = Some(tr!(SETTINGS_ENTER_REPOSITORY_URL).into());
            cx.notify();
            return;
        }
        if dest.is_empty() {
            form.error = Some(tr!(SETTINGS_ENTER_DESTINATION_DIRECTORY).into());
            cx.notify();
            return;
        }
        let (proxy_override, save_proxy_override) = match form.proxy_mode {
            CloneProxyMode::Inherit => (None, false),
            CloneProxyMode::Direct => (Some(RepoProxyRule::Direct), form.save_proxy_for_repo),
            CloneProxyMode::Custom => {
                let raw_proxy = form.proxy_url_input.read(cx).text().to_owned();
                match validate_proxy_url(&raw_proxy) {
                    Ok(normalized) => (
                        Some(RepoProxyRule::Custom(normalized)),
                        form.save_proxy_for_repo,
                    ),
                    Err(err) => {
                        form.error = Some(err.into());
                        cx.notify();
                        return;
                    }
                }
            }
        };
        let action = RepoOpAction::CloneRepository {
            url,
            destination: PathBuf::from(dest),
            branch: (!branch.is_empty()).then_some(branch),
            note: form
                .note_input
                .as_ref()
                .map(|input| input.read(cx).text().trim().to_owned())
                .unwrap_or_default(),
            group: form.group,
            proxy_override,
            save_proxy_override,
        };
        self.close_overlay(window, cx);
        self.dispatch_repo_op(action, cx);
    }

    pub(super) fn init_repo_dialog(&self, form: &InitRepoForm, cx: &mut Context<Self>) -> Div {
        let enabled = !self.workspace.repo_ops.admin_busy;
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(cx.listener(|view, _: &Confirm, window, cx| view.submit_init(window, cx)))
            .child(dialog_heading(tr!(SETTINGS_INITIALIZE_NEW_GIT_REPOSITORY)))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(tr!(SETTINGS_REPOSITORY_DIRECTORY)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().min_w_0().child(form.dir_input.clone()))
                    .child(
                        text_button("init-browse-dir", tr!(SETTINGS_BROWSE_ACTION), false)
                            .when(!enabled, |btn| btn.opacity(0.5))
                            .on_click(cx.listener(|view, _, _, cx| {
                                if !view.workspace.repo_ops.admin_busy {
                                    view.browse_init_directory(cx);
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(tr!(COMMON_BRANCH_NAME)),
            )
            .child(form.branch_input.clone())
            .children(
                form.error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(self.review_buttons(
                "confirm-init-repo",
                tr!(SETTINGS_INITIALIZE_ADD),
                enabled,
                Self::submit_init,
                cx,
            ))
    }

    fn submit_init(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.repo_ops.admin_busy {
            return;
        }
        let Some(Overlay::Dialog(Dialog::InitRepo(form))) = &mut self.overlay else {
            return;
        };
        if form.dir_input.read(cx).is_composing() || form.branch_input.read(cx).is_composing() {
            return;
        }
        let dir = githalo::platform::repository_path_input(form.dir_input.read(cx).text());
        let branch = form.branch_input.read(cx).text().trim().to_owned();
        if dir.is_empty() {
            form.error = Some(tr!(SETTINGS_ENTER_DIRECTORY_PATH).into());
            cx.notify();
            return;
        }
        let action = RepoOpAction::InitRepository {
            directory: PathBuf::from(dir),
            initial_branch: (!branch.is_empty()).then_some(branch),
            group: form.group,
        };
        self.close_overlay(window, cx);
        self.dispatch_repo_op(action, cx);
    }

    pub(super) fn cancel_admin_removal(&mut self, cx: &mut Context<Self>) -> bool {
        let dismissed = match &mut self.overlay {
            Some(Overlay::Dialog(Dialog::Remotes(form))) => form.pending_remove.take().is_some(),
            _ => false,
        };
        if dismissed {
            cx.notify();
        }
        dismissed
    }

    pub(super) fn remotes_dialog(
        &self,
        form: &RemotesDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.workspace.repo_ops;
        let writable = self.daily_can_write() && self.active_worktree() == Some(&form.target);
        let remotes = state
            .remotes
            .as_ref()
            .filter(|(t, _)| t == &form.target)
            .map(|(_, list)| list.as_slice());

        if let Some(remote) = &form.pending_remove {
            let expected = remote.clone();
            let enabled = writable && remotes.is_some_and(|list| list.contains(remote));
            let target = form.target.clone();
            return div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(dialog_heading(tr!(SETTINGS_REMOVE_REMOTE)))
                .child(review_detail(tr!(COMMON_REMOTE), remote.name.clone()))
                .child(review_detail(tr!(SETTINGS_URL), remote.fetch_url.clone()))
                .child(div().text_color(rgb(theme().muted)).child(tr!(
                    SETTINGS_REMOVES_LOCAL_REMOTE_ITS_TRACKING_REFS_REPOSITORY
                )))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            text_button("cancel-remove-remote", tr!(COMMON_CANCEL), false)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.cancel_admin_removal(cx);
                                })),
                        )
                        .child(
                            danger_button(
                                "confirm-remove-remote",
                                tr!(SETTINGS_REMOVE_REMOTE_SETTINGS),
                                enabled,
                            )
                            .when(enabled, |b| {
                                b.on_click(cx.listener(move |v, _, _, cx| {
                                    if !v.cancel_admin_removal(cx) {
                                        return;
                                    }
                                    v.dispatch_repo_op(
                                        RepoOpAction::RemoveRemote {
                                            target: target.clone(),
                                            name: expected.name.clone(),
                                        },
                                        cx,
                                    );
                                }))
                            }),
                        ),
                );
        }
        let list_view = match remotes {
            Some(list) if !list.is_empty() => div()
                .id("remotes-list")
                .max_h((viewport_height * 0.30).clamp(px(90.), px(220.)))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(5.))
                .children(list.iter().enumerate().map(|(idx, r)| {
                    let remove_remote = r.clone();
                    div()
                        .p(px(8.))
                        .rounded(px(6.))
                        .bg(rgb(theme().panel))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(pill(
                                            r.name.clone(),
                                            theme().accent_bg,
                                            theme().accent_border,
                                            theme().link,
                                        ))
                                        .child(elide(r.fetch_url.clone()).flex_1()),
                                )
                                .when(r.push_url != r.fetch_url, |box_div| {
                                    box_div.child(
                                        elide(format!("Push: {}", r.push_url))
                                            .text_size(px(11.))
                                            .text_color(rgb(theme().subtle)),
                                    )
                                }),
                        )
                        .child(
                            danger_button(("remove-remote", idx), tr!(SETTINGS_REMOVE), writable)
                                .h(px(23.))
                                .text_size(px(11.5))
                                .when(writable, |btn| {
                                    btn.on_click(cx.listener(move |view, _, window, cx| {
                                        if let Some(Overlay::Dialog(Dialog::Remotes(form))) =
                                            &mut view.overlay
                                        {
                                            form.pending_remove = Some(remove_remote.clone());
                                            view.overlay_focus.focus(window, cx);
                                            cx.notify();
                                        }
                                    }))
                                }),
                        )
                }))
                .into_any_element(),
            Some(_) => empty(tr!(SETTINGS_NO_REMOTES_CONFIGURED)).into_any_element(),
            None if state.remotes_loading => {
                empty(tr!(SETTINGS_LOADING_REMOTES_ACTION)).into_any_element()
            }
            None => empty(tr!(SETTINGS_CANNOT_LOAD_REMOTES)).into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(SETTINGS_MANAGE_REMOTES)))
            .child(review_detail(
                tr!(COMMON_REPOSITORY),
                githalo::platform::display_path(&form.target.root)
                    .display()
                    .to_string(),
            ))
            .child(list_view)
            .child(
                div()
                    .p(px(9.))
                    .rounded(px(6.))
                    .bg(rgb(theme().card))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme().muted))
                            .child(tr!(SETTINGS_ADD_OR_UPDATE_REMOTE)),
                    )
                    .child(form.name_input.clone())
                    .child(form.url_input.clone())
                    .children(
                        form.error
                            .clone()
                            .map(|err| div().text_color(rgb(theme().error)).child(err)),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.))
                            .child(
                                command_button(
                                    "add-remote-btn",
                                    tr!(SETTINGS_ADD_REMOTE),
                                    true,
                                    writable,
                                )
                                .when(writable, |btn| {
                                    btn.on_click(cx.listener(|view, _, _, cx| {
                                        view.submit_remote_upsert(false, cx);
                                    }))
                                }),
                            )
                            .child(
                                command_button(
                                    "update-remote-btn",
                                    tr!(SETTINGS_UPDATE_URL),
                                    false,
                                    writable,
                                )
                                .when(writable, |btn| {
                                    btn.on_click(cx.listener(|view, _, _, cx| {
                                        view.submit_remote_upsert(true, cx);
                                    }))
                                }),
                            ),
                    ),
            )
            .child(
                div().flex().justify_end().child(
                    text_button("close-remotes", tr!(COMMON_DONE), false).on_click(
                        cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                    ),
                ),
            )
    }

    fn submit_remote_upsert(&mut self, update_existing: bool, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let active_target = self.active_worktree().cloned();
        let Some(Overlay::Dialog(Dialog::Remotes(form))) = &mut self.overlay else {
            return;
        };
        if active_target.as_ref() != Some(&form.target) {
            return;
        }
        if form.name_input.read(cx).is_composing() || form.url_input.read(cx).is_composing() {
            return;
        }
        let name = form.name_input.read(cx).text().trim().to_owned();
        let url = form.url_input.read(cx).text().trim().to_owned();
        if name.is_empty() || url.is_empty() {
            form.error = Some(tr!(SETTINGS_ENTER_BOTH_REMOTE_NAME_URL).into());
            cx.notify();
            return;
        }
        form.error = None;
        let target = form.target.clone();
        form.name_input.update(cx, TextField::reset);
        form.url_input.update(cx, TextField::reset);
        let action = if update_existing {
            RepoOpAction::SetRemoteUrl {
                target,
                name,
                fetch_url: url,
                push_url: None,
            }
        } else {
            RepoOpAction::AddRemote { target, name, url }
        };
        self.dispatch_repo_op(action, cx);
    }

    pub(super) fn open_file_inspect_dialog(
        &mut self,
        revision: String,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_inspect_dialog_mode(revision, path, true, window, cx);
    }

    pub(super) fn open_file_inspect_dialog_mode(
        &mut self,
        revision: String,
        path: PathBuf,
        show_blame: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let filter_input = cx.new(|cx| {
            TextField::new(
                msg::SETTINGS_FILTER_AUTHOR_HASH_CODE_OR_LINE_JUMP_ACTION,
                String::new(),
                false,
                cx,
            )
        });
        cx.subscribe(&filter_input, |_, _, _: &text_field::Changed, cx| {
            cx.notify()
        })
        .detach();
        self.open_confirmation(
            Dialog::FileInspect(FileInspectDialog {
                target: target.clone(),
                revision: revision.clone(),
                path: path.clone(),
                show_blame,
                filter_input,
                selected_oid: None,
                blame_scroll: UniformListScrollHandle::new(),
                history_scroll: UniformListScrollHandle::new(),
                cache: Rc::new(RefCell::new(None)),
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(
            RepoOpAction::LoadFileInspect {
                target,
                revision,
                path,
            },
            cx,
        );
    }

    pub(super) fn open_compare_revisions_dialog(
        &mut self,
        from_oid: String,
        to_oid: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_compare_revisions_labeled(from_oid, to_oid, None, None, window, cx);
    }

    pub(super) fn open_compare_revisions_labeled(
        &mut self,
        from_oid: String,
        to_oid: String,
        from_label: Option<String>,
        to_label: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        self.open_confirmation(
            Dialog::CompareRevisions(CompareRevisionsDialog {
                target: target.clone(),
                from_oid: from_oid.clone(),
                to_oid: to_oid.clone(),
                from_label,
                to_label,
                to_working_tree: false,
                files_scroll: UniformListScrollHandle::new(),
                diff_scroll: UniformListScrollHandle::new(),
                diff_cache: Default::default(),
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(
            RepoOpAction::LoadCompareRevisions {
                target,
                from_oid,
                to_oid,
            },
            cx,
        );
    }

    pub(super) fn open_compare_working_tree_dialog(
        &mut self,
        from_oid: String,
        from_label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        self.open_confirmation(
            Dialog::CompareRevisions(CompareRevisionsDialog {
                target: target.clone(),
                from_oid: from_oid.clone(),
                to_oid: String::new(),
                from_label: Some(from_label),
                to_label: Some(tr!(SETTINGS_WORKING_TREE).to_owned()),
                to_working_tree: true,
                files_scroll: UniformListScrollHandle::new(),
                diff_scroll: UniformListScrollHandle::new(),
                diff_cache: Default::default(),
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(
            RepoOpAction::LoadCompareWorkingTree { target, from_oid },
            cx,
        );
    }

    fn open_inspected_commit(
        &mut self,
        target: WorktreeTarget,
        oid: &str,
        path: PathBuf,
        force_diff_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !force_diff_tab || self.active_worktree() != Some(&target) {
            self.locate_file_commit(&target, oid, None, window, cx);
            return;
        }
        self.close_overlay(window, cx);
        self.open_commit_file_diff_tab(
            target,
            vec![oid.to_owned()],
            ChangedFile {
                path,
                status: "M".to_owned(),
                previous_path: None,
            },
            None,
            cx,
        );
    }

    pub(super) fn file_inspect_dialog(
        &self,
        dialog: &FileInspectDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.workspace.repo_ops;
        let data = state.file_inspect.as_ref().filter(|d| {
            d.target == dialog.target && d.path == dialog.path && d.revision == dialog.revision
        });
        let body_h = (viewport_height * 0.66).clamp(px(300.), px(640.));
        let light = app_theme::is_light();

        // History can be browsed while blame is still being read or indexed.
        // Use identity, not an address that could be recycled after a new lookup.
        let cached = data.map(|inspect| {
            let mut slot = dialog.cache.borrow_mut();
            let data = Arc::downgrade(inspect);
            if let Some(hit) = slot
                .as_ref()
                .filter(|c| c.data.ptr_eq(&data) && c.light == light)
            {
                return hit.clone();
            }
            let pending = Rc::new(FileInspectViewCache {
                data,
                light,
                preparing: !inspect.blame.is_empty(),
                rows: Vec::new(),
                commits: HashMap::new(),
                syntax: Default::default(),
                filter_cache: Default::default(),
            });
            if pending.preparing {
                let token = Rc::downgrade(&pending);
                let dest = Rc::downgrade(&dialog.cache);
                let source = inspect.clone();
                let path = source.path.clone();
                let job = cx
                    .background_executor()
                    .spawn(async move { FileInspectViewCache::prepare(&source) });
                cx.spawn(async move |view, cx| {
                    let (rows, commits, highlight_lines) = job.await;
                    let syntax = Rc::new(OnceCell::new());
                    {
                        let Some(dest) = dest.upgrade() else {
                            return;
                        };
                        let mut slot = dest.borrow_mut();
                        let Some(current) = slot
                            .as_ref()
                            .filter(|item| token.ptr_eq(&Rc::downgrade(item)))
                        else {
                            return;
                        };
                        *slot = Some(Rc::new(FileInspectViewCache {
                            data: current.data.clone(),
                            light,
                            rows,
                            commits,
                            syntax: syntax.clone(),
                            preparing: false,
                            filter_cache: Default::default(),
                        }));
                    }
                    let _ = view.update(cx, |_, cx| cx.notify());
                    let tag = Rc::downgrade(&syntax);
                    drop(syntax);
                    if tag.strong_count() == 0 {
                        return;
                    }
                    let spans = cx
                        .background_executor()
                        .spawn(async move {
                            let refs: Vec<&str> =
                                highlight_lines.iter().map(String::as_str).collect();
                            syntax::highlight_code_lines_for_theme(&path, &refs, light)
                        })
                        .await;
                    let _ = view.update(cx, |_, cx| {
                        if let Some(cell) = tag.upgrade() {
                            let _ = cell.set(spans);
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            *slot = Some(pending.clone());
            pending
        });

        let query = dialog.filter_input.read(cx).text().to_owned();
        let (jumped_idx, filtered_blame, filtered_history) = match (data, cached.as_ref()) {
            (Some(inspect), Some(c)) => c.ensure_filter(&query, inspect, &dialog.blame_scroll),
            _ => (None, None, None),
        };
        let is_filtering_blame = filtered_blame.is_some();
        let is_filtering_history = filtered_history.is_some();

        let blame_total = cached.as_ref().map_or(0, |c| c.rows.len());
        let blame_visible = filtered_blame.as_ref().map_or(blame_total, |v| v.len());
        let history_total = data.map_or(0, |d| d.history.len());
        let history_visible = filtered_history.as_ref().map_or(history_total, |v| v.len());

        let selected_oid = dialog.selected_oid.clone();
        let selected_summary = selected_oid
            .as_deref()
            .and_then(|oid| cached.as_ref().and_then(|c| c.commits.get(oid)));

        let body: AnyElement = match (data, cached.clone()) {
            (Some(inspect), _)
                if (dialog.show_blame
                    && (inspect.blame_pending || cached.as_ref().is_some_and(|c| c.preparing)))
                    || (!dialog.show_blame && inspect.history_pending) =>
            {
                div()
                    .h(body_h)
                    .child(empty(tr!(COMMON_LOADING_ACTION)))
                    .into_any_element()
            }
            (Some(inspect), _)
                if (dialog.show_blame && inspect.blame_error.is_some())
                    || (!dialog.show_blame && inspect.history_error.is_some()) =>
            {
                let error = if dialog.show_blame {
                    &inspect.blame_error
                } else {
                    &inspect.history_error
                };
                div()
                    .h(body_h)
                    .child(empty(error.clone().unwrap_or_default()))
                    .into_any_element()
            }
            (Some(_), Some(view_cache)) if dialog.show_blame => {
                if blame_visible == 0 {
                    div()
                        .h(body_h)
                        .rounded(px(8.))
                        .bg(rgb(theme().panel))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .child(empty(if blame_total == 0 {
                            tr!(SETTINGS_NO_BLAME_ANNOTATIONS_AVAILABLE_REVISION)
                        } else {
                            tr!(SETTINGS_NO_BLAME_LINES_MATCH_FILTER)
                        }))
                        .into_any_element()
                } else {
                    let list_cache = view_cache.clone();
                    let list_filtered = filtered_blame;
                    let list_selected = selected_oid.clone();
                    let blame_target = dialog.target.clone();
                    let blame_file_path = dialog.path.clone();
                    let weak_view = cx.entity().downgrade();
                    let blame_header = div()
                        .h(px(26.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .bg(rgb(theme().sidebar_bg))
                        .border_b_1()
                        .border_color(rgb(theme().border))
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme().muted))
                        .child(div().w(px(3.)).h_full().flex_shrink_0())
                        .child(
                            div()
                                .w(px(74.))
                                .px(px(6.))
                                .flex_shrink_0()
                                .child(tr!(SETTINGS_COMMIT)),
                        )
                        .child(
                            div()
                                .w(px(96.))
                                .px(px(4.))
                                .flex_shrink_0()
                                .child(tr!(COMMON_AUTHOR)),
                        )
                        .child(
                            div()
                                .w(px(84.))
                                .px(px(4.))
                                .flex_shrink_0()
                                .child(tr!(SETTINGS_DATE)),
                        )
                        .child(
                            div()
                                .w(px(githalo::code_style::diff_gutter_num_width_px() + 12.0))
                                .pr(px(8.))
                                .flex_shrink_0()
                                .border_l_1()
                                .border_r_1()
                                .border_color(rgb(theme().border))
                                .text_align(gpui::TextAlign::Right)
                                .child(tr!(SETTINGS_LINE)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(10.))
                                .child(tr!(SETTINGS_CODE)),
                        );

                    let list = uniform_list(
                        "file-inspect-blame-list",
                        blame_visible,
                        move |range: Range<usize>, _, _| {
                            let t = theme();
                            let palette = t.editor_blame_palette;
                            let syntax_ready = list_cache.syntax.get();
                            range
                                .filter_map(|visible_idx| {
                                    let raw_idx = match list_filtered.as_deref() {
                                        Some(indices) => *indices.get(visible_idx)?,
                                        None => visible_idx,
                                    };
                                    let row = list_cache.rows.get(raw_idx)?;
                                    let is_selected_commit =
                                        list_selected.as_deref() == Some(row.oid.as_str());
                                    let is_jumped = jumped_idx == Some(raw_idx);
                                    let show_meta =
                                        !row.same_as_prev || is_filtering_blame || visible_idx == 0;
                                    let show_group_rule =
                                        !row.same_as_prev && visible_idx > 0 && !is_filtering_blame;
                                    let heat_color = palette[row.age_bucket.min(palette.len() - 1)];

                                    let row_bg = if is_jumped {
                                        t.warn_bg
                                    } else if is_selected_commit {
                                        t.active
                                    } else {
                                        t.panel
                                    };
                                    let meta_bg =
                                        if is_selected_commit { t.active } else { t.card };
                                    let gutter_bg = if is_jumped {
                                        t.warn_bg
                                    } else if is_selected_commit {
                                        t.active
                                    } else {
                                        t.editor_gutter_bg
                                    };

                                    let code_el: AnyElement = match syntax_ready
                                        .and_then(|all| all.get(raw_idx))
                                    {
                                        Some(spans) if !spans.is_empty() => {
                                            let text = row.display_content.as_ref();
                                            let highlights: Vec<(Range<usize>, HighlightStyle)> =
                                                spans
                                                    .iter()
                                                    .filter(|s| {
                                                        s.start < s.end
                                                            && s.end <= text.len()
                                                            && text.is_char_boundary(s.start)
                                                            && text.is_char_boundary(s.end)
                                                    })
                                                    .map(|s| {
                                                        (
                                                            s.start..s.end,
                                                            HighlightStyle {
                                                                color: Some(rgb(s.color).into()),
                                                                font_weight: s
                                                                    .bold
                                                                    .then_some(FontWeight::BOLD),
                                                                font_style: s
                                                                    .italic
                                                                    .then_some(FontStyle::Italic),
                                                                ..Default::default()
                                                            },
                                                        )
                                                    })
                                                    .collect();
                                            if highlights.is_empty() {
                                                row.display_content.clone().into_any_element()
                                            } else {
                                                StyledText::new(row.display_content.clone())
                                                    .with_highlights(highlights)
                                                    .into_any_element()
                                            }
                                        }
                                        _ => row.display_content.clone().into_any_element(),
                                    };

                                    let click_oid = row.oid.clone();
                                    let click_view = weak_view.clone();
                                    let hash_cell: AnyElement = if show_meta {
                                        let nav_oid = row.oid.clone();
                                        let nav_view = weak_view.clone();
                                        let nav_target = blame_target.clone();
                                        let nav_path = blame_file_path.clone();
                                        let hash_tip = if let Some(meta) =
                                            list_cache.commits.get(row.oid.as_str())
                                        {
                                            let mod_key = if cfg!(target_os = "macos") {
                                                "⌘"
                                            } else {
                                                "Ctrl+"
                                            };
                                            if meta.summary.is_empty() {
                                                tr_format!(SettingsLines, short_oid = meta.short_oid, author = meta.author, date = meta.date, line_count = meta.line_count, mod_key)
                                            } else { tr_format!(SettingsShortOidSummaryAuthorDateLineCountModKey, short_oid = meta.short_oid, summary = meta.summary, author = meta.author, date = meta.date, line_count = meta.line_count, mod_key) }
                                        } else {
                                            tr!(SETTINGS_CLICK_LOCATE_COMMIT_OR_VIEW_DIFF)
                                            .to_owned()
                                        };
                                        div()
                                            .w(px(74.))
                                            .px(px(4.))
                                            .h_full()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .child(
                                                div()
                                                    .id(("blame-oid-link", raw_idx))
                                                    .role(Role::Button)
                                                    .aria_label(hash_tip.clone())
                                                    .px(px(4.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .font_family(mono_font())
                                                    .text_color(rgb(if is_selected_commit {
                                                        t.brand_text
                                                    } else {
                                                        t.link
                                                    }))
                                                    .hover(move |s| {
                                                        s.bg(rgb(t.accent_bg))
                                                            .text_color(rgb(t.link))
                                                            .underline()
                                                    })
                                                    .tooltip(tooltip(hash_tip))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        |_, _, cx| {
                                                            cx.stop_propagation();
                                                        },
                                                    )
                                                    .on_click(move |event, window, cx| {
                                                        cx.stop_propagation();
                                                        let mods = event.modifiers();
                                                        let force_diff =
                                                            mods.platform || mods.control;
                                                        let _ =
                                                            nav_view.update(cx, |view, cx| {
                                                                view.open_inspected_commit(
                                                                    nav_target.clone(),
                                                                    &nav_oid,
                                                                    nav_path.clone(),
                                                                    force_diff,
                                                                    window,
                                                                    cx,
                                                                );
                                                            });
                                                    })
                                                    .child(row.short_oid.clone()),
                                            )
                                            .into_any_element()
                                    } else {
                                        div()
                                            .w(px(74.))
                                            .px(px(6.))
                                            .flex_shrink_0()
                                            .into_any_element()
                                    };
                                    Some(
                                        div()
                                            .id(("blame-row", raw_idx))
                                            .h(px(githalo::code_style::row_height_px()))
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .bg(rgb(row_bg))
                                            .when(show_group_rule, |r| {
                                                r.border_t_1().border_color(rgb(t.border))
                                            })
                                            .hover(move |s| {
                                                if is_selected_commit {
                                                    s.bg(rgb(t.active))
                                                } else {
                                                    s.bg(rgb(t.hover))
                                                }
                                            })
                                            .on_click(move |_, _, cx| {
                                                let _ = click_view.update(cx, |view, cx| {
                                                    if let Some(Overlay::Dialog(
                                                        Dialog::FileInspect(d),
                                                    )) = &mut view.overlay
                                                    {
                                                        if d.selected_oid.as_deref()
                                                            == Some(click_oid.as_str())
                                                        {
                                                            d.selected_oid = None;
                                                        } else {
                                                            d.selected_oid =
                                                                Some(click_oid.clone());
                                                        }
                                                        cx.notify();
                                                    }
                                                });
                                            })
                                            // 3px age heatmap bar
                                            .child(
                                                div()
                                                    .w(px(3.))
                                                    .h_full()
                                                    .flex_shrink_0()
                                                    .bg(rgb(heat_color)),
                                            )
                                            // Commit / Author / Date metadata gutter
                                            .child(
                                                div()
                                                    .h_full()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .bg(rgb(meta_bg))
                                                    .text_size(px(11.5))
                                                    .child(hash_cell)
                                                    .child(
                                                        elide(if show_meta {
                                                            row.author.clone()
                                                        } else {
                                                            SharedString::default()
                                                        })
                                                        .w(px(96.))
                                                        .px(px(4.))
                                                        .flex_shrink_0()
                                                        .text_color(rgb(t.muted)),
                                                    )
                                                    .child(
                                                        div()
                                                            .w(px(84.))
                                                            .px(px(4.))
                                                            .flex_shrink_0()
                                                            .font_family(mono_font())
                                                            .text_size(px(11.))
                                                            .text_color(rgb(t.subtle))
                                                            .child(if show_meta {
                                                                row.date.clone()
                                                            } else {
                                                                SharedString::default()
                                                            }),
                                                    ),
                                            )
                                            // Line number gutter
                                            .child(
                                                div()
                                                    .w(px(githalo::code_style::diff_gutter_num_width_px() + 12.0))
                                                    .h_full()
                                                    .pr(px(8.))
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_end()
                                                    .bg(rgb(gutter_bg))
                                                    .border_l_1()
                                                    .border_r_1()
                                                    .border_color(rgb(t.editor_gutter_border))
                                                    .font_family(mono_font())
                                                    .text_size(px(githalo::code_style::diff_gutter_font_size_px()))
                                                    .text_color(rgb(t.editor_line_num))
                                                    .child(row.line_no_str.clone()),
                                            )
                                            // Syntax-highlighted code content
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .h_full()
                                                    .px(px(10.))
                                                    .flex()
                                                    .items_center()
                                                    .overflow_hidden()
                                                    .font_family(super::history::code_font())
                                                    .text_size(px(githalo::code_style::font_size_px()))
                                                    .text_color(rgb(t.text))
                                                    .child(code_el),
                                            )
                                            .into_any_element(),
                                    )
                                })
                                .collect::<Vec<_>>()
                        },
                    )
                    .track_scroll(&dialog.blame_scroll)
                    .flex_1()
                    .min_h_0()
                    .w_full();

                    div()
                        .h(body_h)
                        .flex()
                        .flex_col()
                        .rounded(px(8.))
                        .overflow_hidden()
                        .bg(rgb(theme().panel))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .child(blame_header)
                        .child(list)
                        .into_any_element()
                }
            }
            (Some(inspect), _) => {
                if history_visible == 0 {
                    div()
                        .h(body_h)
                        .rounded(px(8.))
                        .bg(rgb(theme().panel))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .child(empty(if history_total == 0 {
                            tr!(SETTINGS_NO_COMMIT_HISTORY_FOUND_FILE)
                        } else {
                            tr!(SETTINGS_NO_COMMITS_MATCH_FILTER)
                        }))
                        .into_any_element()
                } else {
                    let commits_arc = inspect.clone();
                    let list_filtered = filtered_history;
                    let list_selected = selected_oid.clone();
                    let file_path = dialog.path.clone();
                    let target_wt = dialog.target.clone();
                    let weak_view = cx.entity().downgrade();
                    let now = chrono::Local::now();
                    let time_format = self.commit_time_format;

                    let list = uniform_list(
                        "file-inspect-history-list",
                        history_visible,
                        move |range: Range<usize>, _, _| {
                            let t = theme();
                            range
                                .filter_map(|visible_idx| {
                                    let raw_idx = match list_filtered.as_deref() {
                                        Some(indices) => *indices.get(visible_idx)?,
                                        None => visible_idx,
                                    };
                                    let entry = commits_arc.history.get(raw_idx)?;
                                    let c = &entry.commit;
                                    let jump_path = entry.path.clone();
                                    let short = c.oid.get(..8).unwrap_or(&c.oid).to_owned();
                                    let is_selected =
                                        list_selected.as_deref() == Some(c.oid.as_str());
                                    let avatar_bg = blame_avatar_color(&c.author);
                                    let initials = blame_author_initials(&c.author);

                                    let sel_oid = c.oid.clone();
                                    let sel_view = weak_view.clone();
                                    let jump_oid = c.oid.clone();
                                    let jump_target = target_wt.clone();
                                    let jump_view = weak_view.clone();
                                    let link_view = weak_view.clone();
                                    let link_target = target_wt.clone();
                                    let link_oid = c.oid.clone();
                                    let link_path = entry.path.clone();
                                    let cmp_oid = c.oid.clone();
                                    let cmp_target = target_wt.clone();
                                    let cmp_path = file_path.clone();
                                    let cmp_view = weak_view.clone();
                                    let rev_oid = c.oid.clone();
                                    let rev_target = target_wt.clone();
                                    let rev_path = entry.path.clone();
                                    let rev_view = weak_view.clone();

                                    Some(
                                        div()
                                            .id(("file-hist-row", raw_idx))
                                            .h(px(40.))
                                            .w_full()
                                            .px(px(10.))
                                            .flex()
                                            .items_center()
                                            .gap(px(10.))
                                            .overflow_hidden()
                                            .bg(rgb(if is_selected { t.active } else { t.panel }))
                                            .border_b_1()
                                            .border_color(rgb(t.border))
                                            .hover(move |s| {
                                                s.bg(rgb(if is_selected {
                                                    t.active
                                                } else {
                                                    t.hover
                                                }))
                                            })
                                            .on_click(move |_, _, cx| {
                                                let _ = sel_view.update(cx, |view, cx| {
                                                    if let Some(Overlay::Dialog(
                                                        Dialog::FileInspect(d),
                                                    )) = &mut view.overlay
                                                    {
                                                        d.selected_oid = Some(sel_oid.clone());
                                                        cx.notify();
                                                    }
                                                });
                                            })
                                            .child(
                                                div()
                                                    .size(px(22.))
                                                    .flex_shrink_0()
                                                    .rounded(px(999.))
                                                    .bg(rgb(avatar_bg))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_size(px(10.))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(rgb(t.avatar_fg))
                                                    .child(initials),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .justify_center()
                                                    .gap(px(1.))
                                                    .child(
                                                        elide(c.subject.clone())
                                                            .text_size(px(12.5))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(rgb(t.text)),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.))
                                                            .text_size(px(11.))
                                                            .text_color(rgb(t.subtle))
                                                            .child(
                                                                div()
                                                                    .id(("fh-oid", raw_idx))
                                                                    .role(Role::Button)
                                                                    .aria_label(tr!(SETTINGS_LOCATE))
                                                                    .tab_index(0)
                                                                    .font_family(mono_font())
                                                                    .text_color(rgb(t.link))
                                                                    .cursor_pointer()
                                                                    .hover(|s| s.underline())
                                                                    .focus_visible(|s| s.underline())
                                                                    .tooltip(tooltip(
                                                                        tr!(SETTINGS_CLICK_LOCATE_COMMIT_OR_VIEW_DIFF).to_owned(),
                                                                    ))
                                                                    .on_click(move |event, window, cx| {
                                                                        cx.stop_propagation();
                                                                        let mods = event.modifiers();
                                                                        let _ = link_view.update(cx, |view, cx| {
                                                                            view.open_inspected_commit(
                                                                                link_target.clone(),
                                                                                &link_oid,
                                                                                link_path.clone(),
                                                                                mods.platform || mods.control,
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        });
                                                                    })
                                                                    .child(short),
                                                            )
                                                            .child(elide(c.author.clone()))
                                                            .child("·")
                                                            .child(githalo::history::format_commit_time(
                                                                c, &now, time_format,
                                                            )),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .gap(px(5.))
                                                    .child(
                                                        command_button(
                                                            ("fh-cmp", raw_idx),
                                                            tr!(SETTINGS_COMPARE_LOCAL),
                                                            false,
                                                            true,
                                                        )
                                                        .h(px(22.))
                                                        .px(px(7.))
                                                        .on_click(move |_, window, cx| {
                                                            cx.stop_propagation();
                                                            let _ =
                                                                cmp_view.update(cx, |view, cx| {
                                                                    view.close_overlay(window, cx);
                                                                    view.open_local_compare_tab(
                                                                        cmp_target.clone(),
                                                                        vec![cmp_oid.clone()],
                                                                        ChangedFile {
                                                                            path: cmp_path.clone(),
                                                                            status: "M".to_owned(),
                                                                            previous_path: None,
                                                                        },
                                                                        false,
                                                                        None,
                                                                        cx,
                                                                    );
                                                                });
                                                        }),
                                                    )
                                                    .child(
                                                        command_button(
                                                            ("fh-rev", raw_idx),
                                                            tr!(SETTINGS_OPEN_VERSION),
                                                            false,
                                                            true,
                                                        )
                                                        .h(px(22.))
                                                        .px(px(7.))
                                                        .on_click(move |_, window, cx| {
                                                            cx.stop_propagation();
                                                            let _ =
                                                                rev_view.update(cx, |view, cx| {
                                                                    view.close_overlay(window, cx);
                                                                    view.open_repo_version_tab(
                                                                        rev_target.clone(),
                                                                        rev_oid.clone(),
                                                                        rev_path.clone(),
                                                                        cx,
                                                                    );
                                                                });
                                                        }),
                                                    )
                                                    .child(
                                                        command_button(
                                                            ("fh-jump", raw_idx),
                                                            tr!(SETTINGS_LOCATE_FILE),
                                                            false,
                                                            true,
                                                        )
                                                        .h(px(22.))
                                                        .px(px(7.))
                                                        .on_click(move |_, window, cx| {
                                                            cx.stop_propagation();
                                                            let _ =
                                                                jump_view.update(cx, |view, cx| {
                                                                    view.locate_file_commit(
                                                                        &jump_target, &jump_oid, Some(&jump_path), window, cx,
                                                                    );
                                                                });
                                                        }),
                                                    ),
                                            )
                                            .into_any_element(),
                                    )
                                })
                                .collect::<Vec<_>>()
                        },
                    )
                    .track_scroll(&dialog.history_scroll)
                    .flex_1()
                    .min_h_0()
                    .w_full();

                    div()
                        .h(body_h)
                        .flex()
                        .flex_col()
                        .rounded(px(8.))
                        .overflow_hidden()
                        .bg(rgb(theme().panel))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .child(list)
                        .into_any_element()
                }
            }
            (None, _) if state.file_inspect_loading => div()
                .h(body_h)
                .rounded(px(8.))
                .bg(rgb(theme().panel))
                .border_1()
                .border_color(rgb(theme().border))
                .child(empty(tr!(
                    SETTINGS_LOADING_FILE_HISTORY_BLAME_ANNOTATIONS_ACTION
                )))
                .into_any_element(),
            (None, _) => div()
                .h(body_h)
                .rounded(px(8.))
                .bg(rgb(theme().panel))
                .border_1()
                .border_color(rgb(theme().border))
                .child(empty(tr!(SETTINGS_CANNOT_READ_FILE_INFO)))
                .into_any_element(),
        };

        let rev_short = dialog
            .revision
            .get(..8)
            .unwrap_or(&dialog.revision)
            .to_owned();
        let file_name = dialog
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| dialog.path.display().to_string());
        let blame_tab_label = if blame_total > 0 {
            tr_format!(SettingsBlameLines, blame_total)
        } else {
            tr!(SETTINGS_BLAME).to_owned()
        };
        let history_tab_label = if history_total > 0 {
            tr_format!(SettingsHistory, history_total)
        } else {
            tr!(SETTINGS_FILE_HISTORY).to_owned()
        };

        let filter_badge = if dialog.show_blame && is_filtering_blame {
            Some(tr_format!(
                SettingsLinesBlameVisibleBlameTotal,
                blame_visible,
                blame_total
            ))
        } else if !dialog.show_blame && is_filtering_history {
            Some(tr_format!(SettingsCommits, history_visible, history_total))
        } else {
            None
        };

        let selected_footer: AnyElement = if let Some(oid) = selected_oid.clone() {
            let (short, author, date, summary, line_cnt) = match selected_summary {
                Some(s) => (
                    s.short_oid.clone(),
                    s.author.clone(),
                    s.date.clone(),
                    s.summary.clone(),
                    Some(s.line_count),
                ),
                None => {
                    let c = data.and_then(|d| {
                        d.history
                            .iter()
                            .map(|entry| &entry.commit)
                            .find(|c| c.oid == oid)
                    });
                    (
                        SharedString::from(oid.get(..8).unwrap_or(&oid).to_owned()),
                        SharedString::from(c.map_or("", |c| c.author.as_str()).to_owned()),
                        SharedString::from(c.map_or("", |c| c.date.as_str()).to_owned()),
                        SharedString::from(c.map_or("", |c| c.subject.as_str()).to_owned()),
                        None,
                    )
                }
            };
            let copy_oid = oid.clone();
            let jump_oid = oid;
            let jump_target = dialog.target.clone();
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(pill(
                    short,
                    theme().brand_bg,
                    theme().brand_border,
                    theme().brand_text,
                ))
                .child(
                    elide(if summary.is_empty() {
                        format!("{author} · {date}")
                    } else {
                        format!("{summary}  —  {author} · {date}")
                    })
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(rgb(theme().text)),
                )
                .when_some(line_cnt, |bar, n| {
                    bar.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(theme().subtle))
                            .child(tr_format!(SettingsLinesN, n)),
                    )
                })
                .child(
                    command_button("inspect-copy-oid", tr!(SETTINGS_COPY_HASH), false, true)
                        .h(px(24.))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_oid.clone()));
                            view.notice = Some(tr!(SETTINGS_COPIED_COMMIT_HASH).to_owned());
                            cx.notify();
                        })),
                )
                .child(
                    command_button("inspect-jump-log", tr!(SETTINGS_LOCATE), false, true)
                        .h(px(24.))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.locate_file_commit(&jump_target, &jump_oid, None, window, cx);
                        })),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(rgb(theme().subtle))
                .child(tr!(SETTINGS_CLICK_COMMIT_HASH_OPEN_COMMIT_CLICK_DIFF))
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            // Header row: file icon, file name, revision pill, relative path, close X
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(file_type_icon(&dialog.path))
                    .child(dialog_heading(file_name))
                    .child(pill(
                        rev_short,
                        theme().accent_bg,
                        theme().accent_border,
                        theme().link,
                    ))
                    .child(
                        elide(dialog.path.display().to_string())
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(rgb(theme().muted)),
                    )
                    .child(
                        icon_button("close-file-inspect-x", Icon::Close, tr!(COMMON_CLOSE))
                            .size(px(24.))
                            .on_click(
                                cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                            ),
                    ),
            )
            // Control bar: segmented tabs + live search/jump input + match count
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .p(px(2.))
                            .gap(px(2.))
                            .rounded(px(6.))
                            .bg(rgb(theme().sidebar_bg))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .child(
                                command_button(
                                    "inspect-tab-blame",
                                    blame_tab_label,
                                    dialog.show_blame,
                                    true,
                                )
                                .h(px(24.))
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        if let Some(Overlay::Dialog(Dialog::FileInspect(d))) =
                                            &mut view.overlay
                                        {
                                            d.show_blame = true;
                                            cx.notify();
                                        }
                                    },
                                )),
                            )
                            .child(
                                command_button(
                                    "inspect-tab-history",
                                    history_tab_label,
                                    !dialog.show_blame,
                                    true,
                                )
                                .h(px(24.))
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        if let Some(Overlay::Dialog(Dialog::FileInspect(d))) =
                                            &mut view.overlay
                                        {
                                            d.show_blame = false;
                                            cx.notify();
                                        }
                                    },
                                )),
                            ),
                    )
                    .child(div().flex_1())
                    .children(filter_badge.map(|badge| {
                        div()
                            .flex_shrink_0()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(rgb(theme().card))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .text_size(px(11.))
                            .text_color(rgb(theme().muted))
                            .child(badge)
                    }))
                    .when(selected_oid.is_some(), |bar| {
                        bar.child(
                            command_button(
                                "inspect-clear-sel",
                                tr!(SETTINGS_CLEAR_HIGHLIGHT),
                                false,
                                true,
                            )
                            .h(px(24.))
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(Overlay::Dialog(Dialog::FileInspect(d))) =
                                    &mut view.overlay
                                {
                                    d.selected_oid = None;
                                    cx.notify();
                                }
                            })),
                        )
                    })
                    .child(
                        div()
                            .w(px(270.))
                            .flex_shrink_0()
                            .child(dialog.filter_input.clone()),
                    ),
            )
            .child(body)
            // Bottom status & action bar
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .pt(px(2.))
                    .child(selected_footer)
                    .child(
                        text_button("close-file-inspect", tr!(COMMON_CLOSE), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    ),
            )
    }

    pub(super) fn compare_revisions_dialog(
        &self,
        dialog: &CompareRevisionsDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.workspace.repo_ops;
        let data = state.compare.as_ref().filter(|c| {
            c.target == dialog.target
                && c.from_oid == dialog.from_oid
                && c.to_oid == dialog.to_oid
                && c.to_working_tree == dialog.to_working_tree
        });
        let body_h = (viewport_height * 0.56).clamp(px(220.), px(480.));
        let from_short = dialog.from_label.clone().unwrap_or_else(|| {
            dialog
                .from_oid
                .get(..8)
                .unwrap_or(&dialog.from_oid)
                .to_owned()
        });
        let to_short = dialog.to_label.clone().unwrap_or_else(|| {
            if dialog.to_working_tree {
                tr!(SETTINGS_WORKING_TREE).to_owned()
            } else {
                dialog.to_oid.get(..8).unwrap_or(&dialog.to_oid).to_owned()
            }
        });
        let to_wt = dialog.to_working_tree;

        let body: AnyElement = match data {
            Some(data) => {
                let left_content: AnyElement = if data.files.is_empty() {
                    empty(if to_wt {
                        tr!(SETTINGS_NO_DIFFERENCES_WORKING_TREE)
                    } else {
                        tr!(SETTINGS_NO_FILE_DIFFERENCES_BETWEEN_REVISIONS)
                    })
                    .into_any_element()
                } else {
                    let file_count = data.files.len();
                    let weak_view = cx.weak_entity();
                    let target = dialog.target.clone();
                    let from_oid = dialog.from_oid.clone();
                    let to_oid = dialog.to_oid.clone();
                    uniform_list("compare-file-list", file_count, move |range, window, cx| {
                        let Some(entity) = weak_view.upgrade() else {
                            return Vec::new();
                        };
                        let view = entity.read(cx);
                        let Some(cmp) = view.workspace.repo_ops.compare.as_ref().filter(|c| {
                            c.target == target
                                && c.from_oid == from_oid
                                && c.to_oid == to_oid
                                && c.to_working_tree == to_wt
                        }) else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|idx| {
                                let file = cmp.files.get(idx)?;
                                let selected = cmp.selected_file.as_ref() == Some(file);
                                let color = match file.status.as_bytes().first() {
                                    Some(b'A') => theme().success,
                                    Some(b'D') => theme().error,
                                    Some(b'R' | b'C') => theme().warning,
                                    _ => theme().link,
                                };
                                let click_target = target.clone();
                                let click_from = from_oid.clone();
                                let click_to = to_oid.clone();
                                let click_file = file.clone();
                                Some(
                                    div()
                                        .id(("compare-file", idx))
                                        .tooltip(tooltip(file.path.display().to_string()))
                                        .h(px(26.))
                                        .px(px(6.))
                                        .rounded(px(4.))
                                        .when(selected, |r| r.bg(rgb(theme().active)))
                                        .hover(move |s| {
                                            s.bg(rgb(if selected {
                                                theme().active
                                            } else {
                                                theme().hover
                                            }))
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .w(px(18.))
                                                .flex_shrink_0()
                                                .text_size(px(10.5))
                                                .text_color(rgb(color))
                                                .child(file.status.clone()),
                                        )
                                        .child(
                                            elide(file.path.display().to_string())
                                                .text_ellipsis_middle()
                                                .flex_1(),
                                        )
                                        .on_click(window.listener_for(
                                            &entity,
                                            move |view, _, _, cx| {
                                                if to_wt {
                                                    view.dispatch_repo_op(
                                                        RepoOpAction::LoadCompareWorkingTreeDiff {
                                                            target: click_target.clone(),
                                                            from_oid: click_from.clone(),
                                                            file: click_file.clone(),
                                                        },
                                                        cx,
                                                    );
                                                } else {
                                                    view.dispatch_repo_op(
                                                        RepoOpAction::LoadCompareDiff {
                                                            target: click_target.clone(),
                                                            from_oid: click_from.clone(),
                                                            to_oid: click_to.clone(),
                                                            file: click_file.clone(),
                                                        },
                                                        cx,
                                                    );
                                                }
                                            },
                                        ))
                                        .into_any_element(),
                                )
                            })
                            .collect()
                    })
                    .track_scroll(&dialog.files_scroll)
                    .size_full()
                    .into_any_element()
                };

                let left = div()
                    .w(self.comparison_file_column_width.max(px(160.)))
                    .h(body_h)
                    .flex_shrink_0()
                    .rounded(px(6.))
                    .bg(rgb(theme().panel))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .p(px(5.))
                    .child(left_content);

                let images = data.selected_file.as_ref().and_then(|file| {
                    use githalo::image_diff::{Request, Version};
                    let (after, generation) = if data.to_working_tree {
                        (Version::Worktree, state.comparison_request())
                    } else {
                        (Version::Commit(data.to_oid.clone()), 0)
                    };
                    Request::between(
                        &data.target,
                        file,
                        Some(Version::Commit(data.from_oid.clone())),
                        after,
                        generation,
                    )
                });
                let right_content: AnyElement = if let Some(request) = &images {
                    self.image_preview(request, true, cx)
                } else if state.compare_diff_loading && data.diff.is_none() {
                    div()
                        .p(px(4.))
                        .text_color(rgb(theme().subtle))
                        .child(tr!(SETTINGS_LOADING_DIFF_ACTION))
                        .into_any_element()
                } else if let Some(diff) = &data.diff {
                    let source = Arc::downgrade(diff);
                    let mut cache = dialog.diff_cache.borrow_mut();
                    if !cache.source.as_ref().is_some_and(|s| s.ptr_eq(&source)) {
                        cache.source = Some(source.clone());
                        cache.pending = None;
                        if diff.len() <= 96 * 1024 {
                            cache.lines = Rc::new(compare_lines(diff));
                        } else {
                            cache.lines = Rc::default();
                            let slot = Rc::downgrade(&dialog.diff_cache);
                            let text = diff.clone();
                            let task = cx
                                .background_executor()
                                .spawn(async move { compare_lines(&text) });
                            cache.pending = Some(cx.spawn(async move |view, cx| {
                                let lines = task.await;
                                let Some(slot) = slot.upgrade() else {
                                    return;
                                };
                                let _ = view.update(cx, |_, cx| {
                                    let mut current = slot.borrow_mut();
                                    if current.source.as_ref().is_some_and(|s| s.ptr_eq(&source)) {
                                        current.lines = Rc::new(lines);
                                        current.pending = None;
                                        cx.notify();
                                    }
                                });
                            }));
                        }
                    }
                    let cached_lines = cache.lines.clone();
                    if cache.pending.is_some() {
                        empty(tr!(SETTINGS_LOADING_DIFF_ACTION)).into_any_element()
                    } else {
                        compare_diff_list(cached_lines, &dialog.diff_scroll)
                    }
                } else {
                    div()
                        .p(px(4.))
                        .text_color(rgb(theme().subtle))
                        .child(tr!(SETTINGS_SELECT_FILE_LEFT_INSPECT_DIFF))
                        .into_any_element()
                };

                let right = div()
                    .flex_1()
                    .min_w_0()
                    .when(images.is_some(), |d| d.flex().flex_col())
                    .h(body_h)
                    .rounded(px(6.))
                    .bg(rgb(theme().panel))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .p(px(6.))
                    .font_family(super::history::code_font())
                    .text_size(px(githalo::code_style::font_size_px()))
                    .line_height(px(githalo::code_style::row_height_px()))
                    .child(right_content);

                let sash = vertical_splitter(
                    "compare-files-sash",
                    px(8.),
                    tr!(COMMIT_RESIZE_FILES),
                    self.comparison_file_column_drag.is_some(),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                        view.start_comparison_file_resize(event, cx);
                        cx.stop_propagation();
                    }),
                );

                div()
                    .flex()
                    .min_w_0()
                    .child(left)
                    .child(sash)
                    .child(right)
                    .into_any_element()
            }
            None if state.compare_loading => div()
                .h(body_h)
                .child(empty(tr!(SETTINGS_COMPARING_FILE_CHANGES_ACTION)))
                .into_any_element(),
            None => div()
                .h(body_h)
                .child(empty(tr!(SETTINGS_CANNOT_LOAD_COMPARISON_RESULT)))
                .into_any_element(),
        };

        let selected_compare_file = data.and_then(|d| d.selected_file.clone());
        let fs_target = dialog.target.clone();
        let fs_from = dialog.from_oid.clone();
        let fs_to = dialog.to_oid.clone();
        let fs_from_label = from_short.clone();
        let fs_to_label = to_short.clone();
        let comparison_files_scroll = dialog.files_scroll.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_mouse_move(cx.listener(Self::move_column_resize))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(dialog_heading(if to_wt {
                        tr!(SETTINGS_DIFF_WORKING_TREE)
                    } else {
                        tr!(SETTINGS_COMPARE_REVISIONS)
                    }))
                    .child(pill(
                        from_short,
                        theme().remote_bg,
                        theme().remote_border,
                        theme().remote_text,
                    ))
                    .child(div().text_color(rgb(theme().subtle)).child("→"))
                    .child(pill(
                        to_short,
                        theme().accent_bg,
                        theme().accent_border,
                        theme().link,
                    ))
                    .child(div().flex_1())
                    .when_some(selected_compare_file, |bar, cmp_file| {
                        bar.child(
                            command_button(
                                "compare-revisions-fullscreen",
                                tr!(SETTINGS_FULLSCREEN_FULL_FILE),
                                true,
                                true,
                            )
                            .h(px(23.))
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    let Some(data) = view.workspace.repo_ops.compare.as_ref()
                                    else {
                                        return;
                                    };
                                    view.comparison_sidebar = Some(super::ComparisonSidebar {
                                        target: fs_target.clone(),
                                        from_oid: fs_from.clone(),
                                        to_oid: fs_to.clone(),
                                        from_label: fs_from_label.clone(),
                                        to_label: fs_to_label.clone(),
                                        to_working_tree: to_wt,
                                        files: data.files.clone().into(),
                                        files_scroll: comparison_files_scroll.clone(),
                                        selected_file: Some(cmp_file.clone()),
                                        tab_id: 0,
                                    });
                                    view.close_overlay(window, cx);
                                    if to_wt {
                                        view.open_local_compare_tab(
                                            fs_target.clone(),
                                            vec![fs_from.clone()],
                                            cmp_file.clone(),
                                            false,
                                            None,
                                            cx,
                                        );
                                        if let Some(tab_id) = view.custom_tabs.active_id {
                                            if let Some(sidebar) = &mut view.comparison_sidebar {
                                                sidebar.tab_id = tab_id;
                                            }
                                            view.enter_fullscreen_diff(
                                                super::FullscreenDiffSource::CustomTab(tab_id),
                                                true,
                                                None,
                                                window,
                                                cx,
                                            );
                                        }
                                    } else {
                                        view.open_compare_revisions_fullscreen_tab(
                                            fs_target.clone(),
                                            fs_from.clone(),
                                            fs_to.clone(),
                                            fs_from_label.clone(),
                                            fs_to_label.clone(),
                                            cmp_file.clone(),
                                            window,
                                            cx,
                                        );
                                        if let Some(tab_id) = view.custom_tabs.active_id
                                            && let Some(sidebar) = &mut view.comparison_sidebar
                                        {
                                            sidebar.tab_id = tab_id;
                                        }
                                    }
                                },
                            )),
                        )
                    }),
            )
            .child(body)
            .child(
                div().flex().justify_end().child(
                    text_button("close-compare-revisions", tr!(COMMON_CLOSE), false).on_click(
                        cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                    ),
                ),
            )
    }

    pub(super) fn open_tags_dialog(
        &mut self,
        target: WorktreeTarget,
        highlight_tag: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_confirmation(
            Dialog::Tags(TagsDialog {
                target: target.clone(),
                highlight_tag,
                selected_remote: None,
                scroll: UniformListScrollHandle::new(),
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(
            RepoOpAction::LoadTags {
                target: target.clone(),
            },
            cx,
        );
        self.dispatch_repo_op(RepoOpAction::LoadRemotes { target }, cx);
    }

    pub(super) fn tags_dialog(
        &self,
        dialog: &TagsDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let writable = self.daily_can_write() && self.active_worktree() == Some(&dialog.target);
        let tags = self
            .workspace
            .repo_ops
            .tags
            .as_ref()
            .filter(|(t, _)| t == &dialog.target)
            .map(|(_, list)| list.as_slice());
        let remotes = self
            .workspace
            .repo_ops
            .remotes
            .as_ref()
            .filter(|(t, _)| t == &dialog.target)
            .map(|(_, list)| list.as_slice())
            .unwrap_or(&[]);
        let active_remote = dialog
            .selected_remote
            .as_deref()
            .filter(|name| remotes.iter().any(|r| r.name == *name))
            .or_else(|| {
                remotes
                    .iter()
                    .find(|r| r.name == "origin")
                    .or_else(|| remotes.first())
                    .map(|r| r.name.as_str())
            })
            .map(ToOwned::to_owned);

        let remote_selector = if remotes.is_empty() {
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme().subtle))
                .child(tr!(
                    SETTINGS_NO_REMOTE_CONFIGURED_PUSHING_TAGS_ADD_ONE_REMOTES
                ))
        } else {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme().muted))
                        .child(tr!(SETTINGS_PUSH_REMOTE)),
                )
                .children(remotes.iter().enumerate().map(|(idx, r)| {
                    let selected = active_remote.as_deref() == Some(r.name.as_str());
                    let name = r.name.clone();
                    div()
                        .id(("tag-target-remote", idx))
                        .role(Role::Button)
                        .aria_selected(selected)
                        .tab_index(0)
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(rgb(if selected {
                            theme().accent_border
                        } else {
                            theme().border
                        }))
                        .bg(rgb(if selected {
                            theme().accent_bg
                        } else {
                            theme().card
                        }))
                        .text_size(px(11.5))
                        .text_color(rgb(if selected { theme().link } else { theme().text }))
                        .hover(|s| {
                            s.bg(rgb(if selected {
                                theme().accent_bg
                            } else {
                                theme().hover
                            }))
                        })
                        .child(r.name.clone())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(Overlay::Dialog(Dialog::Tags(d))) = &mut view.overlay {
                                d.selected_remote = Some(name.clone());
                                cx.notify();
                            }
                        }))
                }))
        };

        let list_view = match tags {
            _ if self.workspace.repo_ops.tags_loading => div()
                .text_color(rgb(theme().subtle))
                .child(tr!(SETTINGS_LOADING_TAGS_ACTION))
                .into_any_element(),
            Some(list) if !list.is_empty() => {
                let count = list.len();
                let list_h = (px(54.) * count as f32)
                    .min((viewport_height * 0.45).clamp(px(160.), px(360.)));
                let target_wt = dialog.target.clone();
                let highlight_tag = dialog.highlight_tag.clone();
                let push_remote_opt = active_remote.clone();
                let weak_view = cx.weak_entity();
                uniform_list("tags-list", count, move |range, window, cx| {
                    let Some(entity) = weak_view.upgrade() else {
                        return Vec::new();
                    };
                    let view = entity.read(cx);
                    let Some((_, items)) = view
                        .workspace
                        .repo_ops
                        .tags
                        .as_ref()
                        .filter(|(t, _)| t == &target_wt)
                    else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|idx| {
                            let tag = items.get(idx)?;
                            let highlighted = highlight_tag.as_deref() == Some(tag.name.as_str());
                            let push_target = target_wt.clone();
                            let push_name = tag.name.clone();
                            let push_remote = push_remote_opt.clone();
                            let can_push = writable && push_remote.is_some();
                            let del_target = target_wt.clone();
                            let del_name = tag.name.clone();
                            let short = tag.oid.get(..8).unwrap_or(&tag.oid).to_owned();
                            Some(
                                div()
                                    .h(px(54.))
                                    .pb(px(4.))
                                    .w_full()
                                    .child(
                                        div()
                                            .h(px(50.))
                                            .px(px(10.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(rgb(if highlighted {
                                                theme().warn_border
                                            } else {
                                                theme().border
                                            }))
                                            .bg(rgb(if highlighted {
                                                theme().warn_bg
                                            } else {
                                                theme().card
                                            }))
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .justify_center()
                                                    .gap(px(2.))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(6.))
                                                            .child(pill(
                                                                tag.name.clone(),
                                                                theme().warn_bg,
                                                                theme().warn_border,
                                                                theme().warning,
                                                            ))
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.5))
                                                                    .font_family(crate::ui::history::mono_font())
                                                                    .text_color(rgb(theme().subtle))
                                                                    .child(short),
                                                            ),
                                                    )
                                                    .when(!tag.subject.is_empty(), |col| {
                                                        col.child(
                                                            elide(tag.subject.clone())
                                                                .text_size(px(11.5))
                                                                .text_color(rgb(theme().muted)),
                                                        )
                                                    }),
                                            )
                                            .child(
                                                command_button(
                                                    ("push-tag-row", idx),
                                                    tr!(COMMON_PUSH),
                                                    highlighted,
                                                    can_push,
                                                )
                                                .h(px(24.))
                                                .text_size(px(11.5))
                                                .when(can_push, |btn| {
                                                    btn.on_click(window.listener_for(
                                                        &entity,
                                                        move |view, _, _, cx| {
                                                            if let Some(remote) =
                                                                push_remote.clone()
                                                            {
                                                                view.dispatch_repo_op(
                                                                    RepoOpAction::PushTag {
                                                                        target: push_target.clone(),
                                                                        remote,
                                                                        name: push_name.clone(),
                                                                    },
                                                                    cx,
                                                                );
                                                            }
                                                        },
                                                    ))
                                                }),
                                            )
                                            .child(
                                                danger_button(
                                                    ("delete-tag-row", idx),
                                                    tr!(SETTINGS_DELETE_ACTION),
                                                    writable,
                                                )
                                                .h(px(24.))
                                                .text_size(px(11.5))
                                                .when(writable, |btn| {
                                                    btn.on_click(window.listener_for(
                                                        &entity,
                                                        move |view, _, window, cx| {
                                                            view.open_delete_tag_dialog(
                                                                del_target.clone(),
                                                                del_name.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                }),
                                            ),
                                    )
                                    .into_any_element(),
                            )
                        })
                        .collect()
                })
                .track_scroll(&dialog.scroll)
                .h(list_h)
                .w_full()
                .into_any_element()
            }
            _ => div()
                .py(px(16.))
                .text_color(rgb(theme().subtle))
                .child(tr!(SETTINGS_NO_LOCAL_TAGS_YET_RIGHT_CLICK_COMMIT))
                .into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(SETTINGS_MANAGE_PUSH_TAGS)))
            .child(review_detail(
                tr!(COMMON_REPOSITORY),
                githalo::platform::display_path(&dialog.target.root)
                    .display()
                    .to_string(),
            ))
            .child(remote_selector)
            .child(list_view)
            .child(
                div().flex().justify_end().child(
                    text_button("close-tags-dialog", tr!(COMMON_CLOSE), false).on_click(
                        cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                    ),
                ),
            )
    }

    pub(super) fn open_settings_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_filter.update(cx, |s, cx| s.clear(window, cx));
        self.shortcut_filter.update(cx, |s, cx| s.clear(window, cx));
        match self.settings_section {
            SettingsSection::General => {
                self.refresh_global_git_probe(cx);
            }
            SettingsSection::CodeAndDiff => self.ensure_monospace_fonts_cached(cx),
            _ => {}
        }
        self.advanced_downloads_open = false;
        self.mirror_probe = None;
        self.editing_mirror = self.update_download_source == UpdateDownloadSource::Custom;
        self.update_mirror_input.update(cx, |input, cx| {
            input.restore_text(self.update_mirror_url.clone(), cx)
        });
        self.open_confirmation(Dialog::Settings, window, cx);
    }

    pub(super) fn open_code_diff_settings_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_section = SettingsSection::CodeAndDiff;
        self.open_settings_dialog(window, cx);
    }

    /// 后台异步探测当前全局 Git 版本，避免在设置页 render 热路径阻塞主线程。
    pub(super) fn refresh_global_git_probe(&mut self, cx: &mut Context<Self>) {
        self.git_probe_seq = self.git_probe_seq.wrapping_add(1);
        let seq = self.git_probe_seq;
        self.git_probing = true;
        let raw = self.git_path.clone();
        let (tx, rx) = async_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("githalo-git-probe".into())
            .spawn(move || {
                let _ = tx.send_blocking(probe_git_executable(&raw));
            });
        cx.spawn(async move |view, cx| {
            let Ok(result) = rx.recv().await else {
                return;
            };
            let _ = view.update(cx, |view, cx| {
                if view.git_probe_seq == seq {
                    view.git_probing = false;
                    view.git_probe_cache = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn lookup_repo_git_override(&self, root: &Path) -> Option<(String, String)> {
        let direct = root.to_string_lossy();
        if let Some(val) = self.repo_git_paths.get(direct.as_ref()) {
            return Some((direct.into_owned(), val.clone()));
        }
        let explicit = effective_override_for(root).filter(|entry| !entry.inherited)?;
        let value = self.repo_git_paths.get(&explicit.matched_repo_root)?;
        Some((explicit.matched_repo_root, value.clone()))
    }

    fn remove_repo_git_override_keys(&mut self, root: &Path) -> bool {
        let mut removed = self
            .repo_git_paths
            .remove(root.to_string_lossy().as_ref())
            .is_some();
        for key in explicit_override_roots(root) {
            removed |= self.repo_git_paths.remove(&key).is_some();
        }
        removed
    }

    fn apply_and_save_git_paths(&mut self, notice: String, cx: &mut Context<Self>) {
        let settings = GitBinarySettings {
            default_git_path: self.git_path.clone(),
            repo_git_paths: self.repo_git_paths.clone(),
        };
        self.git_settings_generation = self.git_settings_generation.wrapping_add(1);
        let generation = self.git_settings_generation;
        self.save_preferences();
        let build = cx
            .background_executor()
            .spawn(async move { compile_settings(&settings) });
        cx.spawn(async move |view, cx| {
            let routing = build.await;
            let _ = view.update(cx, |view, cx| {
                if view.git_settings_generation != generation {
                    return;
                }
                routing.apply();
                view.refresh_global_git_probe(cx);
                view.notice = Some(notice);
                view.dispatch(Action::Reload, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn remove_repo_git_override(&mut self, root: &Path, cx: &mut Context<Self>) {
        if self.remove_repo_git_override_keys(root) {
            self.apply_and_save_git_paths(
                tr!(SETTINGS_REMOVED_REPOSITORY_GIT_OVERRIDE_USING_DEFAULT_GIT).to_owned(),
                cx,
            );
        }
    }

    pub(super) fn render_comparison_sidebar(
        &self,
        tab_id: u64,
        viewport_width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(sidebar) = self
            .comparison_sidebar
            .as_ref()
            .filter(|sidebar| sidebar.tab_id == tab_id)
        else {
            return div().into_any_element();
        };
        let files = sidebar.files.clone();
        let list_files = files.clone();
        let target = sidebar.target.clone();
        let from_oid = sidebar.from_oid.clone();
        let to_oid = sidebar.to_oid.clone();
        let to_working_tree = sidebar.to_working_tree;
        let width = self
            .comparison_file_column_width
            .max(px(160.))
            .min((viewport_width - px(360.)).max(px(160.)));
        let weak_view = cx.weak_entity();
        let list = uniform_list(
            ("fullscreen-compare-files", tab_id),
            list_files.len(),
            move |range, window, cx| {
                let Some(entity) = weak_view.upgrade() else {
                    return Vec::new();
                };
                let view = entity.read(cx);
                let Some(current) = view
                    .comparison_sidebar
                    .as_ref()
                    .filter(|sidebar| sidebar.tab_id == tab_id)
                else {
                    return Vec::new();
                };
                range
                    .filter_map(|idx| {
                        let file = list_files.get(idx)?;
                        let selected = current.selected_file.as_ref() == Some(file);
                        let color = match file.status.as_bytes().first() {
                            Some(b'A') => theme().success,
                            Some(b'D') => theme().error,
                            Some(b'R' | b'C') => theme().warning,
                            _ => theme().link,
                        };
                        let click_file = file.clone();
                        let click_target = target.clone();
                        let click_from_oid = from_oid.clone();
                        let click_to_oid = to_oid.clone();
                        Some(
                            div()
                                .id(("fullscreen-compare-file", idx))
                                .tooltip(tooltip(file.path.display().to_string()))
                                .h(px(26.))
                                .px(px(6.))
                                .rounded(px(4.))
                                .when(selected, |row| row.bg(rgb(theme().active)))
                                .hover(move |row| {
                                    row.bg(rgb(if selected {
                                        theme().active
                                    } else {
                                        theme().hover
                                    }))
                                })
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .w(px(18.))
                                        .flex_shrink_0()
                                        .text_size(px(10.5))
                                        .text_color(rgb(color))
                                        .child(file.status.clone()),
                                )
                                .child(
                                    elide(file.path.display().to_string())
                                        .text_ellipsis_middle()
                                        .flex_1(),
                                )
                                .on_click(window.listener_for(
                                    &entity,
                                    move |view, _, window, cx| {
                                        view.select_fullscreen_comparison_file(
                                            click_target.clone(),
                                            click_from_oid.clone(),
                                            click_to_oid.clone(),
                                            to_working_tree,
                                            click_file.clone(),
                                            window,
                                            cx,
                                        );
                                    },
                                ))
                                .into_any_element(),
                        )
                    })
                    .collect()
            },
        )
        .track_scroll(&sidebar.files_scroll)
        .size_full();
        let list_panel = div()
            .w(width)
            .h_full()
            .flex_shrink_0()
            .rounded(px(6.))
            .bg(rgb(theme().panel))
            .border_1()
            .border_color(rgb(theme().border))
            .p(px(5.))
            .child(if files.is_empty() {
                empty(if to_working_tree {
                    tr!(SETTINGS_NO_DIFFERENCES_WORKING_TREE)
                } else {
                    tr!(SETTINGS_NO_FILE_DIFFERENCES_BETWEEN_REVISIONS)
                })
                .into_any_element()
            } else {
                list.into_any_element()
            });
        let sash = vertical_splitter(
            "fullscreen-compare-files-sash",
            px(8.),
            tr!(COMMIT_RESIZE_FILES),
            self.comparison_file_column_drag.is_some(),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                view.start_comparison_file_resize(event, cx);
                cx.stop_propagation();
            }),
        );
        div()
            .h_full()
            .flex()
            .flex_shrink_0()
            .child(list_panel)
            .child(sash)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn select_fullscreen_comparison_file(
        &mut self,
        target: WorktreeTarget,
        from_oid: String,
        to_oid: String,
        to_working_tree: bool,
        file: ChangedFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(sidebar) = &mut self.comparison_sidebar {
            sidebar.selected_file = Some(file.clone());
        }
        if to_working_tree {
            self.open_local_compare_tab(target, vec![from_oid], file, false, None, cx);
            if let Some(tab_id) = self.custom_tabs.active_id {
                if let Some(sidebar) = &mut self.comparison_sidebar {
                    sidebar.tab_id = tab_id;
                }
                self.enter_fullscreen_diff(
                    super::FullscreenDiffSource::CustomTab(tab_id),
                    true,
                    None,
                    window,
                    cx,
                );
            }
        } else {
            self.open_compare_revisions_fullscreen_tab(
                target,
                from_oid,
                to_oid,
                self.comparison_sidebar
                    .as_ref()
                    .map(|sidebar| sidebar.from_label.clone())
                    .unwrap_or_default(),
                self.comparison_sidebar
                    .as_ref()
                    .map(|sidebar| sidebar.to_label.clone())
                    .unwrap_or_default(),
                file,
                window,
                cx,
            );
            if let Some(tab_id) = self.custom_tabs.active_id
                && let Some(sidebar) = &mut self.comparison_sidebar
            {
                sidebar.tab_id = tab_id;
            }
        }
    }

    pub(super) fn clear_global_git_path(&mut self, cx: &mut Context<Self>) {
        if !self.git_path.is_empty() {
            self.git_path.clear();
            self.apply_and_save_git_paths(
                tr!(SETTINGS_RESTORED_DEFAULT_GIT_SYSTEM_PATH).to_owned(),
                cx,
            );
        }
    }

    pub(super) fn open_git_path_dialog(
        &mut self,
        repo: Option<(Option<WorktreeId>, String, PathBuf)>,
        return_to_settings: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = match &repo {
            Some((_, _, root)) => self
                .lookup_repo_git_override(root)
                .map(|(_, value)| value)
                .unwrap_or_default(),
            None => self.git_path.clone(),
        };
        let is_wsl_repo = repo
            .as_ref()
            .is_some_and(|(_, _, root)| githalo::wsl::is_wsl_path(root));
        let placeholder = if is_wsl_repo {
            msg::SETTINGS_LINUX_GIT_PATH_INSIDE_WSL2_E_G
        } else if cfg!(windows) {
            msg::SETTINGS_GIT_INSTALL_DIR_E_G_C_PROGRAM
        } else {
            msg::SETTINGS_GIT_INSTALL_DIR_E_G_OPT_HOMEBREW
        };
        let path_input = cx.new(|cx| TextField::new(placeholder, initial, false, cx));
        cx.subscribe(&path_input, |view, _, _: &text_field::Changed, cx| {
            view.schedule_git_path_dialog_probe(250, cx);
        })
        .detach();
        self.open_confirmation(
            Dialog::GitPathConfig(GitPathConfigDialog {
                repo,
                return_to_settings,
                path_input: path_input.clone(),
                probe_seq: 0,
                probing: false,
                probe_result: None,
                error: None,
            }),
            window,
            cx,
        );
        self.schedule_git_path_dialog_probe(0, cx);
        path_input.focus_handle(cx).focus(window, cx);
    }

    fn schedule_git_path_dialog_probe(&mut self, delay_ms: u64, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GitPathConfig(dialog))) = &mut self.overlay else {
            return;
        };
        dialog.probe_seq = dialog.probe_seq.wrapping_add(1);
        let seq = dialog.probe_seq;
        let input_id = dialog.path_input.entity_id();
        dialog.probing = true;
        dialog.probe_result = None;
        dialog.error = None;
        let raw = dialog.path_input.read(cx).text().to_owned();
        let repo_root = dialog.repo.as_ref().map(|(_, _, root)| root.clone());
        cx.spawn(async move |view, cx| {
            if delay_ms > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(delay_ms))
                    .await;
            }
            let still_current = view
                .update(cx, |view, _| {
                    matches!(
                        &view.overlay,
                        Some(Overlay::Dialog(Dialog::GitPathConfig(d)))
                            if d.probe_seq == seq && d.path_input.entity_id() == input_id
                    )
                })
                .unwrap_or(false);
            if !still_current {
                return;
            }
            let (tx, rx) = async_channel::bounded(1);
            let _ = std::thread::Builder::new()
                .name("githalo-git-dialog-probe".into())
                .spawn(move || {
                    let _ =
                        tx.send_blocking(probe_git_executable_for_repo(repo_root.as_deref(), &raw));
                });
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(tr!(SETTINGS_FAILED_FINISH_CHECKING_GIT_VERSION).into()));
            let _ = view.update(cx, |view, cx| {
                if let Some(Overlay::Dialog(Dialog::GitPathConfig(d))) = &mut view.overlay
                    && d.probe_seq == seq
                    && d.path_input.entity_id() == input_id
                {
                    d.probing = false;
                    d.probe_result = Some(result);
                    d.error = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn browse_git_path(&mut self, pick_file: bool, cx: &mut Context<Self>) {
        if self.path_prompt_open {
            return;
        }
        self.path_prompt_open = true;
        self.suppress_activation_reload(Duration::from_secs(2));
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: pick_file,
            directories: !pick_file,
            multiple: false,
            prompt: Some(
                if pick_file {
                    tr!(SETTINGS_SELECT_GIT_EXECUTABLE)
                } else {
                    tr!(SETTINGS_SELECT_GIT_INSTALLATION_DIRECTORY)
                }
                .into(),
            ),
        });
        cx.spawn(async move |view, cx| {
            let result = prompt.await;
            let _ = view.update(cx, |view, cx| {
                view.path_prompt_open = false;
                view.suppress_activation_reload(Duration::from_millis(1500));
                if let Ok(Ok(Some(paths))) = result
                    && let Some(picked) = paths.into_iter().next()
                    && let Some(Overlay::Dialog(Dialog::GitPathConfig(d))) = &mut view.overlay
                {
                    let text = picked.to_string_lossy().into_owned();
                    d.path_input
                        .update(cx, |field, cx| field.set_text(text, cx));
                    view.schedule_git_path_dialog_probe(0, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn git_path_config_dialog(
        &self,
        dialog: &GitPathConfigDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let wsl_distro = dialog
            .repo
            .as_ref()
            .and_then(|(_, _, root)| githalo::wsl::parse_wsl_path(root))
            .map(|w| w.distro);
        let (title, subtitle) = match &dialog.repo {
            Some((_, name, root)) => (
                tr_format!(SettingsConfigureGitVersion, name),
                githalo::platform::display_path(root)
                    .to_string_lossy()
                    .into_owned(),
            ),
            None => (
                tr!(SETTINGS_CONFIGURE_DEFAULT_GIT_PATH).to_owned(),
                tr!(SETTINGS_APPLIES_ALL_REPOSITORIES_WITHOUT_PER_PROJECT_OVERRIDE).to_owned(),
            ),
        };

        let inheritance_hint = dialog.repo.as_ref().and_then(|(_, _, root)| {
            let direct = self.lookup_repo_git_override(root);
            if direct.is_some() {
                return None;
            }
            match effective_override_for(root) {
                Some(eff) if eff.inherited => Some(tr_format!(
                    SettingsInheritingParentOverride,
                    matched_repo_root = eff.matched_repo_root,
                    configured_git_path = eff.configured_git_path
                )),
                _ if wsl_distro.is_some() => {
                    let distro = wsl_distro.as_deref().unwrap_or("WSL2");
                    Some(tr_format!(
                        SettingsWsl2RepositoryEmptyAutomaticallyUsesDistribution,
                        distro
                    ))
                }
                _ => Some(if !self.git_path.trim().is_empty() {
                    tr_format!(SettingsFollowingGlobalGit, git_path = self.git_path)
                } else {
                    tr!(SETTINGS_FOLLOWING_GLOBAL_DEFAULT_GIT_SYSTEM_PATH).to_owned()
                }),
            }
        });

        let probe_banner = if dialog.probing {
            div()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(6.))
                .bg(rgb(theme().sidebar_bg))
                .border_1()
                .border_color(rgb(theme().border))
                .text_size(px(11.5))
                .text_color(rgb(theme().muted))
                .child(tr!(SETTINGS_PROBING_GIT_EXECUTABLE_ACTION))
        } else if let Some(result) = &dialog.probe_result {
            match result {
                Ok(info) => div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .bg(rgb(theme().brand_bg))
                    .border_1()
                    .border_color(rgb(theme().brand_border))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme().brand_text))
                            .child(if info.is_system_default {
                                if let Some(distro) = wsl_distro.as_deref() {
                                    tr_format!(
                                        SettingsWsl2Default,
                                        distro,
                                        version_line = info.version_line
                                    )
                                } else {
                                    tr_format!(
                                        SettingsSystemDefault,
                                        version_line = info.version_line
                                    )
                                }
                            } else {
                                info.version_line.clone()
                            }),
                    )
                    .child({
                        let path = SharedString::from(
                            githalo::platform::display_path(&info.executable)
                                .to_string_lossy()
                                .into_owned(),
                        );
                        elide(path.clone())
                            .id("detected-git-path")
                            .text_ellipsis_middle()
                            .tooltip(shared_tooltip(path))
                            .font_family(mono_font())
                            .text_size(px(10.5))
                            .text_color(rgb(theme().muted))
                    }),
                Err(err) => div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .bg(rgb(theme().danger_bg))
                    .border_1()
                    .border_color(rgb(theme().danger_border))
                    .text_size(px(11.5))
                    .text_color(rgb(theme().error))
                    .child(err.clone()),
            }
        } else {
            div()
        };

        let return_to_settings = dialog.return_to_settings;
        let has_initial_override = match &dialog.repo {
            Some((_, _, root)) => self.lookup_repo_git_override(root).is_some(),
            None => !self.git_path.trim().is_empty(),
        };

        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(
                cx.listener(|view, _: &Confirm, window, cx| {
                    view.submit_git_path_config(window, cx)
                }),
            )
            .child(dialog_heading(title))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme().subtle))
                    .child(subtitle),
            )
            .when_some(inheritance_hint, |col, hint| {
                col.child(
                    div()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(6.))
                        .bg(rgb(theme().sidebar_bg))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .text_size(px(11.5))
                        .text_color(rgb(theme().muted))
                        .child(hint),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr!(SETTINGS_GIT_DIRECTORY_OR_EXECUTABLE_PATH)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                text_button(
                                    "git-path-browse-dir",
                                    tr!(SETTINGS_FOLDER_ACTION),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.browse_git_path(false, cx);
                                    },
                                )),
                            )
                            .child(
                                text_button(
                                    "git-path-browse-file",
                                    tr!(SETTINGS_FILE_ACTION),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.browse_git_path(true, cx);
                                    },
                                )),
                            ),
                    ),
            )
            .child(dialog.path_input.clone())
            .child(probe_banner)
            .children(
                dialog
                    .error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(
                div()
                    .pt(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(div().when(has_initial_override, |wrap| {
                        wrap.child(
                            text_button(
                                "git-path-reset-default",
                                if dialog.repo.is_some() {
                                    if wsl_distro.is_some() {
                                        tr!(SETTINGS_USE_WSL2_DEFAULT)
                                    } else {
                                        tr!(SETTINGS_USE_GLOBAL_DEFAULT)
                                    }
                                } else {
                                    tr!(SETTINGS_USE_SYSTEM_PATH)
                                },
                                false,
                            )
                            .on_click(cx.listener(
                                |view, _, window, cx| view.reset_git_path_dialog(window, cx),
                            )),
                        )
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                text_button("cancel-git-path", tr!(COMMON_CANCEL), false).on_click(
                                    cx.listener(move |view, _, window, cx| {
                                        if return_to_settings {
                                            view.open_settings_dialog(window, cx);
                                        } else {
                                            view.close_overlay(window, cx);
                                        }
                                    }),
                                ),
                            )
                            .child(
                                text_button("save-git-path", tr!(COMMON_SAVE), true).on_click(
                                    cx.listener(|view, _, window, cx| {
                                        view.submit_git_path_config(window, cx);
                                    }),
                                ),
                            ),
                    ),
            )
    }

    fn reset_git_path_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GitPathConfig(dialog))) = &self.overlay else {
            return;
        };
        let repo = dialog.repo.clone();
        let return_to_settings = dialog.return_to_settings;
        match repo {
            Some((_, _, root)) => self.remove_repo_git_override(&root, cx),
            None => self.clear_global_git_path(cx),
        }
        if return_to_settings {
            self.open_settings_dialog(window, cx);
        } else {
            self.close_overlay(window, cx);
        }
    }

    fn submit_git_path_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GitPathConfig(dialog))) = &self.overlay else {
            return;
        };
        let input = dialog.path_input.read(cx);
        if input.is_composing() {
            return;
        }
        let raw = input.text().trim().to_owned();
        let repo = dialog.repo.clone();
        let return_to_settings = dialog.return_to_settings;
        if !raw.is_empty() {
            let error = match &dialog.probe_result {
                Some(Ok(_)) => None,
                Some(Err(error)) => Some(error.clone()),
                None => Some(tr!(SETTINGS_WAIT_GIT_VERSION_CHECK_FINISH).into()),
            };
            if let Some(error) = error {
                if let Some(Overlay::Dialog(Dialog::GitPathConfig(d))) = &mut self.overlay {
                    d.error = Some(error.into());
                    cx.notify();
                }
                return;
            }
        }

        let notice = match repo {
            Some((_, name, root)) => {
                self.remove_repo_git_override_keys(&root);
                if raw.is_empty() {
                    tr_format!(SettingsClearedCustomGitPath, name)
                } else {
                    self.repo_git_paths
                        .insert(root.to_string_lossy().into_owned(), raw);
                    tr_format!(SettingsUpdatedGitPath, name)
                }
            }
            None => {
                self.git_path = raw.clone();
                if raw.is_empty() {
                    tr!(SETTINGS_RESTORED_DEFAULT_GIT_SYSTEM_PATH).to_owned()
                } else {
                    tr!(SETTINGS_UPDATED_DEFAULT_GIT_PATH).to_owned()
                }
            }
        };
        self.apply_and_save_git_paths(notice, cx);
        if return_to_settings {
            self.open_settings_dialog(window, cx);
        } else {
            self.close_overlay(window, cx);
        }
    }

    pub(super) fn lookup_repo_proxy_override(
        &self,
        root: &Path,
    ) -> Option<(String, RepoProxyRule)> {
        let direct = root.to_string_lossy();
        if let Some(val) = self.repo_proxies.get(direct.as_ref()) {
            return Some((direct.into_owned(), val.clone()));
        }
        let eff = effective_proxy_for(Some(root));
        if let EffectiveProxySource::RepositoryExplicit { matched_repo_root } = eff.source {
            let val = self.repo_proxies.get(&matched_repo_root)?;
            return Some((matched_repo_root, val.clone()));
        }
        None
    }

    fn remove_repo_proxy_override_keys(&mut self, root: &Path) -> bool {
        let mut removed = self
            .repo_proxies
            .remove(root.to_string_lossy().as_ref())
            .is_some();
        for key in explicit_proxy_override_roots(root) {
            removed |= self.repo_proxies.remove(&key).is_some();
        }
        removed
    }

    fn current_proxy_settings(&self) -> ProxySettings {
        ProxySettings {
            global_mode: self.proxy_mode,
            global_url: self.proxy_url.clone(),
            global_no_proxy: self.proxy_no_proxy.clone(),
            apply_to_updates: self.proxy_apply_to_updates,
            repo_proxies: self.repo_proxies.clone(),
        }
    }

    pub(super) fn sync_cloned_proxy_override(&mut self, cx: &mut Context<Self>) {
        let Some((root, rule)) = self.workspace.repo_ops.pending_cloned_proxy_save.take() else {
            return;
        };
        self.remove_repo_proxy_override_keys(&root);
        let root_key = root.to_string_lossy().into_owned();
        let summary = rule.display_value();
        self.repo_proxies.insert(root_key, rule);
        let notice = tr_format!(SettingsSavedRepositoryProxyOverrideClonedRepo, summary);
        self.apply_and_save_proxy_settings(notice, cx);
    }

    fn apply_and_save_proxy_settings(&mut self, notice: String, cx: &mut Context<Self>) {
        self.repo_proxy_roots = self.repo_proxies.keys().cloned().collect();
        let settings = self.current_proxy_settings();
        let update = begin_settings_update();
        let (saved_tx, saved_rx) = async_channel::bounded(1);
        self.save_preferences_with_completion(Some(saved_tx));
        self.notice = Some(tr!(SETTINGS_APPLYING_PROXY_SETTINGS_ACTION).to_owned());
        self.apply_proxy_settings_in_background(update, settings, Some((notice, saved_rx)), cx);
    }

    pub(super) fn apply_proxy_settings_in_background(
        &mut self,
        update: ProxySettingsUpdate<'static>,
        settings: ProxySettings,
        save: Option<(String, async_channel::Receiver<Result<(), String>>)>,
        cx: &mut Context<Self>,
    ) {
        self.proxy_settings_applying = true;
        self.proxy_settings_generation = self.proxy_settings_generation.wrapping_add(1);
        let generation = self.proxy_settings_generation;
        let build = cx
            .background_executor()
            .spawn(async move { update.apply(compile_proxy_settings(&settings)) });
        cx.spawn(async move |view, cx| {
            if !build.await {
                return;
            }
            let current = view.update(cx, |view, cx| {
                if view.proxy_settings_generation != generation {
                    return false;
                }
                view.proxy_settings_applying = false;
                cx.notify();
                true
            });
            if !current.unwrap_or(false) {
                return;
            }
            let Some((notice, saved_rx)) = save else {
                return;
            };
            let saved = saved_rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(tr!(SETTINGS_PREFERENCES_WRITER_UNAVAILABLE).to_owned()));
            let _ = view.update(cx, |view, cx| {
                if view.proxy_settings_generation == generation {
                    view.notice = Some(match saved {
                        Ok(()) => notice,
                        Err(error) => format!(
                            "{} ({error})",
                            tr!(SETTINGS_PROXY_SETTINGS_APPLIED_SESSION_SAVING_FAILED)
                        ),
                    });
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn remove_repo_proxy_override(&mut self, root: &Path, cx: &mut Context<Self>) {
        if self.remove_repo_proxy_override_keys(root) {
            self.apply_and_save_proxy_settings(
                tr!(SETTINGS_REMOVED_REPOSITORY_PROXY_OVERRIDE_RESTORED_INHERITANCE).to_owned(),
                cx,
            );
        }
    }

    pub(super) fn clear_global_proxy(&mut self, cx: &mut Context<Self>) {
        if self.proxy_mode != GlobalProxyMode::System
            || !self.proxy_url.is_empty()
            || !self.proxy_no_proxy.is_empty()
        {
            self.proxy_mode = GlobalProxyMode::System;
            self.proxy_url.clear();
            self.proxy_no_proxy.clear();
            self.apply_and_save_proxy_settings(
                tr!(SETTINGS_RESTORED_SYSTEM_GIT_DEFAULT_PROXY_BEHAVIOR).to_owned(),
                cx,
            );
        }
    }

    fn toggle_proxy_apply_to_updates(&mut self, cx: &mut Context<Self>) {
        self.proxy_apply_to_updates = !self.proxy_apply_to_updates;
        let notice = if self.proxy_apply_to_updates {
            tr!(SETTINGS_ENABLED_GLOBAL_PROXY_POLICY_SOFTWARE_UPDATES).to_owned()
        } else {
            tr!(SETTINGS_DISABLED_CUSTOM_PROXY_SOFTWARE_UPDATES_USING_SYSTEM_DETECTION).to_owned()
        };
        self.apply_and_save_proxy_settings(notice, cx);
    }

    pub(super) fn open_proxy_dialog(
        &mut self,
        repo: Option<(Option<WorktreeId>, String, PathBuf)>,
        return_to_settings: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (initial_mode, initial_url, initial_no_proxy) = match &repo {
            Some((_, _, root)) => match self.lookup_repo_proxy_override(root) {
                Some((_, RepoProxyRule::Direct)) => {
                    (ProxyDialogMode::Direct, String::new(), String::new())
                }
                Some((_, RepoProxyRule::Custom(url))) => {
                    (ProxyDialogMode::Custom, url, String::new())
                }
                None => (ProxyDialogMode::Default, String::new(), String::new()),
            },
            None => (
                match self.proxy_mode {
                    GlobalProxyMode::System => ProxyDialogMode::Default,
                    GlobalProxyMode::Direct => ProxyDialogMode::Direct,
                    GlobalProxyMode::Custom => ProxyDialogMode::Custom,
                },
                self.proxy_url.clone(),
                self.proxy_no_proxy.clone(),
            ),
        };

        let url_input = cx
            .new(|cx| TextField::new(msg::SETTINGS_HTTP_127_0_0_1_7890_OR, initial_url, false, cx));
        let no_proxy_input = cx.new(|cx| {
            TextField::new(
                msg::SETTINGS_OPTIONAL_LOCALHOST_127_0_0_1_CORP_LOCAL,
                initial_no_proxy,
                false,
                cx,
            )
        });

        cx.subscribe(&url_input, |view, _, _: &text_field::Changed, cx| {
            view.invalidate_proxy_dialog_probe(cx);
        })
        .detach();
        cx.subscribe(&no_proxy_input, |view, _, _: &text_field::Changed, cx| {
            view.invalidate_proxy_dialog_probe(cx);
        })
        .detach();

        let inspect_target = repo.as_ref().map(|(_, _, root)| root.clone());
        let inspecting = inspect_target.is_some();
        self.proxy_inspect_seq = self.proxy_inspect_seq.wrapping_add(1);
        let seq = self.proxy_inspect_seq;

        self.open_confirmation(
            Dialog::ProxyConfig(ProxyConfigDialog {
                repo,
                return_to_settings,
                mode: initial_mode,
                url_input: url_input.clone(),
                no_proxy_input,
                probe_cancel: None,
                probe_result: None,
                inspecting,
                inspection: None,
                error: None,
            }),
            window,
            cx,
        );

        if let Some(root) = inspect_target {
            let (tx, rx) = async_channel::bounded(1);
            let _ = std::thread::Builder::new()
                .name("githalo-proxy-inspect".into())
                .spawn(move || {
                    let _ = tx.send_blocking(inspect_repo_proxy(&root));
                });
            cx.spawn(async move |view, cx| {
                let Ok(inspection) = rx.recv().await else {
                    return;
                };
                let _ = view.update(cx, |view, cx| {
                    if view.proxy_inspect_seq == seq
                        && let Some(Overlay::Dialog(Dialog::ProxyConfig(d))) = &mut view.overlay
                    {
                        d.inspecting = false;
                        d.inspection = Some(inspection);
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        if initial_mode == ProxyDialogMode::Custom {
            url_input.focus_handle(cx).focus(window, cx);
        }
    }

    fn invalidate_proxy_dialog_probe(&mut self, cx: &mut Context<Self>) {
        if let Some(Overlay::Dialog(Dialog::ProxyConfig(d))) = &mut self.overlay {
            d.cancel_probe();
            d.probe_result = None;
            d.error = None;
            cx.notify();
        }
    }

    fn test_proxy_dialog_connectivity(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::ProxyConfig(dialog))) = &mut self.overlay else {
            return;
        };
        if dialog.probe_cancel.is_some()
            || dialog.inspecting
            || (self.proxy_settings_applying && dialog.mode == ProxyDialogMode::Default)
        {
            return;
        }
        let is_repo = dialog.repo.is_some();
        let mode = dialog.mode;
        let raw_url = dialog.url_input.read(cx).text().to_owned();
        let raw_no_proxy = dialog.no_proxy_input.read(cx).text().to_owned();

        let policy = match mode {
            ProxyDialogMode::Default => match &dialog.repo {
                Some((_, _, root)) => inherited_proxy_for(root).policy,
                None => EffectiveProxyPolicy::SystemDefault,
            },
            ProxyDialogMode::Direct => EffectiveProxyPolicy::Direct,
            ProxyDialogMode::Custom => match validate_proxy_url(&raw_url) {
                Ok(url) => {
                    let no_proxy = if is_repo {
                        None
                    } else {
                        match validate_no_proxy(&raw_no_proxy) {
                            Ok(cleaned) if !cleaned.is_empty() => Some(cleaned),
                            Ok(_) => None,
                            Err(err) => {
                                dialog.error = Some(err.into());
                                cx.notify();
                                return;
                            }
                        }
                    };
                    EffectiveProxyPolicy::Custom { url, no_proxy }
                }
                Err(err) => {
                    dialog.error = Some(err.into());
                    cx.notify();
                    return;
                }
            },
        };

        let repo_root = dialog.repo.as_ref().map(|(_, _, root)| root.clone());
        let sample_http_remote = dialog
            .inspection
            .as_ref()
            .and_then(|insp| insp.sample_http_remote.as_ref())
            .map(|(name, _)| name.clone());

        let probe_cancel = Arc::new(AtomicBool::new(false));
        dialog.probe_cancel = Some(probe_cancel.clone());
        dialog.probe_result = None;
        dialog.error = None;
        cx.notify();

        let (tx, rx) = async_channel::bounded(1);
        let worker_cancel = probe_cancel.clone();
        let _ = std::thread::Builder::new()
            .name("githalo-proxy-probe".into())
            .spawn(move || {
                let _ = tx.send_blocking(probe_proxy_connectivity_cancellable(
                    &policy,
                    repo_root.as_deref(),
                    sample_http_remote.as_deref(),
                    &worker_cancel,
                ));
            });

        cx.spawn(async move |view, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(tr!(SETTINGS_PROXY_CONNECTIVITY_PROBE_INTERRUPTED).into()));
            let _ = view.update(cx, |view, cx| {
                if let Some(Overlay::Dialog(Dialog::ProxyConfig(d))) = &mut view.overlay
                    && d.probe_cancel
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, &probe_cancel))
                {
                    d.probe_cancel = None;
                    d.probe_result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn proxy_config_dialog(
        &self,
        dialog: &ProxyConfigDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_repo = dialog.repo.is_some();
        let wsl_distro = dialog
            .repo
            .as_ref()
            .and_then(|(_, _, root)| githalo::wsl::parse_wsl_path(root))
            .map(|w| w.distro);

        let (title, subtitle) = match &dialog.repo {
            Some((_, name, root)) => (
                tr_format!(SettingsConfigureRepositoryProxy, name),
                githalo::platform::display_path(root)
                    .to_string_lossy()
                    .into_owned(),
            ),
            None => (
                tr!(SETTINGS_CONFIGURE_DEFAULT_NETWORK_PROXY).to_owned(),
                tr!(SETTINGS_APPLIES_ALL_REPOSITORIES_WITHOUT_PER_REPO_OVERRIDE).to_owned(),
            ),
        };

        let inheritance_hint = dialog
            .repo
            .as_ref()
            .filter(|_| dialog.mode == ProxyDialogMode::Default)
            .map(|(_, _, root)| {
                if self.proxy_settings_applying {
                    tr!(SETTINGS_APPLYING_PROXY_SETTINGS_ACTION).to_owned()
                } else {
                    proxy_source_summary(inherited_proxy_for(root))
                }
            });

        let mode_options = if is_repo {
            [
                (ProxyDialogMode::Default, tr!(SETTINGS_INHERIT_PROXY)),
                (ProxyDialogMode::Direct, tr!(COMMON_DIRECT)),
                (ProxyDialogMode::Custom, tr!(COMMON_CUSTOM_PROXY)),
            ]
        } else {
            [
                (ProxyDialogMode::Default, tr!(COMMON_SYSTEM_DEFAULT)),
                (ProxyDialogMode::Direct, tr!(COMMON_DIRECT)),
                (ProxyDialogMode::Custom, tr!(COMMON_CUSTOM_PROXY)),
            ]
        };

        let raw_url_text = dialog.url_input.read(cx).text().to_owned();
        let has_credentials =
            dialog.mode == ProxyDialogMode::Custom && proxy_url_has_credentials(&raw_url_text);

        let local_git_proxy_note = dialog
            .inspection
            .as_ref()
            .and_then(|insp| insp.local_git_http_proxy.as_ref())
            .map(|local_proxy| {
                tr_format!(SettingsLocalGitConfigDefinesHttpProxySelecting, local_proxy)
            });

        let ssh_only_note = dialog
            .inspection
            .as_ref()
            .filter(|insp| insp.ssh_only_remotes)
            .map(|_| tr!(SETTINGS_REPOSITORY_CURRENTLY_USES_SSH_REMOTES_ONLY_HTTP).to_owned());

        let wsl_nat_note = wsl_distro
            .as_deref()
            .map(|distro| tr_format!(SettingsWsl2TipNatNetworkingMode1270, distro));

        let tests_remote = dialog
            .inspection
            .as_ref()
            .is_some_and(|insp| insp.sample_http_remote.is_some());
        let can_test = dialog.mode == ProxyDialogMode::Custom || tests_remote;

        let probing = dialog.probe_cancel.is_some();
        let probe_banner = if probing {
            Some(proxy_info_banner(
                if tests_remote {
                    tr!(SETTINGS_CONNECTING_GIT_REMOTE_ACTION)
                } else {
                    tr!(SETTINGS_TESTING_PROXY_PORT_ACTION)
                }
                .to_owned(),
                None,
                theme().sidebar_bg,
                theme().border,
                theme().muted,
            ))
        } else {
            dialog.probe_result.as_ref().map(|result| match result {
                Ok(info) => proxy_info_banner(
                    info.summary.clone(),
                    info.detail.clone(),
                    theme().brand_bg,
                    theme().brand_border,
                    theme().brand_text,
                ),
                Err(err) => proxy_info_banner(
                    err.clone(),
                    None,
                    theme().danger_bg,
                    theme().danger_border,
                    theme().error,
                ),
            })
        };

        let has_initial_override = match &dialog.repo {
            Some((_, _, root)) => self.lookup_repo_proxy_override(root).is_some(),
            None => self.proxy_mode != GlobalProxyMode::System,
        };
        let return_to_settings = dialog.return_to_settings;

        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(
                cx.listener(|view, _: &Confirm, window, cx| view.submit_proxy_config(window, cx)),
            )
            .child(dialog_heading(title))
            .child(
                elide(subtitle)
                    .text_size(px(11.5))
                    .text_color(rgb(theme().subtle)),
            )
            .when_some(inheritance_hint, |col, hint| {
                col.child(proxy_info_banner(
                    hint,
                    None,
                    theme().sidebar_bg,
                    theme().border,
                    theme().muted,
                ))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr!(SETTINGS_PROXY_POLICY)),
                    )
                    .child(
                        div()
                            .p(px(3.))
                            .rounded(px(7.))
                            .bg(rgb(theme().sidebar_bg))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .flex()
                            .items_center()
                            .gap(px(3.))
                            .children(mode_options.into_iter().enumerate().map(
                                |(idx, (mode, label))| {
                                    let active = dialog.mode == mode;
                                    segmented_option_tab(("proxy-dialog-mode", idx), label, active)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            if let Some(Overlay::Dialog(Dialog::ProxyConfig(d))) =
                                                &mut view.overlay
                                            {
                                                d.mode = mode;
                                                d.cancel_probe();
                                                d.probe_result = None;
                                                d.error = None;
                                                if mode == ProxyDialogMode::Custom {
                                                    d.url_input.focus_handle(cx).focus(window, cx);
                                                }
                                                cx.notify();
                                            }
                                        }))
                                },
                            )),
                    ),
            )
            .when(dialog.mode == ProxyDialogMode::Default, |col| {
                col.child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(rgb(theme().subtle))
                        .child(if is_repo {
                            tr!(SETTINGS_FOLLOWS_GLOBAL_PROXY_SETTINGS_OR_PARENT_REPOSITORY_INHERITANCE)
                        } else {
                            tr!(SETTINGS_PROXY_SYSTEM_DESCRIPTION)
                        }),
                )
            })
            .when(dialog.mode == ProxyDialogMode::Direct, |col| {
                col.child(proxy_info_banner(
                    tr!(SETTINGS_DIRECT_MODE_BYPASSES_SYSTEM_PROXY_VARIABLES_GLOBAL)
                    .to_owned(),
                    None,
                    theme().accent_bg,
                    theme().accent_border,
                    theme().link,
                ))
            })
            .when(dialog.mode == ProxyDialogMode::Custom, |col| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(tr!(SETTINGS_PROXY_SERVER_URL)),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(rgb(theme().subtle))
                                        .child("http:// · https:// · socks5:// · socks5h://"),
                                ),
                        )
                        .child(dialog.url_input.clone()),
                )
                .when(!is_repo, |inner| {
                    inner.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(tr!(SETTINGS_BYPASS_PROXY_HOSTS_NO_PROXY)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(rgb(theme().subtle))
                                            .child(tr!(SETTINGS_COMMA_SEPARATED)),
                                    ),
                            )
                            .child(dialog.no_proxy_input.clone()),
                    )
                })
                .when(has_credentials, |inner| {
                    inner.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(theme().warning))
                            .child(tr!(SETTINGS_PROXY_CREDENTIALS_ARE_STORED_PLAIN_TEXT_LOCAL)),
                    )
                })
            })
            .when_some(local_git_proxy_note, |col, note| {
                col.child(proxy_info_banner(
                    note,
                    None,
                    theme().sidebar_bg,
                    theme().border,
                    theme().muted,
                ))
            })
            .when_some(ssh_only_note, |col, note| {
                col.child(proxy_info_banner(
                    note,
                    None,
                    theme().warn_bg,
                    theme().warn_border,
                    theme().warning,
                ))
            })
            .when_some(wsl_nat_note, |col, note| {
                col.child(
                    div()
                        .text_size(px(10.5))
                        .line_height(px(15.))
                        .text_color(rgb(theme().subtle))
                        .child(note),
                )
            })
            .when_some(probe_banner, |col, banner| col.child(banner))
            .children(
                dialog
                    .error
                    .clone()
                    .map(|error| div().text_size(px(11.5)).text_color(rgb(theme().error)).child(error)),
            )
            .child(
                div()
                    .pt(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .when(can_test, |row| {
                                let test_enabled = !probing && !dialog.inspecting
                                    && !(self.proxy_settings_applying && dialog.mode == ProxyDialogMode::Default);
                                row.child(
                                    command_button(
                                        "proxy-dialog-test",
                                        if probing {
                                            tr!(SETTINGS_TESTING_ACTION)
                                        } else if tests_remote {
                                            tr!(SETTINGS_TEST_GIT_REMOTE)
                                        } else {
                                            tr!(SETTINGS_TEST_PROXY_PORT)
                                        },
                                        false,
                                        test_enabled,
                                    )
                                    .when(test_enabled, |btn| {
                                        btn.on_click(cx.listener(|view, _, _, cx| {
                                            view.test_proxy_dialog_connectivity(cx);
                                        }))
                                    }),
                                )
                            })
                            .when(has_initial_override, |row| {
                                row.child(
                                    text_button(
                                        "proxy-dialog-reset",
                                        if is_repo {
                                            tr!(SETTINGS_RESTORE_INHERITANCE)
                                        } else {
                                            tr!(SETTINGS_USE_SYSTEM)
                                        },
                                        false,
                                    )
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.reset_proxy_dialog(window, cx);
                                    })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                text_button("cancel-proxy-config", tr!(COMMON_CANCEL), false)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        if return_to_settings {
                                            view.open_settings_dialog(window, cx);
                                        } else {
                                            view.close_overlay(window, cx);
                                        }
                                    })),
                            )
                            .child(
                                text_button("save-proxy-config", tr!(COMMON_SAVE), true)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.submit_proxy_config(window, cx);
                                    })),
                            ),
                    ),
            )
    }

    fn reset_proxy_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::ProxyConfig(dialog))) = &self.overlay else {
            return;
        };
        let repo = dialog.repo.clone();
        let return_to_settings = dialog.return_to_settings;
        match repo {
            Some((_, _, root)) => self.remove_repo_proxy_override(&root, cx),
            None => self.clear_global_proxy(cx),
        }
        if return_to_settings {
            self.open_settings_dialog(window, cx);
        } else {
            self.close_overlay(window, cx);
        }
    }

    fn submit_proxy_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::ProxyConfig(dialog))) = &self.overlay else {
            return;
        };
        if dialog.url_input.read(cx).is_composing() || dialog.no_proxy_input.read(cx).is_composing()
        {
            return;
        }
        let repo = dialog.repo.clone();
        let return_to_settings = dialog.return_to_settings;
        let mode = dialog.mode;
        let raw_url = dialog.url_input.read(cx).text().to_owned();
        let raw_no_proxy = dialog.no_proxy_input.read(cx).text().to_owned();

        let notice = match repo {
            Some((_, name, root)) => {
                let rule = match mode {
                    ProxyDialogMode::Default => None,
                    ProxyDialogMode::Direct => Some(RepoProxyRule::Direct),
                    ProxyDialogMode::Custom => match validate_proxy_url(&raw_url) {
                        Ok(normalized) => Some(RepoProxyRule::Custom(normalized)),
                        Err(err) => {
                            if let Some(Overlay::Dialog(Dialog::ProxyConfig(d))) = &mut self.overlay
                            {
                                d.error = Some(err.into());
                                cx.notify();
                            }
                            return;
                        }
                    },
                };
                self.remove_repo_proxy_override_keys(&root);
                match rule {
                    None => {
                        tr_format!(SettingsClearedProxyOverride, name)
                    }
                    Some(rule) => {
                        let summary = rule.display_value();
                        self.repo_proxies
                            .insert(root.to_string_lossy().into_owned(), rule);
                        tr_format!(SettingsUpdatedProxy, name, summary)
                    }
                }
            }
            None => {
                let (next_mode, next_url, next_no_proxy) = match mode {
                    ProxyDialogMode::Default => {
                        (GlobalProxyMode::System, String::new(), String::new())
                    }
                    ProxyDialogMode::Direct => {
                        (GlobalProxyMode::Direct, String::new(), String::new())
                    }
                    ProxyDialogMode::Custom => {
                        let normalized_url = match validate_proxy_url(&raw_url) {
                            Ok(u) => u,
                            Err(err) => {
                                if let Some(Overlay::Dialog(Dialog::ProxyConfig(d))) =
                                    &mut self.overlay
                                {
                                    d.error = Some(err.into());
                                    cx.notify();
                                }
                                return;
                            }
                        };
                        let normalized_no_proxy = match validate_no_proxy(&raw_no_proxy) {
                            Ok(v) => v,
                            Err(err) => {
                                if let Some(Overlay::Dialog(Dialog::ProxyConfig(d))) =
                                    &mut self.overlay
                                {
                                    d.error = Some(err.into());
                                    cx.notify();
                                }
                                return;
                            }
                        };
                        (GlobalProxyMode::Custom, normalized_url, normalized_no_proxy)
                    }
                };
                self.proxy_mode = next_mode;
                self.proxy_url = next_url;
                self.proxy_no_proxy = next_no_proxy;
                match self.proxy_mode {
                    GlobalProxyMode::System => {
                        tr!(SETTINGS_RESTORED_SYSTEM_GIT_DEFAULT_PROXY_BEHAVIOR).to_owned()
                    }
                    GlobalProxyMode::Direct => {
                        tr!(SETTINGS_GLOBAL_PROXY_POLICY_SET_DIRECT).to_owned()
                    }
                    GlobalProxyMode::Custom => {
                        let safe = redact_proxy_url(&self.proxy_url);
                        tr_format!(SettingsUpdatedGlobalProxy, safe)
                    }
                }
            }
        };

        self.apply_and_save_proxy_settings(notice, cx);
        if return_to_settings {
            self.open_settings_dialog(window, cx);
        } else {
            self.close_overlay(window, cx);
        }
    }

    pub(super) fn settings_dialog(&self, cx: &mut Context<Self>) -> Div {
        let active_section = self.settings_section;
        let proxy_applying =
            active_section == SettingsSection::NetworkProxy && self.proxy_settings_applying;
        let mirror_pending = active_section == SettingsSection::Updates
            && self.editing_mirror
            && (self.update_download_source != UpdateDownloadSource::Custom
                || self.update_mirror_input.read(cx).text() != self.update_mirror_url);
        let nav_items = [
            (
                SettingsSection::Appearance,
                Icon::Eye,
                tr!(SETTINGS_APPEARANCE_LANGUAGE),
            ),
            (
                SettingsSection::CodeAndDiff,
                Icon::Compare,
                tr!(SETTINGS_CODE_DIFF),
            ),
            (SettingsSection::General, Icon::Branch, tr!(SETTINGS_GIT)),
            (
                SettingsSection::NetworkProxy,
                Icon::Globe,
                tr!(SETTINGS_NETWORK_PROXY),
            ),
            (
                SettingsSection::Workspace,
                Icon::PanelLeft,
                tr!(SETTINGS_WORKSPACE),
            ),
            (
                SettingsSection::Updates,
                Icon::Download,
                tr!(SETTINGS_UPDATES),
            ),
            (
                SettingsSection::Shortcuts,
                Icon::Target,
                tr!(SETTINGS_SHORTCUTS),
            ),
        ];

        let (page_title, page_subtitle) = match active_section {
            SettingsSection::Appearance => (
                tr!(SETTINGS_APPEARANCE_LANGUAGE),
                tr!(SETTINGS_CHOOSE_THEME_INTERFACE_SCALE_DISPLAY_LANGUAGE),
            ),
            SettingsSection::CodeAndDiff => (
                tr!(SETTINGS_CODE_DIFF),
                tr!(SETTINGS_CONFIGURE_CODE_TYPOGRAPHY_TAB_WIDTH_DIFF_BEHAVIOR),
            ),
            SettingsSection::General => (
                tr!(SETTINGS_GIT_SETTINGS),
                tr!(SETTINGS_CONFIGURE_PULL_STRATEGY_AUTO_FETCH_DEFAULT_REPOSITORY),
            ),
            SettingsSection::NetworkProxy => (
                tr!(SETTINGS_NETWORK_PROXY),
                tr!(SETTINGS_MANAGE_HTTP_HTTPS_SOCKS5_PROXIES),
            ),
            SettingsSection::Updates => (
                tr!(SETTINGS_SOFTWARE_UPDATES),
                tr!(SETTINGS_CURRENT_VERSION_AUTOMATIC_CHECKS),
            ),
            SettingsSection::Workspace => (tr!(SETTINGS_WORKSPACE), tr!(SETTINGS_WORKSPACE_HELP)),
            SettingsSection::Shortcuts => (
                tr!(SETTINGS_KEYBOARD_SHORTCUTS),
                tr!(SETTINGS_QUICK_REFERENCE_NAVIGATION_GIT_ACTIONS_EDITOR_SHORTCUTS),
            ),
        };

        let query = self.settings_filter.read(cx).text().trim().to_lowercase();
        let visible: Vec<_> = nav_items
            .into_iter()
            .enumerate()
            .filter(|(_, (section, _, label))| section.matches(label, &query))
            .collect();
        let first = visible.first().map(|(_, item)| item.0);
        let left_rail = div()
            .w(px(199.))
            .flex_shrink_0()
            .h_full()
            .rounded_l(px(11.))
            .bg(rgb(theme().sidebar_bg))
            .border_r_1()
            .border_color(rgb(theme().border))
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(15.))
                    .h(px(61.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(app_mark(34.))
                    .child(
                        elide(tr!(SETTINGS_PREFERENCES))
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD),
                    ),
            )
            .child(
                div()
                    .mx(px(12.))
                    .mb(px(10.))
                    .flex_shrink_0()
                    .child(self.settings_filter.clone()),
            )
            .child(
                div()
                    .id("settings-section-list")
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex_1()
                    .px(px(10.))
                    .py(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .when(first.is_none(), |col| {
                        col.child(
                            div()
                                .p(px(8.))
                                .text_color(rgb(theme().muted))
                                .child(tr!(SETTINGS_NO_RESULTS)),
                        )
                    })
                    .children(visible.into_iter().map(|(idx, (section, ico, label))| {
                        let selected = active_section == section;
                        div()
                            .id(("settings-nav", idx))
                            .role(Role::Tab)
                            .aria_label(label)
                            .aria_selected(selected)
                            .tab_index(0)
                            .relative()
                            .h(px(36.))
                            .flex_shrink_0()
                            .px(px(10.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .bg(rgb(if selected {
                                theme().active
                            } else {
                                theme().sidebar_bg
                            }))
                            .text_size(px(13.))
                            .text_color(rgb(if selected {
                                theme().brand_text
                            } else {
                                theme().muted
                            }))
                            .when(selected, |item| item.font_weight(FontWeight::SEMIBOLD))
                            .hover(move |s| {
                                s.bg(rgb(if selected {
                                    theme().active
                                } else {
                                    theme().hover
                                }))
                                .text_color(rgb(theme().text))
                            })
                            .child(icon(
                                ico,
                                if selected {
                                    theme().brand
                                } else {
                                    theme().muted
                                },
                            ))
                            .child(elide(label))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.select_settings_section(section, window, cx);
                            }))
                    })),
            )
            .child(
                div()
                    .px(px(14.))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(rgb(theme().border))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(crate::ui::history::mono_font())
                            .text_size(px(10.5))
                            .text_color(rgb(theme().subtle))
                            .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
                    )
                    .child(
                        div()
                            .id("settings-open-about")
                            .role(Role::Button)
                            .tab_index(0)
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .text_size(px(11.))
                            .text_color(rgb(theme().muted))
                            .hover(|s| s.bg(rgb(theme().hover)).text_color(rgb(theme().text)))
                            .child(tr!(SETTINGS_ABOUT))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.open_confirmation(Dialog::About, window, cx);
                            })),
                    ),
            );

        let body_content: AnyElement = match active_section {
            SettingsSection::Appearance => self.settings_appearance_pane(cx).into_any_element(),
            SettingsSection::CodeAndDiff => self.settings_code_diff_pane(cx).into_any_element(),
            SettingsSection::General => self.settings_general_pane(cx).into_any_element(),
            SettingsSection::NetworkProxy => self.settings_proxy_pane(cx).into_any_element(),
            SettingsSection::Updates => self.settings_updates_pane(cx).into_any_element(),
            SettingsSection::Workspace => self.settings_workspace_pane(cx).into_any_element(),
            SettingsSection::Shortcuts => self.settings_shortcuts_pane(cx).into_any_element(),
        };

        let right_pane = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded_r(px(11.))
            .bg(rgb(theme().panel))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(64.))
                    .flex_shrink_0()
                    .px(px(23.))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(18.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme().text))
                                    .child(page_title),
                            )
                            .child(
                                elide(page_subtitle)
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme().subtle)),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-close-x")
                            .role(Role::Button)
                            .aria_label(tr!(SETTINGS_CLOSE_SETTINGS))
                            .tab_index(0)
                            .size(px(26.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(rgb(theme().hover)))
                            .child(icon(Icon::Close, theme().muted))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.close_overlay(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .id(("settings-scroll-body", active_section as usize))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(23.))
                    .py(px(18.))
                    .child(body_content),
            )
            .child(
                div()
                    .h(px(54.))
                    .flex_shrink_0()
                    .px(px(23.))
                    .rounded_br(px(11.))
                    .bg(rgb(theme().sidebar_bg))
                    .border_t_1()
                    .border_color(rgb(theme().border))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(div().size(px(6.)).rounded(px(999.)).bg(rgb(
                                if proxy_applying || mirror_pending {
                                    theme().warning
                                } else {
                                    theme().brand
                                },
                            )))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme().subtle))
                                    .child(if proxy_applying {
                                        tr!(SETTINGS_APPLYING_PROXY_SETTINGS_ACTION)
                                    } else if mirror_pending {
                                        tr!(SETTINGS_MIRROR_PENDING)
                                    } else {
                                        tr!(SETTINGS_CHANGES_SAVE_AUTOMATICALLY)
                                    }),
                            ),
                    )
                    .child(
                        text_button(
                            "close-settings-dialog",
                            if mirror_pending {
                                tr!(COMMON_CLOSE)
                            } else {
                                tr!(COMMON_DONE)
                            },
                            !mirror_pending,
                        )
                        .min_w(px(72.))
                        .on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    ),
            );

        div()
            .on_action(cx.listener(move |v, _: &Confirm, window, cx| {
                if !v.settings_filter.focus_handle(cx).is_focused(window)
                    || v.settings_filter.read(cx).is_composing()
                {
                    return;
                }
                if let Some(section) = first {
                    v.select_settings_section(section, window, cx);
                    v.overlay_focus.focus(window, cx);
                }
            }))
            .flex()
            .w_full()
            .h_full()
            .min_h_0()
            .child(left_rail)
            .child(right_pane)
    }

    fn settings_appearance_pane(&self, cx: &mut Context<Self>) -> Div {
        let row = |name: &'static str, hint: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .px(px(14.))
                .py(px(13.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(4.))
                        .child(elide(name).font_weight(FontWeight::MEDIUM))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .line_height(px(16.))
                                .text_color(rgb(theme().muted))
                                .child(hint),
                        ),
                )
                .child(control)
        };
        let langs = LanguagePreference::ALL
            .iter()
            .map(|&pref| (pref, pref.label()));
        let choices = || {
            div()
                .flex()
                .items_center()
                .gap(px(3.))
                .rounded(px(6.))
                .bg(rgb(theme().sidebar_bg))
                .p(px(3.))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(19.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .child(settings_section_label(tr!(SETTINGS_THEME)))
                    .child(self.theme_choices(cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .child(settings_section_label(tr!(SETTINGS_INTERFACE)))
                    .child(
                        settings_card()
                            .child(row(
                                tr!(SETTINGS_INTERFACE_SCALE),
                                tr!(SETTINGS_SCALE_HINT),
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        command_button(
                                            "settings-zoom-out",
                                            "−",
                                            false,
                                            self.ui_scale > 90,
                                        )
                                        .aria_label(tr!(SETTINGS_ZOOM_OUT))
                                        .when(
                                            self.ui_scale > 90,
                                            |b| {
                                                b.on_click(cx.listener(|v, _, w, cx| {
                                                    v.step_ui_scale(-5, w, cx)
                                                }))
                                            },
                                        ),
                                    )
                                    .child(
                                        text_button(
                                            "settings-zoom-reset",
                                            format!("{}%", self.ui_scale),
                                            false,
                                        )
                                        .aria_label(tr!(SETTINGS_RESET_100))
                                        .tooltip(tooltip(tr!(SETTINGS_RESET_100).to_owned()))
                                        .on_click(
                                            cx.listener(|v, _, w, cx| v.set_ui_scale(100, w, cx)),
                                        ),
                                    )
                                    .child(
                                        command_button(
                                            "settings-zoom-in",
                                            "+",
                                            false,
                                            self.ui_scale < 130,
                                        )
                                        .aria_label(tr!(SETTINGS_ZOOM))
                                        .when(
                                            self.ui_scale < 130,
                                            |b| {
                                                b.on_click(cx.listener(|v, _, w, cx| {
                                                    v.step_ui_scale(5, w, cx)
                                                }))
                                            },
                                        ),
                                    )
                                    .into_any_element(),
                            ))
                            .child(
                                row(
                                    tr!(SETTINGS_DISPLAY_LANGUAGE),
                                    tr!(SETTINGS_LANGUAGE_HINT),
                                    choices()
                                        .children(langs.enumerate().map(|(i, (value, label))| {
                                            text_button(("settings-lang", i), label, false)
                                                .px(px(7.))
                                                .text_size(px(12.))
                                                .when(self.language_pref == value, |b| {
                                                    b.bg(rgb(theme().active))
                                                        .border_color(rgb(theme().active_border))
                                                        .text_color(rgb(theme().brand_text))
                                                })
                                                .aria_selected(self.language_pref == value)
                                                .on_click(cx.listener(move |v, _, _, cx| {
                                                    v.set_language(value, cx)
                                                }))
                                        }))
                                        .into_any_element(),
                                )
                                .border_t_1()
                                .border_color(rgb(theme().border)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(8.))
                    .p(px(10.))
                    .bg(rgb(theme().card))
                    .child(icon(Icon::Compare, theme().muted))
                    .child(elide(tr!(SETTINGS_CODE_LINK)).flex_1())
                    .child(
                        icon_text_button(
                            "settings-code-link",
                            Icon::ChevronRight,
                            tr!(SETTINGS_CODE_DIFF),
                            false,
                            true,
                        )
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.select_settings_section(SettingsSection::CodeAndDiff, w, cx)
                        })),
                    ),
            )
    }

    fn settings_code_diff_pane(&self, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let active_font = code_font();
        let font_px = code_style::font_size_px();
        let row_h = code_style::row_height_px();
        let gutter_w = code_style::diff_gutter_num_width_px();
        let tab_spaces = usize::from(self.code_tab_size);
        let show_ws = self.diff_show_whitespace;
        let ws_rgba = gpui::rgba(t.code_whitespace_rgba);
        let trailing_rgba = gpui::rgba(t.code_trailing_ws_rgba);
        let line_height_label = match self.code_line_height {
            CodeLineHeight::Compact => tr!(SETTINGS_COMPACT_1_45),
            CodeLineHeight::Default => tr!(SETTINGS_STANDARD_1_60),
            CodeLineHeight::Relaxed => tr!(SETTINGS_RELAXED_1_75),
        };
        let font_summary = if self.code_font_family.trim().is_empty() {
            tr!(SETTINGS_SYSTEM_MONO).to_owned()
        } else {
            self.code_font_family.clone()
        };
        let typo_modified = self.code_font_size != DEFAULT_CODE_FONT_SIZE
            || self.code_line_height != CodeLineHeight::Default
            || !self.code_font_family.trim().is_empty()
            || self.code_tab_size != DEFAULT_TAB_SIZE;

        let indent_text = if show_ws {
            format!("→{}", "\u{00A0}".repeat(tab_spaces.saturating_sub(1)))
        } else {
            "\u{00A0}".repeat(tab_spaces)
        };
        let sp = if show_ws { "·" } else { "\u{00A0}" };

        let preview_row = |line_no: &'static str,
                           marker: &'static str,
                           bg: u32,
                           gutter_bg: u32,
                           marker_fg: u32,
                           content: Div| {
            div()
                .w_full()
                .h(px(row_h))
                .bg(rgb(bg))
                .flex()
                .items_center()
                .overflow_hidden()
                .child(
                    div()
                        .w(px(gutter_w))
                        .h_full()
                        .flex_shrink_0()
                        .px(px(6.))
                        .bg(rgb(gutter_bg))
                        .border_r_1()
                        .border_color(rgb(t.border))
                        .flex()
                        .items_center()
                        .justify_end()
                        .font_family(active_font.clone())
                        .text_size(px((font_px - 1.5).max(9.0)))
                        .text_color(rgb(t.subtle))
                        .child(line_no),
                )
                .child(
                    div()
                        .w(px(18.))
                        .h_full()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(active_font.clone())
                        .text_size(px(font_px))
                        .text_color(rgb(marker_fg))
                        .child(marker),
                )
                .child(
                    content
                        .flex_1()
                        .min_w_0()
                        .pr(px(10.))
                        .font_family(active_font.clone())
                        .text_size(px(font_px))
                        .whitespace_nowrap(),
                )
        };

        let ws_span = |text: String| div().text_color(ws_rgba).whitespace_nowrap().child(text);
        let code_span = |text: &'static str, fg: u32| div().text_color(rgb(fg)).child(text);
        let emph_span = |text: &'static str, fg: u32, emph_bg: u32| {
            div()
                .rounded(px(2.))
                .bg(rgb(emph_bg))
                .text_color(rgb(fg))
                .child(text)
        };

        let preview_box = div()
            .rounded(px(7.))
            .border_1()
            .border_color(rgb(t.border))
            .bg(rgb(t.panel))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(preview_row(
                "11",
                " ",
                t.panel,
                t.diff_gutter_bg,
                t.subtle,
                div()
                    .flex()
                    .items_center()
                    .child(code_span("pub", t.link))
                    .child(ws_span(sp.to_owned()))
                    .child(code_span("fn", t.link))
                    .child(ws_span(sp.to_owned()))
                    .child(code_span("render_diff(tab:", t.text))
                    .child(ws_span(sp.to_owned()))
                    .child(code_span("u8)", t.text))
                    .child(ws_span(sp.to_owned()))
                    .child(code_span("{", t.muted)),
            ))
            .child(preview_row(
                "12",
                "−",
                t.diff_removed_bg,
                t.diff_removed_gutter_bg,
                t.diff_removed_fg,
                div()
                    .flex()
                    .items_center()
                    .child(ws_span(indent_text.clone()))
                    .child(code_span("let", t.diff_removed_fg))
                    .child(ws_span(sp.to_owned()))
                    .child(code_span("gap", t.diff_removed_fg))
                    .child(ws_span(sp.to_owned()))
                    .child(code_span("=", t.diff_removed_fg))
                    .child(ws_span(sp.to_owned()))
                    .child(emph_span(
                        "old_gap",
                        t.diff_removed_fg,
                        t.diff_removed_word_bg,
                    ))
                    .child(code_span("(tab);", t.diff_removed_fg)),
            ))
            .child(preview_row(
                "12",
                "+",
                t.diff_added_bg,
                t.diff_added_gutter_bg,
                t.diff_added_fg,
                div()
                    .flex()
                    .items_center()
                    .child(ws_span(indent_text))
                    .child(code_span("let", t.diff_added_fg))
                    .child(ws_span(sp.to_owned()))
                    .child(code_span("gap", t.diff_added_fg))
                    .child(ws_span(sp.to_owned()))
                    .child(code_span("=", t.diff_added_fg))
                    .child(ws_span(sp.to_owned()))
                    .child(emph_span(
                        "line_height",
                        t.diff_added_fg,
                        t.diff_added_word_bg,
                    ))
                    .child(code_span("(tab);", t.diff_added_fg))
                    .child(
                        div()
                            .when(show_ws, |s| s.bg(trailing_rgba).rounded(px(2.)))
                            .text_color(ws_rgba)
                            .whitespace_nowrap()
                            .child(if show_ws { "··" } else { "\u{00A0}\u{00A0}" }),
                    ),
            ))
            .child(preview_row(
                "13",
                " ",
                t.panel,
                t.diff_gutter_bg,
                t.subtle,
                div().flex().items_center().child(code_span("}", t.muted)),
            ));

        let size_presets = [12u16, 14, 16, 18];
        let line_heights = [
            (CodeLineHeight::Compact, tr!(SETTINGS_COMPACT_1_45)),
            (CodeLineHeight::Default, tr!(SETTINGS_STANDARD_1_60)),
            (CodeLineHeight::Relaxed, tr!(SETTINGS_RELAXED_1_75)),
        ];
        let tab_sizes = [2u8, 4, 8];

        let font_shortcut_badge = if cfg!(target_os = "macos") {
            "⌥⌘= / - / 0"
        } else {
            "Ctrl+Alt+= / - / 0"
        };

        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(settings_section_label(tr!(SETTINGS_LIVE_PREVIEW)))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        elide(format!(
                                            "{}px · {line_height_label} · Tab {tab_spaces} · {font_summary}",
                                            self.code_font_size
                                        ))
                                        .text_size(px(11.))
                                        .text_color(rgb(t.subtle)),
                                    )
                                    .child(
                                        command_button(
                                            "settings-code-reset",
                                            tr!(SETTINGS_RESET),
                                            false,
                                            typo_modified,
                                        )
                                        .h(px(21.))
                                        .text_size(px(11.))
                                        .when(typo_modified, |btn| {
                                            btn.on_click(cx.listener(|view, _, _, cx| {
                                                view.reset_code_typography(cx);
                                            }))
                                        }),
                                    ),
                            ),
                    )
                    .child(preview_box),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(tr!(SETTINGS_CODE_TYPOGRAPHY)))
                    .child(
                        settings_card()
                            .child(
                                div()
                                    .px(px(14.))
                                    .py(px(11.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(2.))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(6.))
                                                            .child(
                                                                div()
                                                                    .text_size(px(12.5))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(rgb(t.text))
                                                                    .child(tr!(COMMON_CODE_FONT_SIZE)),
                                                            )
                                                            .child(
                                                                div()
                                                                    .px(px(5.))
                                                                    .py(px(1.))
                                                                    .rounded(px(4.))
                                                                    .bg(rgb(t.panel))
                                                                    .border_1()
                                                                    .border_color(rgb(t.border))
                                                                    .font_family(mono_font())
                                                                    .text_size(px(10.))
                                                                    .text_color(rgb(t.muted))
                                                                    .child(font_shortcut_badge),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(rgb(t.subtle))
                                                            .child(tr!(SETTINGS_APPLIES_ACROSS_DIFFS_BUILT_EDITOR_BLAME_CONFLICT_PREVIEWS)),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .gap(px(4.))
                                                    .child(
                                                        command_button(
                                                            "settings-code-font-dec",
                                                            "−",
                                                            false,
                                                            self.code_font_size > MIN_CODE_FONT_SIZE,
                                                        )
                                                        .aria_label(tr!(SETTINGS_DECREASE_CODE_FONT_SIZE))
                                                        .when(
                                                            self.code_font_size > MIN_CODE_FONT_SIZE,
                                                            |b| {
                                                                b.on_click(cx.listener(|v, _, _, cx| {
                                                                    v.step_code_font_size(-1, cx);
                                                                }))
                                                            },
                                                        ),
                                                    )
                                                    .child(
                                                        text_button(
                                                            "settings-code-font-reset",
                                                            format!("{}px", self.code_font_size),
                                                            false,
                                                        )
                                                        .tooltip(tooltip(
                                                            tr!(SETTINGS_RESET_DEFAULT_13PX)
                                                            .to_owned(),
                                                        ))
                                                        .on_click(cx.listener(|v, _, _, cx| {
                                                            v.set_code_font_size(
                                                                DEFAULT_CODE_FONT_SIZE,
                                                                cx,
                                                            );
                                                        })),
                                                    )
                                                    .child(
                                                        command_button(
                                                            "settings-code-font-inc",
                                                            "+",
                                                            false,
                                                            self.code_font_size < MAX_CODE_FONT_SIZE,
                                                        )
                                                        .aria_label(tr!(SETTINGS_INCREASE_CODE_FONT_SIZE))
                                                        .when(
                                                            self.code_font_size < MAX_CODE_FONT_SIZE,
                                                            |b| {
                                                                b.on_click(cx.listener(|v, _, _, cx| {
                                                                    v.step_code_font_size(1, cx);
                                                                }))
                                                            },
                                                        ),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(5.))
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(t.muted))
                                                    .child(tr!(SETTINGS_PRESETS)),
                                            )
                                            .children(size_presets.into_iter().enumerate().map(
                                                |(i, sz)| {
                                                    let active = self.code_font_size == sz;
                                                    text_button(
                                                        ("settings-code-font-preset", i),
                                                        format!("{sz}px"),
                                                        active,
                                                    )
                                                    .h(px(22.))
                                                    .px(px(8.))
                                                    .text_size(px(11.))
                                                    .on_click(cx.listener(move |v, _, _, cx| {
                                                        v.set_code_font_size(sz, cx);
                                                    }))
                                                },
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .border_t_1()
                                    .border_color(rgb(t.border))
                                    .px(px(14.))
                                    .py(px(11.))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(rgb(t.text))
                                                    .child(tr!(SETTINGS_LINE_HEIGHT)),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(t.subtle))
                                                    .child(tr!(SETTINGS_CONTROLS_VERTICAL_RHYTHM_ACROSS_DIFF_EDITOR_ROWS)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap(px(3.))
                                            .rounded(px(6.))
                                            .bg(rgb(t.sidebar_bg))
                                            .p(px(3.))
                                            .children(line_heights.into_iter().enumerate().map(
                                                |(i, (lh, label))| {
                                                    text_button(
                                                        ("settings-code-lh", i),
                                                        label,
                                                        self.code_line_height == lh,
                                                    )
                                                    .h(px(23.))
                                                    .text_size(px(11.))
                                                    .on_click(cx.listener(move |v, _, _, cx| {
                                                        v.set_code_line_height(lh, cx);
                                                    }))
                                                },
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .border_t_1()
                                    .border_color(rgb(t.border))
                                    .px(px(14.))
                                    .py(px(11.))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(rgb(t.text))
                                                    .child(tr!(SETTINGS_TAB_WIDTH)),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(t.subtle))
                                                    .child(tr!(SETTINGS_VISUAL_TAB_STOP_WIDTH_DIFFS_DEFAULT_EDITOR_INDENT)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap(px(3.))
                                            .rounded(px(6.))
                                            .bg(rgb(t.sidebar_bg))
                                            .p(px(3.))
                                            .children(tab_sizes.into_iter().enumerate().map(
                                                |(i, sz)| {
                                                    let label = tr_format!(SettingsSpaces, sz);
                                                    text_button(
                                                        ("settings-code-tab", i),
                                                        label,
                                                        self.code_tab_size == sz,
                                                    )
                                                    .h(px(23.))
                                                    .text_size(px(11.))
                                                    .on_click(cx.listener(move |v, _, _, cx| {
                                                        v.set_code_tab_size(sz, cx);
                                                    }))
                                                },
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .border_t_1()
                                    .border_color(rgb(t.border))
                                    .px(px(14.))
                                    .py(px(11.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(2.))
                                                    .child(
                                                        div()
                                                            .text_size(px(12.5))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(rgb(t.text))
                                                            .child(tr!(SETTINGS_CODE_FONT_FAMILY)),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(rgb(t.subtle))
                                                            .child(tr!(SETTINGS_INSTALLED_MONOSPACE_FONTS_DETECTED_SYSTEM)),
                                                    ),
                                            )
                                            .child(pill(
                                                font_summary,
                                                t.panel,
                                                t.border,
                                                t.muted,
                                            )),
                                    )
                                    .child(self.font_picker(cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(tr!(SETTINGS_DIFF_VIEWER)))
                    .child(
                        settings_card()
                            .child(settings_choice_row(
                                tr!(SETTINGS_SIDE_SIDE_DIFF_DEFAULT),
                                tr!(SETTINGS_COMPARE_OLD_NEW_SIDE_SIDE_INLINE_WORD_HIGHLIGHTS),
                                [(DiffLayout::Auto, tr!(DIFF_AUTO)), (DiffLayout::Split, tr!(COMMON_SPLIT)), (DiffLayout::Unified, tr!(COMMON_UNIFIED_CHANGE))]
                                  .into_iter().enumerate().map(|(i,(mode,label))| {
                                      let active = self.diff_layout == mode;
                                      text_button(("settings-diff-layout",i),label,active)
                                         .aria_selected(active)
                                         .on_click(cx.listener(move|view,_,_,cx| view.set_diff_layout(mode,cx)))
                                  }),
                            ))
                            .child(settings_toggle_row(
                                "settings-toggle-ignore-ws",
                                tr!(COMMON_IGNORE_WHITESPACE_CHANGES),
                                tr!(SETTINGS_HIDE_WHITESPACE_ONLY_DIFFS_WORKING_TREE_STAGES),
                                None,
                                self.diff_ignore_whitespace,
                                true,
                                cx.listener(|view, _, _, cx| {
                                    view.set_diff_ignore_whitespace(
                                        !view.diff_ignore_whitespace,
                                        cx,
                                    );
                                }),
                            ))
                            .child(settings_toggle_row(
                                "settings-toggle-show-ws",
                                tr!(COMMON_SHOW_WHITESPACE_CHARACTERS),
                                tr!(SETTINGS_RENDER_SUBTLE_MARKERS_SPACES_TABS_TRAILING_SPACES),
                                None,
                                self.diff_show_whitespace,
                                true,
                                cx.listener(|view, _, _, cx| {
                                    view.set_diff_show_whitespace(!view.diff_show_whitespace, cx);
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(tr!(SETTINGS_CODE_EDITOR_DEFAULTS)))
                    .child(
                        settings_card()
                            .child(settings_toggle_row(
                                "settings-ed-soft-wrap",
                                tr!(SETTINGS_SOFT_WRAP_DEFAULT),
                                tr!(SETTINGS_WRAP_LONG_LINES_EDITOR_VIEWPORT_WIDTH_DEFAULT),
                                None,
                                self.editor_soft_wrap,
                                false,
                                cx.listener(|view, _, _, cx| {
                                    view.set_editor_default_soft_wrap(!view.editor_soft_wrap, cx);
                                }),
                            ))
                            .child(settings_toggle_row(
                                "settings-ed-line-numbers",
                                tr!(SETTINGS_SHOW_LINE_NUMBERS_DEFAULT),
                                tr!(SETTINGS_SHOW_LINE_NUMBERS_CODE_EDITOR_GUTTER_DEFAULT),
                                None,
                                self.editor_show_line_numbers,
                                true,
                                cx.listener(|view, _, _, cx| {
                                    view.set_editor_default_line_numbers(
                                        !view.editor_show_line_numbers,
                                        cx,
                                    );
                                }),
                            ))
                            .child(settings_toggle_row(
                                "settings-ed-git-markers",
                                tr!(SETTINGS_SHOW_GIT_GUTTER_MARKERS),
                                tr!(SETTINGS_SHOW_ADDED_MODIFIED_DELETED_LINE_INDICATORS_AGAINST_HEAD),
                                None,
                                self.editor_show_git_markers,
                                true,
                                cx.listener(|view, _, _, cx| {
                                    view.set_editor_default_git_markers(
                                        !view.editor_show_git_markers,
                                        cx,
                                    );
                                }),
                            ))
                            .child(settings_toggle_row(
                                "settings-ed-inline-blame",
                                tr!(SETTINGS_INLINE_GIT_BLAME_DEFAULT),
                                tr!(SETTINGS_SHOW_INLINE_COMMIT_AUTHOR_RELATIVE_TIME_SUMMARY),
                                None,
                                self.editor_show_inline_blame,
                                true,
                                cx.listener(|view, _, _, cx| {
                                    view.set_editor_default_inline_blame(
                                        !view.editor_show_inline_blame,
                                        cx,
                                    );
                                }),
                            )),
                    ),
            )
    }

    fn settings_general_pane(&self, cx: &mut Context<Self>) -> Div {
        let strategies = [
            (PullStrategy::FastForwardOnly, Some(tr!(COMMON_RECOMMENDED))),
            (PullStrategy::Merge, None),
            (PullStrategy::Rebase, None),
        ];

        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(tr!(SETTINGS_DEFAULT_PULL_STRATEGY)))
                    .child(
                        settings_card().children(strategies.into_iter().enumerate().map(
                            |(idx, (strategy, badge))| {
                                let selected = self.default_pull_strategy == strategy;
                                div()
                                    .id(("settings-pull-strategy", idx))
                                    .role(Role::Button)
                                    .aria_selected(selected)
                                    .tab_index(0)
                                    .when(idx == 0, |row| row.rounded_t(px(7.)))
                                    .when(idx + 1 == strategies.len(), |row| row.rounded_b(px(7.)))
                                    .when(idx > 0, |row| {
                                        row.border_t_1().border_color(rgb(theme().border))
                                    })
                                    .px(px(14.))
                                    .py(px(11.))
                                    .bg(rgb(if selected {
                                        theme().brand_bg
                                    } else {
                                        theme().card
                                    }))
                                    .hover(move |s| {
                                        s.bg(rgb(if selected {
                                            theme().brand_bg
                                        } else {
                                            theme().hover
                                        }))
                                    })
                                    .flex()
                                    .items_start()
                                    .gap(px(10.))
                                    .child(div().pt(px(2.)).child(radio_dot(selected)))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .flex()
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
                                                            .text_color(rgb(if selected {
                                                                theme().brand_text
                                                            } else {
                                                                theme().text
                                                            }))
                                                            .child(strategy.label()),
                                                    )
                                                    .when_some(badge, |row, text| {
                                                        row.child(pill(
                                                            text,
                                                            theme().panel,
                                                            theme().brand_border,
                                                            theme().brand_text,
                                                        ))
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .line_height(px(16.))
                                                    .text_color(rgb(theme().subtle))
                                                    .child(strategy.description()),
                                            ),
                                    )
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.default_pull_strategy = strategy;
                                        view.save_preferences();
                                        cx.notify();
                                    }))
                            },
                        )),
                    ),
            )
            .child(self.auto_fetch_settings(cx))
            .child(self.settings_default_clone_dir_section(cx))
            .child(self.settings_git_paths_section(cx))
    }

    fn terminal_settings(&self, cx: &mut Context<Self>) -> Div {
        use super::terminal::TestFeedback;

        let t = theme();
        let current = self.terminal.preference.path();
        let testing = matches!(self.terminal.feedback, Some(TestFeedback::Running));
        let can_test = !testing && self.workspace.active_target().is_some() && current.is_some();
        let discovering = matches!(
            &self.overlay,
            Some(Overlay::Dialog(Dialog::Terminal(form))) if form.is_settings() && form.show && form.loading()
        );
        let status = match &self.terminal.feedback {
            _ if discovering => Some((tr!(TERMINAL_SELECTING), t.muted, None)),
            Some(TestFeedback::Running) => Some((tr!(SETTINGS_TESTING_ACTION), t.muted, None)),
            Some(TestFeedback::Started) => Some((tr!(TERMINAL_STARTED), t.brand_text, None)),
            Some(TestFeedback::Failed(message)) => {
                Some((tr!(TERMINAL_TEST_FAILED), t.error, Some(message)))
            }
            None => None,
        };
        let configured = match current {
            None => tr!(TERMINAL_ASK_HINT).to_owned(),
            Some("") => tr!(TERMINAL_AUTOMATIC).to_owned(),
            Some(path) => path.to_owned(),
        };
        let buttons = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon(Icon::Terminal, t.brand_text))
            .child(
                elide(tr!(TERMINAL_DEFAULT_TITLE))
                    .flex_shrink_0()
                    .font_weight(FontWeight::MEDIUM),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .when_some(status, |row, (label, color, detail)| {
                        row.child(
                            elide(label)
                                .id("terminal-test-status")
                                .role(Role::Status)
                                .aria_label(label)
                                .text_size(px(11.5))
                                .line_height(px(16.))
                                .text_color(rgb(color))
                                .when_some(detail, |status, message| {
                                    status
                                        .aria_description(message.clone())
                                        .tooltip(tooltip(message.clone()))
                                }),
                        )
                    }),
            )
            .child(
                text_button("terminal-custom", tr!(TERMINAL_CHANGE), false)
                    .on_click(cx.listener(|v, _, w, cx| v.edit_terminal(w, cx))),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(settings_section_label(tr!(TERMINAL_SETTINGS)))
            .child(
                settings_card().child(
                    div()
                        .p(px(13.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(11.5))
                                .line_height(px(16.))
                                .text_color(rgb(t.muted))
                                .child(tr!(TERMINAL_HELP)),
                        )
                        .child(buttons)
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    elide(configured.clone())
                                        .id("terminal-path")
                                        .min_w_0()
                                        .flex_1()
                                        .text_ellipsis_middle()
                                        .text_size(px(12.))
                                        .tooltip(tooltip(configured)),
                                )
                                .child(
                                    command_button(
                                        "terminal-test",
                                        tr!(TERMINAL_TEST),
                                        false,
                                        can_test,
                                    )
                                    .when(can_test, |b| {
                                        b.on_click(
                                            cx.listener(|v, _, w, cx| v.test_terminal(w, cx)),
                                        )
                                    }),
                                ),
                        )
                        .when(cfg!(windows), |d| {
                            d.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(t.subtle))
                                    .child(tr!(TERMINAL_WSL)),
                            )
                        }),
                ),
            )
    }

    fn browse_default_clone_dir(&mut self, cx: &mut Context<Self>) {
        if self.path_prompt_open {
            return;
        }
        self.path_prompt_open = true;
        self.suppress_activation_reload(Duration::from_secs(2));
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr!(SETTINGS_SELECT_DEFAULT_LOCAL_REPOSITORY_DIRECTORY).into()),
        });
        cx.spawn(async move |view, cx| {
            let result = prompt.await;
            let _ = view.update(cx, |view, cx| {
                view.path_prompt_open = false;
                view.suppress_activation_reload(Duration::from_millis(1500));
                if let Ok(Ok(Some(paths))) = result
                    && let Some(picked) = paths.into_iter().next()
                {
                    view.default_clone_dir = picked.to_string_lossy().into_owned();
                    view.save_preferences();
                    view.notice = Some(tr_format!(
                        SettingsDefaultLocalRepositoryDirectorySet,
                        default_clone_dir = view.default_clone_dir
                    ));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_default_clone_dir(&mut self, cx: &mut Context<Self>) {
        if !self.default_clone_dir.is_empty() {
            self.default_clone_dir.clear();
            self.save_preferences();
            self.notice = Some(tr!(SETTINGS_DEFAULT_LOCAL_REPOSITORY_DIRECTORY_CLEARED).to_owned());
            cx.notify();
        }
    }

    fn settings_default_clone_dir_section(&self, cx: &mut Context<Self>) -> Div {
        let trimmed = self.default_clone_dir.trim();
        let has_default = !trimmed.is_empty();
        let path_label = if has_default {
            trimmed.to_owned()
        } else {
            tr!(SETTINGS_NOT_SET_ENTER_OR_BROWSE_DESTINATION_MANUALLY).to_owned()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(settings_section_label(tr!(SETTINGS_DEFAULT_REPOSITORY_DIRECTORY)))
            .child(
                settings_card().child(
                    div()
                        .px(px(14.))
                        .py(px(11.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(theme().text))
                                        .child(tr!(SETTINGS_DEFAULT_LOCAL_REPOSITORY_DIRECTORY)),
                                )
                                .child(
                                    elide(path_label)
                                        .when(has_default, |el| el.font_family(mono_font()))
                                        .text_size(px(11.5))
                                        .text_color(rgb(if has_default {
                                            theme().text
                                        } else {
                                            theme().subtle
                                        })),
                                )
                                .when(has_default, |col| {
                                    col.child(
                                        div()
                                            .text_size(px(11.))
                                            .line_height(px(15.))
                                            .text_color(rgb(theme().subtle))
                                            .child(tr!(SETTINGS_AUTOMATICALLY_FILLS_DESTINATION_DEFAULT_DIR_REPO_NAME)),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when(has_default, |row| {
                                    row.child(
                                        text_button(
                                            "settings-clear-default-clone-dir",
                                            tr!(SETTINGS_CLEAR),
                                            false,
                                        )
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.clear_default_clone_dir(cx);
                                        })),
                                    )
                                })
                                .child(
                                    text_button(
                                        "settings-browse-default-clone-dir",
                                        tr!(SETTINGS_CHOOSE_FOLDER_ACTION),
                                        false,
                                    )
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.browse_default_clone_dir(cx);
                                    })),
                                ),
                        ),
                ),
            )
    }

    fn settings_git_paths_section(&self, cx: &mut Context<Self>) -> Div {
        let has_global_custom = !self.git_path.trim().is_empty();
        let global_path_label = if has_global_custom {
            self.git_path.clone()
        } else {
            tr!(SETTINGS_SYSTEM_DEFAULT_GIT_PATH).to_owned()
        };
        let global_version_chip = if self.git_probing {
            Some((
                tr!(SETTINGS_PROBING_ACTION).to_owned(),
                theme().sidebar_bg,
                theme().border,
                theme().subtle,
            ))
        } else {
            match &self.git_probe_cache {
                Some(Ok(info)) => Some((
                    info.version_line.clone(),
                    theme().brand_bg,
                    theme().brand_border,
                    theme().brand_text,
                )),
                Some(Err(_)) => Some((
                    tr!(SETTINGS_UNAVAILABLE).to_owned(),
                    theme().danger_bg,
                    theme().danger_border,
                    theme().error,
                )),
                None => None,
            }
        };

        let mut override_rows = Vec::new();
        for (repo_root, git_path) in &self.repo_git_paths {
            let matched_repo = self
                .workspace
                .repos
                .iter()
                .find(|r| r.target.root.to_string_lossy() == repo_root.as_str());
            let repo_id = matched_repo.map(|r| r.target.id);
            let display_name = matched_repo
                .map(|r| r.name.clone())
                .or_else(|| {
                    Path::new(repo_root)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| repo_root.clone());
            override_rows.push((
                repo_id,
                display_name,
                PathBuf::from(repo_root),
                repo_root.clone(),
                git_path.clone(),
            ));
        }

        let active_repo = self
            .workspace
            .selected
            .and_then(|id| self.workspace.repo(id))
            .map(|r| (r.target.id, r.name.clone(), r.target.root.clone()));

        let mut card = settings_card().child(
            div()
                .px(px(14.))
                .py(px(11.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(7.))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(theme().text))
                                        .child(tr!(SETTINGS_DEFAULT_GIT_EXECUTABLE)),
                                )
                                .when_some(global_version_chip, |row, (text, bg, border, fg)| {
                                    row.child(pill(text, bg, border, fg))
                                }),
                        )
                        .child(
                            elide(global_path_label)
                                .when(has_global_custom, |el| el.font_family(mono_font()))
                                .text_size(px(11.5))
                                .text_color(rgb(theme().subtle)),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .when(has_global_custom, |row| {
                            row.child(
                                text_button(
                                    "settings-clear-global-git",
                                    tr!(SETTINGS_RESET_SETTINGS),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.clear_global_git_path(cx);
                                    },
                                )),
                            )
                        })
                        .child(
                            text_button(
                                "settings-edit-global-git",
                                tr!(SETTINGS_CONFIGURE_ACTION),
                                false,
                            )
                            .on_click(cx.listener(
                                |view, _, window, cx| {
                                    view.open_git_path_dialog(None, true, window, cx);
                                },
                            )),
                        ),
                ),
        );

        for (idx, (repo_id, name, root_path, root_str, git_path)) in
            override_rows.into_iter().enumerate()
        {
            let edit_root = root_path.clone();
            let edit_name = name.clone();
            let remove_root = root_path;
            card = card.child(
                div()
                    .border_t_1()
                    .border_color(rgb(theme().border))
                    .px(px(14.))
                    .py(px(10.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme().text))
                                            .child(name),
                                    )
                                    .child(
                                        elide(git_path)
                                            .flex_1()
                                            .font_family(mono_font())
                                            .text_size(px(11.))
                                            .text_color(rgb(theme().brand_text)),
                                    ),
                            )
                            .child(
                                elide(root_str)
                                    .text_size(px(11.))
                                    .text_color(rgb(theme().subtle)),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                text_button(
                                    ("settings-edit-repo-git", idx),
                                    tr!(COMMON_EDIT),
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        view.open_git_path_dialog(
                                            Some((repo_id, edit_name.clone(), edit_root.clone())),
                                            true,
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                text_button(
                                    ("settings-remove-repo-git", idx),
                                    tr!(COMMON_REMOVE),
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.remove_repo_git_override(&remove_root, cx);
                                    },
                                )),
                            ),
                    ),
            );
        }

        card = card.child(
            div()
                .border_t_1()
                .border_color(rgb(theme().border))
                .px(px(14.))
                .py(px(10.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.))
                        .text_color(rgb(theme().subtle))
                        .child(if cfg!(windows) {
                            tr!(SETTINGS_OR_RIGHT_CLICK_ANY_REPOSITORY_SIDEBAR_ASSIGN)
                        } else {
                            tr!(SETTINGS_OR_RIGHT_CLICK_ANY_REPOSITORY_SIDEBAR_ASSIGN_SETTINGS)
                        }),
                )
                .when_some(active_repo, |row, (id, name, root)| {
                    let has_override = self.lookup_repo_git_override(&root).is_some();
                    let btn_label = if has_override {
                        tr!(SETTINGS_CURRENT_REPO_ACTION).to_owned()
                    } else {
                        tr_format!(SettingsSetAction, name)
                    };
                    row.child(
                        text_button("settings-configure-active-repo-git", btn_label, false)
                            .flex_shrink_0()
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open_git_path_dialog(
                                    Some((Some(id), name.clone(), root.clone())),
                                    true,
                                    window,
                                    cx,
                                );
                            })),
                    )
                }),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(settings_section_label(tr!(SETTINGS_GIT_EXECUTABLE)))
            .child(card)
    }

    fn settings_proxy_pane(&self, cx: &mut Context<Self>) -> Div {
        let has_global_override = self.proxy_mode != GlobalProxyMode::System;
        let (mode_label, badge_bg, badge_border, badge_fg, detail_line) = match self.proxy_mode {
            GlobalProxyMode::System => (
                tr!(SETTINGS_SYSTEM).to_owned(),
                theme().sidebar_bg,
                theme().border,
                theme().muted,
                tr!(SETTINGS_FOLLOWS_SYSTEM_ENVIRONMENT_VARIABLES_GITCONFIG).to_owned(),
            ),
            GlobalProxyMode::Direct => (
                tr!(COMMON_DIRECT).to_owned(),
                theme().accent_bg,
                theme().accent_border,
                theme().link,
                tr!(SETTINGS_BYPASSES_ENVIRONMENT_PROXIES_GLOBAL_HTTP_PROXY).to_owned(),
            ),
            GlobalProxyMode::Custom => {
                let safe_url = redact_proxy_url(&self.proxy_url);
                let detail = if self.proxy_no_proxy.trim().is_empty() {
                    safe_url
                } else {
                    tr_format!(SettingsBypass, safe_url, value = self.proxy_no_proxy.trim())
                };
                (
                    tr!(SETTINGS_CUSTOM).to_owned(),
                    theme().brand_bg,
                    theme().brand_border,
                    theme().brand_text,
                    detail,
                )
            }
        };

        let active_repo = self
            .workspace
            .selected
            .and_then(|id| self.workspace.repo(id))
            .map(|r| (r.target.id, r.name.clone(), r.target.root.clone()));

        let global_card = settings_card()
            .child(
                div()
                    .px(px(14.))
                    .py(px(11.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap(px(7.))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme().text))
                                            .child(tr!(SETTINGS_GLOBAL_NETWORK_PROXY)),
                                    )
                                    .child(pill(mode_label, badge_bg, badge_border, badge_fg)),
                            )
                            .child(
                                elide(detail_line)
                                    .when(self.proxy_mode == GlobalProxyMode::Custom, |el| {
                                        el.font_family(mono_font())
                                    })
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme().subtle)),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .when(has_global_override, |row| {
                                row.child(
                                    text_button(
                                        "settings-clear-global-proxy",
                                        tr!(SETTINGS_RESET_SETTINGS),
                                        false,
                                    )
                                    .on_click(cx.listener(
                                        |view, _, _, cx| {
                                            view.clear_global_proxy(cx);
                                        },
                                    )),
                                )
                            })
                            .child(
                                text_button(
                                    "settings-edit-global-proxy",
                                    tr!(SETTINGS_CONFIGURE_ACTION),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.open_proxy_dialog(None, true, window, cx);
                                    },
                                )),
                            ),
                    ),
            )
            .child(settings_toggle_row(
                "settings-toggle-proxy-updates",
                tr!(SETTINGS_APPLY_SOFTWARE_UPDATES),
                tr!(SETTINGS_USE_GLOBAL_PROXY_POLICY_WHEN_CHECKING_UPDATES),
                None,
                self.proxy_apply_to_updates,
                true,
                cx.listener(|view, _, _, cx| {
                    view.toggle_proxy_apply_to_updates(cx);
                }),
            ));

        let count = self.repo_proxy_roots.len();
        let repo_card = settings_card()
            .child(
                div()
                    .px(px(14.))
                    .py(px(10.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.))
                            .text_color(rgb(theme().subtle))
                            .child(tr!(
                                SETTINGS_REPOSITORY_RULES_OVERRIDE_GLOBAL_DEFAULT_PASS_DOWN
                            )),
                    )
                    .when_some(active_repo, |row, (id, name, root)| {
                        row.child(
                            text_button(
                                "settings-configure-active-repo-proxy",
                                tr!(SETTINGS_CONFIGURE_CURRENT_REPOSITORY_ACTION),
                                false,
                            )
                            .flex_shrink_0()
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.open_proxy_dialog(
                                        Some((Some(id), name.clone(), root.clone())),
                                        true,
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            )
            .when(count > 0, |card| {
                card.child(
                    uniform_list(
                        "proxy-overrides",
                        count,
                        cx.processor(|view, range: Range<usize>, _, cx| {
                            range
                                .filter_map(|index| {
                                    let root = view.repo_proxy_roots.get(index)?;
                                    let rule = view.repo_proxies.get(root)?;
                                    Some(proxy_override_row(root, rule, cx).into_any_element())
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.repo_proxy_scroll)
                    .h(px(PROXY_OVERRIDE_ROW_HEIGHT * count.min(5) as f32))
                    .w_full(),
                )
            });

        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(tr!(SETTINGS_GLOBAL_DEFAULT)))
                    .child(global_card),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(tr!(SETTINGS_REPOSITORY_OVERRIDES)))
                    .child(repo_card),
            )
    }

    fn test_update_mirror(&mut self, cx: &mut Context<Self>) {
        let url = self.update_mirror_input.read(cx).text().to_owned();
        let cancel = Arc::new(AtomicBool::new(false));
        self.mirror_probe = Some(MirrorProbe {
            cancel: cancel.clone(),
            result: None,
        });
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let token = cancel.clone();
            let result = cx
                .background_spawn(async move { githalo::updater::probe_mirror(&url, &token) })
                .await;
            let _ = weak.update(cx, |view, cx| {
                if let Some(probe) = &mut view.mirror_probe
                    && Arc::ptr_eq(&probe.cancel, &cancel)
                {
                    probe.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn open_mirror_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_section = SettingsSection::Updates;
        self.open_settings_dialog(window, cx);
        self.advanced_downloads_open = true;
        self.editing_mirror = true;
        self.update_mirror_input.focus_handle(cx).focus(window, cx);
    }

    fn toggle_mirror_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_mirror = !self.editing_mirror;
        self.mirror_probe = None;
        if self.editing_mirror {
            self.update_mirror_input.focus_handle(cx).focus(window, cx);
        } else {
            self.overlay_focus.focus(window, cx);
            self.update_mirror_input.update(cx, |input, cx| {
                input.restore_text(self.update_mirror_url.clone(), cx)
            });
            if self.update_download_source == UpdateDownloadSource::Custom {
                self.update_download_source = UpdateDownloadSource::GitHub;
                self.save_preferences();
            }
        }
        cx.notify();
    }

    fn apply_download_mirror(&mut self, retry: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(url) = validate_update_mirror_url(self.update_mirror_input.read(cx).text()) else {
            return;
        };
        self.mirror_probe = None;
        self.update_mirror_url = url;
        self.update_download_source = UpdateDownloadSource::Custom;
        self.update_mirror_input.update(cx, |input, cx| {
            input.restore_text(self.update_mirror_url.clone(), cx)
        });
        self.save_preferences();

        // Opening the editor leaves the original transfer running. If it has
        // recovered in the meantime, never interrupt it or redownload the file.
        if retry && let Some(release) = self.app_update.mirror_retry().cloned() {
            self.cancel_update_download(cx);
            self.start_update_download(release, false, cx);
            self.open_confirmation(Dialog::AppUpdate, window, cx);
        }
        cx.notify();
    }

    fn advanced_download_settings(&self, cx: &mut Context<Self>) -> Div {
        let expanded = self.advanced_downloads_open;
        let active = self.update_download_source == UpdateDownloadSource::Custom;
        settings_card()
            .child(
                div()
                    .id("settings-advanced-downloads")
                    .role(Role::Button)
                    .aria_label(tr!(SETTINGS_ADVANCED_DOWNLOADS))
                    .aria_expanded(expanded)
                    .tab_index(0)
                    .px(px(14.))
                    .py(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .hover(|s| s.bg(rgb(theme().hover)))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr!(SETTINGS_ADVANCED_DOWNLOADS)),
                    )
                    .when(active && !expanded, |row| {
                        row.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme().brand))
                                .child(tr!(SETTINGS_UPDATE_SOURCE_CUSTOM)),
                        )
                    })
                    .child(icon(
                        if expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        theme().muted,
                    ))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.advanced_downloads_open = !view.advanced_downloads_open;
                        if !view.advanced_downloads_open {
                            view.mirror_probe = None;
                            if view.update_mirror_input.focus_handle(cx).is_focused(window) {
                                view.overlay_focus.focus(window, cx);
                            }
                        }
                        cx.notify();
                    })),
            )
            .when(expanded, |card| {
                card.child(settings_toggle_row(
                    "settings-toggle-mirror",
                    tr!(SETTINGS_USE_CUSTOM_MIRROR),
                    tr!(SETTINGS_UPDATE_DOWNLOAD_SOURCE_DESC),
                    None,
                    self.editing_mirror,
                    true,
                    cx.listener(|view, _, window, cx| view.toggle_mirror_editor(window, cx)),
                ))
                .when(self.editing_mirror, |card| {
                    card.child(self.mirror_editor(cx))
                })
            })
    }

    fn mirror_editor(&self, cx: &mut Context<Self>) -> Div {
        let input = self.update_mirror_input.read(cx).text();
        let validated = validate_update_mirror_url(input);
        let active = self.update_download_source == UpdateDownloadSource::Custom;
        let retry = self.app_update.mirror_retry().is_some();
        let can_apply = validated.is_ok() && (retry || !active || input != self.update_mirror_url);
        let checking = self
            .mirror_probe
            .as_ref()
            .is_some_and(|p| p.result.is_none());
        let testable = validated.is_ok() && !checking;
        let (message, color) = match self.mirror_probe.as_ref().and_then(|p| p.result.as_ref()) {
            Some(Ok(())) => (tr!(UPDATER_MIRROR_TEST_OK).to_owned(), theme().success),
            Some(Err(e)) => (e.clone(), theme().error),
            None => match validated {
                Err(e) if !input.trim().is_empty() => (e, theme().error),
                _ => (
                    tr!(SETTINGS_UPDATE_MIRROR_URL_HINT).to_owned(),
                    theme().subtle,
                ),
            },
        };
        div()
            .border_t_1()
            .border_color(rgb(theme().border))
            .px(px(14.))
            .py(px(11.))
            .flex()
            .flex_col()
            .gap(px(7.))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(tr!(SETTINGS_UPDATE_MIRROR_URL)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_grow(1.)
                            .min_w(px(168.))
                            .flex_basis(px(168.))
                            .child(self.update_mirror_input.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                command_button(
                                    "probe-update-mirror",
                                    if checking {
                                        tr!(SETTINGS_TESTING_ACTION)
                                    } else {
                                        tr!(SETTINGS_TEST_MIRROR)
                                    },
                                    false,
                                    testable,
                                )
                                .when(testable, |b| {
                                    b.on_click(cx.listener(|v, _, _, cx| v.test_update_mirror(cx)))
                                }),
                            )
                            .child(
                                command_button(
                                    "apply-update-mirror",
                                    if retry {
                                        tr!(SETTINGS_USE_MIRROR_RETRY)
                                    } else {
                                        tr!(SETTINGS_USE_MIRROR)
                                    },
                                    true,
                                    can_apply,
                                )
                                .when(can_apply, |b| {
                                    b.on_click(cx.listener(move |v, _, window, cx| {
                                        v.apply_download_mirror(retry, window, cx);
                                    }))
                                }),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .line_height(px(15.5))
                    .text_color(rgb(color))
                    .child(message),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme().muted))
                    .child(
                        elide(if active {
                            tr_format!(SettingsActiveMirror, url = self.update_mirror_url.clone())
                        } else {
                            tr!(SETTINGS_ACTIVE_GITHUB).to_owned()
                        })
                        .text_ellipsis_middle(),
                    ),
            )
    }

    fn settings_updates_pane(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                settings_card()
                    .child(
                        settings_toggle_row(
                            "settings-toggle-auto-updates",
                            tr!(SETTINGS_AUTOMATICALLY_CHECK_UPDATES),
                            tr!(SETTINGS_SILENTLY_CHECK_UPDATES_LAUNCH_EVERY_HOUR_SHOW),
                            None,
                            self.auto_check_updates,
                            false,
                            cx.listener(|view, _, _, cx| {
                                view.auto_check_updates = !view.auto_check_updates;
                                view.save_preferences();
                                view.restart_auto_update_loop(view.auto_check_updates, cx);
                                cx.notify();
                            }),
                        )
                        .rounded_t(px(7.)),
                    )
                    .child(
                        div()
                            .border_t_1()
                            .border_color(rgb(theme().border))
                            .px(px(14.))
                            .py(px(11.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme().text))
                                            .child(format!(
                                                "{} v{}",
                                                tr!(SETTINGS_CURRENT_VERSION),
                                                env!("CARGO_PKG_VERSION")
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(theme().subtle))
                                            .child(tr!(
                                                SETTINGS_DOWNLOAD_VERIFY_RESTART_UPDATE_APP
                                            )),
                                    ),
                            )
                            .child(
                                text_button(
                                    "settings-check-updates-now",
                                    tr!(SETTINGS_CHECK_NOW_ACTION),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.mirror_probe = None;
                                        view.open_update_dialog(window, cx);
                                    },
                                )),
                            ),
                    ),
            )
            .child(self.advanced_download_settings(cx))
    }

    fn settings_workspace_pane(&self, cx: &mut Context<Self>) -> Div {
        let show_details = self.show_commit_details;

        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(self.terminal_settings(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .child(settings_section_label(tr!(SETTINGS_LOCATION)))
                    .child(self.layout_choices(cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(tr!(SETTINGS_PANELS_COMMIT_LOG)))
                    .child(
                        settings_card()
                            .child(settings_toggle_row(
                                "settings-remember-sidebar-width",
                                tr!(SETTINGS_REMEMBER_SIDEBAR_WIDTH),
                                tr!(SETTINGS_REMEMBER_SIDEBAR_WIDTH_DESC),
                                None,
                                self.remember_sidebar_width,
                                false,
                                cx.listener(|view, _, _, cx| {
                                    view.remember_sidebar_width = !view.remember_sidebar_width;
                                    view.save_preferences();
                                    cx.notify();
                                }),
                            ))
                            .child(settings_toggle_row(
                                "settings-show-repository-notes",
                                tr!(SETTINGS_SHOW_REPOSITORY_NOTES),
                                tr!(SETTINGS_SHOW_REPOSITORY_NOTES_DESC),
                                None,
                                self.show_repository_notes,
                                true,
                                cx.listener(|view, _, _, cx| {
                                    view.show_repository_notes = !view.show_repository_notes;
                                    view.save_preferences();
                                    cx.notify();
                                }),
                            ))
                            .child(settings_toggle_row(
                                "settings-prioritize-changed-children",
                                tr!(SETTINGS_PRIORITIZE_CHANGED_CHILDREN),
                                tr!(SETTINGS_PRIORITIZE_CHANGED_CHILDREN_DESC),
                                None,
                                self.prioritize_changed_children,
                                true,
                                cx.listener(|v, _, _, cx| {
                                    v.prioritize_changed_children = !v.prioritize_changed_children;
                                    v.sidebar_order_changed(cx);
                                }),
                            ))
                            .child(settings_toggle_row(
                                "settings-reduce-motion",
                                tr!(NAV_NO_MOTION),
                                tr!(NAV_MOTION_DESC),
                                None,
                                self.repo_tabs.reduce_motion,
                                true,
                                cx.listener(|v, _, _, cx| {
                                    v.repo_tabs.reduce_motion = !v.repo_tabs.reduce_motion;
                                    v.save_preferences();
                                    cx.notify();
                                }),
                            ))
                            .child(settings_choice_row(
                                tr!(SETTINGS_COMMIT_TIME_FORMAT),
                                match self.commit_time_format {
                                    CommitTimeFormat::Relative => {
                                        tr!(SETTINGS_EXAMPLES_INCLUDE_5_MINUTES_AGO_TODAY_14_30)
                                    }
                                    CommitTimeFormat::Absolute => {
                                        tr!(SETTINGS_LOCAL_DATE_TIME_E_G_2026_12)
                                    }
                                },
                                [
                                    (CommitTimeFormat::Relative, tr!(SETTINGS_RELATIVE)),
                                    (CommitTimeFormat::Absolute, tr!(SETTINGS_ABSOLUTE)),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (format, label))| {
                                    let active = self.commit_time_format == format;
                                    text_button(("settings-commit-time", i), label, active)
                                        .aria_selected(active)
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.set_commit_time_format(format, cx);
                                        }))
                                }),
                            ))
                            .child(settings_toggle_row(
                                "settings-toggle-details",
                                tr!(SETTINGS_COMMIT_DETAILS_CHANGED_FILES),
                                tr!(
                                    SETTINGS_DISPLAY_COMMIT_METADATA_CHANGED_FILES_TREE_INLINE_DIFF
                                ),
                                None,
                                show_details,
                                true,
                                cx.listener(|view, _, _, cx| {
                                    view.show_commit_details = !view.show_commit_details;
                                    view.save_preferences();
                                    view.refresh_app_menus(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(
                                settings_choice_row(
                                    tr!(SETTINGS_COMMIT_DETAILS_POSITION),
                                    tr!(SETTINGS_DOCK_BESIDE_LOG_RIGHT_OR_BELOW_LOG),
                                    [
                                        (CommitDetailsPosition::Right, Icon::PanelRight),
                                        (CommitDetailsPosition::Bottom, Icon::PanelBottom),
                                    ]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, (pos, ico))| {
                                        let active =
                                            self.commit_details_position == pos && show_details;
                                        icon_text_button(
                                            ("settings-commit-details-pos", i),
                                            ico,
                                            pos.label(),
                                            active,
                                            show_details,
                                        )
                                        .aria_selected(active)
                                        .when(
                                            show_details,
                                            |btn| {
                                                btn.on_click(cx.listener(move |view, _, _, cx| {
                                                    view.set_commit_details_position(pos, cx);
                                                }))
                                            },
                                        )
                                    }),
                                )
                                .when(!show_details, |row| row.opacity(0.45)),
                            ),
                    ),
            )
    }

    fn settings_shortcuts_pane(&self, cx: &Context<Self>) -> Div {
        let filter = self.shortcut_filter.read(cx).text().trim().to_lowercase();
        let m = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl"
        };
        let shift = if cfg!(target_os = "macos") {
            "⇧"
        } else {
            "Shift"
        };
        let opt = if cfg!(target_os = "macos") {
            "⌥"
        } else {
            "Alt"
        };

        let nav_shortcuts: Vec<(Vec<&'static str>, &'static str)> = vec![
            (vec![m, shift, "P"], tr!(SETTINGS_FIND_ACTION_MORE_ACTIONS)),
            (
                vec![
                    if cfg!(target_os = "macos") {
                        "⌃"
                    } else {
                        "Ctrl"
                    },
                    "`",
                ],
                tr!(WORKTREE_OPEN_TERMINAL),
            ),
            (vec![m, "L"], tr!(SETTINGS_FOCUS_COMMIT_LOG_SEARCH)),
            (
                vec![m, "B"],
                tr!(SETTINGS_TOGGLE_STANDALONE_BRANCHES_COLUMN),
            ),
            (vec![m, "\\"], tr!(SETTINGS_TOGGLE_PRIMARY_SIDEBAR)),
            (
                vec![m, "=", "/", "-"],
                tr!(SETTINGS_ZOOM_INTERFACE_OUT_0_RESET),
            ),
            (
                vec![opt, m, "=", "/", "-"],
                tr!(SETTINGS_INCREASE_DECREASE_CODE_FONT_SIZE_0_RESET),
            ),
            (vec!["Esc"], tr!(SETTINGS_DISMISS_DIALOG_OR_MENU)),
        ];

        let git_shortcuts: Vec<(Vec<&'static str>, &'static str)> = vec![
            (vec![m, "K"], tr!(SETTINGS_OPEN_COMMIT_CHANGES_PANEL)),
            (vec![m, "T"], tr!(SETTINGS_PULL_CURRENT_BRANCH)),
            (vec![m, shift, "K"], tr!(SETTINGS_PUSH_CURRENT_BRANCH)),
            (vec![m, shift, "T"], tr!(SETTINGS_FETCH_REMOTE_UPDATES)),
            (vec!["F2"], tr!(SETTINGS_RENAME_SELECTED_BRANCH)),
            (vec!["⌫"], tr!(SETTINGS_DELETE_SELECTED_BRANCH)),
        ];

        let matches = |(keys, desc): &(Vec<&'static str>, &'static str)| {
            filter.is_empty()
                || desc.to_lowercase().contains(&filter)
                || keys.join("").to_lowercase().contains(&filter)
        };
        let mut nav_shortcuts = nav_shortcuts;
        let mut git_shortcuts = git_shortcuts;
        nav_shortcuts.retain(matches);
        git_shortcuts.retain(matches);
        let render_group = |title: &'static str, rows: Vec<(Vec<&'static str>, &'static str)>| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(settings_section_label(title))
                .child(settings_card().children(rows.into_iter().enumerate().map(
                    |(idx, (keys, desc))| {
                        div()
                            .when(idx > 0, |row| {
                                row.border_t_1().border_color(rgb(theme().border))
                            })
                            .px(px(14.))
                            .py(px(8.5))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                elide(desc)
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme().text)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(3.))
                                    .flex_shrink_0()
                                    .children(keys.into_iter().map(|k| {
                                        if k == "/" {
                                            div()
                                                .px(px(2.))
                                                .text_size(px(10.5))
                                                .text_color(rgb(theme().subtle))
                                                .child("/")
                                        } else {
                                            keycap(k)
                                        }
                                    })),
                            )
                    },
                )))
        };

        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(self.shortcut_filter.clone())
            .when(
                nav_shortcuts.is_empty() && git_shortcuts.is_empty(),
                |pane| pane.child(empty(tr!(TOOLBAR_NO_MATCHING_ACTIONS))),
            )
            .when(!nav_shortcuts.is_empty(), |pane| {
                pane.child(render_group(tr!(SETTINGS_NAVIGATION_VIEW), nav_shortcuts))
            })
            .when(!git_shortcuts.is_empty(), |pane| {
                pane.child(render_group(tr!(SETTINGS_GIT_BRANCHES), git_shortcuts))
            })
    }
}

fn settings_section_label(title: &'static str) -> Div {
    div()
        .px(px(2.))
        .text_size(px(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme().muted))
        .child(title)
}

fn settings_card() -> Div {
    div()
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(theme().border))
        .bg(rgb(theme().card))
        .overflow_hidden()
        .flex()
        .flex_col()
}

fn radio_dot(selected: bool) -> Div {
    div()
        .size(px(15.))
        .flex_shrink_0()
        .rounded(px(999.))
        .border_1()
        .border_color(rgb(if selected {
            theme().brand
        } else {
            theme().border_strong
        }))
        .bg(rgb(if selected {
            theme().brand
        } else {
            theme().panel
        }))
        .flex()
        .items_center()
        .justify_center()
        .when(selected, |dot| {
            dot.child(
                div()
                    .size(px(5.5))
                    .rounded(px(999.))
                    .bg(rgb(theme().primary_text)),
            )
        })
}

fn keycap(label: &'static str) -> Div {
    div()
        .min_w(px(21.))
        .h(px(20.))
        .px(px(5.5))
        .rounded(px(4.))
        .bg(rgb(theme().panel))
        .border_1()
        .border_color(rgb(theme().border_strong))
        .flex()
        .items_center()
        .justify_center()
        .font_family(crate::ui::history::mono_font())
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme().text))
        .child(label)
}

fn settings_choice_row(
    title: &'static str,
    description: &'static str,
    buttons: impl IntoIterator<Item = gpui::Stateful<Div>>,
) -> Div {
    div()
        .border_t_1()
        .border_color(rgb(theme().border))
        .px(px(14.))
        .py(px(11.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme().text))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(rgb(theme().subtle))
                        .child(description),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(3.))
                .rounded(px(6.))
                .bg(rgb(theme().sidebar_bg))
                .p(px(3.))
                .children(buttons),
        )
}

fn settings_toggle_row(
    id: &'static str,
    title: &'static str,
    description: impl Into<SharedString>,
    shortcut: Option<&'static str>,
    checked: bool,
    with_top_divider: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    let description = description.into();
    div()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(title)
        .aria_description(description.clone())
        .aria_toggled(if checked {
            Toggled::True
        } else {
            Toggled::False
        })
        .tab_index(0)
        .when(with_top_divider, |row| {
            row.border_t_1().border_color(rgb(theme().border))
        })
        .px(px(14.))
        .py(px(11.))
        .hover(|s| s.bg(rgb(theme().hover)))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(14.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme().text))
                                .child(title),
                        )
                        .when_some(shortcut, |row, sc| row.child(keycap(sc))),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .line_height(px(15.5))
                        .text_color(rgb(theme().subtle))
                        .child(description),
                ),
        )
        .child(toggle_switch(checked))
        .on_click(on_click)
}

pub(super) fn segmented_option_tab(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> gpui::Stateful<Div> {
    let t = theme();
    let label = label.into();
    div()
        .id(id)
        .role(Role::Tab)
        .aria_label(label.clone())
        .aria_selected(active)
        .tab_index(0)
        .flex_1()
        .h(px(26.))
        .px(px(8.))
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(if active { t.brand_border } else { t.sidebar_bg }))
        .bg(rgb(if active { t.panel } else { t.sidebar_bg }))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_size(px(11.5))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(rgb(if active { t.brand_text } else { t.muted }))
        .when(!active, |tab| tab.hover(move |s| s.bg(rgb(t.hover))))
        .child(label)
}

fn checkbox_mark(checked: bool) -> Div {
    let t = theme();
    div()
        .size(px(14.))
        .flex_shrink_0()
        .rounded(px(3.5))
        .border_1()
        .border_color(rgb(if checked {
            t.check_checked_border
        } else {
            t.check_unchecked_border
        }))
        .bg(rgb(if checked { t.check_checked_bg } else { t.panel }))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(t.check_checked_fg))
        .when(checked, |box_el| box_el.child("✓"))
}

const PROXY_OVERRIDE_ROW_HEIGHT: f32 = 54.;

fn proxy_source_summary(proxy: EffectiveProxy) -> String {
    let label = proxy.short_label();
    match proxy.source {
        EffectiveProxySource::RepositoryInherited { matched_repo_root } => {
            let name = Path::new(&matched_repo_root)
                .file_name()
                .map(|name| name.to_string_lossy())
                .unwrap_or_else(|| matched_repo_root.as_str().into());
            format!("{} {name} · {label}", tr!(SETTINGS_INHERITED))
        }
        EffectiveProxySource::RepositoryExplicit { .. } => {
            format!("{} · {label}", tr!(SETTINGS_REPOSITORY_OVERRIDE))
        }
        EffectiveProxySource::Global => {
            format!("{} · {label}", tr!(SETTINGS_GLOBAL_DEFAULT_SETTINGS))
        }
        EffectiveProxySource::SystemDefault => tr!(SETTINGS_GIT_ENVIRONMENT_PROXY).to_owned(),
    }
}

fn proxy_override_row(root: &str, rule: &RepoProxyRule, cx: &mut Context<DesktopView>) -> Div {
    let path = PathBuf::from(root);
    let display_path = githalo::platform::display_path(&path);
    let name = display_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.to_owned());
    let edit_path = path.clone();
    let edit_name = name.clone();
    let (label, color, use_mono) = match rule {
        RepoProxyRule::Direct => (tr!(COMMON_DIRECT).to_owned(), theme().link, false),
        RepoProxyRule::Custom(url) => (redact_proxy_url(url), theme().brand_text, true),
    };
    div()
        .h(px(PROXY_OVERRIDE_ROW_HEIGHT))
        .w_full()
        .border_t_1()
        .border_color(rgb(theme().border))
        .px(px(14.))
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            elide(name)
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(
                            elide(label)
                                .flex_1()
                                .when(use_mono, |el| el.font_family(mono_font()))
                                .text_size(px(11.))
                                .text_color(rgb(color)),
                        ),
                )
                .child(
                    elide(display_path.to_string_lossy().into_owned())
                        .text_size(px(11.))
                        .text_color(rgb(theme().subtle)),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .gap(px(5.))
                .child(
                    text_button(
                        (
                            gpui::ElementId::from(root.to_owned()),
                            "edit-proxy-override",
                        ),
                        tr!(COMMON_EDIT),
                        false,
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_proxy_dialog(
                            Some((None, edit_name.clone(), edit_path.clone())),
                            true,
                            window,
                            cx,
                        );
                    })),
                )
                .child(
                    text_button(
                        (
                            gpui::ElementId::from(root.to_owned()),
                            "remove-proxy-override",
                        ),
                        tr!(COMMON_REMOVE),
                        false,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.remove_repo_proxy_override(&path, cx);
                    })),
                ),
        )
}

fn proxy_info_banner(title: String, detail: Option<String>, bg: u32, border: u32, fg: u32) -> Div {
    div()
        .px(px(10.))
        .py(px(7.))
        .rounded(px(6.))
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(11.5))
                .line_height(px(16.))
                .text_color(rgb(fg))
                .child(title),
        )
        .when_some(detail, |col, text| {
            col.child(
                elide(text)
                    .font_family(mono_font())
                    .text_size(px(10.5))
                    .text_color(rgb(theme().muted)),
            )
        })
}
