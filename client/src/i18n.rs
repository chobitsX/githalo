//! Compiled UI messages, locale selection and preference persistence.
//!
//! By default the application follows the host OS language: Chinese locales resolve to
//! [`Locale::ZhCn`], and all other locales resolve to [`Locale::EnUs`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use crate::branch_ops::PullStrategy;
use crate::code_style::{
    CodeLineHeight, CodeStyleSnapshot, DEFAULT_CODE_FONT_SIZE, DEFAULT_TAB_SIZE,
    normalize_code_font_size, normalize_tab_size,
};
use crate::theme::ThemePreference;

// The build script supplies the supported tags and the matching table order.
// English is always index zero, even if another tag sorts before it.
macro_rules! define_languages {
    ($($variant:ident => ($key:literal, $tag:literal, $label:ident)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(u8)]
        pub enum Locale { $($variant),+ }

        impl Locale {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub fn tag(self) -> &'static str {
                match self { $(Self::$variant => $tag),+ }
            }

            fn from_language(primary: &str) -> Self {
                match primary {
                    $($key => Self::$variant,)+
                    "chinese" => Self::ZhCn,
                    _ => Self::EnUs,
                }
            }
        }

        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
        pub enum LanguagePreference {
            #[default]
            System,
            $($variant),+
        }

        impl LanguagePreference {
            pub const ALL: &'static [Self] = &[Self::System, $(Self::$variant),+];

            pub fn label(self) -> &'static str {
                match self {
                    Self::System => msg::SYSTEM.get(),
                    $(Self::$variant => msg::$label.get(),)+
                }
            }

            pub fn as_key(self) -> &'static str {
                match self {
                    Self::System => "system",
                    $(Self::$variant => $key,)+
                }
            }

            pub fn from_key(raw: &str) -> Self {
                let raw = raw.trim();
                if raw.eq_ignore_ascii_case("system") {
                    return Self::System;
                }
                match parse_locale_hint(raw).unwrap_or(Locale::EnUs) {
                    $(Locale::$variant => Self::$variant,)+
                }
            }

            pub fn resolve(self) -> Locale {
                match self {
                    Self::System => detect_system_locale(),
                    $(Self::$variant => Locale::$variant,)+
                }
            }
        }
    }
}

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub use msg::{GROUP_NAME, GROUP_NAME_REQUIRED, WORKTREE_CHANGED};

static ACTIVE_LOCALE: AtomicU8 = AtomicU8::new(Locale::EnUs as u8);

#[inline]
pub fn current_locale() -> Locale {
    Locale::ALL
        .get(ACTIVE_LOCALE.load(Ordering::Relaxed) as usize)
        .copied()
        .unwrap_or(Locale::EnUs)
}

/// Used for compact layout measurements only. Text comes from the catalog.
#[inline]
pub fn is_zh() -> bool {
    current_locale() == Locale::ZhCn
}

pub fn set_locale(locale: Locale) {
    ACTIVE_LOCALE.store(locale as u8, Ordering::Relaxed);
}

pub fn apply_preference(preference: LanguagePreference) -> Locale {
    let locale = preference.resolve();
    set_locale(locale);
    locale
}

/// A pointer to an immutable, complete row of the compiled catalog.
#[derive(Clone, Copy, Debug)]
pub struct LocalizedText(&'static [&'static str; Locale::ALL.len()]);

impl LocalizedText {
    #[inline]
    pub fn get(self) -> &'static str {
        self.in_locale(current_locale())
    }

    #[inline]
    pub fn in_locale(self, locale: Locale) -> &'static str {
        self.0[locale as usize]
    }

    pub fn translations(self) -> &'static [&'static str] {
        self.0
    }
}

#[inline]
fn formatted<const CAPACITY: usize>(args: std::fmt::Arguments<'_>) -> String {
    use std::fmt::Write as _;
    let mut result = String::with_capacity(CAPACITY);
    result.write_fmt(args).expect("formatting into a string");
    result
}

#[macro_export]
macro_rules! tr {
    ($id:ident) => {
        $crate::i18n::msg::$id.get()
    };
    ($id:ident, $locale:expr) => {
        $crate::i18n::msg::$id.in_locale($locale)
    };
}

/// Rust checks parameter names and evaluates each argument once. Translation
/// text never participates in parsing or format-string construction at runtime.
#[macro_export]
macro_rules! tr_format {
    (@value $name:ident = $expr:expr) => { &$expr };
    (@value $name:ident) => { &$name };
    (in $locale:expr, $id:ident, $($name:ident $(= $expr:expr)?),+ $(,)?) => {
        $crate::i18n::msg::$id {
            $($name: $crate::tr_format!(@value $name $(= $expr)?)),+
        }.render($locale)
    };
    ($id:ident, $($args:tt)*) => {
        $crate::tr_format!(in $crate::i18n::current_locale(), $id, $($args)*)
    };
}

/// Follow the system's primary language. Native preference APIs avoid spawning
/// a process when switching back to the system preference.
pub fn detect_system_locale() -> Locale {
    if let Ok(explicit) = std::env::var("GITHALO_LANG") {
        return parse_locale_hint(&explicit).unwrap_or(Locale::EnUs);
    }
    static CACHED_LOCALE: std::sync::OnceLock<Locale> = std::sync::OnceLock::new();
    *CACHED_LOCALE.get_or_init(|| {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(value) = std::env::var(key)
                && let Some(locale) = parse_locale_hint(&value)
            {
                return locale;
            }
        }
        #[cfg(any(target_os = "macos", windows))]
        if let Some(language) = sys_locale::get_locale() {
            return parse_locale_hint(&language).unwrap_or(Locale::EnUs);
        }
        Locale::EnUs
    })
}

/// Parse a POSIX or BCP-47 locale tag (`zh_CN.UTF-8`, `zh-Hans-CN`, `en_US`, `ja-JP`, etc.).
/// Returns `None` for neutral tags (`C`, `POSIX`, empty) so callers can fall back cleanly.
pub fn parse_locale_hint(raw: &str) -> Option<Locale> {
    let cleaned = raw
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | ',' | ';'));
    if cleaned.is_empty() {
        return None;
    }
    // Strip encoding / modifier (`UTF-8`, `@euro`) and region subtags (`-CN`, `_US`).
    let primary = cleaned
        .split(['.', '@', '-', '_', ':'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if primary.is_empty() || primary == "c" || primary == "posix" {
        return None;
    }
    Some(Locale::from_language(&primary))
}

/// Behavior when clicking a branch in the Log Branches sidebar.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BranchClickMode {
    #[default]
    Filter,
    Navigate,
}

impl BranchClickMode {
    pub fn as_key(self) -> &'static str {
        match self {
            Self::Filter => "filter",
            Self::Navigate => "navigate",
        }
    }

    pub fn from_key(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "navigate" | "jump" => Self::Navigate,
            _ => Self::Filter,
        }
    }
}

/// View mode for Markdown files opened in the project file viewer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MarkdownViewMode {
    Source,
    #[default]
    Split,
    Preview,
}

impl MarkdownViewMode {
    pub fn as_key(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Split => "split",
            Self::Preview => "preview",
        }
    }

    pub fn from_key(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "source" => Self::Source,
            "preview" => Self::Preview,
            _ => Self::Split,
        }
    }
}

/// 后台静默自动获取远端更新的时间间隔。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AutoFetchInterval {
    Off,
    Minutes5,
    #[default]
    Minutes10,
    Minutes20,
    Minutes30,
}

/// 设置面板展示的自动 Fetch 间隔选项列表。
pub const AUTO_FETCH_INTERVALS: [AutoFetchInterval; 5] = [
    AutoFetchInterval::Off,
    AutoFetchInterval::Minutes5,
    AutoFetchInterval::Minutes10,
    AutoFetchInterval::Minutes20,
    AutoFetchInterval::Minutes30,
];

impl AutoFetchInterval {
    pub fn as_key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minutes5 => "5m",
            Self::Minutes10 => "10m",
            Self::Minutes20 => "20m",
            Self::Minutes30 => "30m",
        }
    }

    pub fn from_key(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "0" | "false" | "disabled" => Self::Off,
            "5m" | "5" => Self::Minutes5,
            "10m" | "10" => Self::Minutes10,
            "20m" | "20" => Self::Minutes20,
            "30m" | "30" => Self::Minutes30,
            _ => Self::Minutes10,
        }
    }

    pub const fn duration(self) -> Option<Duration> {
        match self {
            Self::Off => None,
            Self::Minutes5 => Some(Duration::from_secs(5 * 60)),
            Self::Minutes10 => Some(Duration::from_secs(10 * 60)),
            Self::Minutes20 => Some(Duration::from_secs(20 * 60)),
            Self::Minutes30 => Some(Duration::from_secs(30 * 60)),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => tr!(PREFERENCE_OFF),
            Self::Minutes5 => tr!(PREFERENCE_5M),
            Self::Minutes10 => tr!(PREFERENCE_10M),
            Self::Minutes20 => tr!(PREFERENCE_20M),
            Self::Minutes30 => tr!(PREFERENCE_30M),
        }
    }
}

/// 后台静默自动获取远端更新的覆盖范围。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AutoFetchScope {
    #[default]
    ActiveRepo,
    ActiveAndVisibleTopLevel,
    ActiveAndAllTopLevel,
}

impl AutoFetchScope {
    pub fn as_key(self) -> &'static str {
        match self {
            Self::ActiveRepo => "active",
            Self::ActiveAndVisibleTopLevel => "visible_top",
            Self::ActiveAndAllTopLevel => "all_top",
        }
    }

    pub fn from_key(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "visible_top" | "visible" => Self::ActiveAndVisibleTopLevel,
            "all_top" => Self::ActiveAndAllTopLevel,
            _ => Self::ActiveRepo,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ActiveRepo => tr!(PREFERENCE_ACTIVE_REPOSITORY_ONLY),
            Self::ActiveAndVisibleTopLevel => {
                tr!(PREFERENCE_ACTIVE_EXPANDED_TOP_LEVEL_REPOSITORIES)
            }
            Self::ActiveAndAllTopLevel => tr!(PREFERENCE_ACTIVE_ALL_TOP_LEVEL_REPOSITORIES),
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::ActiveRepo => tr!(PREFERENCE_FETCH_ALL_REMOTE_BRANCHES_TAGS_SELECTED_REPOSITORY),
            Self::ActiveAndVisibleTopLevel => {
                tr!(PREFERENCE_FULL_FETCH_SELECTED_REPOSITORY_PLUS_LOW_CONCURRENCY)
            }
            Self::ActiveAndAllTopLevel => tr!(PREFERENCE_FETCH_ALL_TOP_LEVEL),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CommitTimeFormat {
    #[default]
    Relative,
    Absolute,
}

impl CommitTimeFormat {
    fn as_key(self) -> &'static str {
        match self {
            Self::Relative => "relative",
            Self::Absolute => "absolute",
        }
    }

    fn from_key(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("absolute") {
            Self::Absolute
        } else {
            Self::Relative
        }
    }
}

/// Position of direct refs on a single history row.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RefPlacement {
    #[default]
    Right,
    Left,
    Column,
    Count,
}

impl RefPlacement {
    fn key(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Left => "left",
            Self::Column => "column",
            Self::Count => "count",
        }
    }
}

pub const DEFAULT_REF_WIDTH: u16 = 192;
pub const MIN_REF_WIDTH: u16 = 128;
pub const MAX_REF_WIDTH: u16 = 360;

/// Saved choices for the history list. Temporary width constraints are never saved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryDisplay {
    pub hash: bool,
    pub author: bool,
    pub time: bool,
    pub avatars: bool,
    /// Default for repositories without an override, independent of column visibility.
    pub online_avatars: bool,
    pub refs: RefPlacement,
    pub ref_width: u16,
    pub mark_merges: bool,
}

impl Default for HistoryDisplay {
    fn default() -> Self {
        Self {
            hash: false,
            author: true,
            time: true,
            avatars: true,
            online_avatars: true,
            refs: RefPlacement::Right,
            ref_width: DEFAULT_REF_WIDTH,
            mark_merges: false,
        }
    }
}

/// Persist the user's intent, never the result of measuring a particular pane.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DiffLayout {
    #[default]
    Auto,
    Split,
    Unified,
}

impl DiffLayout {
    fn as_key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Split => "split",
            Self::Unified => "unified",
        }
    }

    pub fn split_for(self, width: f32, scale: u16, font_size: u16) -> bool {
        match self {
            Self::Split => true,
            Self::Unified => false,
            // Two gutters and the ruler, then about 21 monospace columns on each side.
            // Longer lines already share a horizontal scroll position.
            Self::Auto => width >= (112. + 26. * f32::from(font_size)) * f32::from(scale) / 100.,
        }
    }
}

/// Position of the details dock relative to the commit log.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CommitDetailsPosition {
    #[default]
    Right,
    Bottom,
}

impl CommitDetailsPosition {
    pub fn as_key(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Bottom => "bottom",
        }
    }

    pub fn from_key(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "bottom" | "below" => Self::Bottom,
            _ => Self::Right,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Right => tr!(COMMON_RIGHT),
            Self::Bottom => tr!(COMMON_BOTTOM),
        }
    }
}

/// 应用内更新安装包的下载源。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum UpdateDownloadSource {
    /// GitHub 官方 Releases 直链（默认）。
    #[default]
    GitHub,
    /// 用户配置的镜像前缀。
    Custom,
}

impl UpdateDownloadSource {
    pub fn as_key(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::Custom => "custom",
        }
    }

    pub fn from_key(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "custom" => Self::Custom,
            _ => Self::GitHub,
        }
    }
}

/// 提交详情置于底部时的默认高度（像素）。
pub const DEFAULT_COMMIT_DETAILS_BOTTOM_HEIGHT: u16 = 300;

/// 将提交详情底部高度约束在合理像素范围 `[180, 640]` 内。
pub fn normalize_commit_details_bottom_height(raw: u16) -> u16 {
    raw.clamp(180, 640)
}

pub const COMMIT_DETAILS_SPLIT_SCALE: u16 = 1_000;

/// Child ID → parent ID → path revision. A manual position takes precedence
/// until the child is confirmed clean. The saved order itself is independent.
pub type NestedOrderHolds = BTreeMap<i64, BTreeMap<i64, u64>>;

/// Normal window frame in logical pixels. A display ID is only a hint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowPlacement {
    pub display: Option<u128>,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

impl WindowPlacement {
    fn parse(value: &str) -> Option<Self> {
        let mut fields = value.trim().split(',');
        let placement = Self {
            x: fields.next()?.parse().ok()?,
            y: fields.next()?.parse().ok()?,
            width: fields.next()?.parse().ok()?,
            height: fields.next()?.parse().ok()?,
            maximized: fields.next()?.parse().ok()?,
            display: u128::from_str_radix(fields.next()?, 16).ok(),
        };
        (fields.next().is_none() && placement.width > 0 && placement.height > 0)
            .then_some(placement)
    }
}

mod terminal;
pub use terminal::TerminalProfiles;

/// A deliberate choice of the platform terminal survives restart, even
/// though it has no custom executable path.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum TerminalPreference {
    #[default]
    Ask,
    System,
    Program(String),
}

impl TerminalPreference {
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Ask => None,
            Self::System => Some(""),
            Self::Program(path) => Some(path),
        }
    }
}

/// Persisted lightweight desktop preferences stored next to the workspace database.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppPreferences {
    pub language: LanguagePreference,
    pub theme: ThemePreference,
    pub ui_scale: u16,
    /// 全局代码字号（px，范围 10..=22，默认 13）。
    pub code_font_size: u16,
    /// 代码与 Diff 行距密度档位。
    pub code_line_height: CodeLineHeight,
    /// 自定义代码等宽字体名称（空串表示跟随平台默认字体）。
    pub code_font_family: String,
    /// Tab 缩进宽度（2 / 4 / 8，默认 4）。
    pub code_tab_size: u8,
    /// Diff 查看时是否全局忽略空白字符变更（`--ignore-all-space`）。
    pub diff_ignore_whitespace: bool,
    /// 是否在 Diff 与内置编辑器中可视化显示空白字符与行尾空白。
    pub diff_show_whitespace: bool,
    /// 内置代码编辑器默认是否开启软换行。
    pub editor_soft_wrap: bool,
    /// 内置代码编辑器默认是否显示行号。
    pub editor_show_line_numbers: bool,
    /// 内置代码编辑器默认是否显示 Git 行变更标记。
    pub editor_show_git_markers: bool,
    /// 内置代码编辑器默认是否开启行内 Git Blame。
    pub editor_show_inline_blame: bool,
    pub pull_strategy: PullStrategy,
    pub commit_time_format: CommitTimeFormat,
    pub history_display: HistoryDisplay,
    pub history_first_parent: bool,
    /// Per-registration opt-ins, bound to the digest of the reviewed origin.
    pub avatar_projects: std::collections::BTreeMap<i64, String>,
    pub local_avatar_repos: std::collections::BTreeSet<i64>,
    /// Settings for automatic matching. Existing email and project permissions
    /// remain single-source until the user changes their choice.
    pub automatic_avatar_repos: std::collections::BTreeSet<i64>,
    pub automatic_avatar_default: bool,
    pub show_commit_details: bool,
    pub commit_refs_expanded: bool,
    /// 提交详情的位置，默认在右侧。
    pub commit_details_position: CommitDetailsPosition,
    /// Show the diff in place of the log when the details dock is on the right.
    pub commit_diff_in_history: bool,
    /// 提交详情停靠在底部时的高度（像素，范围 180..=640）。
    pub commit_details_bottom_height: u16,
    /// 右侧摘要高度占面板高度的千分比，空值时按内容决定高度。
    pub commit_details_right_split: Option<u16>,
    /// Independent right dock widths in logical pixels. None uses automatic sizing.
    pub commit_details_width: Option<u16>,
    pub commit_preview_width: Option<u16>,
    pub diff_layout: DiffLayout,
    pub show_branches_panel: bool,
    pub show_branches_drawer: bool,
    pub branches_group_by_dir: bool,
    pub branches_show_tags: bool,
    pub branches_only_favorites: bool,
    pub branches_click_mode: BranchClickMode,
    pub favorite_branches: BTreeSet<String>,
    /// Each registration inherits the legacy set until the user changes its stars.
    pub repo_favorites: BTreeMap<(i64, u64), BTreeSet<String>>,
    /// Preferred Files tree width in logical pixels. Independent of the Commit pane.
    pub project_files_width: Option<u16>,
    /// Preferred Commit file pane width in logical pixels. None follows the window.
    pub commit_files_width: Option<u16>,
    pub commit_group_by_dir: bool,
    pub commit_staging_view: bool,
    pub commit_review_before: bool,
    pub commit_sign_off: bool,
    pub commit_no_verify: bool,
    pub commit_show_conventional: bool,
    pub show_changes_to_parents: bool,
    /// Markdown 文件打开时的默认显示模式（默认分屏并记忆上次选择）。
    pub markdown_view_mode: MarkdownViewMode,
    /// Markdown 预览右侧目录大纲（TOC）展开状态。
    pub markdown_show_toc: bool,
    /// 启动后在后台静默检查 GitHub 新版本（默认开启）。
    pub auto_check_updates: bool,
    /// 更新安装包下载源（默认 GitHub 官方源）。
    pub update_download_source: UpdateDownloadSource,
    /// 自定义更新镜像地址（仅当 `update_download_source` 为 `Custom` 时生效）。
    pub update_mirror_url: String,
    /// 后台静默自动获取远端更新的间隔（默认每 10 分钟）。
    pub auto_fetch_interval: AutoFetchInterval,
    /// 后台静默自动获取远端更新的范围（默认仅当前选中仓库）。
    pub auto_fetch_scope: AutoFetchScope,
    /// Allow scheduled checks while the window is inactive. Off still wins.
    pub auto_fetch_background: bool,
    /// Independent of the periodic interval and its repository scope.
    pub auto_fetch_on_focus: bool,
    /// 上次自动检查更新的 Unix 秒时间戳（用于 1 小时冷却节流）。
    pub last_update_check_epoch: u64,
    /// 用户主动选择「跳过此版本」的版本号（如 `0.8.1`）。
    pub skipped_update_version: String,
    /// Most recently visited worktree IDs, newest first.
    pub recent_repos: Vec<i64>,
    /// Registered worktrees in tab order, including the replaceable preview.
    pub open_tabs: Vec<i64>,
    pub active_tab: Option<i64>,
    pub preview_tab: Option<i64>,
    pub window_placement: Option<WindowPlacement>,
    pub remember_sidebar_width: bool,
    pub show_repository_notes: bool,
    /// Last manually chosen repository sidebar width in logical pixels.
    pub sidebar_width: Option<u16>,
    pub branch_pane_width: u16,
    pub branch_pane_height: u16,
    pub reduce_motion: bool,
    /// Custom sidebar group IDs. Ungrouped has no ID and is always last.
    pub sidebar_group_order: Vec<i64>,
    pub prioritize_changed_children: bool,
    /// Custom drag-and-drop repository order per group (`0` = ungrouped, `> 0` = GroupId).
    pub group_repo_order: BTreeMap<i64, Vec<i64>>,
    /// Custom drag-and-drop nested child order per parent worktree ID (pinned ahead of alphabetical).
    pub nested_repo_order: BTreeMap<i64, Vec<i64>>,
    pub nested_order_holds: NestedOrderHolds,
    /// 全局自定义 Git 可执行文件或安装目录路径（留空则使用系统 `PATH` 中的 `git`）。
    pub git_path: String,
    /// Only a local application preference, never read from a repository.
    pub terminal: TerminalPreference,
    pub terminal_profiles: TerminalProfiles,
    /// 按项目根路径配置的独立 Git 覆盖映射（`repo_root -> git_path_or_dir`）。
    pub repo_git_paths: BTreeMap<String, String>,
    /// 全局网络代理模式。
    pub proxy_mode: crate::proxy::GlobalProxyMode,
    /// 全局自定义代理服务器地址。
    pub proxy_url: String,
    /// 全局代理绕过主机列表（`no_proxy`）。
    pub proxy_no_proxy: String,
    /// 是否将全局代理策略同步应用于应用内检查与下载更新。
    pub proxy_apply_to_updates: bool,
    /// 按项目根路径配置的独立代理覆盖映射（`repo_root -> RepoProxyRule`）。
    pub repo_proxies: BTreeMap<String, crate::proxy::RepoProxyRule>,
    /// 默认本地仓库根目录（克隆远程仓库时用于自动补全完整目标路径）。
    pub default_clone_dir: String,
}

/// Allowed UI zoom percentage presets (90% .. 130%).
pub const UI_SCALE_PRESETS: [u16; 5] = [90, 100, 110, 120, 130];
pub const RECENT_REPO_LIMIT: usize = 8;

/// Clamp and snap a persisted or computed UI scale percentage into `[90, 130]`.
pub fn normalize_ui_scale(raw: u16) -> u16 {
    let clamped = raw.clamp(90, 130);
    // Round to nearest 5% so keyboard/menu zoom remains clean.
    ((clamped + 2) / 5) * 5
}

impl Default for AppPreferences {
    fn default() -> Self {
        let mut favorite_branches = BTreeSet::new();
        favorite_branches.insert("refs/heads/main".to_owned());
        favorite_branches.insert("refs/heads/master".to_owned());
        favorite_branches.insert("refs/remotes/origin/main".to_owned());
        favorite_branches.insert("refs/remotes/origin/master".to_owned());
        Self {
            language: LanguagePreference::System,
            theme: ThemePreference::System,
            ui_scale: 100,
            code_font_size: DEFAULT_CODE_FONT_SIZE,
            code_line_height: CodeLineHeight::Default,
            code_font_family: String::new(),
            code_tab_size: DEFAULT_TAB_SIZE,
            diff_ignore_whitespace: false,
            diff_show_whitespace: false,
            editor_soft_wrap: false,
            editor_show_line_numbers: true,
            editor_show_git_markers: true,
            editor_show_inline_blame: false,
            pull_strategy: PullStrategy::FastForwardOnly,
            commit_time_format: CommitTimeFormat::default(),
            history_display: HistoryDisplay::default(),
            history_first_parent: false,
            local_avatar_repos: Default::default(),
            automatic_avatar_repos: Default::default(),
            automatic_avatar_default: true,
            avatar_projects: Default::default(),
            show_commit_details: true,
            commit_refs_expanded: true,
            commit_details_position: CommitDetailsPosition::Right,
            commit_diff_in_history: false,
            commit_details_bottom_height: DEFAULT_COMMIT_DETAILS_BOTTOM_HEIGHT,
            commit_details_right_split: None,
            commit_details_width: None,
            commit_preview_width: None,
            diff_layout: DiffLayout::Auto,
            show_branches_panel: false,
            show_branches_drawer: true,
            branches_group_by_dir: true,
            branches_show_tags: true,
            branches_only_favorites: false,
            branches_click_mode: BranchClickMode::Filter,
            favorite_branches,
            repo_favorites: Default::default(),
            project_files_width: None,
            commit_files_width: None,
            commit_group_by_dir: true,
            commit_staging_view: true,
            commit_review_before: false,
            commit_sign_off: false,
            commit_no_verify: false,
            commit_show_conventional: false,
            show_changes_to_parents: false,
            markdown_view_mode: MarkdownViewMode::Split,
            markdown_show_toc: true,
            auto_check_updates: true,
            update_download_source: UpdateDownloadSource::GitHub,
            update_mirror_url: String::new(),
            auto_fetch_interval: AutoFetchInterval::Minutes10,
            auto_fetch_scope: AutoFetchScope::ActiveRepo,
            auto_fetch_background: true,
            auto_fetch_on_focus: false,
            last_update_check_epoch: 0,
            skipped_update_version: String::new(),
            recent_repos: Vec::new(),
            open_tabs: Vec::new(),
            active_tab: None,
            preview_tab: None,
            window_placement: None,
            remember_sidebar_width: true,
            show_repository_notes: true,
            sidebar_width: None,
            branch_pane_width: 260,
            branch_pane_height: 302,
            reduce_motion: false,
            sidebar_group_order: Vec::new(),
            prioritize_changed_children: true,
            group_repo_order: BTreeMap::new(),
            nested_repo_order: BTreeMap::new(),
            nested_order_holds: BTreeMap::new(),
            git_path: String::new(),
            terminal: TerminalPreference::Ask,
            terminal_profiles: TerminalProfiles::default(),
            repo_git_paths: BTreeMap::new(),
            proxy_mode: crate::proxy::GlobalProxyMode::System,
            proxy_url: String::new(),
            proxy_no_proxy: String::new(),
            proxy_apply_to_updates: true,
            repo_proxies: BTreeMap::new(),
            default_clone_dir: String::new(),
        }
    }
}

impl AppPreferences {
    /// 构造与当前偏好一致的代码排版快照，供启动时或保存前同步至全局原子状态。
    pub fn code_style_snapshot(&self) -> CodeStyleSnapshot {
        CodeStyleSnapshot {
            font_size: normalize_code_font_size(self.code_font_size),
            line_height: self.code_line_height,
            font_family: self.code_font_family.trim().to_owned(),
            tab_size: normalize_tab_size(self.code_tab_size),
            show_whitespace: self.diff_show_whitespace,
            editor_soft_wrap: self.editor_soft_wrap,
            editor_show_line_numbers: self.editor_show_line_numbers,
            editor_show_git_markers: self.editor_show_git_markers,
            editor_show_inline_blame: self.editor_show_inline_blame,
        }
    }

    pub fn default_path() -> PathBuf {
        let mut path = crate::workspace::database_path();
        path.set_file_name("preferences.ini");
        path
    }

    pub fn load(path: &Path) -> Self {
        let mut prefs = Self::default();
        let content = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return prefs,
            // An unreadable profile may contain a per-repository opt-out.
            Err(_) => {
                prefs.history_display.online_avatars = false;
                prefs.automatic_avatar_default = false;
                return prefs;
            }
        };
        let mut saved_online = false;
        let mut saved_matching = false;
        let mut has_branches_drawer_key = false;
        let mut use_system_terminal = false;
        let mut legacy_unified = false;
        let mut placement = None;
        let mut layout = None;
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let parse_bool =
                |v: &str| !matches!(v.trim().to_ascii_lowercase().as_str(), "false" | "0");
            match key.trim() {
                "language" => prefs.language = LanguagePreference::from_key(value),
                "theme" => prefs.theme = ThemePreference::from_key(value),
                "ui_scale" => {
                    if let Ok(parsed) = value.trim().parse::<u16>() {
                        prefs.ui_scale = normalize_ui_scale(parsed);
                    }
                }
                "code_font_size" => {
                    if let Ok(parsed) = value.trim().parse::<u16>() {
                        prefs.code_font_size = normalize_code_font_size(parsed);
                    }
                }
                "code_line_height" => {
                    prefs.code_line_height = CodeLineHeight::from_key(value);
                }
                "code_font_family" => {
                    prefs.code_font_family = decode_pref_value(value.trim());
                }
                "code_tab_size" => {
                    if let Ok(parsed) = value.trim().parse::<u8>() {
                        prefs.code_tab_size = normalize_tab_size(parsed);
                    }
                }
                "diff_ignore_whitespace" => prefs.diff_ignore_whitespace = parse_bool(value),
                "diff_show_whitespace" => prefs.diff_show_whitespace = parse_bool(value),
                "editor_soft_wrap" => prefs.editor_soft_wrap = parse_bool(value),
                "editor_show_line_numbers" => prefs.editor_show_line_numbers = parse_bool(value),
                "editor_show_git_markers" => prefs.editor_show_git_markers = parse_bool(value),
                "editor_show_inline_blame" => prefs.editor_show_inline_blame = parse_bool(value),
                "pull_strategy" => {
                    prefs.pull_strategy = match value.trim().to_ascii_lowercase().as_str() {
                        "merge" => PullStrategy::Merge,
                        "rebase" => PullStrategy::Rebase,
                        _ => PullStrategy::FastForwardOnly,
                    };
                }
                "commit_time_format" => {
                    prefs.commit_time_format = CommitTimeFormat::from_key(value)
                }
                "history_show_hash" => prefs.history_display.hash = parse_bool(value),
                "history_show_author" => prefs.history_display.author = parse_bool(value),
                "history_show_time" => prefs.history_display.time = parse_bool(value),
                "avatar_projects" => {
                    prefs.avatar_projects = value
                        .split(',')
                        .filter_map(|pair| {
                            let (id, digest) = pair.split_once(':')?;
                            let id = id.parse::<i64>().ok()?;
                            (id > 0
                                && digest.len() == 64
                                && digest.bytes().all(|b| b.is_ascii_hexdigit()))
                            .then(|| (id, digest.to_owned()))
                        })
                        .collect();
                }
                "automatic_avatar_repos" => {
                    prefs.automatic_avatar_repos = parse_id_list(value).into_iter().collect()
                }
                "automatic_avatar_default" => {
                    saved_matching = true;
                    prefs.automatic_avatar_default = value.trim().eq_ignore_ascii_case("true")
                }
                "local_avatar_repos" => {
                    prefs.local_avatar_repos = parse_id_list(value).into_iter().collect()
                }
                "history_show_avatars" => prefs.history_display.avatars = parse_bool(value),
                // The permissive parser for display-only flags treats unknown values as true.
                "history_online_avatars" => {
                    saved_online = true;
                    prefs.history_display.online_avatars = value.trim().eq_ignore_ascii_case("true")
                }
                "history_compact_refs" if parse_bool(value) => {
                    prefs.history_display.refs = RefPlacement::Count
                }
                "history_refs" => {
                    placement = match value.trim() {
                        "left" => Some(RefPlacement::Left),
                        "column" => Some(RefPlacement::Column),
                        "count" => Some(RefPlacement::Count),
                        "right" => Some(RefPlacement::Right),
                        _ => None,
                    }
                }
                "history_ref_width" => {
                    if let Ok(width) = value.trim().parse::<u16>() {
                        prefs.history_display.ref_width = width.clamp(MIN_REF_WIDTH, MAX_REF_WIDTH);
                    }
                }
                "terminal_path" => {
                    let path = decode_pref_value(value.trim());
                    if !path.is_empty() {
                        prefs.terminal = TerminalPreference::Program(path);
                    }
                }
                "terminal_options" => {
                    prefs.terminal_profiles.parse_line(value);
                }
                "terminal_use_system" => use_system_terminal = value.trim() == "true",
                "history_mark_merges" => prefs.history_display.mark_merges = parse_bool(value),
                "show_commit_details" => prefs.show_commit_details = parse_bool(value),
                "commit_refs_expanded" => prefs.commit_refs_expanded = parse_bool(value),
                "commit_details_position" => {
                    prefs.commit_details_position = CommitDetailsPosition::from_key(value);
                    // The earlier preview stored this as a third dock position.
                    if value.trim().eq_ignore_ascii_case("left") {
                        prefs.commit_diff_in_history = true;
                    }
                }
                "commit_diff_in_history" => prefs.commit_diff_in_history = parse_bool(value),
                "commit_details_bottom_height" => {
                    if let Ok(parsed) = value.trim().parse::<u16>() {
                        prefs.commit_details_bottom_height =
                            normalize_commit_details_bottom_height(parsed);
                    }
                }
                "commit_details_right_split" => {
                    prefs.commit_details_right_split = value
                        .trim()
                        .parse()
                        .ok()
                        .filter(|split| (1..COMMIT_DETAILS_SPLIT_SCALE).contains(split));
                }
                // Older releases always saved true, including when no choice was made.
                "diff_side_by_side" => legacy_unified = !parse_bool(value),
                "diff_layout" => {
                    layout = Some(match value.trim() {
                        "split" => DiffLayout::Split,
                        "unified" => DiffLayout::Unified,
                        _ => DiffLayout::Auto,
                    })
                }
                "show_branches_panel" => prefs.show_branches_panel = parse_bool(value),
                "show_branches_drawer" => {
                    has_branches_drawer_key = true;
                    prefs.show_branches_drawer = parse_bool(value);
                }
                "branches_group_by_dir" => prefs.branches_group_by_dir = parse_bool(value),
                "branches_show_tags" => prefs.branches_show_tags = parse_bool(value),
                "branches_only_favorites" => prefs.branches_only_favorites = parse_bool(value),
                "branches_click_mode" => {
                    prefs.branches_click_mode = BranchClickMode::from_key(value);
                }
                "repo_favorites" => {
                    let mut fields = value.split('|');
                    if let (Some(id), Some(rev)) = (
                        fields.next().and_then(|i| i.parse::<i64>().ok()),
                        fields.next().and_then(|r| r.parse::<u64>().ok()),
                    ) && id > 0
                    {
                        prefs.repo_favorites.insert(
                            (id, rev),
                            fields
                                .filter(|v| !v.is_empty())
                                .map(decode_pref_value)
                                .collect(),
                        );
                    }
                }
                "favorite_branches" => {
                    prefs.favorite_branches = value
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .collect();
                }
                "commit_details_width" => prefs.commit_details_width = parse_pane_width(value),
                "commit_preview_width" => prefs.commit_preview_width = parse_pane_width(value),
                "project_files_width" => prefs.project_files_width = parse_pane_width(value),
                "commit_files_width" => prefs.commit_files_width = parse_pane_width(value),
                "commit_group_by_dir" => prefs.commit_group_by_dir = parse_bool(value),
                "commit_staging_view" => prefs.commit_staging_view = parse_bool(value),
                "commit_review_before" => prefs.commit_review_before = parse_bool(value),
                "commit_sign_off" => prefs.commit_sign_off = parse_bool(value),
                "commit_no_verify" => prefs.commit_no_verify = parse_bool(value),
                "commit_show_conventional" => prefs.commit_show_conventional = parse_bool(value),
                "history_first_parent" => {
                    prefs.history_first_parent = value.trim().eq_ignore_ascii_case("true")
                }
                "show_changes_to_parents" => prefs.show_changes_to_parents = parse_bool(value),
                "markdown_view_mode" => {
                    prefs.markdown_view_mode = MarkdownViewMode::from_key(value);
                }
                "markdown_show_toc" => prefs.markdown_show_toc = parse_bool(value),
                "auto_check_updates" => prefs.auto_check_updates = parse_bool(value),
                "update_download_source" => {
                    prefs.update_download_source = UpdateDownloadSource::from_key(value);
                }
                "update_mirror_url" => {
                    prefs.update_mirror_url = decode_pref_value(value.trim());
                }
                "auto_fetch_interval" => {
                    prefs.auto_fetch_interval = AutoFetchInterval::from_key(value);
                }
                "auto_fetch_scope" => {
                    prefs.auto_fetch_scope = AutoFetchScope::from_key(value);
                }
                "auto_fetch_background" => prefs.auto_fetch_background = parse_bool(value),
                "auto_fetch_on_focus" => prefs.auto_fetch_on_focus = parse_bool(value),
                "open_tabs" => prefs.open_tabs = parse_id_list(value),
                "active_tab" => prefs.active_tab = value.trim().parse().ok(),
                "preview_tab" => prefs.preview_tab = value.trim().parse().ok(),
                "window_placement" => prefs.window_placement = WindowPlacement::parse(value),
                "show_repository_notes" => prefs.show_repository_notes = parse_bool(value),
                "remember_sidebar_width" => prefs.remember_sidebar_width = parse_bool(value),
                "sidebar_width" => prefs.sidebar_width = parse_pane_width(value),
                "branch_pane_width" => {
                    prefs.branch_pane_width = value.parse::<u16>().unwrap_or(260).clamp(186, 400)
                }
                "branch_pane_height" => {
                    prefs.branch_pane_height = value.parse::<u16>().unwrap_or(302).clamp(140, 460)
                }
                // The earlier preview appended a fingerprint and two counters.
                // Only the registration identity is needed for the current cycle.
                "nested_order_hold" | "nested_order_stamp" => {
                    let mut fields = value.split(',');
                    if let (Some(parent), Some(child), Some(revision)) = (
                        fields.next().and_then(|s| s.parse::<i64>().ok()),
                        fields.next().and_then(|s| s.parse::<i64>().ok()),
                        fields.next().and_then(|s| s.parse::<u64>().ok()),
                    ) && parent > 0
                        && child > 0
                        && revision > 0
                    {
                        prefs
                            .nested_order_holds
                            .entry(child)
                            .or_default()
                            .insert(parent, revision);
                    }
                }
                "reduce_motion" => prefs.reduce_motion = parse_bool(value),
                "sidebar_group_order" => prefs.sidebar_group_order = parse_id_list(value),
                "prioritize_changed_children" => {
                    prefs.prioritize_changed_children = parse_bool(value)
                }
                "recent_repos" => {
                    prefs.recent_repos = parse_id_list(value);
                    prefs.recent_repos.truncate(RECENT_REPO_LIMIT);
                }
                "last_update_check_epoch" => {
                    if let Ok(ts) = value.trim().parse::<u64>() {
                        prefs.last_update_check_epoch = ts;
                    }
                }
                "skipped_update_version" => {
                    prefs.skipped_update_version = value.trim().to_owned();
                }
                "git_path" => {
                    prefs.git_path = decode_pref_value(value.trim());
                }
                "proxy_mode" => {
                    prefs.proxy_mode = crate::proxy::GlobalProxyMode::from_key(value);
                }
                "proxy_url" => {
                    prefs.proxy_url = decode_pref_value(value.trim());
                }
                "proxy_no_proxy" => {
                    prefs.proxy_no_proxy = decode_pref_value(value.trim());
                }
                "proxy_apply_to_updates" => {
                    prefs.proxy_apply_to_updates = parse_bool(value);
                }
                "default_clone_dir" => {
                    prefs.default_clone_dir = decode_pref_value(value.trim());
                }
                "repo_git_override" => {
                    if let Some((repo_raw, git_raw)) = value.trim().split_once('|') {
                        let repo = decode_pref_value(repo_raw);
                        let git = decode_pref_value(git_raw);
                        if !repo.is_empty() && !git.is_empty() {
                            prefs.repo_git_paths.insert(repo, git);
                        }
                    }
                }
                "repo_proxy_override" => {
                    let mut parts = value.trim().splitn(3, '|');
                    if let (Some(repo_raw), Some(mode_raw)) = (parts.next(), parts.next()) {
                        let repo = decode_pref_value(repo_raw);
                        if !repo.is_empty() {
                            match mode_raw.trim().to_ascii_lowercase().as_str() {
                                "direct" => {
                                    prefs
                                        .repo_proxies
                                        .insert(repo, crate::proxy::RepoProxyRule::Direct);
                                }
                                "custom" => {
                                    if let Some(url_raw) = parts.next() {
                                        let url = decode_pref_value(url_raw);
                                        if !url.is_empty() {
                                            prefs.repo_proxies.insert(
                                                repo,
                                                crate::proxy::RepoProxyRule::Custom(url),
                                            );
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                other => {
                    if let Some(raw_group) = other.strip_prefix("group_repo_order_")
                        && let Ok(group_key) = raw_group.parse::<i64>()
                    {
                        let ids = parse_id_list(value);
                        if !ids.is_empty() {
                            prefs.group_repo_order.insert(group_key, ids);
                        }
                    } else if let Some(raw_parent) = other.strip_prefix("nested_repo_order_")
                        && let Ok(parent_key) = raw_parent.parse::<i64>()
                    {
                        let ids = parse_id_list(value);
                        if !ids.is_empty() {
                            prefs.nested_repo_order.insert(parent_key, ids);
                        }
                    }
                }
            }
        }
        // Earlier versions saved only the email lookup switch. Keep its
        // original scope, regardless of the order of the two keys on disk.
        if saved_online && !saved_matching {
            prefs.automatic_avatar_default = false;
        }
        prefs.active_tab = prefs.active_tab.filter(|id| prefs.open_tabs.contains(id));
        prefs.preview_tab = prefs.preview_tab.filter(|id| prefs.open_tabs.contains(id));
        let (source, url) = prefs.validated_update_source();
        prefs.update_mirror_url = url;
        prefs.update_download_source = source;
        if !prefs.remember_sidebar_width {
            prefs.sidebar_width = None;
        }
        prefs.diff_layout = layout.unwrap_or(if legacy_unified {
            DiffLayout::Unified
        } else {
            DiffLayout::Auto
        });
        if let Some(placement) = placement {
            prefs.history_display.refs = placement;
        }
        if use_system_terminal && prefs.terminal == TerminalPreference::Ask {
            prefs.terminal = TerminalPreference::System;
        }
        if !has_branches_drawer_key {
            prefs.show_branches_drawer = true;
            prefs.show_branches_panel = false;
        }
        prefs
    }

    fn validated_update_source(&self) -> (UpdateDownloadSource, String) {
        match crate::updater::validate_update_mirror_url(&self.update_mirror_url) {
            Ok(url) => (self.update_download_source, url),
            Err(_) => (UpdateDownloadSource::GitHub, String::new()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if !crate::profile::must_exist(&path.with_file_name("workspace.sqlite3")) {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let pull_key = match self.pull_strategy {
            PullStrategy::FastForwardOnly => "ff",
            PullStrategy::Merge => "merge",
            PullStrategy::Rebase => "rebase",
        };
        let favorites = self
            .favorite_branches
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join(",");
        let mut content = format!(
            "language={}\ntheme={}\nui_scale={}\ncode_font_size={}\ncode_line_height={}\ncode_font_family={}\ncode_tab_size={}\ndiff_ignore_whitespace={}\ndiff_show_whitespace={}\neditor_soft_wrap={}\neditor_show_line_numbers={}\neditor_show_git_markers={}\neditor_show_inline_blame={}\npull_strategy={}\ncommit_time_format={}\nshow_commit_details={}\ncommit_refs_expanded={}\ncommit_details_position={}\ncommit_details_bottom_height={}\ndiff_layout={}\nshow_branches_panel={}\nshow_branches_drawer={}\nbranches_group_by_dir={}\nbranches_show_tags={}\nbranches_only_favorites={}\nbranches_click_mode={}\nfavorite_branches={}\ncommit_group_by_dir={}\ncommit_staging_view={}\ncommit_review_before={}\ncommit_sign_off={}\ncommit_no_verify={}\ncommit_show_conventional={}\nshow_changes_to_parents={}\nmarkdown_view_mode={}\nmarkdown_show_toc={}\nauto_check_updates={}\nauto_fetch_interval={}\nauto_fetch_scope={}\nlast_update_check_epoch={}\nskipped_update_version={}\ngit_path={}\nproxy_mode={}\nproxy_url={}\nproxy_no_proxy={}\nproxy_apply_to_updates={}\ndefault_clone_dir={}\n",
            self.language.as_key(),
            self.theme.as_key(),
            normalize_ui_scale(self.ui_scale),
            normalize_code_font_size(self.code_font_size),
            self.code_line_height.as_key(),
            encode_pref_value(self.code_font_family.trim()),
            normalize_tab_size(self.code_tab_size),
            self.diff_ignore_whitespace,
            self.diff_show_whitespace,
            self.editor_soft_wrap,
            self.editor_show_line_numbers,
            self.editor_show_git_markers,
            self.editor_show_inline_blame,
            pull_key,
            self.commit_time_format.as_key(),
            self.show_commit_details,
            self.commit_refs_expanded,
            self.commit_details_position.as_key(),
            normalize_commit_details_bottom_height(self.commit_details_bottom_height),
            self.diff_layout.as_key(),
            self.show_branches_panel,
            self.show_branches_drawer,
            self.branches_group_by_dir,
            self.branches_show_tags,
            self.branches_only_favorites,
            self.branches_click_mode.as_key(),
            favorites,
            self.commit_group_by_dir,
            self.commit_staging_view,
            self.commit_review_before,
            self.commit_sign_off,
            self.commit_no_verify,
            self.commit_show_conventional,
            self.show_changes_to_parents,
            self.markdown_view_mode.as_key(),
            self.markdown_show_toc,
            self.auto_check_updates,
            self.auto_fetch_interval.as_key(),
            self.auto_fetch_scope.as_key(),
            self.last_update_check_epoch,
            self.skipped_update_version,
            encode_pref_value(self.git_path.trim()),
            self.proxy_mode.as_key(),
            encode_pref_value(self.proxy_url.trim()),
            encode_pref_value(self.proxy_no_proxy.trim()),
            self.proxy_apply_to_updates,
            encode_pref_value(&self.default_clone_dir),
        );
        let display = self.history_display;
        content.push_str(&format!(
            "history_refs={}\nhistory_ref_width={}\nterminal_path={}\n",
            display.refs.key(),
            display.ref_width.clamp(MIN_REF_WIDTH, MAX_REF_WIDTH),
            encode_pref_value(self.terminal.path().unwrap_or_default())
        ));
        self.terminal_profiles.append_to(&mut content);

        for (key, value) in [
            (
                "terminal_use_system",
                self.terminal == TerminalPreference::System,
            ),
            ("show_repository_notes", self.show_repository_notes),
            ("commit_diff_in_history", self.commit_diff_in_history),
            ("history_first_parent", self.history_first_parent),
            ("history_show_hash", display.hash),
            ("history_show_author", display.author),
            ("history_show_time", display.time),
            ("history_show_avatars", display.avatars),
            ("history_online_avatars", display.online_avatars),
            ("automatic_avatar_default", self.automatic_avatar_default),
            ("history_compact_refs", display.refs == RefPlacement::Count),
            ("history_mark_merges", display.mark_merges),
        ] {
            content.push_str(&format!("{key}={value}\n"));
        }
        let (source, url) = self.validated_update_source();
        content.push_str(&format!(
            "update_download_source={}\nupdate_mirror_url={}\n",
            source.as_key(),
            encode_pref_value(&url),
        ));
        if let Some(split) = self.commit_details_right_split {
            content.push_str(&format!("commit_details_right_split={split}\n"));
        }
        content.push_str(&format!(
            "auto_fetch_background={}\nauto_fetch_on_focus={}\nremember_sidebar_width={}\n",
            self.auto_fetch_background, self.auto_fetch_on_focus, self.remember_sidebar_width
        ));
        for (key, width) in [
            (
                "sidebar_width",
                self.sidebar_width.filter(|_| self.remember_sidebar_width),
            ),
            ("commit_details_width", self.commit_details_width),
            ("commit_preview_width", self.commit_preview_width),
            ("project_files_width", self.project_files_width),
            ("commit_files_width", self.commit_files_width),
        ] {
            if let Some(width) = width {
                content.push_str(&format!("{key}={width}\n"));
            }
        }
        for ((id, rev), names) in &self.repo_favorites {
            let values = names
                .iter()
                .map(|name| encode_pref_value(name))
                .collect::<Vec<_>>()
                .join("|");
            content.push_str(&format!("repo_favorites={id}|{rev}|{values}\n"));
        }
        let tabs = self
            .open_tabs
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        content.push_str(&format!(
            "open_tabs={tabs}\nbranch_pane_width={}\nbranch_pane_height={}\nreduce_motion={}\n",
            self.branch_pane_width, self.branch_pane_height, self.reduce_motion
        ));
        if let Some(id) = self.active_tab {
            content.push_str(&format!("active_tab={id}\n"));
        }
        if let Some(id) = self.preview_tab {
            content.push_str(&format!("preview_tab={id}\n"));
        }
        if let Some(placement) = self.window_placement {
            let display = placement
                .display
                .map(|id| format!("{id:032x}"))
                .unwrap_or_default();
            content.push_str(&format!(
                "window_placement={},{},{},{},{},{display}\n",
                placement.x, placement.y, placement.width, placement.height, placement.maximized
            ));
        }
        if !self.avatar_projects.is_empty() {
            let projects = self
                .avatar_projects
                .iter()
                .map(|(id, digest)| format!("{id}:{digest}"))
                .collect::<Vec<_>>()
                .join(",");
            content.push_str(&format!("avatar_projects={projects}\n"));
        }
        for (name, repos) in [
            ("local_avatar_repos", &self.local_avatar_repos),
            ("automatic_avatar_repos", &self.automatic_avatar_repos),
        ] {
            if repos.is_empty() {
                continue;
            }
            let ids = repos
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            content.push_str(&format!("{name}={ids}\n"));
        }
        if !self.recent_repos.is_empty() {
            let ids = self
                .recent_repos
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            content.push_str(&format!("recent_repos={ids}\n"));
        }
        content.push_str(&format!(
            "prioritize_changed_children={}\n",
            self.prioritize_changed_children
        ));
        if !self.sidebar_group_order.is_empty() {
            let joined = self
                .sidebar_group_order
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            content.push_str(&format!("sidebar_group_order={joined}\n"));
        }
        for (&group_key, ids) in &self.group_repo_order {
            if !ids.is_empty() {
                let joined = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
                content.push_str(&format!("group_repo_order_{group_key}={joined}\n"));
            }
        }
        for (&parent_key, ids) in &self.nested_repo_order {
            if !ids.is_empty() {
                let joined = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
                content.push_str(&format!("nested_repo_order_{parent_key}={joined}\n"));
            }
        }
        for (child, parents) in &self.nested_order_holds {
            for (parent, revision) in parents {
                content.push_str(&format!("nested_order_hold={parent},{child},{revision}\n"));
            }
        }
        for (repo, git_path) in &self.repo_git_paths {
            let git_path = git_path.trim();
            if !repo.trim().is_empty() && !git_path.is_empty() {
                content.push_str(&format!(
                    "repo_git_override={}|{}\n",
                    encode_pref_value(repo),
                    encode_pref_value(git_path),
                ));
            }
        }
        for (repo, rule) in &self.repo_proxies {
            if repo.trim().is_empty() {
                continue;
            }
            match rule {
                crate::proxy::RepoProxyRule::Direct => {
                    content.push_str(&format!(
                        "repo_proxy_override={}|direct\n",
                        encode_pref_value(repo),
                    ));
                }
                crate::proxy::RepoProxyRule::Custom(url) => {
                    let url = url.trim();
                    if !url.is_empty() {
                        content.push_str(&format!(
                            "repo_proxy_override={}|custom|{}\n",
                            encode_pref_value(repo),
                            encode_pref_value(url),
                        ));
                    }
                }
            }
        }
        let mut builder = tempfile::Builder::new();
        builder.prefix(".preferences-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o600));
        }
        let mut file = builder.tempfile_in(parent).map_err(|e| e.to_string())?;
        file.write_all(content.as_bytes())
            .map_err(|e| e.to_string())?;
        file.persist(path).map_err(|e| e.error.to_string())?;
        Ok(())
    }
}

fn parse_pane_width(value: &str) -> Option<u16> {
    value.trim().parse().ok().filter(|&width| width > 0)
}

fn encode_pref_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '|' => out.push_str("%7C"),
            ' ' => out.push_str("%20"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            _ => out.push(ch),
        }
    }
    out
}

fn decode_pref_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(pos) = rest.find('%') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        if let Some(after) = tail.strip_prefix("%25") {
            out.push('%');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("%20") {
            out.push(' ');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("%7C") {
            out.push('|');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("%7c") {
            out.push('|');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("%0D") {
            out.push('\r');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("%0d") {
            out.push('\r');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("%0A") {
            out.push('\n');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("%0a") {
            out.push('\n');
            rest = after;
        } else {
            out.push('%');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

fn parse_id_list(raw: &str) -> Vec<i64> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for part in raw.split(',') {
        if let Ok(id) = part.trim().parse::<i64>()
            && id > 0
            && seen.insert(id)
        {
            out.push(id);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_hints_recognize_supported_languages_and_fall_back_to_english() {
        assert_eq!(parse_locale_hint("zh_CN.UTF-8"), Some(Locale::ZhCn));
        assert_eq!(parse_locale_hint("zh-Hans-CN"), Some(Locale::ZhCn));
        assert_eq!(parse_locale_hint("zh-Hant-TW"), Some(Locale::ZhCn));
        assert_eq!(parse_locale_hint("zh"), Some(Locale::ZhCn));
        assert_eq!(parse_locale_hint("en_US.UTF-8"), Some(Locale::EnUs));
        assert_eq!(parse_locale_hint("qaa-ZZ"), Some(Locale::EnUs));
        assert_eq!(parse_locale_hint("qaa_ZZ"), Some(Locale::EnUs));
        assert_eq!(parse_locale_hint("C"), None);
        assert_eq!(parse_locale_hint("POSIX"), None);
        assert_eq!(parse_locale_hint(""), None);
    }

    #[test]
    fn saved_language_keys_and_locale_tags_round_trip() {
        for &pref in LanguagePreference::ALL {
            assert_eq!(LanguagePreference::from_key(pref.as_key()), pref);
        }
        for &locale in Locale::ALL {
            assert_eq!(LanguagePreference::from_key(locale.tag()).resolve(), locale);
        }
        assert_eq!(
            LanguagePreference::from_key("chinese"),
            LanguagePreference::ZhCn
        );
        assert_eq!(
            LanguagePreference::from_key("English"),
            LanguagePreference::EnUs
        );
        assert_eq!(
            LanguagePreference::from_key("qaa-ZZ:zh-CN"),
            LanguagePreference::EnUs
        );
    }

    #[test]
    fn online_avatars_start_on_and_remember_global_and_repository_choices() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        let mut prefs = AppPreferences::load(&path);
        assert!(prefs.history_display.online_avatars && prefs.automatic_avatar_default);
        prefs.local_avatar_repos.insert(7);
        prefs.save(&path).unwrap();
        let mut reopened = AppPreferences::load(&path);
        assert!(reopened.history_display.online_avatars && reopened.automatic_avatar_default);
        assert!(reopened.local_avatar_repos.remove(&7));

        reopened.history_display.online_avatars = false;
        reopened.automatic_avatar_default = false;
        reopened.automatic_avatar_repos.insert(7);
        reopened.local_avatar_repos.insert(8);
        reopened.save(&path).unwrap();
        let off = AppPreferences::load(&path);
        assert!(!off.history_display.online_avatars && !off.automatic_avatar_default);
        assert_eq!(off.automatic_avatar_repos, BTreeSet::from([7]));
        assert_eq!(off.local_avatar_repos, BTreeSet::from([8]));
        off.save(&path).unwrap();
        assert_eq!(AppPreferences::load(&path), off);
    }

    #[test]
    fn saved_avatar_settings_override_defaults_without_expanding_legacy_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        for (data, online, automatic) in [
            ("theme=dark", true, true),
            ("history_online_avatars=false", false, false),
            ("history_online_avatars=true", true, false),
            ("history_online_avatars=invalid", false, false),
            (
                "automatic_avatar_default=true\nhistory_online_avatars=true",
                true,
                true,
            ),
            (
                "history_online_avatars=true\nautomatic_avatar_default=false",
                true,
                false,
            ),
        ] {
            fs::write(&path, data).unwrap();
            let prefs = AppPreferences::load(&path);
            assert_eq!(
                (
                    prefs.history_display.online_avatars,
                    prefs.automatic_avatar_default
                ),
                (online, automatic)
            );
            prefs.save(&path).unwrap();
            assert_eq!(AppPreferences::load(&path), prefs);
        }
        fs::write(&path, [0xff, 0xff]).unwrap();
        assert!(!AppPreferences::load(&path).history_display.online_avatars);
    }

    #[test]
    fn preferences_round_trip_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        assert!(AppPreferences::default().branches_show_tags);
        assert_eq!(AppPreferences::load(&path), AppPreferences::default());
        fs::write(&path, "show_commit_details=false\n").unwrap();
        let legacy = AppPreferences::load(&path);
        assert!(!legacy.show_commit_details);
        assert!(legacy.history_display.avatars);
        assert!(legacy.history_display.online_avatars);
        assert!(legacy.avatar_projects.is_empty());
        assert!(legacy.automatic_avatar_repos.is_empty());
        assert!(legacy.automatic_avatar_default);
        std::fs::write(
            &path,
            "avatar_projects=4:broken,0:abc,2:https://host.example",
        )
        .unwrap();
        assert!(AppPreferences::load(&path).avatar_projects.is_empty());
        assert!(legacy.commit_refs_expanded);
        assert!(legacy.prioritize_changed_children);
        assert!(legacy.sidebar_group_order.is_empty());
        fs::write(
            &path,
            "history_show_avatars=true\nhistory_online_avatars=invalid\n",
        )
        .unwrap();
        assert!(!AppPreferences::load(&path).history_display.online_avatars);

        let mut favorites = BTreeSet::new();
        favorites.insert("refs/heads/main".to_owned());
        favorites.insert("refs/heads/release/v1".to_owned());
        let mut group_repo_order = BTreeMap::new();
        group_repo_order.insert(0, vec![9, 3]);
        group_repo_order.insert(2, vec![12, 4, 7]);
        let mut nested_repo_order = BTreeMap::new();
        nested_repo_order.insert(42, vec![101, 55, 88]);
        let mut repo_git_paths = BTreeMap::new();
        repo_git_paths.insert(
            "/Users/dev/项目 A|100%=test".to_owned(),
            "/opt/homebrew/opt/git/bin/git".to_owned(),
        );
        repo_git_paths.insert(
            r"C:\Work\My Repo".to_owned(),
            r"D:\Tools\Git\cmd\git.exe".to_owned(),
        );
        repo_git_paths.insert(
            r"\\?\UNC\wsl.localhost\Ubuntu\home\alice\repo ".to_owned(),
            "/usr/bin/git".to_owned(),
        );
        let mut repo_proxies = BTreeMap::new();
        repo_proxies.insert(
            "/Users/dev/项目 A|100%=test".to_owned(),
            crate::proxy::RepoProxyRule::Custom("http://alice:p%ss|1@proxy.corp:8080".to_owned()),
        );
        repo_proxies.insert(
            r"\\?\UNC\wsl.localhost\Ubuntu\home\alice\repo ".to_owned(),
            crate::proxy::RepoProxyRule::Direct,
        );
        let saved = AppPreferences {
            language: LanguagePreference::EnUs,
            theme: ThemePreference::Light,
            ui_scale: 110,
            code_font_size: 16,
            code_line_height: CodeLineHeight::Relaxed,
            code_font_family: "Fira Code".to_owned(),
            code_tab_size: 2,
            diff_ignore_whitespace: true,
            diff_show_whitespace: true,
            editor_soft_wrap: true,
            editor_show_line_numbers: false,
            editor_show_git_markers: false,
            editor_show_inline_blame: true,
            pull_strategy: PullStrategy::Rebase,
            commit_time_format: CommitTimeFormat::Absolute,
            history_first_parent: true,
            history_display: HistoryDisplay {
                hash: true,
                author: false,
                time: false,
                avatars: false,
                online_avatars: true,
                refs: RefPlacement::Column,
                ref_width: 247,
                mark_merges: true,
            },
            show_commit_details: false,
            commit_refs_expanded: false,
            commit_details_position: CommitDetailsPosition::Bottom,
            commit_diff_in_history: true,
            commit_details_bottom_height: 412,
            commit_details_right_split: Some(580),
            commit_details_width: Some(350),
            commit_preview_width: Some(570),
            diff_layout: DiffLayout::Unified,
            show_branches_panel: true,
            show_branches_drawer: false,
            branches_group_by_dir: false,
            branches_show_tags: false,
            branches_only_favorites: true,
            branches_click_mode: BranchClickMode::Navigate,
            favorite_branches: favorites,
            repo_favorites: BTreeMap::from([
                ((2, 1), BTreeSet::from(["refs/heads/test,abc".into()])),
                ((3, 1), BTreeSet::new()),
            ]),
            project_files_width: Some(285),
            commit_files_width: Some(476),
            commit_group_by_dir: false,
            commit_staging_view: true,
            commit_review_before: true,
            commit_sign_off: true,
            commit_no_verify: true,
            commit_show_conventional: true,
            show_changes_to_parents: true,
            markdown_view_mode: MarkdownViewMode::Preview,
            markdown_show_toc: false,
            auto_check_updates: false,
            update_download_source: UpdateDownloadSource::Custom,
            update_mirror_url: "https://gh-proxy.com/".to_owned(),
            auto_fetch_interval: AutoFetchInterval::Minutes20,
            auto_fetch_scope: AutoFetchScope::ActiveAndVisibleTopLevel,
            auto_fetch_background: false,
            auto_fetch_on_focus: true,
            last_update_check_epoch: 1_795_740_000,
            skipped_update_version: "0.8.1".to_owned(),
            recent_repos: vec![12, 8, 3],
            local_avatar_repos: [3, 8].into_iter().collect(),
            automatic_avatar_repos: [5, 7].into_iter().collect(),
            automatic_avatar_default: true,
            avatar_projects: [(4, "a".repeat(64))].into_iter().collect(),
            open_tabs: vec![8, 12],
            active_tab: Some(12),
            preview_tab: Some(8),
            window_placement: Some(WindowPlacement {
                display: Some(u128::MAX),
                x: -1280,
                y: 42,
                width: 1170,
                height: 750,
                maximized: true,
            }),
            show_repository_notes: false,
            remember_sidebar_width: true,
            sidebar_width: Some(640),
            branch_pane_width: 262,
            branch_pane_height: 300,
            reduce_motion: true,
            sidebar_group_order: vec![5, 1, 8],
            prioritize_changed_children: false,
            group_repo_order,
            nested_repo_order,
            nested_order_holds: BTreeMap::from([(101, BTreeMap::from([(42, 1)]))]),
            git_path: "/usr/local/git/bin".to_owned(),
            terminal: TerminalPreference::Program("/Applications/My Terminal %.app".to_owned()),
            terminal_profiles: TerminalProfiles::default(),
            repo_git_paths,
            proxy_mode: crate::proxy::GlobalProxyMode::Custom,
            proxy_url: "socks5h://127.0.0.1:1080".to_owned(),
            proxy_no_proxy: "localhost,127.0.0.1,.corp.local".to_owned(),
            proxy_apply_to_updates: false,
            repo_proxies,
            default_clone_dir: r"\\?\UNC\wsl.localhost\Ubuntu\home\alice\work ".to_owned(),
        };
        saved.save(&path).unwrap();
        assert_eq!(AppPreferences::load(&path), saved);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn session_rejects_invalid_frames_and_references_to_closed_tabs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        fs::write(&path, "preview_tab=4\nactive_tab=3\nopen_tabs=2,2,-1,4,bad\nwindow_placement=-30,10,1200,800,false,\n").unwrap();
        let prefs = AppPreferences::load(&path);
        assert_eq!(prefs.open_tabs, [2, 4]);
        assert_eq!(prefs.active_tab, None);
        assert_eq!(prefs.preview_tab, Some(4));
        assert_eq!(prefs.window_placement.unwrap().display, None);
        for bad in [
            "1,2,3",
            "1,2,0,300,false,",
            "1,-2,500,-4,false,",
            "NaN,3,4,5,true,",
        ] {
            assert!(WindowPlacement::parse(bad).is_none());
        }
        fs::write(
            &path,
            "open_tabs=\nactive_tab=2\npreview_tab=4\nrecent_repos=2,4\n",
        )
        .unwrap();
        let prefs = AppPreferences::load(&path);
        assert!(prefs.open_tabs.is_empty());
        assert_eq!((prefs.active_tab, prefs.preview_tab), (None, None));
    }

    #[test]
    fn sidebar_width_memory_defaults_on_without_pinning_an_automatic_width() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        let fresh = AppPreferences::load(&path);
        assert!(fresh.remember_sidebar_width);
        assert_eq!(fresh.sidebar_width, None);

        fs::write(&path, "branch_pane_width=242\n").unwrap();
        let mut legacy = AppPreferences::load(&path);
        assert!(legacy.remember_sidebar_width);
        assert!(fresh.show_repository_notes && legacy.show_repository_notes);
        assert_eq!(legacy.sidebar_width, None);
        assert_eq!(legacy.branch_pane_width, 242);
        legacy.sidebar_width = Some(630);
        legacy.save(&path).unwrap();
        assert_eq!(AppPreferences::load(&path), legacy);
    }

    #[test]
    fn sidebar_width_respects_explicit_opt_out_and_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        fs::write(&path, "sidebar_width=630\nremember_sidebar_width=false\n").unwrap();
        let mut prefs = AppPreferences::load(&path);
        assert!(!prefs.remember_sidebar_width);
        assert_eq!(prefs.sidebar_width, None);
        prefs.sidebar_width = Some(630);
        prefs.save(&path).unwrap();
        assert!(!AppPreferences::load(&path).remember_sidebar_width);
        assert!(
            !fs::read_to_string(&path)
                .unwrap()
                .lines()
                .any(|s| s.starts_with("sidebar_width="))
        );
        prefs.remember_sidebar_width = true;
        prefs.save(&path).unwrap();
        assert_eq!(AppPreferences::load(&path).sidebar_width, Some(630));
        prefs.sidebar_width = None;
        prefs.save(&path).unwrap();
        assert_eq!(AppPreferences::load(&path), prefs);
        for value in ["", "0", "-5", "70000", "auto"] {
            fs::write(
                &path,
                format!("sidebar_width={value}\nremember_sidebar_width=true\n"),
            )
            .unwrap();
            assert_eq!(AppPreferences::load(&path).sidebar_width, None);
        }
    }

    #[test]
    fn project_tree_width_is_independent_and_can_be_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        for value in ["", "0", "-1", "70000", "invalid"] {
            fs::write(&path, format!("project_files_width={value}\n")).unwrap();
            assert_eq!(AppPreferences::load(&path).project_files_width, None);
        }
        let mut prefs = AppPreferences {
            remember_sidebar_width: false,
            project_files_width: Some(331),
            commit_files_width: Some(391),
            ..Default::default()
        };
        prefs.save(&path).unwrap();
        prefs = AppPreferences::load(&path);
        assert_eq!(prefs.project_files_width.take(), Some(331));
        prefs.save(&path).unwrap();
        let reset = AppPreferences::load(&path);
        assert_eq!(reset.project_files_width, None);
        assert_eq!(reset.commit_files_width, Some(391));
        assert!(
            !fs::read_to_string(&path)
                .unwrap()
                .contains("project_files_width=")
        );
    }

    #[test]
    fn commit_files_width_falls_back_to_auto_and_can_be_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        for value in ["", "0", "-1", "70000", "invalid"] {
            fs::write(&path, format!("commit_files_width={value}\n")).unwrap();
            assert_eq!(AppPreferences::load(&path).commit_files_width, None);
        }
        fs::write(&path, "commit_files_width=412\n").unwrap();
        let mut prefs = AppPreferences::load(&path);
        assert_eq!(prefs.commit_files_width.take(), Some(412));
        prefs.save(&path).unwrap();
        assert!(
            !fs::read_to_string(&path)
                .unwrap()
                .contains("commit_files_width=")
        );
        assert_eq!(AppPreferences::load(&path).commit_files_width, None);
    }

    #[cfg(unix)]
    #[test]
    fn proxy_preferences_replace_an_existing_file_with_private_permissions() {
        use std::io::Read as _;
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        let old_contents = "proxy_mode=system\n";
        fs::write(&path, old_contents).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let mut old_file = fs::File::open(&path).unwrap();

        let preferences = AppPreferences {
            proxy_mode: crate::proxy::GlobalProxyMode::Custom,
            proxy_url: "http://test-user:example-password@127.0.0.1:7890".to_owned(),
            ..AppPreferences::default()
        };
        preferences.save(&path).unwrap();

        let mut original = String::new();
        old_file.read_to_string(&mut original).unwrap();
        assert_eq!(original, old_contents);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(AppPreferences::load(&path).proxy_url, preferences.proxy_url);
    }

    #[test]
    fn markdown_view_mode_parses_and_defaults_to_split() {
        assert_eq!(MarkdownViewMode::default(), MarkdownViewMode::Split);
        assert_eq!(
            MarkdownViewMode::from_key("source"),
            MarkdownViewMode::Source
        );
        assert_eq!(
            MarkdownViewMode::from_key("PREVIEW"),
            MarkdownViewMode::Preview
        );
        assert_eq!(MarkdownViewMode::from_key("split"), MarkdownViewMode::Split);
        assert_eq!(
            MarkdownViewMode::from_key("unknown"),
            MarkdownViewMode::Split
        );
    }

    #[test]
    fn background_fetch_defaults_on_but_never_enables_a_disabled_interval() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        let fresh = AppPreferences::load(&path);
        assert!(fresh.auto_fetch_background);
        assert!(!fresh.auto_fetch_on_focus);
        assert_eq!(fresh.auto_fetch_scope, AutoFetchScope::ActiveRepo);
        assert_eq!(fresh.auto_fetch_interval, AutoFetchInterval::Minutes10);
        fs::write(
            &path,
            "auto_fetch_interval=off\nauto_fetch_scope=visible_top\n",
        )
        .unwrap();
        let mut prefs = AppPreferences::load(&path);
        assert_eq!(prefs.auto_fetch_interval, AutoFetchInterval::Off);
        assert!(prefs.auto_fetch_background);
        assert!(!prefs.auto_fetch_on_focus);
        prefs.auto_fetch_on_focus = true;
        assert_eq!(
            prefs.auto_fetch_scope,
            AutoFetchScope::ActiveAndVisibleTopLevel
        );
        prefs.auto_fetch_scope = AutoFetchScope::ActiveAndAllTopLevel;
        prefs.auto_fetch_background = false;
        prefs.save(&path).unwrap();
        assert_eq!(AppPreferences::load(&path), prefs);
        assert_eq!(
            AutoFetchScope::from_key("all_top"),
            AutoFetchScope::ActiveAndAllTopLevel
        );
    }

    #[test]
    fn auto_fetch_preferences_round_trip_and_fallback_cleanly() {
        assert_eq!(AutoFetchInterval::default(), AutoFetchInterval::Minutes10);
        assert_eq!(AutoFetchScope::default(), AutoFetchScope::ActiveRepo);
        assert_eq!(AutoFetchInterval::Off.duration(), None);
        assert_eq!(
            AutoFetchInterval::Minutes5.duration(),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            AutoFetchInterval::Minutes10.duration(),
            Some(Duration::from_secs(600))
        );
        assert_eq!(
            AutoFetchInterval::Minutes20.duration(),
            Some(Duration::from_secs(1200))
        );
        assert_eq!(
            AutoFetchInterval::Minutes30.duration(),
            Some(Duration::from_secs(1800))
        );
        assert_eq!(AutoFetchInterval::from_key("OFF"), AutoFetchInterval::Off);
        assert_eq!(
            AutoFetchInterval::from_key("5m"),
            AutoFetchInterval::Minutes5
        );
        assert_eq!(
            AutoFetchInterval::from_key("unknown"),
            AutoFetchInterval::Minutes10
        );
        assert_eq!(
            AutoFetchScope::from_key("visible_top"),
            AutoFetchScope::ActiveAndVisibleTopLevel
        );
        assert_eq!(
            AutoFetchScope::from_key("unknown"),
            AutoFetchScope::ActiveRepo
        );

        let dir = tempfile::tempdir().unwrap();
        let legacy_path = dir.path().join("legacy.ini");
        fs::write(&legacy_path, "language=zh\ntheme=dark\n").unwrap();
        let loaded = AppPreferences::load(&legacy_path);
        assert_eq!(loaded.auto_fetch_interval, AutoFetchInterval::Minutes10);
        assert_eq!(loaded.auto_fetch_scope, AutoFetchScope::ActiveRepo);
        assert_eq!(loaded.commit_time_format, CommitTimeFormat::Relative);
        assert_eq!(loaded.history_display, HistoryDisplay::default());
        assert_eq!(loaded.commit_details_position, CommitDetailsPosition::Right);
        assert_eq!(loaded.commit_details_right_split, None);
        assert_eq!(loaded.commit_details_width, None);
        assert_eq!(loaded.commit_preview_width, None);
        assert_eq!(
            loaded.commit_details_bottom_height,
            DEFAULT_COMMIT_DETAILS_BOTTOM_HEIGHT
        );
        assert!(loaded.git_path.is_empty());
        assert!(loaded.repo_git_paths.is_empty());
        assert_eq!(loaded.proxy_mode, crate::proxy::GlobalProxyMode::System);
        assert!(loaded.proxy_url.is_empty());
        assert!(loaded.proxy_no_proxy.is_empty());
        assert!(loaded.proxy_apply_to_updates);
        assert!(loaded.repo_proxies.is_empty());
        assert!(loaded.default_clone_dir.is_empty());
        assert_eq!(loaded.update_download_source, UpdateDownloadSource::GitHub);
        assert!(loaded.update_mirror_url.is_empty());
        assert_eq!(loaded.code_font_size, DEFAULT_CODE_FONT_SIZE);
        assert_eq!(loaded.code_line_height, CodeLineHeight::Default);
        assert!(loaded.code_font_family.is_empty());
        assert_eq!(loaded.code_tab_size, DEFAULT_TAB_SIZE);
        assert!(!loaded.diff_ignore_whitespace);
        assert!(!loaded.diff_show_whitespace);
        assert!(!loaded.editor_soft_wrap);
        assert!(loaded.editor_show_line_numbers);
        assert!(loaded.editor_show_git_markers);
        assert!(!loaded.editor_show_inline_blame);
        assert!(loaded.branches_show_tags);
    }

    #[test]
    fn terminal_preference_distinguishes_unset_system_and_legacy_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("preferences.ini");
        for contents in ["", "terminal_path=\n", "terminal_use_system=bad\n"] {
            fs::write(&file, contents).unwrap();
            assert_eq!(
                AppPreferences::load(&file).terminal,
                TerminalPreference::Ask
            );
        }
        fs::write(&file, "terminal_path=/a%20b/app\n").unwrap();
        assert_eq!(
            AppPreferences::load(&file).terminal,
            TerminalPreference::Program("/a b/app".into())
        );
        for terminal in [
            TerminalPreference::System,
            TerminalPreference::Program("/Applications/My Terminal %.app".into()),
            TerminalPreference::Ask,
        ] {
            let prefs = AppPreferences {
                terminal,
                ..Default::default()
            };
            prefs.save(&file).unwrap();
            assert_eq!(AppPreferences::load(&file).terminal, prefs.terminal);
        }
    }

    #[test]
    fn history_reference_preferences_preserve_legacy_and_explicit_choices() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        fs::write(&path, "history_compact_refs=true\nhistory_ref_width=1\n").unwrap();
        let display = AppPreferences::load(&path).history_display;
        assert_eq!(
            (display.refs, display.ref_width),
            (RefPlacement::Count, MIN_REF_WIDTH)
        );
        fs::write(
            &path,
            "history_refs=left\nhistory_compact_refs=true\nhistory_ref_width=999\n",
        )
        .unwrap();
        let display = AppPreferences::load(&path).history_display;
        assert_eq!(
            (display.refs, display.ref_width),
            (RefPlacement::Left, MAX_REF_WIDTH)
        );
        for mode in [
            RefPlacement::Left,
            RefPlacement::Column,
            RefPlacement::Count,
            RefPlacement::Right,
        ] {
            let mut prefs = AppPreferences::default();
            prefs.history_display.refs = mode;
            prefs.history_display.ref_width = 284;
            prefs.save(&path).unwrap();
            assert_eq!(
                AppPreferences::load(&path).history_display,
                prefs.history_display
            );
        }
    }

    #[test]
    fn history_hash_is_opt_in_and_reset_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        assert!(!AppPreferences::load(&path).history_display.hash);
        fs::write(&path, "theme=dark\nhistory_show_author=false\n").unwrap();
        let mut prefs = AppPreferences::load(&path);
        assert!(!prefs.history_display.hash);
        assert!(!prefs.history_display.author);

        prefs.history_display.hash = true;
        prefs.save(&path).unwrap();
        let mut reopened = AppPreferences::load(&path);
        assert_eq!(reopened.history_display, prefs.history_display);

        reopened.history_display = HistoryDisplay::default();
        reopened.save(&path).unwrap();
        let reset = AppPreferences::load(&path);
        assert!(!reset.history_display.hash);
        assert!(reset.history_display.author);
        assert_eq!(reset.theme, prefs.theme);
    }

    #[test]
    fn rejected_mirrors_never_become_persistent_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.ini");
        let invalid = AppPreferences {
            update_download_source: UpdateDownloadSource::Custom,
            update_mirror_url: "https://mirror.invalid/?note=example".into(),
            ..Default::default()
        };
        invalid.save(&path).unwrap();
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("mirror.invalid")
        );
        assert_eq!(
            AppPreferences::load(&path).update_download_source,
            UpdateDownloadSource::GitHub
        );
    }

    #[test]
    fn update_download_source_preferences_round_trip_and_default_to_github() {
        assert_eq!(
            UpdateDownloadSource::default(),
            UpdateDownloadSource::GitHub
        );
        assert_eq!(
            UpdateDownloadSource::from_key("custom"),
            UpdateDownloadSource::Custom
        );
        assert_eq!(
            UpdateDownloadSource::from_key(" CUSTOM "),
            UpdateDownloadSource::Custom
        );
        assert_eq!(
            UpdateDownloadSource::from_key("unknown"),
            UpdateDownloadSource::GitHub
        );
        assert_eq!(UpdateDownloadSource::Custom.as_key(), "custom");
        assert_eq!(UpdateDownloadSource::GitHub.as_key(), "github");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        fs::write(&path, "auto_check_updates=true\n").unwrap();
        let legacy = AppPreferences::load(&path);
        assert_eq!(legacy.update_download_source, UpdateDownloadSource::GitHub);
        assert!(legacy.update_mirror_url.is_empty());

        let mut prefs = legacy;
        prefs.update_download_source = UpdateDownloadSource::Custom;
        prefs.update_mirror_url = "https://mirror.example.com/github/".to_owned();
        prefs.save(&path).unwrap();
        let loaded = AppPreferences::load(&path);
        assert_eq!(loaded.update_download_source, UpdateDownloadSource::Custom);
        assert_eq!(
            loaded.update_mirror_url,
            "https://mirror.example.com/github/"
        );

        prefs.update_download_source = UpdateDownloadSource::GitHub;
        prefs.save(&path).unwrap();
        let loaded = AppPreferences::load(&path);
        assert_eq!(loaded.update_download_source, UpdateDownloadSource::GitHub);
        assert_eq!(
            loaded.update_mirror_url,
            "https://mirror.example.com/github/"
        );
    }

    #[test]
    fn commit_time_format_can_return_to_relative_and_handles_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        fs::write(&path, "commit_time_format=unsupported\n").unwrap();
        let mut prefs = AppPreferences::load(&path);
        assert_eq!(prefs.commit_time_format, CommitTimeFormat::Relative);

        for format in [CommitTimeFormat::Absolute, CommitTimeFormat::Relative] {
            prefs.commit_time_format = format;
            prefs.save(&path).unwrap();
            assert_eq!(AppPreferences::load(&path).commit_time_format, format);
        }
    }

    #[test]
    fn diff_layout_is_width_aware_until_explicitly_chosen_and_survives_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        for (key, expected) in [
            ("", DiffLayout::Auto),
            ("diff_side_by_side=true", DiffLayout::Auto),
            ("diff_side_by_side=false", DiffLayout::Unified),
            (
                "diff_layout=split\ndiff_side_by_side=false",
                DiffLayout::Split,
            ),
        ] {
            fs::write(&path, key).unwrap();
            assert_eq!(AppPreferences::load(&path).diff_layout, expected);
        }
        for layout in [DiffLayout::Auto, DiffLayout::Split, DiffLayout::Unified] {
            let prefs = AppPreferences {
                diff_layout: layout,
                ..Default::default()
            };
            prefs.save(&path).unwrap();
            let loaded = AppPreferences::load(&path);
            assert_eq!(loaded.diff_layout, layout);
            assert_eq!(layout.split_for(360., 100, 13), layout == DiffLayout::Split);
            assert_eq!(
                layout.split_for(960., 100, 13),
                layout != DiffLayout::Unified
            );
        }
        for width in [450., 510., 602., 788.] {
            assert!(DiffLayout::Auto.split_for(width, 100, 13));
        }
        assert!(!DiffLayout::Auto.split_for(449., 100, 13));
        assert!(!DiffLayout::Auto.split_for(510., 120, 13));
        assert!(!DiffLayout::Auto.split_for(510., 100, 18));
        assert!(DiffLayout::Auto.split_for(700., 120, 13));
        assert!(DiffLayout::Auto.split_for(700., 100, 18));
    }

    #[test]
    fn diff_placement_is_independent_of_the_details_dock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        assert!(!AppPreferences::default().commit_diff_in_history);
        fs::write(&path, "commit_details_position=left").unwrap();
        let mut prefs = AppPreferences::load(&path);
        assert_eq!(prefs.commit_details_position, CommitDetailsPosition::Right);
        assert!(prefs.commit_diff_in_history);
        prefs.commit_details_position = CommitDetailsPosition::Bottom;
        prefs.save(&path).unwrap();
        let loaded = AppPreferences::load(&path);
        assert_eq!(
            loaded.commit_details_position,
            CommitDetailsPosition::Bottom
        );
        assert!(loaded.commit_diff_in_history);
    }

    #[test]
    fn commit_details_position_and_height_normalize_cleanly() {
        assert_eq!(
            CommitDetailsPosition::default(),
            CommitDetailsPosition::Right
        );
        assert_eq!(
            CommitDetailsPosition::from_key("bottom"),
            CommitDetailsPosition::Bottom
        );
        assert_eq!(
            CommitDetailsPosition::from_key("BELOW"),
            CommitDetailsPosition::Bottom
        );
        assert_eq!(
            CommitDetailsPosition::from_key("unknown"),
            CommitDetailsPosition::Right
        );
        assert_eq!(normalize_commit_details_bottom_height(90), 180);
        assert_eq!(normalize_commit_details_bottom_height(320), 320);
        assert_eq!(normalize_commit_details_bottom_height(999), 640);
    }
}
