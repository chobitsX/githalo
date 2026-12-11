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
    LanguagePreference, is_zh, tr,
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
    data_ptr: usize,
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
    fn build(data: &Arc<FileInspectData>, light: bool) -> (Self, Vec<String>) {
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

        // Seed commit subjects from `file_history_at` as fallback alongside porcelain summaries.
        let history_subjects: HashMap<&str, &str> = data
            .commits
            .iter()
            .map(|c| (c.oid.as_str(), c.subject.as_str()))
            .collect();

        let mut rows = Vec::with_capacity(data.blame.len());
        let mut highlight_lines = Vec::with_capacity(data.blame.len());
        let mut commits: HashMap<String, BlameCommitSummary> = HashMap::new();
        let mut prev_oid: Option<&str> = None;

        for line in &data.blame {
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

        (
            Self {
                data_ptr: Arc::as_ptr(data) as usize,
                light,
                rows,
                commits,
                syntax: Rc::new(OnceCell::new()),
                filter_cache: RefCell::new(FileInspectFilterCache::default()),
            },
            highlight_lines,
        )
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
                .commits
                .iter()
                .enumerate()
                .filter(|(_, c)| {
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
struct CompareDiffLinesCache {
    diff_ptr: usize,
    diff_len: usize,
    lines: Rc<Vec<CompareDiffLine>>,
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
    diff_cache: RefCell<CompareDiffLinesCache>,
}

pub(super) struct TagsDialog {
    pub(super) target: WorktreeTarget,
    pub(super) highlight_tag: Option<String>,
    pub(super) selected_remote: Option<String>,
    pub(super) scroll: UniformListScrollHandle,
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
                tr(
                    "仓库地址（HTTPS / SSH / 本地路径）",
                    "Repository URL (HTTPS / SSH / local path)",
                ),
                String::new(),
                false,
                cx,
            )
        });
        let dest_input = cx.new(|cx| {
            TextField::new(
                tr(
                    "目标空目录路径（绝对路径）",
                    "Empty destination directory (absolute path)",
                ),
                default_dir,
                false,
                cx,
            )
        });
        let branch_input = cx.new(|cx| {
            TextField::new(
                tr(
                    "可选：指定检出分支（留空使用默认分支）",
                    "Optional: branch to checkout (default if empty)",
                ),
                String::new(),
                false,
                cx,
            )
        });
        let proxy_url_input = cx.new(|cx| {
            TextField::new(
                tr(
                    "http://127.0.0.1:7890 或 socks5h://127.0.0.1:1080",
                    "http://127.0.0.1:7890 or socks5h://127.0.0.1:1080",
                ),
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
            prompt: Some(tr("选择克隆目标目录", "Select Clone Destination").into()),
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
            prompt: Some(tr("选择新仓库目录", "Select Repository Directory").into()),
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
                tr(
                    "新仓库目录路径（绝对路径）",
                    "New repository directory (absolute path)",
                ),
                String::new(),
                false,
                cx,
            )
        });
        let branch_input = cx.new(|cx| {
            TextField::new(
                tr("初始分支名", "Initial branch"),
                "main".to_owned(),
                false,
                cx,
            )
        });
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
                tr(
                    "远端名称（如 origin / upstream）",
                    "Remote name (e.g. origin / upstream)",
                ),
                String::new(),
                false,
                cx,
            )
        });
        let url_input = cx.new(|cx| {
            TextField::new(
                tr("远端地址（URL 或本地路径）", "Remote URL or local path"),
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

    pub(super) fn clone_repo_dialog(&self, form: &CloneRepoForm, cx: &mut Context<Self>) -> Div {
        let enabled = !self.workspace.repo_ops.admin_busy;
        let has_default_dir = !self.default_clone_dir.trim().is_empty();
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(cx.listener(|view, _: &Confirm, window, cx| view.submit_clone(window, cx)))
            .child(dialog_heading(tr(
                "克隆远程仓库（Clone）",
                "Clone Repository",
            )))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(tr("远端地址", "Remote URL")),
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
                            .child(tr("本地目标目录", "Destination directory")),
                    )
                    .when(has_default_dir && !form.dest_customized, |row| {
                        row.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme().subtle))
                                .child(tr(
                                    "已按默认仓库目录自动补全",
                                    "Auto-filled from default directory",
                                )),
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
                        text_button("clone-browse-dest", tr("浏览…", "Browse…"), false)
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
                        .child(tr(
                            "提示：可在「偏好设置 → Git 设置」中配置默认本地仓库目录",
                            "Tip: Set a default repository directory in Settings → Git",
                        )),
                )
            })
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(tr("分支名称", "Branch name")),
            )
            .child(form.branch_input.clone())
            .child(self.clone_proxy_section(form, cx))
            .children(
                form.error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(self.review_buttons(
                "confirm-clone-repo",
                tr("开始克隆", "Clone"),
                enabled,
                Self::submit_clone,
                cx,
            ))
    }

    fn clone_proxy_section(&self, form: &CloneRepoForm, cx: &mut Context<Self>) -> Div {
        let inherited_summary = (form.proxy_mode == CloneProxyMode::Inherit).then(|| {
            let dest = githalo::platform::repository_path_input(form.dest_input.read(cx).text());
            if self.proxy_settings_applying {
                tr("正在应用代理设置…", "Applying proxy settings…").to_owned()
            } else if dest.is_empty() {
                tr(
                    "填写目标目录后显示代理来源",
                    "Enter a destination to see its proxy source",
                )
                .to_owned()
            } else {
                proxy_source_summary(effective_proxy_for(Some(Path::new(dest))))
            }
        });
        let proxy_modes = [
            (CloneProxyMode::Inherit, tr("继承代理", "Inherit Proxy")),
            (CloneProxyMode::Direct, tr("强制直连", "Direct")),
            (CloneProxyMode::Custom, tr("自定义代理", "Custom Proxy")),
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
                            .child(tr("网络代理", "Network Proxy")),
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
                    .children(proxy_modes.into_iter().enumerate().map(|(idx, (mode, label))| {
                        let active = form.proxy_mode == mode;
                        segmented_option_tab(("clone-proxy-mode", idx), label, active).on_click(
                            cx.listener(move |view, _, _, cx| {
                                if let Some(Overlay::Dialog(Dialog::CloneRepo(form))) =
                                    &mut view.overlay
                                {
                                    form.proxy_mode = mode;
                                    form.error = None;
                                    cx.notify();
                                }
                            }),
                        )
                    })),
            )
            .when(form.proxy_mode == CloneProxyMode::Custom, |col| {
                col.child(form.proxy_url_input.clone()).child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(theme().subtle))
                        .child(tr(
                            "支持 http://、https://、socks5://、socks5h://（内网域名解析推荐 socks5h://）",
                            "Supports http://, https://, socks5://, socks5h:// (socks5h:// recommended for remote DNS)",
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
                                .child(tr(
                                    "克隆后保存为该仓库的独立代理设置",
                                    "Save as repository-specific proxy after clone",
                                )),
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
            || form.proxy_url_input.read(cx).is_composing()
        {
            return;
        }
        let url = form.url_input.read(cx).text().trim().to_owned();
        let dest = githalo::platform::repository_path_input(form.dest_input.read(cx).text());
        let branch = form.branch_input.read(cx).text().trim().to_owned();
        if url.is_empty() {
            form.error = Some(tr("请输入仓库地址", "Enter a repository URL").into());
            cx.notify();
            return;
        }
        if dest.is_empty() {
            form.error = Some(tr("请输入目标目录路径", "Enter a destination directory").into());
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
            .child(dialog_heading(tr(
                "初始化新 Git 仓库（Init）",
                "Initialize New Git Repository",
            )))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(tr("仓库目录", "Repository directory")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().min_w_0().child(form.dir_input.clone()))
                    .child(
                        text_button("init-browse-dir", tr("浏览…", "Browse…"), false)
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
                    .child(tr("分支名称", "Branch name")),
            )
            .child(form.branch_input.clone())
            .children(
                form.error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(self.review_buttons(
                "confirm-init-repo",
                tr("初始化并添加", "Initialize & Add"),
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
            form.error = Some(tr("请输入目标目录路径", "Enter a directory path").into());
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
            return div().flex().flex_col().gap(px(12.))
                .child(dialog_heading(tr("移除远端仓库？", "Remove remote?")))
                .child(review_detail(tr("远端名称","Remote"),remote.name.clone()))
                .child(review_detail(tr("地址","URL"),remote.fetch_url.clone()))
                .child(div().text_color(rgb(theme().muted)).child(tr("此操作会移除本地远端配置及其跟踪引用。服务器上的仓库会保留。","This removes the local remote and its tracking refs. The repository on the server is kept.")))
                .child(div().flex().justify_end().gap(px(8.))
                    .child(text_button("cancel-remove-remote",tr("取消","Cancel"),false).on_click(cx.listener(|v,_,_,cx|{v.cancel_admin_removal(cx);})))
                    .child(danger_button("confirm-remove-remote",tr("移除远端","Remove remote"),enabled).when(enabled,|b|b.on_click(cx.listener(move|v,_,_,cx|{
                        if !v.cancel_admin_removal(cx){return}
                        v.dispatch_repo_op(RepoOpAction::RemoveRemote{target:target.clone(),name:expected.name.clone()},cx);
                    })))));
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
                            danger_button(("remove-remote", idx), tr("删除", "Remove"), writable)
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
            Some(_) => {
                empty(tr("当前仓库未配置任何远端", "No remotes configured")).into_any_element()
            }
            None if state.remotes_loading => {
                empty(tr("正在读取远端配置…", "Loading remotes…")).into_any_element()
            }
            None => empty(tr("无法读取远端配置", "Unable to load remotes")).into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr(
                "管理远端仓库（Remotes）",
                "Manage Remotes",
            )))
            .child(review_detail(
                tr("仓库", "Repository"),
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
                            .child(tr("添加或更新远端", "Add or Update Remote")),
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
                                    tr("添加远端", "Add Remote"),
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
                                    tr("更新已有地址", "Update URL"),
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
                    text_button("close-remotes", tr("完成", "Done"), false).on_click(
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
            form.error = Some(tr("请填写远端名称与地址", "Enter both remote name and URL").into());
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
                tr(
                    "过滤作者 / Hash / 代码，或输入 :行号 跳转…",
                    "Filter author / hash / code, or :line to jump…",
                ),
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
                diff_cache: RefCell::new(CompareDiffLinesCache::default()),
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
                to_label: Some(tr("当前工作树", "Working Tree").to_owned()),
                to_working_tree: true,
                files_scroll: UniformListScrollHandle::new(),
                diff_scroll: UniformListScrollHandle::new(),
                diff_cache: RefCell::new(CompareDiffLinesCache::default()),
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(
            RepoOpAction::LoadCompareWorkingTree { target, from_oid },
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn open_blame_commit(
        &mut self,
        target: WorktreeTarget,
        oid: &str,
        short_oid: &str,
        path: PathBuf,
        force_diff_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay(window, cx);
        let in_loaded_log = !force_diff_tab && self.workspace.commits.iter().any(|c| c.oid == oid);
        if in_loaded_log {
            self.custom_tabs.active_id = None;
            self.deactivate_other_main_panes(cx);
            self.jump_to_commit_oid(oid, cx);
            return;
        }
        // Commit is older than the loaded log window or user held ⌘/Ctrl:
        // open its exact file diff in a dedicated tab so clicking a Blame hash never dead-ends.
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
        if !force_diff_tab {
            self.notice = Some(if is_zh() {
                format!("提交 {short_oid} 超出当前日志加载范围，已在新标签页打开该提交的文件差异")
            } else {
                format!(
                    "Commit {short_oid} is outside loaded log; opened its file diff in a new tab"
                )
            });
            cx.notify();
        }
    }

    pub(super) fn file_inspect_dialog(
        &self,
        dialog: &FileInspectDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.workspace.repo_ops;
        let data = state
            .file_inspect
            .as_ref()
            .filter(|d| d.target == dialog.target && d.path == dialog.path);
        let body_h = (viewport_height * 0.66).clamp(px(300.), px(640.));
        let light = app_theme::is_light();

        // Lazily build O(N) precomputed cache once per `(FileInspectData, theme)` and kick off
        // background `syntect` syntax highlighting so rendering is strictly O(viewport) / 120 FPS.
        let cached: Option<Rc<FileInspectViewCache>> = data.map(|inspect| {
            let ptr = Arc::as_ptr(inspect) as usize;
            let mut slot = dialog.cache.borrow_mut();
            let needs_rebuild = slot
                .as_ref()
                .is_none_or(|c| c.data_ptr != ptr || c.light != light);
            if needs_rebuild {
                let (view_cache, highlight_lines) = FileInspectViewCache::build(inspect, light);
                let rc = Rc::new(view_cache);
                if !highlight_lines.is_empty() {
                    let weak_syntax = Rc::downgrade(&rc.syntax);
                    let path_for_bg = dialog.path.clone();
                    cx.spawn(async move |this, cx| {
                        let spans = cx
                            .background_executor()
                            .spawn(async move {
                                let refs: Vec<&str> =
                                    highlight_lines.iter().map(String::as_str).collect();
                                syntax::highlight_code_lines_for_theme(&path_for_bg, &refs, light)
                            })
                            .await;
                        let _ = this.update(cx, |_, cx| {
                            if let Some(cell) = weak_syntax.upgrade() {
                                let _ = cell.set(spans);
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                *slot = Some(rc.clone());
                rc
            } else {
                slot.as_ref().unwrap().clone()
            }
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
        let history_total = data.map_or(0, |d| d.commits.len());
        let history_visible = filtered_history.as_ref().map_or(history_total, |v| v.len());

        let selected_oid = dialog.selected_oid.clone();
        let selected_summary = selected_oid
            .as_deref()
            .and_then(|oid| cached.as_ref().and_then(|c| c.commits.get(oid)));

        let body: AnyElement = match (data, cached.clone()) {
            (Some(_), Some(view_cache)) if dialog.show_blame => {
                if blame_visible == 0 {
                    div()
                        .h(body_h)
                        .rounded(px(8.))
                        .bg(rgb(theme().panel))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .child(empty(if blame_total == 0 {
                            tr(
                                "当前修订没有可显示的 Blame 归属信息",
                                "No Blame annotations available for this revision",
                            )
                        } else {
                            tr(
                                "没有匹配当前筛选条件的 Blame 行",
                                "No Blame lines match filter",
                            )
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
                                .child(tr("提交", "Commit")),
                        )
                        .child(
                            div()
                                .w(px(96.))
                                .px(px(4.))
                                .flex_shrink_0()
                                .child(tr("作者", "Author")),
                        )
                        .child(
                            div()
                                .w(px(84.))
                                .px(px(4.))
                                .flex_shrink_0()
                                .child(tr("日期", "Date")),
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
                                .child(tr("行号", "Line")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(10.))
                                .child(tr("代码内容", "Code")),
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
                                        let nav_short = row.short_oid.clone();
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
                                                if is_zh() {
                                                    format!(
                                                        "{} · {} · {}（归属 {} 行）\n点击查看提交 · {mod_key}点击查看此文件差异",
                                                        meta.short_oid,
                                                        meta.author,
                                                        meta.date,
                                                        meta.line_count
                                                    )
                                                } else {
                                                    format!(
                                                        "{} · {} · {} ({} lines)\nClick to locate commit · {mod_key}Click to open file diff",
                                                        meta.short_oid,
                                                        meta.author,
                                                        meta.date,
                                                        meta.line_count
                                                    )
                                                }
                                            } else if is_zh() {
                                                format!(
                                                    "{}  {}\n{} · {}（归属 {} 行）· 点击定位提交 / {mod_key}点击看差异",
                                                    meta.short_oid,
                                                    meta.summary,
                                                    meta.author,
                                                    meta.date,
                                                    meta.line_count
                                                )
                                            } else {
                                                format!(
                                                    "{}  {}\n{} · {} ({} lines) · Click to locate / {mod_key}Click for diff",
                                                    meta.short_oid,
                                                    meta.summary,
                                                    meta.author,
                                                    meta.date,
                                                    meta.line_count
                                                )
                                            }
                                        } else {
                                            tr(
                                                "点击定位此提交或查看差异",
                                                "Click to locate commit or view diff",
                                            )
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
                                                                view.open_blame_commit(
                                                                    nav_target.clone(),
                                                                    &nav_oid,
                                                                    nav_short.as_ref(),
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
                            tr(
                                "没有找到该文件的提交历史",
                                "No commit history found for this file",
                            )
                        } else {
                            tr("没有匹配当前筛选条件的提交记录", "No commits match filter")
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
                                    let c = commits_arc.commits.get(raw_idx)?;
                                    let short = c.oid.get(..8).unwrap_or(&c.oid).to_owned();
                                    let is_selected =
                                        list_selected.as_deref() == Some(c.oid.as_str());
                                    let avatar_bg = blame_avatar_color(&c.author);
                                    let initials = blame_author_initials(&c.author);

                                    let sel_oid = c.oid.clone();
                                    let sel_view = weak_view.clone();
                                    let jump_oid = c.oid.clone();
                                    let jump_view = weak_view.clone();
                                    let cmp_oid = c.oid.clone();
                                    let cmp_target = target_wt.clone();
                                    let cmp_path = file_path.clone();
                                    let cmp_view = weak_view.clone();
                                    let rev_oid = c.oid.clone();
                                    let rev_target = target_wt.clone();
                                    let rev_path = file_path.clone();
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
                                                                    .font_family(mono_font())
                                                                    .text_color(rgb(t.link))
                                                                    .child(short),
                                                            )
                                                            .child(c.author.clone())
                                                            .child("·")
                                                            .child(githalo::history::format_commit_time(
                                                                c, &now,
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
                                                            tr("与本地比较", "Compare Local"),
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
                                                            tr("查看版本", "Open Version"),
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
                                                            tr("定位提交", "Locate"),
                                                            false,
                                                            true,
                                                        )
                                                        .h(px(22.))
                                                        .px(px(7.))
                                                        .on_click(move |_, window, cx| {
                                                            cx.stop_propagation();
                                                            let _ =
                                                                jump_view.update(cx, |view, cx| {
                                                                    view.close_overlay(window, cx);
                                                                    view.jump_to_commit_oid(
                                                                        &jump_oid, cx,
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
                .child(empty(tr(
                    "正在并行读取文件历史与 Blame 归属…",
                    "Loading file history and Blame annotations…",
                )))
                .into_any_element(),
            (None, _) => div()
                .h(body_h)
                .rounded(px(8.))
                .bg(rgb(theme().panel))
                .border_1()
                .border_color(rgb(theme().border))
                .child(empty(tr("无法读取文件信息", "Unable to read file info")))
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
            if is_zh() {
                format!("Blame 归属 · {blame_total} 行")
            } else {
                format!("Blame · {blame_total} lines")
            }
        } else {
            tr("Blame 归属", "Blame").to_owned()
        };
        let history_tab_label = if history_total > 0 {
            if is_zh() {
                format!("文件历史 · {history_total} 条")
            } else {
                format!("History · {history_total}")
            }
        } else {
            tr("文件历史", "File History").to_owned()
        };

        let filter_badge = if dialog.show_blame && is_filtering_blame {
            Some(if is_zh() {
                format!("匹配 {blame_visible} / {blame_total} 行")
            } else {
                format!("{blame_visible} / {blame_total} lines")
            })
        } else if !dialog.show_blame && is_filtering_history {
            Some(if is_zh() {
                format!("匹配 {history_visible} / {history_total} 条")
            } else {
                format!("{history_visible} / {history_total} commits")
            })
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
                    let c = data.and_then(|d| d.commits.iter().find(|c| c.oid == oid));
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
            let jump_short = short.clone();
            let jump_target = dialog.target.clone();
            let jump_path = dialog.path.clone();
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
                            .child(if is_zh() {
                                format!("归属 {n} 行")
                            } else {
                                format!("{n} lines")
                            }),
                    )
                })
                .child(
                    command_button(
                        "inspect-copy-oid",
                        tr("复制 Hash", "Copy Hash"),
                        false,
                        true,
                    )
                    .h(px(24.))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_oid.clone()));
                        view.notice = Some(tr("已复制提交 Hash", "Copied commit hash").to_owned());
                        cx.notify();
                    })),
                )
                .child(
                    command_button(
                        "inspect-jump-log",
                        tr("在日志中定位", "Locate in Log"),
                        false,
                        true,
                    )
                    .h(px(24.))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_blame_commit(
                            jump_target.clone(),
                            &jump_oid,
                            jump_short.as_ref(),
                            jump_path.clone(),
                            false,
                            window,
                            cx,
                        );
                    })),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(rgb(theme().subtle))
                .child(tr(
                    concat!(
                        "点击蓝色提交 Hash 直达该提交（",
                        primary_key!(),
                        "点击新标签页看差异）· 点击行内高亮同提交归属行 · 输入 :行号 跳行"
                    ),
                    concat!(
                        "Click commit hash to open commit (",
                        primary_key!(),
                        "Click for diff tab) · Click row to highlight commit · Type :line to jump"
                    ),
                ))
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
                        icon_button("close-file-inspect-x", Icon::Close, tr("关闭", "Close"))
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
                                tr("清除高亮", "Clear Highlight"),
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
                        text_button("close-file-inspect", tr("关闭", "Close"), false).on_click(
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
                tr("当前工作树", "Working Tree").to_owned()
            } else {
                dialog.to_oid.get(..8).unwrap_or(&dialog.to_oid).to_owned()
            }
        });
        let to_wt = dialog.to_working_tree;

        let body: AnyElement = match data {
            Some(data) => {
                let left_content: AnyElement = if data.files.is_empty() {
                    empty(if to_wt {
                        tr(
                            "与当前工作树没有文件差异",
                            "No differences with Working Tree",
                        )
                    } else {
                        tr(
                            "两次修订之间没有文件差异",
                            "No file differences between revisions",
                        )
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
                                        .child(elide(file.path.display().to_string()).flex_1())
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
                    .w(px(240.))
                    .h(body_h)
                    .flex_shrink_0()
                    .rounded(px(6.))
                    .bg(rgb(theme().panel))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .p(px(5.))
                    .child(left_content);

                let right_content: AnyElement = if state.compare_diff_loading {
                    div()
                        .p(px(4.))
                        .text_color(rgb(theme().subtle))
                        .child(tr("正在读取差异…", "Loading diff…"))
                        .into_any_element()
                } else if let Some(diff) = &data.diff {
                    let cached_lines: Rc<Vec<CompareDiffLine>> = {
                        let ptr = diff.as_ptr() as usize;
                        let len = diff.len();
                        let mut cache = dialog.diff_cache.borrow_mut();
                        if cache.diff_ptr == ptr && cache.diff_len == len {
                            Rc::clone(&cache.lines)
                        } else {
                            let parsed: Vec<CompareDiffLine> = diff
                                .lines()
                                .map(|line| {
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
                                    CompareDiffLine { kind, text }
                                })
                                .collect();
                            let rc = Rc::new(parsed);
                            cache.diff_ptr = ptr;
                            cache.diff_len = len;
                            cache.lines = Rc::clone(&rc);
                            rc
                        }
                    };
                    let line_count = cached_lines.len();
                    uniform_list("compare-diff-lines", line_count, move |range, _, _| {
                        let t = theme();
                        range
                            .filter_map(|idx| {
                                let line = cached_lines.get(idx)?;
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
                    .track_scroll(&dialog.diff_scroll)
                    .size_full()
                    .into_any_element()
                } else {
                    div()
                        .p(px(4.))
                        .text_color(rgb(theme().subtle))
                        .child(tr(
                            "点击左侧文件查看差异",
                            "Select a file on the left to inspect diff",
                        ))
                        .into_any_element()
                };

                let right = div()
                    .flex_1()
                    .min_w_0()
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

                div()
                    .flex()
                    .gap(px(8.))
                    .min_w_0()
                    .child(left)
                    .child(right)
                    .into_any_element()
            }
            None if state.compare_loading => div()
                .h(body_h)
                .child(empty(tr("正在比较文件变更…", "Comparing file changes…")))
                .into_any_element(),
            None => div()
                .h(body_h)
                .child(empty(tr(
                    "无法读取比较结果",
                    "Unable to load comparison result",
                )))
                .into_any_element(),
        };

        let selected_compare_file = data.and_then(|d| d.selected_file.clone());
        let fs_target = dialog.target.clone();
        let fs_from = dialog.from_oid.clone();
        let fs_to = dialog.to_oid.clone();
        let fs_from_label = from_short.clone();
        let fs_to_label = to_short.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(dialog_heading(if to_wt {
                        tr(
                            "与工作树对比（Diff with Working Tree）",
                            "Diff with Working Tree",
                        )
                    } else {
                        tr("修订比较（Compare Revisions）", "Compare Revisions")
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
                                tr("全屏全文对比", "Fullscreen Full-File"),
                                true,
                                true,
                            )
                            .h(px(23.))
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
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
                                    }
                                },
                            )),
                        )
                    }),
            )
            .child(body)
            .child(
                div().flex().justify_end().child(
                    text_button("close-compare-revisions", tr("关闭", "Close"), false).on_click(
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
                .child(tr(
                    "未配置远端，无法推送标签（可在 Remotes 中添加）",
                    "No remote configured for pushing tags (add one in Remotes)",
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
                        .child(tr("推送目标远端：", "Push remote:")),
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
                .child(tr("正在读取标签列表…", "Loading tags…"))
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
                                                    tr("推送", "Push"),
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
                                                    tr("删除…", "Delete…"),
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
                .child(tr(
                    "当前仓库尚无本地标签（可在提交日志右键某条提交新建标签）",
                    "No local tags yet (right-click a commit in Log to create one)",
                ))
                .into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr(
                "标签管理与推送（Tags）",
                "Manage & Push Tags",
            )))
            .child(review_detail(
                tr("仓库", "Repository"),
                githalo::platform::display_path(&dialog.target.root)
                    .display()
                    .to_string(),
            ))
            .child(remote_selector)
            .child(list_view)
            .child(
                div().flex().justify_end().child(
                    text_button("close-tags-dialog", tr("关闭", "Close"), false).on_click(
                        cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                    ),
                ),
            )
    }

    pub(super) fn open_settings_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.settings_section {
            SettingsSection::General => self.refresh_global_git_probe(cx),
            SettingsSection::CodeAndDiff => self.ensure_monospace_fonts_cached(window),
            _ => {}
        }
        self.open_confirmation(Dialog::Settings, window, cx);
    }

    pub(super) fn open_code_diff_settings_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_section = SettingsSection::CodeAndDiff;
        self.ensure_monospace_fonts_cached(window);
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
                tr(
                    "已移除项目 Git 覆盖，改用默认 Git",
                    "Removed repository Git override; using default Git",
                )
                .to_owned(),
                cx,
            );
        }
    }

    pub(super) fn clear_global_git_path(&mut self, cx: &mut Context<Self>) {
        if !self.git_path.is_empty() {
            self.git_path.clear();
            self.apply_and_save_git_paths(
                tr(
                    "已恢复使用系统 PATH 中的默认 Git",
                    "Restored default Git from system PATH",
                )
                .to_owned(),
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
            tr(
                "输入 WSL2 内的 Linux Git 路径（如 /usr/bin/git）；留空自动使用发行版默认 git",
                "Linux git path inside WSL2 (e.g. /usr/bin/git); empty uses distro default",
            )
        } else if cfg!(windows) {
            tr(
                "输入 Git 安装目录（如 C:\\Program Files\\Git）或 git.exe 路径；留空使用默认",
                "Git install dir (e.g. C:\\Program Files\\Git) or git.exe; empty for default",
            )
        } else {
            tr(
                "输入 Git 安装目录（如 /opt/homebrew）或 git 可执行文件路径；留空使用默认",
                "Git install dir (e.g. /opt/homebrew) or git binary path; empty for default",
            )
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
            let result = rx.recv().await.unwrap_or_else(|_| {
                Err(tr(
                    "无法完成 Git 版本检测",
                    "Could not finish checking the Git version",
                )
                .into())
            });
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
                    tr("选择 Git 可执行文件", "Select Git Executable")
                } else {
                    tr("选择 Git 安装目录", "Select Git Installation Directory")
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
                if is_zh() {
                    format!("配置项目 Git 版本 · {name}")
                } else {
                    format!("Configure Git Version · {name}")
                },
                githalo::platform::display_path(root)
                    .to_string_lossy()
                    .into_owned(),
            ),
            None => (
                tr("配置全局默认 Git 目录", "Configure Default Git Path").to_owned(),
                tr(
                    "应用于所有未单独覆盖的项目（留空则使用系统 PATH 中的 git）",
                    "Applies to all repositories without a per-project override (empty uses git from PATH)",
                )
                .to_owned(),
            ),
        };

        let inheritance_hint = dialog.repo.as_ref().and_then(|(_, _, root)| {
            let direct = self.lookup_repo_git_override(root);
            if direct.is_some() {
                return None;
            }
            match effective_override_for(root) {
                Some(eff) if eff.inherited => Some(if is_zh() {
                    format!(
                        "当前未单独设置，正继承父目录（{}）的配置：{}",
                        eff.matched_repo_root, eff.configured_git_path
                    )
                } else {
                    format!(
                        "Inheriting parent override ({}): {}",
                        eff.matched_repo_root, eff.configured_git_path
                    )
                }),
                _ if wsl_distro.is_some() => {
                    let distro = wsl_distro.as_deref().unwrap_or("WSL2");
                    Some(if is_zh() {
                        format!(
                            "当前仓库位于 WSL2（{distro}），留空将自动调用该发行版内置 Git（不跟随 Windows 全局 Git）"
                        )
                    } else {
                        format!(
                            "WSL2 ({distro}) repository: empty automatically uses the distribution's native git (does not inherit Windows global Git)"
                        )
                    })
                }
                _ => Some(if !self.git_path.trim().is_empty() {
                    if is_zh() {
                        format!("当前跟随全局默认 Git：{}", self.git_path)
                    } else {
                        format!("Following global Git: {}", self.git_path)
                    }
                } else {
                    tr(
                        "当前跟随全局默认（系统 PATH 中的 git）",
                        "Following global default (git from system PATH)",
                    )
                    .to_owned()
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
                .child(tr("正在检测 Git 版本…", "Probing Git executable…"))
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
                                    if is_zh() {
                                        format!(
                                            "已检测到 WSL2（{distro}）默认：{}",
                                            info.version_line
                                        )
                                    } else {
                                        format!("WSL2 ({distro}) default: {}", info.version_line)
                                    }
                                } else if is_zh() {
                                    format!("已检测到系统默认：{}", info.version_line)
                                } else {
                                    format!("System default: {}", info.version_line)
                                }
                            } else {
                                info.version_line.clone()
                            }),
                    )
                    .child(
                        div()
                            .font_family(mono_font())
                            .text_size(px(10.5))
                            .text_color(rgb(theme().muted))
                            .child(info.executable.to_string_lossy().into_owned()),
                    ),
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
                            .child(tr(
                                "Git 目录或可执行文件路径",
                                "Git directory or executable path",
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                text_button(
                                    "git-path-browse-dir",
                                    tr("选择目录…", "Folder…"),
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
                                    tr("选择文件…", "File…"),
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
                                        tr("使用 WSL2 默认", "Use WSL2 Default")
                                    } else {
                                        tr("取消项目覆盖", "Use Global Default")
                                    }
                                } else {
                                    tr("恢复系统默认", "Use System PATH")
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
                                text_button("cancel-git-path", tr("取消", "Cancel"), false)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        if return_to_settings {
                                            view.open_settings_dialog(window, cx);
                                        } else {
                                            view.close_overlay(window, cx);
                                        }
                                    })),
                            )
                            .child(
                                text_button("save-git-path", tr("保存", "Save"), true).on_click(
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
                None => Some(
                    tr(
                        "请等待 Git 版本检测完成",
                        "Wait for the Git version check to finish",
                    )
                    .into(),
                ),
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
                    if is_zh() {
                        format!("已移除「{name}」的独立 Git 配置，改用默认 Git")
                    } else {
                        format!("Cleared custom Git path for {name}")
                    }
                } else {
                    self.repo_git_paths
                        .insert(root.to_string_lossy().into_owned(), raw);
                    if is_zh() {
                        format!("已为「{name}」更新 Git 路径")
                    } else {
                        format!("Updated Git path for {name}")
                    }
                }
            }
            None => {
                self.git_path = raw.clone();
                if raw.is_empty() {
                    tr(
                        "已恢复使用系统 PATH 中的默认 Git",
                        "Restored default Git from system PATH",
                    )
                    .to_owned()
                } else {
                    tr("已更新全局默认 Git 路径", "Updated default Git path").to_owned()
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
        let notice = if is_zh() {
            format!("已保存新克隆仓库的独立代理设置：{summary}")
        } else {
            format!("Saved repository proxy override for cloned repo: {summary}")
        };
        self.apply_and_save_proxy_settings(notice, cx);
    }

    fn apply_and_save_proxy_settings(&mut self, notice: String, cx: &mut Context<Self>) {
        self.repo_proxy_roots = self.repo_proxies.keys().cloned().collect();
        let settings = self.current_proxy_settings();
        let update = begin_settings_update();
        let (saved_tx, saved_rx) = async_channel::bounded(1);
        self.save_preferences_with_completion(Some(saved_tx));
        self.notice = Some(tr("正在应用代理设置…", "Applying proxy settings…").to_owned());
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
            let saved = saved_rx.recv().await.unwrap_or_else(|_| {
                Err(tr("偏好写入任务不可用", "Preferences writer unavailable").to_owned())
            });
            let _ = view.update(cx, |view, cx| {
                if view.proxy_settings_generation == generation {
                    view.notice = Some(match saved {
                        Ok(()) => notice,
                        Err(error) => format!(
                            "{} ({error})",
                            tr(
                                "代理设置已在本次运行中生效，保存失败",
                                "Proxy settings applied for this session. Saving failed",
                            )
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
                tr(
                    "已移除仓库代理覆盖，恢复继承代理",
                    "Removed repository proxy override and restored inheritance",
                )
                .to_owned(),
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
                tr(
                    "已恢复使用系统与 Git 默认网络设置",
                    "Restored system & Git default proxy behavior",
                )
                .to_owned(),
                cx,
            );
        }
    }

    fn toggle_proxy_apply_to_updates(&mut self, cx: &mut Context<Self>) {
        self.proxy_apply_to_updates = !self.proxy_apply_to_updates;
        let notice = if self.proxy_apply_to_updates {
            tr(
                "已开启：软件更新将使用全局代理设置",
                "Enabled global proxy policy for software updates",
            )
            .to_owned()
        } else {
            tr(
                "已关闭：软件更新恢复使用系统代理检测",
                "Disabled custom proxy for software updates; using system detection",
            )
            .to_owned()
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

        let url_input = cx.new(|cx| {
            TextField::new(
                tr(
                    "http://127.0.0.1:7890 或 socks5h://127.0.0.1:1080",
                    "http://127.0.0.1:7890 or socks5h://127.0.0.1:1080",
                ),
                initial_url,
                false,
                cx,
            )
        });
        let no_proxy_input = cx.new(|cx| {
            TextField::new(
                tr(
                    "可选：localhost,127.0.0.1,.corp.local",
                    "Optional: localhost,127.0.0.1,.corp.local",
                ),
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
            let result = rx.recv().await.unwrap_or_else(|_| {
                Err(tr("代理连通性测试中断", "Proxy connectivity probe interrupted").into())
            });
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
                if is_zh() {
                    format!("配置项目网络代理 · {name}")
                } else {
                    format!("Configure Repository Proxy · {name}")
                },
                githalo::platform::display_path(root)
                    .to_string_lossy()
                    .into_owned(),
            ),
            None => (
                tr("配置全局默认网络代理", "Configure Default Network Proxy").to_owned(),
                tr(
                    "作用于所有未单独覆写的 Git 仓库（支持 HTTP / HTTPS / SOCKS5）",
                    "Applies to all repositories without a per-repo override (HTTP / HTTPS / SOCKS5)",
                )
                .to_owned(),
            ),
        };

        let inheritance_hint = dialog
            .repo
            .as_ref()
            .filter(|_| dialog.mode == ProxyDialogMode::Default)
            .map(|(_, _, root)| {
                if self.proxy_settings_applying {
                    tr("正在应用代理设置…", "Applying proxy settings…").to_owned()
                } else {
                    proxy_source_summary(inherited_proxy_for(root))
                }
            });

        let mode_options = if is_repo {
            [
                (ProxyDialogMode::Default, tr("继承代理", "Inherit Proxy")),
                (ProxyDialogMode::Direct, tr("强制直连", "Direct")),
                (ProxyDialogMode::Custom, tr("自定义代理", "Custom Proxy")),
            ]
        } else {
            [
                (
                    ProxyDialogMode::Default,
                    tr("跟随系统默认", "System Default"),
                ),
                (ProxyDialogMode::Direct, tr("强制直连", "Direct")),
                (ProxyDialogMode::Custom, tr("自定义代理", "Custom Proxy")),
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
                if is_zh() {
                    format!(
                        "该仓库 .git/config 已有本地 http.proxy（{local_proxy}）；选择「强制直连」或「自定义代理」将在运行时覆盖它，不会改写 .git/config"
                    )
                } else {
                    format!(
                        "Local .git/config defines http.proxy ({local_proxy}); selecting Direct or Custom overrides it at runtime without modifying .git/config"
                    )
                }
            });

        let ssh_only_note = dialog
            .inspection
            .as_ref()
            .filter(|insp| insp.ssh_only_remotes)
            .map(|_| {
                tr(
                    "检测到当前仓库仅配置了 SSH 远端：此处代理仅对 HTTP/HTTPS 远端与 Git LFS 生效；SSH 远端请通过 ~/.ssh/config 的 ProxyCommand 配置",
                    "This repository currently uses SSH remotes only: HTTP/SOCKS proxies apply only to HTTP/HTTPS remotes and Git LFS; configure SSH proxies via ProxyCommand in ~/.ssh/config",
                )
                .to_owned()
            });

        let wsl_nat_note = wsl_distro.as_deref().map(|distro| {
            if is_zh() {
                format!(
                    "WSL2（{distro}）提示：若代理运行在 Windows 宿主机且 WSL2 为 NAT 网络模式，127.0.0.1 无法直连宿主机，请使用镜像网络或宿主机 IP"
                )
            } else {
                format!(
                    "WSL2 ({distro}) tip: in NAT networking mode, 127.0.0.1 cannot reach proxies on the Windows host; use mirrored networking or the host IP"
                )
            }
        });

        let tests_remote = dialog
            .inspection
            .as_ref()
            .is_some_and(|insp| insp.sample_http_remote.is_some());
        let can_test = dialog.mode == ProxyDialogMode::Custom || tests_remote;

        let probing = dialog.probe_cancel.is_some();
        let probe_banner = if probing {
            Some(proxy_info_banner(
                if tests_remote {
                    tr("正在连接 Git 远端…", "Connecting to the Git remote…")
                } else {
                    tr("正在测试代理端口…", "Testing the proxy port…")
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
                            .child(tr("代理策略", "Proxy Policy")),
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
                            tr(
                                "将使用全局代理策略或父仓库继承规则，不单独覆盖此仓库。",
                                "Follows the global proxy settings or parent repository inheritance.",
                            )
                        } else {
                            tr(
                                "完全尊重系统代理环境变量与用户 .gitconfig 配置，GitHalo 不做额外注入。",
                                "Respects system environment proxy variables and .gitconfig without overrides.",
                            )
                        }),
                )
            })
            .when(dialog.mode == ProxyDialogMode::Direct, |col| {
                col.child(proxy_info_banner(
                    tr(
                        "强制直连：忽略系统环境变量、全局代理及 .gitconfig 中的 http.proxy，适合内网或直连仓库。",
                        "Direct mode bypasses system proxy variables, global proxy, and .gitconfig http.proxy.",
                    )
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
                                        .child(tr("代理服务器地址", "Proxy Server URL")),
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
                                            .child(tr(
                                                "绕过代理的主机列表（No Proxy）",
                                                "Bypass Proxy Hosts (No Proxy)",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(rgb(theme().subtle))
                                            .child(tr("逗号分隔", "Comma-separated")),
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
                            .child(tr(
                                "代理凭据会以明文保存在本机偏好设置中。状态和错误提示会隐藏密码。",
                                "Proxy credentials are stored as plain text in local preferences. Status and error messages mask the password.",
                            )),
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
                                            tr("测试中…", "Testing…")
                                        } else if tests_remote {
                                            tr("测试 Git 远端", "Test Git Remote")
                                        } else {
                                            tr("测试代理端口", "Test Proxy Port")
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
                                            tr("恢复继承", "Restore Inheritance")
                                        } else {
                                            tr("恢复系统默认", "Use System")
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
                                text_button("cancel-proxy-config", tr("取消", "Cancel"), false)
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        if return_to_settings {
                                            view.open_settings_dialog(window, cx);
                                        } else {
                                            view.close_overlay(window, cx);
                                        }
                                    })),
                            )
                            .child(
                                text_button("save-proxy-config", tr("保存", "Save"), true)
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
                        if is_zh() {
                            format!("已移除「{name}」的独立代理配置，恢复继承代理")
                        } else {
                            format!("Cleared proxy override for {name}")
                        }
                    }
                    Some(rule) => {
                        let summary = rule.display_value();
                        self.repo_proxies
                            .insert(root.to_string_lossy().into_owned(), rule);
                        if is_zh() {
                            format!("已更新「{name}」代理策略：{summary}")
                        } else {
                            format!("Updated proxy for {name}: {summary}")
                        }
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
                    GlobalProxyMode::System => tr(
                        "已恢复使用系统与 Git 默认网络设置",
                        "Restored system & Git default proxy behavior",
                    )
                    .to_owned(),
                    GlobalProxyMode::Direct => tr(
                        "全局网络策略已设为强制直连",
                        "Global proxy policy set to Direct",
                    )
                    .to_owned(),
                    GlobalProxyMode::Custom => {
                        let safe = redact_proxy_url(&self.proxy_url);
                        if is_zh() {
                            format!("已更新全局代理：{safe}")
                        } else {
                            format!("Updated global proxy: {safe}")
                        }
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
        let nav_items = [
            (
                SettingsSection::Appearance,
                Icon::Eye,
                tr("外观与语言", "Appearance & language"),
            ),
            (
                SettingsSection::CodeAndDiff,
                Icon::Compare,
                tr("代码与差异", "Code & Diff"),
            ),
            (
                SettingsSection::General,
                Icon::Branch,
                tr("Git 设置", "Git"),
            ),
            (
                SettingsSection::NetworkProxy,
                Icon::Globe,
                tr("网络代理", "Network Proxy"),
            ),
            (
                SettingsSection::Workspace,
                Icon::PanelLeft,
                tr("工作区布局", "Workspace"),
            ),
            (
                SettingsSection::Updates,
                Icon::Download,
                tr("更新", "Updates"),
            ),
            (
                SettingsSection::Shortcuts,
                Icon::Target,
                tr("快捷键", "Shortcuts"),
            ),
        ];

        let (page_title, page_subtitle) = match active_section {
            SettingsSection::Appearance => (
                tr("外观与语言", "Appearance & language"),
                tr(
                    "选择主题、缩放比例与显示语言",
                    "Choose a theme, interface scale and display language",
                ),
            ),
            SettingsSection::CodeAndDiff => (
                tr("代码与差异", "Code & Diff"),
                tr(
                    "统一配置代码字体、字号、行距、Tab 宽度、Diff 行为与编辑器默认项",
                    "Configure code typography, tab width, diff behavior & editor defaults",
                ),
            ),
            SettingsSection::General => (
                tr("Git 设置", "Git Settings"),
                tr(
                    "配置拉取策略、自动获取、默认仓库目录及 Git 安装路径",
                    "Configure pull strategy, auto-fetch, default repository directory, and Git executables",
                ),
            ),
            SettingsSection::NetworkProxy => (
                tr("网络代理", "Network Proxy"),
                tr(
                    "管理 HTTP、HTTPS 和 SOCKS5 代理",
                    "Manage HTTP, HTTPS, and SOCKS5 proxies",
                ),
            ),
            SettingsSection::Updates => (
                tr("软件更新", "Software updates"),
                tr("当前版本与自动检查", "Current version and automatic checks"),
            ),
            SettingsSection::Workspace => (
                tr("工作区与面板布局", "Workspace & Layout"),
                tr(
                    "自定义侧边栏分支抽屉、日志分栏及提交详情位置",
                    "Customize branch panels and commit details layout",
                ),
            ),
            SettingsSection::Shortcuts => (
                tr("键盘快捷键", "Keyboard Shortcuts"),
                tr(
                    "常用导航、Git 操作与编辑快捷键速查",
                    "Quick reference for navigation, Git actions, and editor shortcuts",
                ),
            ),
        };

        let left_rail = div()
            .w(px(188.))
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
                    .px(px(14.))
                    .pt(px(15.))
                    .pb(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(
                        div()
                            .size(px(28.))
                            .rounded(px(7.))
                            .bg(rgb(theme().brand_bg))
                            .border_1()
                            .border_color(rgb(theme().brand_border))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(Icon::Settings, theme().brand)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme().text))
                                    .child(tr("偏好设置", "Preferences")),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(theme().subtle))
                                    .child("GitHalo"),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .px(px(8.))
                    .py(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(nav_items.into_iter().enumerate().map(
                        |(idx, (section, ico, label))| {
                            let selected = active_section == section;
                            div()
                                .id(("settings-nav", idx))
                                .role(Role::Tab)
                                .aria_label(label)
                                .aria_selected(selected)
                                .tab_index(0)
                                .relative()
                                .h(px(32.))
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
                                .text_size(px(12.5))
                                .text_color(rgb(if selected {
                                    theme().text
                                } else {
                                    theme().muted
                                }))
                                .when(selected, |item| {
                                    item.font_weight(FontWeight::MEDIUM).child(selection_bar())
                                })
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
                                    view.settings_section = section;
                                    if section == SettingsSection::CodeAndDiff {
                                        view.ensure_monospace_fonts_cached(window);
                                    }
                                    if section == SettingsSection::General
                                        && view.git_probe_cache.is_none()
                                        && !view.git_probing
                                    {
                                        view.refresh_global_git_probe(cx);
                                    }
                                    cx.notify();
                                }))
                        },
                    )),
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
                            .child(tr("关于", "About"))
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
            SettingsSection::Shortcuts => self.settings_shortcuts_pane().into_any_element(),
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
                    .h(px(56.))
                    .flex_shrink_0()
                    .px(px(22.))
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
                                    .text_size(px(14.5))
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
                            .aria_label(tr("关闭设置", "Close Settings"))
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
                    .id("settings-scroll-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(22.))
                    .py(px(18.))
                    .child(body_content),
            )
            .child(
                div()
                    .h(px(44.))
                    .flex_shrink_0()
                    .px(px(22.))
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
                                if proxy_applying {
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
                                        tr("正在应用代理设置…", "Applying proxy settings…")
                                    } else {
                                        tr("更改将自动保存", "Changes save automatically")
                                    }),
                            ),
                    )
                    .child(
                        text_button("close-settings-dialog", tr("完成", "Done"), true).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    ),
            );

        div()
            .flex()
            .w_full()
            .h_full()
            .min_h_0()
            .child(left_rail)
            .child(right_pane)
    }

    fn settings_appearance_pane(&self, cx: &mut Context<Self>) -> Div {
        let row = |name: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .py(px(15.))
                .border_b_1()
                .border_color(rgb(theme().border))
                .child(div().font_weight(FontWeight::MEDIUM).child(name))
                .child(control)
        };
        let themes = [
            (ThemePreference::System, tr("跟随系统", "System")),
            (ThemePreference::Light, tr("浅色", "Light")),
            (ThemePreference::Dark, tr("深色", "Dark")),
        ];
        let langs = [
            (LanguagePreference::System, tr("跟随系统", "System")),
            (LanguagePreference::ZhCn, "简体中文"),
            (LanguagePreference::EnUs, "English"),
        ];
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
            .child(row(
                tr("主题", "Theme"),
                choices()
                    .children(themes.into_iter().enumerate().map(|(i, (value, label))| {
                        text_button(("settings-theme", i), label, self.theme_pref == value)
                            .aria_selected(self.theme_pref == value)
                            .on_click(cx.listener(move |v, _, w, cx| v.set_theme(value, w, cx)))
                    }))
                    .into_any_element(),
            ))
            .child(row(
                tr("界面缩放", "Interface scale"),
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        command_button("settings-zoom-out", "−", false, self.ui_scale > 90)
                            .aria_label(tr("缩小界面", "Zoom out"))
                            .when(self.ui_scale > 90, |b| {
                                b.on_click(cx.listener(|v, _, w, cx| v.step_ui_scale(-5, w, cx)))
                            }),
                    )
                    .child(
                        text_button("settings-zoom-reset", format!("{}%", self.ui_scale), false)
                            .aria_label(tr("重置为 100%", "Reset to 100%"))
                            .tooltip(tooltip(tr("重置为 100%", "Reset to 100%").to_owned()))
                            .on_click(cx.listener(|v, _, w, cx| v.set_ui_scale(100, w, cx))),
                    )
                    .child(
                        command_button("settings-zoom-in", "+", false, self.ui_scale < 130)
                            .aria_label(tr("放大界面", "Zoom in"))
                            .when(self.ui_scale < 130, |b| {
                                b.on_click(cx.listener(|v, _, w, cx| v.step_ui_scale(5, w, cx)))
                            }),
                    )
                    .into_any_element(),
            ))
            .child(row(
                tr("显示语言", "Display language"),
                choices()
                    .children(langs.into_iter().enumerate().map(|(i, (value, label))| {
                        text_button(("settings-lang", i), label, self.language_pref == value)
                            .aria_selected(self.language_pref == value)
                            .on_click(cx.listener(move |v, _, _, cx| v.set_language(value, cx)))
                    }))
                    .into_any_element(),
            ))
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
            CodeLineHeight::Compact => tr("紧凑 1.45×", "Compact 1.45×"),
            CodeLineHeight::Default => tr("标准 1.60×", "Standard 1.60×"),
            CodeLineHeight::Relaxed => tr("舒展 1.75×", "Relaxed 1.75×"),
        };
        let font_summary = if self.code_font_family.trim().is_empty() {
            tr("系统默认等宽", "System Mono").to_owned()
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
            (CodeLineHeight::Compact, tr("紧凑 1.45×", "Compact 1.45×")),
            (CodeLineHeight::Default, tr("标准 1.60×", "Standard 1.60×")),
            (CodeLineHeight::Relaxed, tr("舒展 1.75×", "Relaxed 1.75×")),
        ];
        let tab_sizes = [2u8, 4, 8];

        let mut font_choices: Vec<String> = self.monospace_fonts_cache.clone().unwrap_or_default();
        let selected_font = self.code_font_family.trim();
        if !selected_font.is_empty()
            && !font_choices
                .iter()
                .any(|f| f.eq_ignore_ascii_case(selected_font))
        {
            font_choices.insert(0, selected_font.to_owned());
        }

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
                            .child(settings_section_label(tr("实时预览", "LIVE PREVIEW")))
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
                                            tr("重置排版", "Reset"),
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
                    .child(settings_section_label(tr("代码排版", "CODE TYPOGRAPHY")))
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
                                                                    .child(tr("代码字号", "Code Font Size")),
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
                                                            .child(tr(
                                                                "统一作用于 Diff 对比、内置编辑器、Blame 注释与冲突预览",
                                                                "Applies across diffs, built-in editor, blame & conflict previews",
                                                            )),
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
                                                        .aria_label(tr("减小代码字号", "Decrease code font size"))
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
                                                            tr(
                                                                "点击重置为默认 13px",
                                                                "Reset to default 13px",
                                                            )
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
                                                        .aria_label(tr("增大代码字号", "Increase code font size"))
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
                                                    .child(tr("常用字号:", "Presets:")),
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
                                                    .child(tr("行距密度", "Line Height")),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(t.subtle))
                                                    .child(tr(
                                                        "同步调整 Diff 与编辑器行高",
                                                        "Controls vertical rhythm across diff and editor rows",
                                                    )),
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
                                                    .child(tr("Tab 缩进宽度", "Tab Width")),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(t.subtle))
                                                    .child(tr(
                                                        "Diff 制表符视觉展开与编辑器默认缩进宽度",
                                                        "Visual tab stop width in diffs and default editor indent",
                                                    )),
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
                                                    let label = if is_zh() {
                                                        format!("{sz} 空格")
                                                    } else {
                                                        format!("{sz} spaces")
                                                    };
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
                                                            .child(tr("代码等宽字体", "Code Font Family")),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(rgb(t.subtle))
                                                            .child(tr(
                                                                "自动筛选本机已安装的编程与等宽字体，可实时预览字形",
                                                                "Installed monospace fonts detected on this system",
                                                            )),
                                                    ),
                                            )
                                            .child(pill(
                                                font_summary,
                                                t.panel,
                                                t.border,
                                                t.muted,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("settings-code-font-list")
                                            .max_h(px(148.))
                                            .overflow_y_scroll()
                                            .p(px(6.))
                                            .rounded(px(6.))
                                            .bg(rgb(t.panel))
                                            .border_1()
                                            .border_color(rgb(t.border))
                                            .flex()
                                            .flex_wrap()
                                            .gap(px(5.))
                                            .child(
                                                text_button(
                                                    "settings-code-font-system",
                                                    tr("跟随系统默认", "System Default"),
                                                    self.code_font_family.trim().is_empty(),
                                                )
                                                .h(px(24.))
                                                .px(px(8.))
                                                .text_size(px(11.5))
                                                .on_click(cx.listener(|v, _, _, cx| {
                                                    v.set_code_font_family(String::new(), cx);
                                                })),
                                            )
                                            .children(font_choices.into_iter().enumerate().map(
                                                |(i, family)| {
                                                    let active = self
                                                        .code_font_family
                                                        .trim()
                                                        .eq_ignore_ascii_case(&family);
                                                    let next_family = family.clone();
                                                    text_button(
                                                        ("settings-code-font-opt", i),
                                                        family.clone(),
                                                        active,
                                                    )
                                                    .h(px(24.))
                                                    .px(px(8.))
                                                    .font_family(SharedString::from(family))
                                                    .text_size(px(11.5))
                                                    .on_click(cx.listener(move |v, _, _, cx| {
                                                        v.set_code_font_family(
                                                            next_family.clone(),
                                                            cx,
                                                        );
                                                    }))
                                                },
                                            )),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(tr("差异对比视图", "DIFF VIEWER")))
                    .child(
                        settings_card()
                            .child(settings_toggle_row(
                                "settings-toggle-split-diff",
                                tr(
                                    "默认左右并排对比（Side-by-Side）",
                                    "Side-by-Side Diff by Default",
                                ),
                                tr(
                                    "并排对比变更并启用词级行内差异高亮；关闭则使用统一视图",
                                    "Compare old and new side by side with inline word highlights",
                                ),
                                None,
                                self.diff_side_by_side,
                                false,
                                cx.listener(|view, _, _, cx| {
                                    view.set_diff_side_by_side(!view.diff_side_by_side, cx);
                                }),
                            ))
                            .child(settings_toggle_row(
                                "settings-toggle-ignore-ws",
                                tr(
                                    "忽略空白字符变更",
                                    "Ignore Whitespace Changes",
                                ),
                                tr(
                                    "过滤纯缩进、空格或换行空白差异；工作区启用时仅允许整文件暂存/取消暂存",
                                    "Hide whitespace-only diffs; working tree stages whole files while active",
                                ),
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
                                tr("显示空白字符", "Show Whitespace Characters"),
                                tr(
                                    "在 Diff 与代码编辑器中以淡色圆点和箭头标记空格、Tab 及行尾空白，不影响复制与保存",
                                    "Render subtle markers for spaces, tabs & trailing spaces without affecting copy/save",
                                ),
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
                    .child(settings_section_label(tr(
                        "内置编辑器默认偏好",
                        "CODE EDITOR DEFAULTS",
                    )))
                    .child(
                        settings_card()
                            .child(settings_toggle_row(
                                "settings-ed-soft-wrap",
                                tr("默认自动折行（Soft Wrap）", "Soft Wrap by Default"),
                                tr(
                                    "长代码行自动按视口宽度折行，也可在编辑器状态栏单独切换",
                                    "Wrap long lines to the editor viewport width by default",
                                ),
                                None,
                                self.editor_soft_wrap,
                                false,
                                cx.listener(|view, _, _, cx| {
                                    view.set_editor_default_soft_wrap(!view.editor_soft_wrap, cx);
                                }),
                            ))
                            .child(settings_toggle_row(
                                "settings-ed-line-numbers",
                                tr("默认显示行号", "Show Line Numbers by Default"),
                                tr(
                                    "在内置代码编辑器左侧边栏显示代码行号",
                                    "Show line numbers in the code editor gutter by default",
                                ),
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
                                tr("默认显示 Git 行变更标记", "Show Git Gutter Markers"),
                                tr(
                                    "在编辑区行号旁标示相对 HEAD 的新增、修改与删除标记",
                                    "Show added, modified & deleted line indicators against HEAD",
                                ),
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
                                tr(
                                    "默认开启行内 Git Blame",
                                    "Inline Git Blame by Default",
                                ),
                                tr(
                                    "在光标所在行行尾显示最近提交作者、时间与摘要",
                                    "Show inline commit author, relative time & summary on the active line",
                                ),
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
            (
                PullStrategy::FastForwardOnly,
                Some(tr("推荐", "Recommended")),
            ),
            (PullStrategy::Merge, None),
            (PullStrategy::Rebase, None),
        ];

        let auto_fetch_enabled = self.auto_fetch_interval != AutoFetchInterval::Off;
        let scopes = [
            (AutoFetchScope::ActiveRepo, Some(tr("推荐", "Recommended"))),
            (AutoFetchScope::ActiveAndVisibleTopLevel, None),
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
                    .child(settings_section_label(tr(
                        "默认 PULL 更新策略",
                        "DEFAULT PULL STRATEGY",
                    )))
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
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(tr(
                        "自动获取远端更新",
                        "AUTOMATIC FETCH",
                    )))
                    .child(
                        settings_card()
                            .child(
                                div()
                                    .px(px(14.))
                                    .py(px(11.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(10.))
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(rgb(theme().text))
                                                    .child(tr("检查频率", "Fetch Interval")),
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
                                                    .children(
                                                        AUTO_FETCH_INTERVALS
                                                            .into_iter()
                                                            .enumerate()
                                                            .map(|(i, interval)| {
                                                                let active =
                                                                    self.auto_fetch_interval == interval;
                                                                text_button(
                                                                    ("settings-auto-fetch-interval", i),
                                                                    interval.label(),
                                                                    active,
                                                                )
                                                                .aria_selected(active)
                                                                .on_click(cx.listener(
                                                                    move |view, _, _, cx| {
                                                                        view.set_auto_fetch_interval(
                                                                            interval, cx,
                                                                        );
                                                                    },
                                                                ))
                                                            }),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .line_height(px(16.))
                                            .text_color(rgb(theme().subtle))
                                            .child(tr(
                                                "窗口位于前台时在后台静默同步远端更新；断网自动退避，切仓或切回窗口时按需补刷",
                                                "Silently fetches remote updates while active; backs off automatically offline and catches up on repository switch or window focus",
                                            )),
                                    ),
                            )
                            .children(scopes.into_iter().enumerate().map(|(idx, (scope, badge))| {
                                let selected = self.auto_fetch_scope == scope;
                                div()
                                    .id(("settings-auto-fetch-scope", idx))
                                    .role(Role::Button)
                                    .aria_selected(selected && auto_fetch_enabled)
                                    .when(auto_fetch_enabled, |row| row.tab_index(0))
                                    .when(idx + 1 == scopes.len(), |row| row.rounded_b(px(7.)))
                                    .border_t_1()
                                    .border_color(rgb(theme().border))
                                    .px(px(14.))
                                    .py(px(11.))
                                    .when(!auto_fetch_enabled, |row| row.opacity(0.45))
                                    .bg(rgb(if selected && auto_fetch_enabled {
                                        theme().brand_bg
                                    } else {
                                        theme().card
                                    }))
                                    .when(auto_fetch_enabled, |row| {
                                        row.hover(move |s| {
                                            s.bg(rgb(if selected {
                                                theme().brand_bg
                                            } else {
                                                theme().hover
                                            }))
                                        })
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.set_auto_fetch_scope(scope, cx);
                                        }))
                                    })
                                    .flex()
                                    .items_start()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .pt(px(2.))
                                            .child(radio_dot(selected && auto_fetch_enabled)),
                                    )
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
                                                            .font_weight(if selected && auto_fetch_enabled {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::MEDIUM
                                                            })
                                                            .text_color(rgb(if selected && auto_fetch_enabled {
                                                                theme().brand_text
                                                            } else {
                                                                theme().text
                                                            }))
                                                            .child(scope.label()),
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
                                                    .child(scope.description()),
                                            ),
                                    )
                            })),
                    ),
            )
            .child(self.settings_default_clone_dir_section(cx))
            .child(self.settings_git_paths_section(cx))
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
            prompt: Some(
                tr(
                    "选择默认本地仓库目录",
                    "Select Default Local Repository Directory",
                )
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
                {
                    view.default_clone_dir = picked.to_string_lossy().into_owned();
                    view.save_preferences();
                    view.notice = Some(if is_zh() {
                        format!("已设置默认本地仓库目录：{}", view.default_clone_dir)
                    } else {
                        format!(
                            "Default local repository directory set to {}",
                            view.default_clone_dir
                        )
                    });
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
            self.notice = Some(
                tr(
                    "已清除默认本地仓库目录",
                    "Default local repository directory cleared",
                )
                .to_owned(),
            );
            cx.notify();
        }
    }

    fn settings_default_clone_dir_section(&self, cx: &mut Context<Self>) -> Div {
        let trimmed = self.default_clone_dir.trim();
        let has_default = !trimmed.is_empty();
        let path_label = if has_default {
            trimmed.to_owned()
        } else {
            tr(
                "未设置（克隆远程仓库时手动填写或浏览选择目录）",
                "Not set (enter or browse destination manually when cloning)",
            )
            .to_owned()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(settings_section_label(tr(
                "默认本地仓库目录",
                "DEFAULT REPOSITORY DIRECTORY",
            )))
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
                                        .child(tr(
                                            "默认本地仓库目录",
                                            "Default Local Repository Directory",
                                        )),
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
                                            .child(tr(
                                                "克隆远程仓库时自动补全为「默认目录 / 仓库名」",
                                                "Automatically fills Destination as <default dir>/<repo name> when cloning",
                                            )),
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
                                            tr("清除", "Clear"),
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
                                        tr("选择目录…", "Choose Folder…"),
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
            tr("跟随系统 PATH 中的 git", "System default (git from PATH)").to_owned()
        };
        let global_version_chip = if self.git_probing {
            Some((
                tr("检测中…", "Probing…").to_owned(),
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
                    tr("路径不可用", "Unavailable").to_owned(),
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
                                        .child(tr("全局默认 Git", "Default Git Executable")),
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
                                    tr("恢复默认", "Reset"),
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
                                tr("配置…", "Configure…"),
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
                                    tr("编辑", "Edit"),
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
                                    tr("移除", "Remove"),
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
                            tr(
                                "也可在左侧仓库列表右键任意项目单独指定 Git 版本（子仓库自动继承父仓配置）；WSL2 仓库（\\\\wsl.localhost\\...）会自动调用对应发行版内置 Git",
                                "Or right-click any repository in the sidebar to assign a project-specific Git (sub-repos inherit parent overrides); WSL2 repositories (\\\\wsl.localhost\\...) automatically use the distro's native git",
                            )
                        } else {
                            tr(
                                "也可在左侧仓库列表右键任意项目单独指定 Git 版本（子仓库自动继承父仓配置）",
                                "Or right-click any repository in the sidebar to assign a project-specific Git (sub-repos inherit parent overrides)",
                            )
                        }),
                )
                .when_some(active_repo, |row, (id, name, root)| {
                    let has_override = self.lookup_repo_git_override(&root).is_some();
                    let btn_label = if has_override {
                        tr("配置当前仓库…", "Current Repo…").to_owned()
                    } else if is_zh() {
                        format!("为「{name}」配置…")
                    } else {
                        format!("Set for {name}…")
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
            .child(settings_section_label(tr("Git 安装目录", "GIT EXECUTABLE")))
            .child(card)
    }

    fn settings_proxy_pane(&self, cx: &mut Context<Self>) -> Div {
        let has_global_override = self.proxy_mode != GlobalProxyMode::System;
        let (mode_label, badge_bg, badge_border, badge_fg, detail_line) = match self.proxy_mode {
            GlobalProxyMode::System => (
                tr("系统默认", "System").to_owned(),
                theme().sidebar_bg,
                theme().border,
                theme().muted,
                tr(
                    "跟随系统环境变量与用户 .gitconfig 设置",
                    "Follows system environment variables and .gitconfig",
                )
                .to_owned(),
            ),
            GlobalProxyMode::Direct => (
                tr("强制直连", "Direct").to_owned(),
                theme().accent_bg,
                theme().accent_border,
                theme().link,
                tr(
                    "忽略环境代理与全局 http.proxy，所有未覆盖仓库直接联网",
                    "Bypasses environment proxies and global http.proxy",
                )
                .to_owned(),
            ),
            GlobalProxyMode::Custom => {
                let safe_url = redact_proxy_url(&self.proxy_url);
                let detail = if self.proxy_no_proxy.trim().is_empty() {
                    safe_url
                } else if is_zh() {
                    format!("{safe_url}（绕过：{}）", self.proxy_no_proxy.trim())
                } else {
                    format!("{safe_url} (bypass: {})", self.proxy_no_proxy.trim())
                };
                (
                    tr("自定义代理", "Custom").to_owned(),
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
                                            .child(tr("全局网络代理", "Global Network Proxy")),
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
                                        tr("恢复默认", "Reset"),
                                        false,
                                    )
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.clear_global_proxy(cx);
                                    })),
                                )
                            })
                            .child(
                                text_button(
                                    "settings-edit-global-proxy",
                                    tr("配置…", "Configure…"),
                                    false,
                                )
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.open_proxy_dialog(None, true, window, cx);
                                })),
                            ),
                    ),
            )
            .child(settings_toggle_row(
                "settings-toggle-proxy-updates",
                tr("同时用于检查与下载更新", "Apply to Software Updates"),
                tr(
                    "开启后检查新版本与下载安装包将优先遵循上方全局代理策略（未命中绕过列表时），保留最终系统回退",
                    "Use the global proxy policy when checking for updates and downloading releases (with final fallback)",
                ),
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
                            .child(tr(
                                "仓库规则优先于全局默认，子仓库继承父仓规则。可在仓库菜单中配置。",
                                "Repository rules override the global default and pass down to nested repositories. Edit them from the repository menu.",
                            )),
                    )
                    .when_some(active_repo, |row, (id, name, root)| {
                        row.child(
                            text_button(
                                "settings-configure-active-repo-proxy",
                                tr("配置当前仓库…", "Configure Current Repository…"),
                                false,
                            )
                            .flex_shrink_0()
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open_proxy_dialog(
                                    Some((Some(id), name.clone(), root.clone())),
                                    true,
                                    window,
                                    cx,
                                );
                            })),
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
                    .child(settings_section_label(tr("全局默认", "Global Default")))
                    .child(global_card),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(tr(
                        "仓库覆盖",
                        "Repository Overrides",
                    )))
                    .child(repo_card),
            )
    }

    fn settings_updates_pane(&self, cx: &mut Context<Self>) -> Div {
        div().flex().flex_col()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(tr("软件更新", "SOFTWARE UPDATE")))
                    .child(
                        settings_card()
                            .child(settings_toggle_row(
                                "settings-toggle-auto-updates",
                                tr("自动检查新版本", "Automatically Check for Updates"),
                                tr(
                                    "启动后及运行期间每小时在后台静默检查更新，有新版本时在右下角显示下载提示图标",
                                    "Silently check for updates on launch and every hour; show a compact download icon in the bottom-right status bar when available",
                                ),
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
                            .rounded_t(px(7.)))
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
                                                        tr("当前版本", "Current Version"),
                                                        env!("CARGO_PKG_VERSION")
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(theme().subtle))
                                                    .child(tr(
                                                        "支持应用内下载、校验并一键重启更新",
                                                        "Download, verify, and restart to update in-app",
                                                    )),
                                            ),
                                    )
                                    .child(
                                        text_button(
                                            "settings-check-updates-now",
                                            tr("检查更新…", "Check Now…"),
                                            false,
                                        )
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.open_update_dialog(window, cx);
                                        })),
                                    ),
                            ),
                    ),
            )
    }

    fn settings_workspace_pane(&self, cx: &mut Context<Self>) -> Div {
        let mod_key = if cfg!(target_os = "macos") {
            "⌘B"
        } else {
            "Ctrl+B"
        };
        let show_details = self.show_commit_details;

        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(settings_section_label(tr(
                        "面板与提交日志",
                        "PANELS & COMMIT LOG",
                    )))
                    .child(
                        settings_card()
                            .child(settings_toggle_row(
                                "settings-toggle-branches-drawer",
                                tr("侧边栏分支与标签抽屉", "Sidebar Branches & Tags Drawer"),
                                tr(
                                    "在仓库列表底部显示可拖拽高度的紧凑分支树",
                                    "Show a resizable compact branch tree below repositories",
                                ),
                                None,
                                self.show_branches_drawer,
                                false,
                                cx.listener(|view, _, _, cx| {
                                    view.show_branches_drawer = !view.show_branches_drawer;
                                    if view.show_branches_drawer
                                        && view.active_branch_snapshot().is_none()
                                        && !view.workspace.daily.branches_loading
                                    {
                                        view.dispatch_daily(
                                            githalo::workspace::DailyAction::LoadBranches,
                                            cx,
                                        );
                                    }
                                    view.save_preferences();
                                    cx.notify();
                                }),
                            )
                            .rounded_t(px(7.)))
                            .child(settings_toggle_row(
                                "settings-toggle-branches-panel",
                                tr("Log 独立分支树分栏", "Standalone Log Branches Column"),
                                tr(
                                    "在提交图左侧展开全高分支与标签筛选分栏",
                                    "Show a full-height Branches & Tags column beside the log",
                                ),
                                Some(mod_key),
                                self.show_branches_panel,
                                true,
                                cx.listener(|view, _, _, cx| {
                                    view.toggle_branches_panel(cx);
                                }),
                            ))
                            .child(settings_toggle_row(
                                "settings-toggle-details",
                                tr("提交详情与变更文件", "Commit Details & Changed Files"),
                                tr(
                                    "选中提交时展示提交元信息、变更文件树与内联 Diff",
                                    "Display commit metadata, changed files tree, and inline diff",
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
                                div()
                                    .border_t_1()
                                    .border_color(rgb(theme().border))
                                    .px(px(14.))
                                    .py(px(11.))
                                    .when(!show_details, |row| row.opacity(0.45))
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
                                                    .child(tr(
                                                        "提交详情停靠位置",
                                                        "Commit Details Position",
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .line_height(px(16.))
                                                    .text_color(rgb(theme().subtle))
                                                    .child(tr(
                                                        "支持停靠在提交历史右侧（竖排）或下方（横向文件树 + 全宽 Diff）",
                                                        "Dock beside the log (right) or below the log (horizontal tree + wide diff)",
                                                    )),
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
                                            .children(
                                                [
                                                    (CommitDetailsPosition::Right, Icon::PanelRight),
                                                    (CommitDetailsPosition::Bottom, Icon::PanelBottom),
                                                ]
                                                .into_iter()
                                                .enumerate()
                                                .map(|(i, (pos, ico))| {
                                                    let active = self.commit_details_position == pos
                                                        && show_details;
                                                    let btn = icon_text_button(
                                                        ("settings-commit-details-pos", i),
                                                        ico,
                                                        pos.label(),
                                                        active,
                                                        show_details,
                                                    )
                                                    .aria_selected(active);
                                                    if show_details {
                                                        btn.on_click(cx.listener(
                                                            move |view, _, _, cx| {
                                                                view.set_commit_details_position(
                                                                    pos, cx,
                                                                );
                                                            },
                                                        ))
                                                    } else {
                                                        btn
                                                    }
                                                }),
                                            ),
                                    ),
                            ),
                    ),
            )
    }

    fn settings_shortcuts_pane(&self) -> Div {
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
            (
                vec![m, shift, "P"],
                tr("在更多操作中查找", "Find an action in More Actions"),
            ),
            (
                vec![m, "L"],
                tr("聚焦提交日志搜索与筛选框", "Focus Commit Log Search"),
            ),
            (
                vec![m, "B"],
                tr(
                    "切换 Log 左侧独立分支分栏",
                    "Toggle Standalone Branches Column",
                ),
            ),
            (
                vec![m, "\\"],
                tr("显示或隐藏左侧主边栏", "Toggle Primary Sidebar"),
            ),
            (
                vec![m, "=", "/", "-"],
                tr(
                    "放大 / 缩小界面比例（0 重置）",
                    "Zoom Interface In / Out (0 Reset)",
                ),
            ),
            (
                vec![opt, m, "=", "/", "-"],
                tr(
                    "增大 / 减小代码字号（0 重置）",
                    "Increase / Decrease Code Font Size (0 Reset)",
                ),
            ),
            (
                vec!["Esc"],
                tr("关闭当前弹窗或上下文菜单", "Dismiss Dialog or Menu"),
            ),
        ];

        let git_shortcuts: Vec<(Vec<&'static str>, &'static str)> = vec![
            (
                vec![m, "K"],
                tr("切换到 Commit 工作区变更面板", "Open Commit Changes Panel"),
            ),
            (
                vec![m, "T"],
                tr("打开当前分支 Pull 拉取弹窗", "Pull Current Branch"),
            ),
            (
                vec![m, shift, "K"],
                tr("打开当前分支 Push 推送弹窗", "Push Current Branch"),
            ),
            (
                vec![m, shift, "T"],
                tr("获取远端更新（Fetch）", "Fetch Remote Updates"),
            ),
            (
                vec!["F2"],
                tr("在分支树中重命名选中分支", "Rename Selected Branch"),
            ),
            (
                vec!["⌫"],
                tr("在分支树中删除选中分支", "Delete Selected Branch"),
            ),
        ];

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
            .child(render_group(
                tr("导航与视图", "NAVIGATION & VIEW"),
                nav_shortcuts,
            ))
            .child(render_group(
                tr("GIT 与分支操作", "GIT & BRANCHES"),
                git_shortcuts,
            ))
    }
}

fn settings_section_label(title: &'static str) -> Div {
    div()
        .px(px(2.))
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme().muted))
        .child(title)
}

fn settings_card() -> Div {
    div()
        .rounded(px(8.))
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

fn toggle_switch(checked: bool) -> Div {
    let t = theme();
    div()
        .w(px(34.))
        .h(px(19.))
        .flex_shrink_0()
        .rounded(px(999.))
        .p(px(2.))
        .bg(rgb(if checked {
            t.primary_bg
        } else {
            t.border_strong
        }))
        .flex()
        .items_center()
        .when(checked, |s| s.justify_end())
        .when(!checked, |s| s.justify_start())
        .child(div().size(px(15.)).rounded(px(999.)).bg(rgb(if checked {
            t.primary_text
        } else {
            t.panel
        })))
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

fn settings_toggle_row(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    shortcut: Option<&'static str>,
    checked: bool,
    with_top_divider: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(title)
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

fn segmented_option_tab(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> gpui::Stateful<Div> {
    let t = theme();
    div()
        .id(id)
        .role(Role::Tab)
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
        .child(label.into())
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
            format!("{} {name} · {label}", tr("继承自父仓", "Inherited from"))
        }
        EffectiveProxySource::RepositoryExplicit { .. } => {
            format!("{} · {label}", tr("使用仓库覆盖", "Repository override"))
        }
        EffectiveProxySource::Global => {
            format!("{} · {label}", tr("使用全局默认", "Global default"))
        }
        EffectiveProxySource::SystemDefault => {
            tr("沿用 Git 与环境代理", "Git and environment proxy").to_owned()
        }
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
        RepoProxyRule::Direct => (tr("强制直连", "Direct").to_owned(), theme().link, false),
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
                        tr("编辑", "Edit"),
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
                        tr("移除", "Remove"),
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
