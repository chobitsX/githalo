use githalo::theme as app_theme;
use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, Div, ElementId, FontWeight, Hsla, PathBuilder,
    Pixels, Point, Role, SharedString, Stateful, Window, canvas, div, point, prelude::*, px, rems,
    rgb, size,
};

/// 完整语义化主题调色板，覆盖深色（冷石板暗色）与浅色（冷白石板）双套视觉体系。
#[derive(Clone, Copy)]
pub(super) struct ThemePalette {
    // 五级表面层级与边框
    pub chrome: u32,
    pub rail_bg: u32,
    pub sidebar_bg: u32,
    pub panel: u32,
    pub card: u32,
    pub popup: u32,
    pub border: u32,
    pub border_strong: u32,

    // 排版文字
    pub text: u32,
    pub muted: u32,
    pub subtle: u32,
    pub ignored_fg: u32,

    // 悬停与选中态
    pub hover: u32,
    pub select_soft: u32,
    pub active: u32,
    pub active_border: u32,

    // 品牌青绿强调色
    pub brand: u32,
    pub brand_text: u32,
    pub brand_bg: u32,
    pub brand_border: u32,

    // 主操作按钮
    pub primary_bg: u32,
    pub primary_hover: u32,
    pub primary_border: u32,
    pub primary_text: u32,

    // 语义状态与引用色
    pub link: u32,
    pub accent_bg: u32,
    pub accent_border: u32,

    pub success: u32,
    pub success_bg: u32,
    pub success_border: u32,

    pub remote_bg: u32,
    pub remote_border: u32,
    pub remote_text: u32,

    pub warning: u32,
    pub warn_bg: u32,
    pub warn_border: u32,

    pub error: u32,
    pub danger_bg: u32,
    pub danger_border: u32,
    pub danger_hover: u32,

    // 浮层遮罩与阴影 (RGBA)
    pub backdrop_rgba: u32,
    pub shadow_rgba: u32,

    // Diff 专属色板（左右对比 / 统一视图 / 编辑器 Hunk 弹窗 —— Rebased 现代三色体系）
    pub diff_hunk_bg: u32,
    pub diff_gutter_bg: u32,
    pub diff_modified_bg: u32,
    pub diff_modified_word_bg: u32,
    pub diff_modified_border: u32,
    pub diff_modified_gutter_bg: u32,
    pub diff_removed_bg: u32,
    pub diff_removed_fg: u32,
    pub diff_removed_word_bg: u32,
    pub diff_removed_border: u32,
    pub diff_removed_gutter_bg: u32,
    pub diff_added_bg: u32,
    pub diff_added_fg: u32,
    pub diff_added_word_bg: u32,
    pub diff_added_border: u32,
    pub diff_added_gutter_bg: u32,
    pub diff_empty_bg: u32,
    pub diff_ruler_modified: u32,
    pub diff_ruler_added: u32,
    pub diff_ruler_removed: u32,

    // 一体化代码编辑器与文本选区
    pub editor_chrome_bg: u32,
    pub editor_gutter_bg: u32,
    pub editor_gutter_border: u32,
    pub editor_line_num: u32,
    pub editor_current_line_bg: u32,
    pub editor_selection_bg: u32,
    pub editor_bookmark_color: u32,
    pub editor_bookmark_gutter_bg: u32,
    pub editor_match_bg: u32,
    pub editor_match_active_bg: u32,
    pub editor_git_added: u32,
    pub editor_git_modified: u32,
    pub editor_git_deleted: u32,
    pub editor_blame_divider_rgba: u32,
    pub editor_blame_author: u32,
    pub editor_blame_palette: [u32; 6],
    pub scrollbar_thumb_rgba: u32,
    pub code_whitespace_rgba: u32,
    pub code_trailing_ws_rgba: u32,

    // 提交图谱与作者头像
    pub graph_colors: [u32; 8],
    pub avatar_palette: [u32; 8],
    pub avatar_fg: u32,

    // Commit / 侧栏徽章 / 控件微色
    pub untracked_fg: u32,
    pub check_checked_bg: u32,
    pub check_checked_border: u32,
    pub check_checked_fg: u32,
    pub check_unchecked_border: u32,
    pub drag_handle: u32,
    pub badge_repos_active_bg: u32,
    pub badge_conflict_active_bg: u32,
    pub badge_commit_active_bg: u32,
    pub badge_stash_active_bg: u32,
    pub badge_shelf_active_bg: u32,

    // Markdown 原生预览语义色板
    pub md_surface: u32,
    pub md_code_inline_bg: u32,
    pub md_code_inline_fg: u32,
    pub md_code_block_bg: u32,
    pub md_code_header_bg: u32,
    pub md_table_header_bg: u32,
    pub md_table_stripe_bg: u32,
    pub md_quote_bg: u32,
    pub md_hr: u32,
}

// ===== GitHalo v2 深色设计令牌（克制冷石板暗色层级 + 品牌青绿强调色） =====
pub(super) const DARK_PALETTE: ThemePalette = ThemePalette {
    chrome: 0x11161c,
    rail_bg: 0x131920,
    sidebar_bg: 0x141a20,
    panel: 0x191f26,
    card: 0x1e2630,
    popup: 0x1b222a,
    border: 0x2b3641,
    border_strong: 0x3b4754,

    text: 0xe7ecf3,
    muted: 0xacb8c6,
    subtle: 0x95a3b3,
    ignored_fg: 0xb2c2db,

    hover: 0x242e38,
    select_soft: 0x232c35,
    active: 0x183b38,
    active_border: 0x39786c,

    brand: 0x44d3b2,
    brand_text: 0x65ddc2,
    brand_bg: 0x18302e,
    brand_border: 0x32584e,

    primary_bg: 0x5ad8bb,
    primary_hover: 0x74e3ca,
    primary_border: 0x60d6bd,
    primary_text: 0x0d2925,

    link: 0x8dbdff,
    accent_bg: 0x203551,
    accent_border: 0x324b73,

    success: 0x6ddda6,
    success_bg: 0x153b31,
    success_border: 0x2f5c3f,

    remote_bg: 0x302946,
    remote_border: 0x483b6e,
    remote_text: 0xbaa8ff,

    warning: 0xf8c06a,
    warn_bg: 0x433523,
    warn_border: 0x644d26,

    error: 0xffa2a9,
    danger_bg: 0x341d22,
    danger_border: 0x6e363f,
    danger_hover: 0x4a272e,

    backdrop_rgba: 0x03091486,
    shadow_rgba: 0x00000070,

    diff_hunk_bg: 0x1c252e,
    diff_gutter_bg: 0x171e25,
    diff_modified_bg: 0x203551,
    diff_modified_word_bg: 0x2c4d7d,
    diff_modified_border: 0x3b67a6,
    diff_modified_gutter_bg: 0x223654,
    diff_removed_bg: 0x45272f,
    diff_removed_fg: 0xf0aca9,
    diff_removed_word_bg: 0x5c2c34,
    diff_removed_border: 0x82424d,
    diff_removed_gutter_bg: 0x3e272c,
    diff_added_bg: 0x153b31,
    diff_added_fg: 0xabd5a5,
    diff_added_word_bg: 0x28563a,
    diff_added_border: 0x3a7a52,
    diff_added_gutter_bg: 0x213b2b,
    diff_empty_bg: 0x191f26,
    diff_ruler_modified: 0x5696f5,
    diff_ruler_added: 0x56c278,
    diff_ruler_removed: 0xe06c75,

    editor_chrome_bg: 0x171e25,
    editor_gutter_bg: 0x171e25,
    editor_gutter_border: 0x2b3641,
    editor_line_num: 0x95a3b3,
    editor_current_line_bg: 0x202e41,
    editor_selection_bg: 0x214843,
    editor_bookmark_color: 0xe5b473,
    editor_bookmark_gutter_bg: 0x2c261c,
    editor_match_bg: 0x5d4418,
    editor_match_active_bg: 0x8a5f17,
    editor_git_added: 0x57ab5a,
    editor_git_modified: 0x4c8dff,
    editor_git_deleted: 0xe5534b,
    editor_blame_divider_rgba: 0xffffff0c,
    editor_blame_author: 0xb7bdc8,
    editor_blame_palette: [0x4c8dff, 0x4391c9, 0x3b8698, 0x5a73b8, 0x4d6b7d, 0x435368],
    scrollbar_thumb_rgba: 0x8e96a844,
    code_whitespace_rgba: 0x8c95a848,
    code_trailing_ws_rgba: 0xe89b5238,

    graph_colors: [
        0x5ed6be, // 品牌青绿（主干）
        0xc49bff, // 柔紫
        0x8fb4ff, // 天蓝
        0xe8b968, // 暖金
        0x7ccf8e, // 翠绿
        0xf0947d, // 珊瑚
        0x6ec5e8, // 冰青
        0xd98cb8, // 玫瑰
    ],
    avatar_palette: [
        0x214842, 0x253c5c, 0x41355d, 0x524126, 0x254331, 0x573438, 0x1e4257, 0x4e3247,
    ],
    avatar_fg: 0xe4edf6,

    untracked_fg: 0xe28d6a,
    check_checked_bg: 0x1c2f2e,
    check_checked_border: 0x8fb4ff,
    check_checked_fg: 0xffffff,
    check_unchecked_border: 0x555a66,
    drag_handle: 0x4a4e57,
    badge_repos_active_bg: 0x1e3c38,
    badge_conflict_active_bg: 0x4c232b,
    badge_commit_active_bg: 0x243652,
    badge_stash_active_bg: 0x3e311d,
    badge_shelf_active_bg: 0x32294c,

    md_surface: 0x191b1f,
    md_code_inline_bg: 0x262b36,
    md_code_inline_fg: 0x8ae6d3,
    md_code_block_bg: 0x14161b,
    md_code_header_bg: 0x1c1f26,
    md_table_header_bg: 0x20242d,
    md_table_stripe_bg: 0x1d2028,
    md_quote_bg: 0x1e222a,
    md_hr: 0x2c303a,
};

// ===== GitHalo v2 浅色设计令牌（冷白石板五级表面 + 沉稳翡翠青绿强调色） =====
pub(super) const LIGHT_PALETTE: ThemePalette = ThemePalette {
    chrome: 0xeaf0f6,
    rail_bg: 0xedf2f7,
    sidebar_bg: 0xf2f6fa,
    panel: 0xffffff,
    card: 0xf8fafc,
    popup: 0xffffff,
    border: 0xdce3eb,
    border_strong: 0xc8d3df,

    text: 0x192534,
    muted: 0x526174,
    subtle: 0x5f6e80,
    ignored_fg: 0x4e6382,

    hover: 0xe9eff5,
    select_soft: 0xebf0f5,
    active: 0xddf4ed,
    active_border: 0x86cfbc,

    brand: 0x008976,
    brand_text: 0x007564,
    brand_bg: 0xe7f4f1,
    brand_border: 0x90d9cb,

    primary_bg: 0x007965,
    primary_hover: 0x006853,
    primary_border: 0x006957,
    primary_text: 0xffffff,

    link: 0x1a61c6,
    accent_bg: 0xe6f0ff,
    accent_border: 0xb4cdf9,

    success: 0x14794d,
    success_bg: 0xdff5e7,
    success_border: 0x9bdab2,

    remote_bg: 0xeeeaff,
    remote_border: 0xc9b5fa,
    remote_text: 0x694cc7,

    warning: 0x985707,
    warn_bg: 0xfff1d7,
    warn_border: 0xedc680,

    error: 0xb52f40,
    danger_bg: 0xfdebec,
    danger_border: 0xf1adb3,
    danger_hover: 0xfad4d8,

    backdrop_rgba: 0x23304450,
    shadow_rgba: 0x0f1e3338,

    diff_hunk_bg: 0xf4f6fa,
    diff_gutter_bg: 0xf8fafc,
    diff_modified_bg: 0xe6f0ff,
    diff_modified_word_bg: 0xa7caf7,
    diff_modified_border: 0x8bb8f0,
    diff_modified_gutter_bg: 0xc2daf7,
    diff_removed_bg: 0xffebed,
    diff_removed_fg: 0x82071e,
    diff_removed_word_bg: 0xf3c2c8,
    diff_removed_border: 0xdf9ea8,
    diff_removed_gutter_bg: 0xf3d4d8,
    diff_added_bg: 0xdff5e7,
    diff_added_fg: 0x116329,
    diff_added_word_bg: 0xa4e6b2,
    diff_added_border: 0x7fd092,
    diff_added_gutter_bg: 0xc4eccb,
    diff_empty_bg: 0xffffff,
    diff_ruler_modified: 0x629df2,
    diff_ruler_added: 0x5bc979,
    diff_ruler_removed: 0xe27783,

    editor_chrome_bg: 0xf8fafc,
    editor_gutter_bg: 0xf8f9fb,
    editor_gutter_border: 0xe6eaf1,
    editor_line_num: 0x6b778a,
    editor_current_line_bg: 0xf1f6fd,
    editor_selection_bg: 0xc8ece4,
    editor_bookmark_color: 0xc27710,
    editor_bookmark_gutter_bg: 0xfef3db,
    editor_match_bg: 0xfde68a,
    editor_match_active_bg: 0xf5b942,
    editor_git_added: 0x2da44e,
    editor_git_modified: 0x218bff,
    editor_git_deleted: 0xcf222e,
    editor_blame_divider_rgba: 0x0f172a12,
    editor_blame_author: 0x4a5568,
    editor_blame_palette: [0x2563eb, 0x0284c7, 0x0d9488, 0x4f46e5, 0x64748b, 0x94a3b8],
    scrollbar_thumb_rgba: 0x4755693d,
    code_whitespace_rgba: 0x5a647848,
    code_trailing_ws_rgba: 0xd96b272e,

    graph_colors: [
        0x0f9d88, // 翡翠青绿（主干）
        0x7c4dff, // 宝石紫
        0x2563eb, // 钴蓝
        0xd97706, // 琥珀金
        0x16a34a, // 翠绿
        0xe11d48, // 玫红
        0x0284c7, // 晴空蓝
        0xc026d3, // 绛紫红
    ],
    avatar_palette: [
        0xccefe5, 0xdbe9ff, 0xe6dfff, 0xfce9c5, 0xd3f1df, 0xfadfdc, 0xd1ecfa, 0xf7ddeb,
    ],
    avatar_fg: 0x28384f,

    untracked_fg: 0xc25824,
    check_checked_bg: 0x0f8a77,
    check_checked_border: 0x0c7464,
    check_checked_fg: 0xffffff,
    check_unchecked_border: 0xa0aab8,
    drag_handle: 0xc4ccd8,
    badge_repos_active_bg: 0xcbefea,
    badge_conflict_active_bg: 0xfad3d8,
    badge_commit_active_bg: 0xd4e4fd,
    badge_stash_active_bg: 0xfbe5bc,
    badge_shelf_active_bg: 0xe3d6fc,

    md_surface: 0xffffff,
    md_code_inline_bg: 0xedf2f7,
    md_code_inline_fg: 0x0b6b5c,
    md_code_block_bg: 0xf6f8fb,
    md_code_header_bg: 0xedf1f7,
    md_table_header_bg: 0xf1f5f9,
    md_table_stripe_bg: 0xf9fbfd,
    md_quote_bg: 0xf6f9fc,
    md_hr: 0xe2e8f0,
};

/// 获取当前生效的主题调色板（无锁读取全局主题状态）。
#[inline]
pub(super) fn theme() -> &'static ThemePalette {
    if app_theme::is_light() {
        &LIGHT_PALETTE
    } else {
        &DARK_PALETTE
    }
}

#[derive(Clone, Copy)]
pub(super) enum Icon {
    Add,
    Branch,
    Calendar,
    CherryPick,
    MultiSelect,
    Check,
    FirstParent,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    ChevronUp,
    Close,
    CollapseAll,
    Compare,
    Copy,
    DiffApplyLeft,
    DiffApplyRight,
    DiffRevert,
    Download,
    DownloadTray,
    ExpandAll,
    Fetch,
    Eye,
    EyeOff,
    File,
    Folder,
    Globe,
    HeadTag,
    HistoryClock,
    FlatList,
    FolderHierarchy,
    ListTree,
    Maximize,
    Minimize,
    Merge,
    Minus,
    More,
    MovePanelLeft,
    MovePanelRight,
    PanelBottom,
    PanelLeft,
    PanelRight,
    Refresh,
    Reload,
    RepoBook,
    Repositories,
    Rollback,
    Search,
    Settings,
    Shelve,
    Terminal,
    Stack,
    Star,
    StarFilled,
    Tag,
    TagLocal,
    TagRemote,
    TagBoth,
    TagDifferent,
    TagUnknown,
    Pencil,
    Target,
    Upload,
    #[cfg(target_os = "linux")]
    WindowMaximize,
    #[cfg(target_os = "linux")]
    WindowRestore,
}

pub(super) fn icon(kind: Icon, color: u32) -> impl IntoElement {
    icon_canvas(kind, Some(color), 1.25).size(rems(1.0))
}

pub(super) fn icon_sized(kind: Icon, color: u32, size_px: f32) -> impl IntoElement {
    icon_canvas(kind, Some(color), 1.55).size(px(size_px))
}

fn icon_canvas(kind: Icon, color: Option<u32>, base_stroke: f32) -> gpui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let origin = bounds.origin;
            let color: Hsla = color
                .map(|c| rgb(c).into())
                .unwrap_or_else(|| window.text_style().color);
            let s = (bounds.size.width / px(16.)).max(0.5);
            let at = |x, y| origin + point(px(x * s), px(y * s));
            let rad = |r| point(px(r * s), px(r * s));
            let mut stroke = PathBuilder::stroke(px(base_stroke * s));
            let mut fill_path: Option<PathBuilder> = None;
            let mut draw = |vertices: &[(f32, f32)]| {
                if let Some((&(x, y), rest)) = vertices.split_first() {
                    stroke.move_to(at(x, y));
                    for &(x, y) in rest {
                        stroke.line_to(at(x, y));
                    }
                }
            };
            let dots = match kind {
                Icon::Add => {
                    draw(&[(3., 8.), (13., 8.)]);
                    draw(&[(8., 3.), (8., 13.)]);
                    &[][..]
                }
                Icon::Branch => {
                    draw(&[(4.5, 5.), (4.5, 11.)]);
                    draw(&[(11.5, 5.), (11.5, 7.), (4.5, 10.)]);
                    &[(4.5, 4.), (4.5, 12.), (11.5, 4.)]
                }
                Icon::Merge => {
                    draw(&[(4., 4.), (4., 12.)]);
                    draw(&[(12., 11.), (12., 9.), (4., 5.)]);
                    &[(4., 3.), (4., 13.), (12., 12.)]
                }
                Icon::Calendar => {
                    draw(&[
                        (3.5, 3.5),
                        (12.5, 3.5),
                        (13.5, 4.5),
                        (13.5, 12.5),
                        (12.5, 13.5),
                        (3.5, 13.5),
                        (2.5, 12.5),
                        (2.5, 4.5),
                        (3.5, 3.5),
                    ]);
                    draw(&[(5.5, 1.8), (5.5, 5.)]);
                    draw(&[(10.5, 1.8), (10.5, 5.)]);
                    draw(&[(2.5, 6.5), (13.5, 6.5)]);
                    &[(6., 10.)]
                }
                Icon::CherryPick => {
                    draw(&[(8.8, 2.8), (12.2, 3.8)]);
                    stroke.move_to(at(4.8, 9.6));
                    stroke.cubic_bezier_to(at(10.5, 2.8), at(5.5, 6.2), at(8.2, 3.8));
                    stroke.move_to(at(11.2, 9.6));
                    stroke.cubic_bezier_to(at(10.5, 2.8), at(11.2, 6.8), at(10.8, 4.5));
                    stroke.move_to(at(6.8, 11.4));
                    stroke.arc_to(rad(2.0), px(0.), false, true, at(2.8, 11.4));
                    stroke.arc_to(rad(2.0), px(0.), false, true, at(6.8, 11.4));
                    stroke.move_to(at(13.2, 11.4));
                    stroke.arc_to(rad(2.0), px(0.), false, true, at(9.2, 11.4));
                    stroke.arc_to(rad(2.0), px(0.), false, true, at(13.2, 11.4));
                    &[]
                }
                Icon::MultiSelect => {
                    draw(&[(1.5, 4.5), (3.5, 6.4), (6.3, 2.9)]);
                    draw(&[(8.2, 4.7), (14.5, 4.7)]);
                    draw(&[(1.5, 10.8), (3.5, 12.7), (6.3, 9.2)]);
                    draw(&[(8.2, 11.), (14.5, 11.)]);
                    &[]
                }
                Icon::Check => {
                    draw(&[(2.6, 8.2), (6.3, 11.8), (13.6, 4.2)]);
                    &[]
                }
                Icon::FirstParent => {
                    draw(&[(8., 1.5), (8., 4.8)]);
                    draw(&[(8., 11.2), (8., 14.5)]);
                    stroke.move_to(at(11.2, 8.));
                    stroke.arc_to(rad(3.2), px(0.), false, true, at(4.8, 8.));
                    stroke.arc_to(rad(3.2), px(0.), false, true, at(11.2, 8.));
                    &[]
                }
                Icon::ChevronDown => {
                    draw(&[(4.5, 6.), (8., 9.5), (11.5, 6.)]);
                    &[]
                }
                Icon::ChevronLeft => {
                    draw(&[(9.5, 4.5), (6., 8.), (9.5, 11.5)]);
                    &[]
                }
                Icon::ChevronRight => {
                    draw(&[(6.5, 4.5), (10., 8.), (6.5, 11.5)]);
                    &[]
                }
                Icon::ChevronUp => {
                    draw(&[(4.5, 9.5), (8., 6.), (11.5, 9.5)]);
                    &[]
                }
                Icon::Close => {
                    draw(&[(4., 4.), (12., 12.)]);
                    draw(&[(12., 4.), (4., 12.)]);
                    &[]
                }
                Icon::CollapseAll => {
                    draw(&[(4.5, 3.5), (8., 6.8), (11.5, 3.5)]);
                    draw(&[(4.5, 12.5), (8., 9.2), (11.5, 12.5)]);
                    &[]
                }
                Icon::Compare => {
                    draw(&[(3., 5.5), (12.5, 5.5)]);
                    draw(&[(9.8, 3.2), (12.5, 5.5), (9.8, 7.8)]);
                    draw(&[(13., 10.5), (3.5, 10.5)]);
                    draw(&[(6.2, 8.2), (3.5, 10.5), (6.2, 12.8)]);
                    &[]
                }
                Icon::Copy => {
                    draw(&[(6., 5.5), (13., 5.5), (13., 13.5), (6., 13.5), (6., 5.5)]);
                    draw(&[
                        (4.5, 10.5),
                        (3.2, 10.5),
                        (3.2, 2.8),
                        (10.5, 2.8),
                        (10.5, 4.),
                    ]);
                    &[]
                }
                Icon::DiffApplyRight => {
                    // Matches JetBrains expui/diff/arrowRight@14x14.svg crisp double chevron `»`
                    draw(&[(2.8, 3.0), (7.8, 8.0), (2.8, 13.0)]);
                    draw(&[(8.2, 3.0), (13.2, 8.0), (8.2, 13.0)]);
                    &[]
                }
                Icon::DiffApplyLeft => {
                    // Matches JetBrains expui/diff/arrow@14x14.svg crisp double chevron `«`
                    draw(&[(13.2, 3.0), (8.2, 8.0), (13.2, 13.0)]);
                    draw(&[(7.8, 3.0), (2.8, 8.0), (7.8, 13.0)]);
                    &[]
                }
                Icon::DiffRevert => {
                    // Matches JetBrains expui/diff/revert@14x14.svg clean curved undo arrow
                    draw(&[(6.0, 2.8), (2.4, 6.2), (6.0, 9.6)]);
                    stroke.move_to(at(2.6, 6.2));
                    stroke.line_to(at(9.8, 6.2));
                    stroke.arc_to(rad(3.4), px(0.), false, true, at(9.8, 13.0));
                    stroke.line_to(at(5.2, 13.0));
                    &[]
                }
                Icon::Download => {
                    draw(&[(8., 2.8), (8., 12.5)]);
                    draw(&[(4.5, 9.), (8., 12.6), (11.5, 9.)]);
                    &[]
                }
                Icon::DownloadTray => {
                    draw(&[(8., 2.5), (8., 10.2)]);
                    draw(&[(5., 7.3), (8., 10.3), (11., 7.3)]);
                    draw(&[(2.8, 10.5), (2.8, 13.0), (13.2, 13.0), (13.2, 10.5)]);
                    &[]
                }
                Icon::Upload => {
                    draw(&[(8., 13.2), (8., 3.5)]);
                    draw(&[(4.5, 7.), (8., 3.4), (11.5, 7.)]);
                    &[]
                }
                Icon::EyeOff => {
                    draw(&[(2., 2.), (14., 14.)]);
                    stroke.move_to(at(6.1, 3.8));
                    stroke.cubic_bezier_to(at(14.8, 8.), at(9.5, 2.8), at(13., 4.9));
                    stroke.cubic_bezier_to(at(12.8, 10.6), at(14.3, 9.), at(13.6, 9.9));
                    stroke.move_to(at(4., 4.7));
                    stroke.cubic_bezier_to(at(1.2, 8.), at(2.7, 5.6), at(1.9, 6.7));
                    stroke.cubic_bezier_to(at(11.5, 11.5), at(3.4, 12.), at(7.7, 13.8));
                    stroke.move_to(at(9.5, 9.5));
                    stroke.arc_to(rad(2.12), px(0.), false, true, at(6.5, 6.5));
                    &[]
                }
                Icon::Eye => {
                    draw(&[
                        (2., 8.),
                        (4.2, 5.),
                        (8., 4.),
                        (11.8, 5.),
                        (14., 8.),
                        (11.8, 11.),
                        (8., 12.),
                        (4.2, 11.),
                        (2., 8.),
                    ]);
                    stroke.move_to(at(9.8, 8.));
                    stroke.arc_to(rad(1.8), px(0.), false, true, at(6.2, 8.));
                    stroke.arc_to(rad(1.8), px(0.), false, true, at(9.8, 8.));
                    &[]
                }
                Icon::Globe => {
                    draw(&[(2.8, 8.), (13.2, 8.)]);
                    stroke.move_to(at(13.5, 8.));
                    stroke.arc_to(rad(5.5), px(0.), false, true, at(2.5, 8.));
                    stroke.arc_to(rad(5.5), px(0.), false, true, at(13.5, 8.));
                    stroke.move_to(at(8., 2.5));
                    stroke.cubic_bezier_to(at(8., 13.5), at(10.8, 5.2), at(10.8, 10.8));
                    stroke.move_to(at(8., 2.5));
                    stroke.cubic_bezier_to(at(8., 13.5), at(5.2, 5.2), at(5.2, 10.8));
                    &[]
                }
                Icon::HistoryClock => {
                    draw(&[(8., 5.2), (8., 8.2), (10.5, 9.6)]);
                    stroke.move_to(at(13., 8.));
                    stroke.arc_to(rad(5.), px(0.), false, true, at(3., 8.));
                    stroke.arc_to(rad(5.), px(0.), false, true, at(13., 8.));
                    &[]
                }
                Icon::FlatList => {
                    for y in [3.5, 8., 12.5] {
                        draw(&[(4.5, y), (15., y)]);
                    }
                    &[(1.75, 3.5), (1.75, 8.), (1.75, 12.5)]
                }
                Icon::FolderHierarchy => {
                    for (x, y) in [(8., 1.5), (3., 10.5), (13., 10.5)] {
                        draw(&[
                            (x - 2., y),
                            (x + 2., y),
                            (x + 2., y + 4.),
                            (x - 2., y + 4.),
                            (x - 2., y),
                        ]);
                    }
                    draw(&[(8., 5.5), (8., 8.)]);
                    draw(&[(3., 10.5), (3., 8.), (13., 8.), (13., 10.5)]);
                    &[]
                }
                Icon::ListTree => {
                    draw(&[(3.0, 4.0), (13.2, 4.0)]);
                    draw(&[(5.5, 8.0), (13.2, 8.0)]);
                    draw(&[(5.5, 12.0), (13.2, 12.0)]);
                    &[(3.0, 8.0), (3.0, 12.0)]
                }
                Icon::Minimize => {
                    draw(&[(2., 6.), (6., 6.), (6., 2.)]);
                    draw(&[(10., 14.), (10., 10.), (14., 10.)]);
                    &[]
                }
                Icon::Maximize => {
                    draw(&[(9.2, 2.8), (13.2, 2.8), (13.2, 6.8)]);
                    draw(&[(13.2, 2.8), (9.0, 7.0)]);
                    draw(&[(6.8, 13.2), (2.8, 13.2), (2.8, 9.2)]);
                    draw(&[(2.8, 13.2), (7.0, 9.0)]);
                    &[]
                }
                Icon::Minus => {
                    draw(&[(3., 8.), (13., 8.)]);
                    &[][..]
                }
                #[cfg(target_os = "linux")]
                Icon::WindowMaximize => {
                    draw(&[
                        (3.5, 3.5),
                        (12.5, 3.5),
                        (12.5, 12.5),
                        (3.5, 12.5),
                        (3.5, 3.),
                    ]);
                    &[]
                }
                #[cfg(target_os = "linux")]
                Icon::WindowRestore => {
                    draw(&[(3., 5.5), (10.5, 5.5), (10.5, 13.), (3., 13.), (3., 5.)]);
                    draw(&[(5.5, 4.), (5.5, 3.), (13., 3.), (13., 10.5), (12., 10.5)]);
                    &[]
                }
                Icon::MovePanelLeft | Icon::MovePanelRight => {
                    // Mirror the arrow and the pane edge together.
                    let x = |v: f32| {
                        if matches!(kind, Icon::MovePanelLeft) {
                            v
                        } else {
                            16. - v
                        }
                    };
                    draw(&[
                        (x(2.), 3.),
                        (x(14.), 3.),
                        (x(14.), 13.),
                        (x(2.), 13.),
                        (x(2.), 3.),
                    ]);
                    draw(&[(x(10.8), 3.), (x(10.8), 13.)]);
                    draw(&[(x(6.8), 5.8), (x(4.6), 8.), (x(6.8), 10.2)]);
                    draw(&[(x(4.6), 8.), (x(9.), 8.)]);
                    &[]
                }
                Icon::PanelBottom => {
                    draw(&[
                        (2.2, 3.2),
                        (13.8, 3.2),
                        (13.8, 12.8),
                        (2.2, 12.8),
                        (2.2, 3.2),
                    ]);
                    draw(&[(2.2, 9.2), (13.8, 9.2)]);
                    &[]
                }
                Icon::PanelLeft => {
                    draw(&[
                        (2.2, 3.2),
                        (13.8, 3.2),
                        (13.8, 12.8),
                        (2.2, 12.8),
                        (2.2, 3.2),
                    ]);
                    draw(&[(6.4, 3.2), (6.4, 12.8)]);
                    &[]
                }
                Icon::PanelRight => {
                    draw(&[
                        (2.2, 3.2),
                        (13.8, 3.2),
                        (13.8, 12.8),
                        (2.2, 12.8),
                        (2.2, 3.2),
                    ]);
                    draw(&[(9.8, 3.2), (9.8, 12.8)]);
                    &[]
                }
                Icon::RepoBook => {
                    draw(&[
                        (3.6, 2.6),
                        (12.4, 2.6),
                        (12.4, 13.4),
                        (3.6, 13.4),
                        (3.6, 2.6),
                    ]);
                    draw(&[(3.6, 11.2), (12.4, 11.2)]);
                    draw(&[(6., 5.4), (10., 5.4)]);
                    &[]
                }
                Icon::Stack => {
                    draw(&[(8., 2.4), (2.2, 5.6), (8., 8.8), (13.8, 5.6), (8., 2.4)]);
                    draw(&[(2.4, 8.6), (8., 11.7), (13.6, 8.6)]);
                    draw(&[(2.4, 11.3), (8., 14.3), (13.6, 11.3)]);
                    &[]
                }
                Icon::Rollback => {
                    draw(&[(6.2, 3.3), (3., 6.), (6.2, 8.7)]);
                    draw(&[
                        (3.4, 6.),
                        (9.6, 6.),
                        (12., 7.2),
                        (12.6, 9.4),
                        (11.6, 11.6),
                        (9.4, 12.4),
                        (5., 12.4),
                    ]);
                    &[]
                }
                Icon::Terminal => {
                    draw(&[(1.8, 3.), (14.2, 3.), (14.2, 13.), (1.8, 13.), (1.8, 3.)]);
                    draw(&[(4., 5.6), (6.4, 8.), (4., 10.4)]);
                    draw(&[(8.2, 10.4), (11.8, 10.4)]);
                    &[]
                }
                Icon::Shelve => {
                    draw(&[(8., 2.8), (8., 9.6)]);
                    draw(&[(5.3, 7.), (8., 9.7), (10.7, 7.)]);
                    draw(&[(3., 9.5), (3., 12.6), (13., 12.6), (13., 9.5)]);
                    &[]
                }
                Icon::ExpandAll => {
                    draw(&[(4.5, 6.2), (8., 2.8), (11.5, 6.2)]);
                    draw(&[(4.5, 9.8), (8., 13.2), (11.5, 9.8)]);
                    &[]
                }
                Icon::File => {
                    draw(&[
                        (4., 2.),
                        (9.5, 2.),
                        (12., 4.5),
                        (12., 14.),
                        (4., 14.),
                        (4., 2.),
                    ]);
                    draw(&[(9.5, 2.), (9.5, 4.5), (12., 4.5)]);
                    &[]
                }
                Icon::Folder => {
                    draw(&[
                        (1.8, 4.),
                        (6., 4.),
                        (7.5, 5.5),
                        (14., 5.5),
                        (14., 12.5),
                        (1.8, 12.5),
                        (1.8, 4.),
                    ]);
                    &[]
                }
                Icon::HeadTag => {
                    draw(&[
                        (3., 7.8),
                        (8.2, 2.6),
                        (13.2, 2.6),
                        (13.2, 7.6),
                        (8., 12.8),
                        (3., 7.8),
                    ]);
                    &[(10.4, 5.4)]
                }
                Icon::More => &[(3.8, 8.), (8., 8.), (12.2, 8.)],
                Icon::Fetch => {
                    // Leave a gap before the arrow tip so the return stroke
                    // reads distinctly even on the 16 px toolbar grid.
                    stroke.move_to(at(4.35, 11.5));
                    stroke.cubic_bezier_to(at(1.5, 8.45), at(2.7, 11.35), at(1.5, 10.1));
                    stroke.cubic_bezier_to(at(4.55, 5.35), at(1.5, 6.75), at(2.85, 5.35));
                    stroke.cubic_bezier_to(at(8., 2.6), at(4.95, 3.75), at(6.35, 2.6));
                    stroke.cubic_bezier_to(at(11.5, 5.35), at(9.7, 2.6), at(11.1, 3.75));
                    stroke.cubic_bezier_to(at(14.5, 8.45), at(13.2, 5.35), at(14.5, 6.75));
                    stroke.cubic_bezier_to(at(11.4, 11.5), at(14.5, 10.2), at(13.1, 11.5));
                    stroke.line_to(at(7.3, 11.5));
                    stroke.move_to(at(9.45, 9.3));
                    stroke.line_to(at(7.15, 11.5));
                    stroke.line_to(at(9.45, 13.7));
                    &[]
                }
                Icon::Refresh => {
                    draw(&[
                        (12., 5.),
                        (10., 3.5),
                        (6.5, 3.5),
                        (3.8, 5.5),
                        (3., 8.),
                        (3.8, 10.8),
                        (6., 12.5),
                        (9.5, 12.5),
                        (12., 10.8),
                        (12.8, 8.5),
                    ]);
                    draw(&[(12.5, 2.5), (12.5, 5.5), (9.5, 5.5)]);
                    &[]
                }
                Icon::Reload => {
                    draw(&[(3., 7.), (4.2, 4.5), (6.5, 3.), (9.2, 3.2), (12., 5.)]);
                    draw(&[(12.5, 2.5), (12.5, 5.5), (9.5, 5.5)]);
                    draw(&[(13., 9.), (11.8, 11.5), (9.5, 13.), (6.8, 12.8), (4., 11.)]);
                    draw(&[(3.5, 13.5), (3.5, 10.5), (6.5, 10.5)]);
                    &[]
                }
                Icon::Repositories => {
                    draw(&[(2., 3.), (14., 3.), (14., 13.), (2., 13.), (2., 3.)]);
                    draw(&[(5.5, 3.), (5.5, 13.)]);
                    draw(&[(8., 6.3), (11.8, 6.3)]);
                    draw(&[(8., 9.7), (11.8, 9.7)]);
                    &[]
                }
                Icon::Search => {
                    draw(&[(9.8, 10.), (13.4, 13.6)]);
                    stroke.move_to(at(10.8, 6.7));
                    stroke.arc_to(rad(4.), px(0.), false, true, at(2.8, 6.7));
                    stroke.arc_to(rad(4.), px(0.), false, true, at(10.8, 6.7));
                    &[]
                }
                Icon::Settings => {
                    draw(&[(8., 2.2), (8., 4.1)]);
                    draw(&[(8., 11.9), (8., 13.8)]);
                    draw(&[(2.2, 8.), (4.1, 8.)]);
                    draw(&[(11.9, 8.), (13.8, 8.)]);
                    draw(&[(3.9, 3.9), (5.2, 5.2)]);
                    draw(&[(10.8, 10.8), (12.1, 12.1)]);
                    draw(&[(12.1, 3.9), (10.8, 5.2)]);
                    draw(&[(5.2, 10.8), (3.9, 12.1)]);
                    stroke.move_to(at(10.4, 8.));
                    stroke.arc_to(rad(2.4), px(0.), false, true, at(5.6, 8.));
                    stroke.arc_to(rad(2.4), px(0.), false, true, at(10.4, 8.));
                    &[]
                }
                Icon::Star => {
                    draw(&[
                        (8., 2.3),
                        (9.6, 5.9),
                        (13.5, 6.3),
                        (10.5, 8.9),
                        (11.4, 12.8),
                        (8., 10.7),
                        (4.6, 12.8),
                        (5.5, 8.9),
                        (2.5, 6.3),
                        (6.4, 5.9),
                        (8., 2.3),
                    ]);
                    &[]
                }
                Icon::StarFilled => {
                    let mut filled = PathBuilder::fill();
                    let pts = [
                        (8., 2.3),
                        (9.6, 5.9),
                        (13.5, 6.3),
                        (10.5, 8.9),
                        (11.4, 12.8),
                        (8., 10.7),
                        (4.6, 12.8),
                        (5.5, 8.9),
                        (2.5, 6.3),
                        (6.4, 5.9),
                    ];
                    filled.move_to(at(pts[0].0, pts[0].1));
                    for &(x, y) in &pts[1..] {
                        filled.line_to(at(x, y));
                    }
                    filled.close();
                    fill_path = Some(filled);
                    &[]
                }
                Icon::TagLocal => {
                    draw(&[(1.7, 2.5), (14.3, 2.5), (14.3, 11.), (1.7, 11.), (1.7, 2.5)]);
                    draw(&[(8., 11.), (8., 13.6)]);
                    draw(&[(5., 13.6), (11., 13.6)]);
                    &[]
                }
                Icon::TagRemote | Icon::TagBoth => {
                    let check = matches!(kind, Icon::TagBoth);
                    stroke.move_to(at(if check { 5. } else { 11.7 }, 12.));
                    stroke.line_to(at(4.2, 12.));
                    stroke.arc_to(rad(3.2), px(0.), false, true, at(3.7, 5.65));
                    stroke.arc_to(rad(4.4), px(0.), false, true, at(12.25, 5.65));
                    if check {
                        stroke.arc_to(rad(3.2), px(0.), false, true, at(14.45, 6.9));
                        stroke.move_to(at(6.6, 10.5));
                        stroke.line_to(at(9.3, 13.2));
                        stroke.line_to(at(14.8, 8.3));
                    } else {
                        stroke.arc_to(rad(3.2), px(0.), false, true, at(11.7, 12.));
                    }
                    &[]
                }
                Icon::TagDifferent => {
                    draw(&[(8., 1.5), (14.8, 14.), (1.2, 14.), (8., 1.5)]);
                    draw(&[(8., 5.6), (8., 9.2)]);
                    &[(8., 11.4)]
                }
                Icon::TagUnknown => {
                    stroke.move_to(at(14.3, 8.));
                    stroke.arc_to(rad(6.3), px(0.), false, true, at(1.7, 8.));
                    stroke.arc_to(rad(6.3), px(0.), false, true, at(14.3, 8.));
                    stroke.move_to(at(6., 6.5));
                    stroke.arc_to(rad(2.), px(0.), true, true, at(8., 8.35));
                    stroke.line_to(at(8., 9.5));
                    &[(8., 11.5)]
                }
                Icon::Tag => {
                    draw(&[
                        (3., 7.8),
                        (8.2, 2.6),
                        (13.2, 2.6),
                        (13.2, 7.6),
                        (8., 12.8),
                        (3., 7.8),
                    ]);
                    &[(10.4, 5.4)]
                }
                Icon::Pencil => {
                    draw(&[
                        (2., 14.),
                        (2.7, 10.6),
                        (11.6, 1.7),
                        (14.3, 4.4),
                        (5.4, 13.3),
                        (2., 14.),
                    ]);
                    draw(&[(9.8, 3.5), (12.5, 6.2)]);
                    &[]
                }
                Icon::Target => {
                    draw(&[(8., 2.), (8., 4.6)]);
                    draw(&[(8., 11.4), (8., 14.)]);
                    draw(&[(2., 8.), (4.6, 8.)]);
                    draw(&[(11.4, 8.), (14., 8.)]);
                    stroke.move_to(at(12.2, 8.));
                    stroke.arc_to(rad(4.2), px(0.), false, true, at(3.8, 8.));
                    stroke.arc_to(rad(4.2), px(0.), false, true, at(12.2, 8.));
                    &[(8., 8.)]
                }
            };
            if let Some(filled) = fill_path
                && let Ok(path) = filled.build()
            {
                window.paint_path(path, color);
            }
            if let Ok(path) = stroke.build() {
                window.paint_path(path, color);
            }
            for &(x, y) in dots {
                dot(window, at(x, y), px(2.5 * s), color);
            }
        },
    )
    .flex_shrink_0()
}

pub(super) fn dot(window: &mut Window, center: Point<Pixels>, diameter: Pixels, color: Hsla) {
    let radius = diameter / 2.;
    window.paint_quad(gpui::quad(
        Bounds::new(center - point(radius, radius), size(diameter, diameter)),
        radius,
        color,
        px(0.),
        color,
        gpui::BorderStyle::Solid,
    ));
}

pub(super) fn selection_bar() -> Div {
    div()
        .absolute()
        .left(px(0.))
        .top(px(4.))
        .bottom(px(4.))
        .w(px(2.5))
        .rounded(px(2.))
        .bg(rgb(theme().brand))
}

pub(super) fn toggle_switch(checked: bool) -> Div {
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

pub(super) fn vertical_rule() -> Div {
    div()
        .w(px(1.))
        .h(px(15.))
        .flex_shrink_0()
        .bg(rgb(theme().border_strong))
}

pub(super) fn elide(text: impl Into<SharedString>) -> Div {
    div().min_w_0().truncate().child(text.into())
}

pub(super) fn icon_button(id: impl Into<ElementId>, kind: Icon, label: &str) -> Stateful<Div> {
    let t = theme();
    let accent_hover = matches!(
        kind,
        Icon::Fetch | Icon::MovePanelLeft | Icon::MovePanelRight
    );
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.to_owned())
        .tab_index(0)
        .focus_visible(move |s| s.bg(rgb(t.active)).border_1().border_color(rgb(t.brand)))
        .tooltip(tooltip(label.to_owned()))
        .size(rems(1.6875))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .when(accent_hover, |button| button.text_color(rgb(t.muted)))
        .hover(move |s| {
            if accent_hover {
                s.bg(rgb(t.brand_bg)).text_color(rgb(t.brand_text))
            } else {
                s.bg(rgb(t.hover))
            }
        })
        .child(icon_canvas(kind, (!accent_hover).then_some(t.muted), 1.25).size(rems(1.0)))
}

pub(super) fn text_button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    primary: bool,
) -> Stateful<Div> {
    command_button(id, text, primary, true)
}

pub(super) fn command_button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    primary: bool,
    availability: impl Into<ButtonAvailability>,
) -> Stateful<Div> {
    action_button(id.into(), None, text.into(), primary, availability.into())
}

/// A short validation read keeps the normal tone but never receives
/// enabled hover, focus or action handling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ButtonAvailability {
    Enabled,
    Checking,
    Disabled,
}

impl ButtonAvailability {
    pub(super) fn for_refresh(enabled: bool, checking: bool) -> Self {
        if enabled {
            Self::Enabled
        } else if checking {
            Self::Checking
        } else {
            Self::Disabled
        }
    }

    pub(super) fn enabled(self) -> bool {
        self == Self::Enabled
    }

    pub(super) fn describe(self, button: Stateful<Div>) -> Stateful<Div> {
        if self == Self::Checking {
            let tip = githalo::tr!(NAV_CHECKING_STATE);
            button
                .aria_description(tip)
                .tooltip(tooltip(tip.to_owned()))
        } else {
            button
        }
    }
}

impl From<bool> for ButtonAvailability {
    fn from(value: bool) -> Self {
        if value { Self::Enabled } else { Self::Disabled }
    }
}

pub(super) fn icon_text_button(
    id: impl Into<ElementId>,
    leading_icon: Icon,
    text: impl Into<SharedString>,
    primary: bool,
    availability: impl Into<ButtonAvailability>,
) -> Stateful<Div> {
    action_button(
        id.into(),
        Some(leading_icon),
        text.into(),
        primary,
        availability.into(),
    )
}

fn action_button(
    id: ElementId,
    leading_icon: Option<Icon>,
    text: SharedString,
    primary: bool,
    availability: ButtonAvailability,
) -> Stateful<Div> {
    let dimmed = availability == ButtonAvailability::Disabled;
    let t = theme();
    let has_icon = leading_icon.is_some();
    let ico_color = if dimmed {
        t.subtle
    } else if primary {
        t.primary_text
    } else {
        t.muted
    };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(text.clone())
        .h(rems(if has_icon { 1.6875 } else { 1.75 }))
        .px(px(if has_icon { 9. } else { 10. }))
        .gap(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(if primary && !dimmed {
            t.primary_border
        } else {
            t.border_strong
        }))
        .bg(rgb(if primary && !dimmed {
            t.primary_bg
        } else {
            t.card
        }))
        .text_color(rgb(if dimmed {
            t.subtle
        } else if primary {
            t.primary_text
        } else {
            t.text
        }))
        .when(primary && !dimmed, |b| b.font_weight(FontWeight::MEDIUM))
        .when(availability.enabled(), |button| {
            button
                .tab_index(0)
                .hover(move |s| s.bg(rgb(if primary { t.primary_hover } else { t.hover })))
                .focus_visible(move |s| s.border_color(rgb(t.brand)))
        })
        .map(|button| availability.describe(button))
        .when_some(leading_icon, |button, kind| {
            button.child(icon(kind, ico_color))
        })
        .child(text)
}

pub(super) fn danger_button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    enabled: bool,
) -> Stateful<Div> {
    let t = theme();
    let text = text.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(text.clone())
        .h(rems(1.6875))
        .px(px(10.))
        .gap(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(if enabled { t.danger_border } else { t.border }))
        .bg(rgb(if enabled { t.danger_bg } else { t.card }))
        .text_color(rgb(if enabled { t.error } else { t.subtle }))
        .when(enabled, |button| {
            button
                .tab_index(0)
                .hover(move |s| s.bg(rgb(t.danger_hover)))
                .focus_visible(move |s| s.border_color(rgb(t.error)))
        })
        .child(text)
}

pub(super) fn vertical_splitter(
    id: &'static str,
    width: Pixels,
    hint: &'static str,
    dragging: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Splitter)
        .aria_label(hint)
        .tooltip(tooltip(hint.to_owned()))
        .w(width)
        .h_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .cursor(CursorStyle::ResizeLeftRight)
        .when(dragging, |sash| {
            sash.child(
                div()
                    .w(px(2.))
                    .h(px(32.))
                    .rounded(px(1.))
                    .bg(rgb(theme().brand)),
            )
        })
}

pub(super) const HORIZONTAL_SPLITTER_HEIGHT: Pixels = px(6.);

pub(super) fn horizontal_splitter(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .h(HORIZONTAL_SPLITTER_HEIGHT)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .cursor(CursorStyle::ResizeUpDown)
        .hover(|s| s.bg(rgb(theme().hover)))
        .child(
            div()
                .w(px(26.))
                .h(px(2.))
                .rounded(px(2.))
                .bg(rgb(theme().border_strong)),
        )
}

pub(super) const PILL_HORIZONTAL_PADDING: Pixels = px(6.);
pub(super) const PILL_TEXT_REMS: f32 = 0.6875;

pub(super) fn pill(text: impl Into<SharedString>, bg: u32, border: u32, fg: u32) -> Div {
    div()
        .flex_shrink_0()
        .px(PILL_HORIZONTAL_PADDING)
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(bg))
        .text_size(rems(PILL_TEXT_REMS))
        .line_height(rems(0.95))
        .text_color(rgb(fg))
        .child(text.into())
}

pub(super) fn diff_toggle_group() -> Div {
    let t = theme();
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(t.border))
        .bg(rgb(t.chrome))
        .p(px(1.5))
}

pub(super) fn diff_toggle_option(
    id: impl Into<ElementId>,
    selected: bool,
    enabled: bool,
) -> Stateful<Div> {
    let t = theme();
    div()
        .id(id)
        .role(Role::Button)
        .aria_selected(selected)
        .tab_index(0)
        .h(rems(1.375))
        .px(px(8.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .text_size(rems(0.75))
        .bg(rgb(if selected { t.active } else { t.chrome }))
        .text_color(rgb(if selected { t.brand_text } else { t.subtle }))
        .when(selected, |s| s.font_weight(FontWeight::MEDIUM))
        .when(enabled && !selected, |s| {
            s.hover(move |s| s.text_color(rgb(t.text)))
        })
}

pub(super) fn workspace_tab(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    let t = theme();
    div()
        .id(id)
        .role(Role::Tab)
        .aria_label(label.into())
        .aria_selected(active)
        .tab_index(0)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(5.))
        .h(rems(1.5625))
        .px(px(9.))
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(if active {
            t.border_strong
        } else {
            t.sidebar_bg
        }))
        .bg(rgb(if active { t.panel } else { t.sidebar_bg }))
        .text_color(rgb(if active { t.text } else { t.muted }))
        .when(active, |tab| tab.font_weight(FontWeight::MEDIUM))
        .hover(move |tab| {
            tab.bg(rgb(if active { t.panel } else { t.hover }))
                .text_color(rgb(t.text))
        })
        .focus_visible(move |tab| tab.border_color(rgb(t.brand)))
}

pub(super) fn workspace_tab_close(id: impl Into<ElementId>, label: &'static str) -> Stateful<Div> {
    let t = theme();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .tooltip(tooltip(label.to_owned()))
        .tab_index(0)
        .size(rems(1.1875))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .text_color(rgb(t.muted))
        .hover(move |s| s.bg(rgb(t.active)).text_color(rgb(t.brand_text)))
        .focus_visible(move |s| s.bg(rgb(t.active)).border_1().border_color(rgb(t.brand)))
        .child(icon_canvas(Icon::Close, None, 1.5).size(rems(0.875)))
}

pub(super) fn app_mark(size: f32) -> impl IntoElement {
    static MARK: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    let image = MARK.get_or_init(|| {
        std::sync::Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            include_bytes!("../../../docs/design/githalo-logo.png").to_vec(),
        ))
    });
    gpui::img(image.clone()).size(px(size))
}

pub(super) fn saved_at_label(unix_secs: i64) -> String {
    chrono::DateTime::from_timestamp(unix_secs, 0)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// Page header shared by the history, diff and saved-change workspaces.
pub(super) fn workspace_header(
    title: impl Into<SharedString>,
    context: impl Into<SharedString>,
) -> Div {
    workspace_header_with_badge(title, context, None)
}

pub(super) fn workspace_header_with_badge(
    title: impl Into<SharedString>,
    context: impl Into<SharedString>,
    badge: Option<Div>,
) -> Div {
    let title = elide(title)
        .text_size(rems(1.02))
        .line_height(rems(1.34))
        .font_weight(FontWeight::SEMIBOLD);
    let title = match badge {
        Some(badge) => div()
            .flex()
            .items_center()
            .min_w_0()
            .gap(rems(0.55))
            .child(title)
            .child(badge),
        None => title,
    };
    div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(rems(1.))
        .py(rems(0.65))
        .bg(rgb(theme().panel))
        .border_b_1()
        .border_color(rgb(theme().border))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(title)
                .child(
                    elide(context)
                        .text_size(rems(0.73))
                        .text_color(rgb(theme().muted)),
                ),
        )
}

pub(super) fn workspace_empty(
    symbol: Icon,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .items_center()
        .justify_center()
        .gap(rems(0.65))
        .p(rems(1.))
        .text_center()
        .child(
            div()
                .size(rems(2.6))
                .rounded(px(10.))
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(theme().brand_bg))
                .child(icon_sized(symbol, theme().brand_text, 21.)),
        )
        .child(
            div()
                .text_size(rems(1.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .child(
            div()
                .max_w(rems(28.))
                .text_size(rems(0.8))
                .text_color(rgb(theme().muted))
                .child(detail.into()),
        )
}

pub(super) fn empty(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .items_center()
        .justify_center()
        .p(px(16.))
        .text_center()
        .text_color(rgb(theme().subtle))
        .child(div().min_w_0().max_w_full().child(text.into()))
}

// GPUI keeps the builder that was under the pointer when the hover delay
// started. A later mouse-down hides visible tooltips, but does not cancel
// that delay. Stamp the builder before it can be queued, not when it fires.
// The UI thread supplies monotonically increasing stamps. Each window only
// invalidates its own older builders, without maintaining a list of rows.
thread_local! {
    static TOOLTIP_GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[derive(Default)]
pub(super) struct TooltipScope {
    first_valid: u64,
    overlay: Option<std::mem::Discriminant<super::Overlay>>,
    native_popup: bool,
}

impl TooltipScope {
    pub(super) fn invalidate(&mut self) {
        self.first_valid = TOOLTIP_GENERATION.get() + 1;
        TOOLTIP_GENERATION.set(self.first_valid);
    }

    pub(super) fn sync(&mut self, overlay: Option<&super::Overlay>, native_popup: bool) {
        let layer = overlay.map(std::mem::discriminant);
        if self.overlay != layer || self.native_popup != native_popup {
            self.overlay = layer;
            self.native_popup = native_popup;
            self.invalidate();
        }
    }

    fn accepts(&self, generation: u64) -> bool {
        !self.native_popup && generation >= self.first_valid
    }
}

struct Tooltip<F> {
    generation: u64,
    content: F,
}

impl<F: Fn(&Window, Option<&super::DesktopView>) -> Div + 'static> Render for Tooltip<F> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Check at display time too: GPUI can keep an already visible view
        // alive when the menu occludes its source without a pointer move.
        let root = window.root::<super::DesktopView>().flatten();
        let view = root.as_ref().map(|root| root.read(cx));
        if view.is_some_and(|view| !view.tooltip_scope.accepts(self.generation)) {
            return div();
        }
        (self.content)(window, view)
    }
}

pub(super) fn rich_tooltip(
    content: impl Fn(&Window) -> Div + Clone + 'static,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView {
    scoped_tooltip(move |w, _| content(w))
}

pub(super) fn scoped_tooltip(
    content: impl Fn(&Window, Option<&super::DesktopView>) -> Div + Clone + 'static,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView {
    let generation = TOOLTIP_GENERATION.get();
    move |_, cx| {
        cx.new(|_| Tooltip {
            generation,
            content: content.clone(),
        })
        .into()
    }
}

pub(super) fn tooltip(content: String) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView {
    shared_tooltip(content.into())
}

pub(super) fn shared_tooltip(
    content: SharedString,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView {
    rich_tooltip(move |_| {
        let t = theme();
        div()
            .bg(rgb(t.popup))
            .border_1()
            .border_color(rgb(t.border_strong))
            .rounded(px(5.))
            .px(px(7.))
            .py(px(3.5))
            .max_w(px(320.))
            .text_size(rems(0.72))
            .line_height(rems(1.05))
            .text_color(rgb(t.muted))
            .child(content.clone())
    })
}

pub(super) fn optional_icon(kind: Option<Icon>, color: u32) -> AnyElement {
    match kind {
        Some(kind) => icon(kind, color).into_any_element(),
        None => div().size(rems(1.0)).flex_shrink_0().into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::{ButtonAvailability, TOOLTIP_GENERATION, TooltipScope};
    use crate::ui::{MenuKind, Overlay};

    #[test]
    fn diff_toggle_reserves_the_active_fill_and_accent_for_the_selection() {
        use super::{diff_toggle_option, theme};
        use gpui::{FontWeight, Styled, rgb};

        let t = theme();
        let mut selected = diff_toggle_option("selected", true, true);
        let mut other = diff_toggle_option("other", false, true);
        assert_eq!(selected.style().background, Some(rgb(t.active).into()));
        assert_eq!(selected.text_style().color, Some(rgb(t.brand_text).into()));
        assert_eq!(selected.text_style().font_weight, Some(FontWeight::MEDIUM));
        assert_eq!(other.style().background, Some(rgb(t.chrome).into()));
        assert_eq!(other.text_style().color, Some(rgb(t.subtle).into()));
    }

    #[test]
    fn menu_rejects_queued_hints_without_blocking_its_own_or_another_window() {
        let mut main = TooltipScope::default();
        let other = TooltipScope::default();
        let pending = TOOLTIP_GENERATION.get();
        let menu = Overlay::Menu {
            kind: MenuKind::Add,
            anchor: Default::default(),
        };
        main.sync(Some(&menu), false);
        assert!(!main.accepts(pending));
        assert!(other.accepts(pending));
        let inside = TOOLTIP_GENERATION.get();
        main.sync(Some(&menu), false);
        assert!(main.accepts(inside));
        main.sync(None, false);
        assert!(!main.accepts(pending) && !main.accepts(inside));
        assert!(main.accepts(TOOLTIP_GENERATION.get()));
    }

    #[test]
    fn native_menu_blocks_the_parent_until_a_new_hover_after_dismissal() {
        let mut main = TooltipScope::default();
        let pending = TOOLTIP_GENERATION.get();
        main.sync(None, true);
        let during = TOOLTIP_GENERATION.get();
        assert!(!main.accepts(pending) && !main.accepts(during));
        main.sync(None, false);
        assert!(!main.accepts(during));
        assert!(main.accepts(TOOLTIP_GENERATION.get()));
    }

    #[test]
    fn local_context_menu_and_dialog_transitions_expire_previous_hints() {
        let mut main = TooltipScope::default();
        let pending = TOOLTIP_GENERATION.get();
        main.invalidate();
        main.sync(None, false);
        assert!(!main.accepts(pending));
        let in_panel = TOOLTIP_GENERATION.get();
        main.sync(Some(&Overlay::Dialog(crate::ui::Dialog::Settings)), false);
        assert!(!main.accepts(in_panel));
        assert!(main.accepts(TOOLTIP_GENERATION.get()));
    }

    #[test]
    fn checking_preserves_the_tone_but_cannot_enable_an_action() {
        use ButtonAvailability::*;
        let pending = ButtonAvailability::for_refresh(false, true);
        assert_eq!(pending, Checking);
        assert!(!pending.enabled());
        assert_eq!(ButtonAvailability::for_refresh(false, false), Disabled);
        assert_eq!(ButtonAvailability::for_refresh(true, false), Enabled);
    }
}
