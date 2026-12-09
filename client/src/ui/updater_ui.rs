//! 应用内更新交互逻辑、右下角通知卡片、状态栏进度胶囊与更新弹窗 UI。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use githalo::i18n::{is_zh, tr};
use githalo::updater::{
    CheckUpdateOutcome, DownloadProgress, DownloadStage, InstallAction, PreparedUpdate,
    RELEASES_PAGE_URL, ReleaseInfo, apply_prepared_update_and_relaunch, check_latest_release,
    download_and_prepare_update, format_bytes, now_epoch_secs, should_auto_check,
};
use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, Role, Window, div, prelude::*, px, rgb,
};

use super::DesktopView;
use super::components::*;
use super::overlay::{Dialog, popup_shadow};

#[derive(Clone, Debug, Default)]
pub(super) enum AppUpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate {
        version: String,
    },
    Available {
        release: ReleaseInfo,
    },
    Downloading {
        release: ReleaseInfo,
        downloaded: u64,
        total: Option<u64>,
        percent: Option<u8>,
        stage: DownloadStage,
        cancel: Arc<AtomicBool>,
    },
    ReadyToRestart {
        prepared: PreparedUpdate,
    },
    Error {
        message: String,
        release: Option<ReleaseInfo>,
    },
}

impl DesktopView {
    /// 启动后延迟几秒在后台静默检查一次更新（不阻塞首屏，不重复骚扰）。
    pub(super) fn schedule_auto_update_check(&self, cx: &mut Context<Self>) {
        if !self.auto_check_updates {
            return;
        }
        let now = now_epoch_secs();
        if !should_auto_check(self.last_update_check_epoch, now) {
            return;
        }
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = view.update(cx, |view, cx| {
                if view.auto_check_updates && matches!(view.app_update, AppUpdateState::Idle) {
                    view.start_update_check(false, cx);
                }
            });
        })
        .detach();
    }

    /// 窗口切回前台时顺带检查 6 小时冷却期，长期驻留不重启也能按周期感知新版本。
    pub(super) fn maybe_auto_check_updates(&mut self, cx: &mut Context<Self>) {
        if !self.auto_check_updates || !matches!(self.app_update, AppUpdateState::Idle) {
            return;
        }
        if should_auto_check(self.last_update_check_epoch, now_epoch_secs()) {
            self.start_update_check(false, cx);
        }
    }

    /// 将右下角悬浮更新卡片收起至底部状态栏常驻胶囊；同一版本自动检查不再重复弹出。
    pub(super) fn dismiss_update_toast(&mut self, cx: &mut Context<Self>) {
        self.update_toast_dismissed = true;
        if let AppUpdateState::Available { release } = &self.app_update {
            self.update_toast_dismissed_version = Some(release.version.clone());
        }
        cx.notify();
    }

    /// 点击状态栏更新胶囊：若卡片已收起且无其他遮挡则原地重新展开卡片，否则打开完整更新弹窗。
    pub(super) fn reopen_update_toast_or_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.app_update, AppUpdateState::Checking) {
            self.open_update_dialog(window, cx);
            return;
        }
        if self.update_toast_dismissed
            && self.overlay.is_none()
            && self.fullscreen_diff.is_none()
            && should_show_update_toast(&self.app_update, false, false, false)
        {
            self.update_toast_dismissed = false;
            cx.notify();
        } else {
            self.open_update_dialog(window, cx);
        }
    }

    /// 打开更新弹窗并触发检查（供菜单栏「检查更新…」、命令面板、设置页调用）。
    pub(super) fn open_update_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let should_check = matches!(
            self.app_update,
            AppUpdateState::Idle | AppUpdateState::UpToDate { .. } | AppUpdateState::Error { .. }
        );
        self.open_confirmation(Dialog::AppUpdate, window, cx);
        if should_check {
            self.start_update_check(true, cx);
        }
    }

    /// 后台发起 GitHub Releases 最新版本检查。
    pub(super) fn start_update_check(&mut self, manual: bool, cx: &mut Context<Self>) {
        if matches!(
            self.app_update,
            AppUpdateState::Checking | AppUpdateState::Downloading { .. }
        ) {
            return;
        }
        self.app_update = AppUpdateState::Checking;
        cx.notify();

        let current = env!("CARGO_PKG_VERSION").to_owned();
        let (tx, rx) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("githalo-update-check".into())
            .spawn(move || {
                let result = check_latest_release(&current);
                let _ = tx.send_blocking(result);
            })
            .ok();

        cx.spawn(async move |view, cx| {
            let Ok(result) = rx.recv().await else {
                return;
            };
            let _ = view.update(cx, |view, cx| {
                // 若期间已转入下载或就绪状态则丢弃旧检查结果。
                if !matches!(view.app_update, AppUpdateState::Checking) {
                    return;
                }
                match result {
                    Ok(CheckUpdateOutcome::Available(release)) => {
                        view.last_update_check_epoch = now_epoch_secs();
                        // 如果用户曾手动跳过此版本且本次为后台自动检测，静默保持 Idle 不打扰。
                        if !manual && view.skipped_update_version == release.version {
                            view.app_update = AppUpdateState::Idle;
                        } else {
                            if view.update_toast_dismissed_version.as_deref()
                                != Some(release.version.as_str())
                            {
                                view.update_toast_dismissed = false;
                                view.update_toast_dismissed_version = None;
                            }
                            view.app_update = AppUpdateState::Available { release };
                        }
                        view.save_preferences();
                    }
                    Ok(CheckUpdateOutcome::UpToDate { latest, .. }) => {
                        view.last_update_check_epoch = now_epoch_secs();
                        view.app_update = if manual {
                            AppUpdateState::UpToDate { version: latest }
                        } else {
                            AppUpdateState::Idle
                        };
                        view.save_preferences();
                    }
                    Err(message) => {
                        view.app_update = if manual {
                            AppUpdateState::Error {
                                message,
                                release: None,
                            }
                        } else {
                            // 后台静默检查遇断网/离线时不打扰用户
                            AppUpdateState::Idle
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 开始后台下载并校验新版本安装包。
    pub(super) fn start_update_download(&mut self, release: ReleaseInfo, cx: &mut Context<Self>) {
        if matches!(self.app_update, AppUpdateState::Downloading { .. }) {
            return;
        }
        self.update_toast_dismissed = false;
        self.update_toast_dismissed_version = None;
        let cancel = Arc::new(AtomicBool::new(false));
        self.app_update = AppUpdateState::Downloading {
            release: release.clone(),
            downloaded: 0,
            total: release.asset_size,
            percent: Some(0),
            stage: DownloadStage::Downloading,
            cancel: cancel.clone(),
        };
        cx.notify();

        enum DownloadMsg {
            Progress(DownloadProgress),
            Done(Box<Result<PreparedUpdate, String>>),
        }

        let (tx, rx) = async_channel::unbounded();
        let release_for_thread = release.clone();
        let cancel_for_thread = cancel.clone();
        std::thread::Builder::new()
            .name("githalo-update-download".into())
            .spawn(move || {
                let result = download_and_prepare_update(
                    &release_for_thread,
                    &cancel_for_thread,
                    |progress| {
                        let _ = tx.try_send(DownloadMsg::Progress(progress));
                    },
                );
                let _ = tx.send_blocking(DownloadMsg::Done(Box::new(result)));
            })
            .ok();

        cx.spawn(async move |view, cx| {
            while let Ok(msg) = rx.recv().await {
                let keep_going = view
                    .update(cx, |view, cx| match msg {
                        DownloadMsg::Progress(progress) => {
                            if let AppUpdateState::Downloading {
                                downloaded,
                                total,
                                percent,
                                stage,
                                ..
                            } = &mut view.app_update
                            {
                                *downloaded = progress.downloaded;
                                *total = progress.total;
                                *percent = progress.percent;
                                *stage = progress.stage;
                                cx.notify();
                            }
                            true
                        }
                        DownloadMsg::Done(result) => {
                            match *result {
                                Ok(prepared) => {
                                    view.app_update = AppUpdateState::ReadyToRestart { prepared };
                                    view.update_toast_dismissed = false;
                                    view.update_toast_dismissed_version = None;
                                }
                                Err(err) => {
                                    if cancel.load(Ordering::Relaxed) {
                                        view.app_update = AppUpdateState::Available {
                                            release: release.clone(),
                                        };
                                    } else {
                                        view.app_update = AppUpdateState::Error {
                                            message: err,
                                            release: Some(release.clone()),
                                        };
                                        view.update_toast_dismissed = false;
                                    }
                                }
                            }
                            cx.notify();
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn cancel_update_download(&mut self, cx: &mut Context<Self>) {
        if let AppUpdateState::Downloading {
            cancel, release, ..
        } = &self.app_update
        {
            cancel.store(true, Ordering::Relaxed);
            self.app_update = AppUpdateState::Available {
                release: release.clone(),
            };
            cx.notify();
        }
    }

    pub(super) fn skip_update_version(
        &mut self,
        version: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.skipped_update_version = version;
        self.app_update = AppUpdateState::Idle;
        self.update_toast_dismissed = false;
        self.update_toast_dismissed_version = None;
        self.save_preferences();
        self.close_overlay(window, cx);
    }

    pub(super) fn install_prepared_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let AppUpdateState::ReadyToRestart { prepared } = &self.app_update else {
            return;
        };
        let prepared = prepared.clone();
        self.close_overlay(window, cx);
        self.app_update = AppUpdateState::Idle;
        let install = cx.background_executor().spawn(async move {
            let result = apply_prepared_update_and_relaunch(&prepared);
            (prepared.release, result)
        });
        cx.spawn(async move |view, cx| {
            let (release, result) = install.await;
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(InstallAction::RestartNow) => cx.quit(),
                    Ok(InstallAction::OpenedInstaller) => {
                        view.notice = Some(
                            if cfg!(windows) {
                                tr(
                                    "请将更新包解压到新文件夹，再运行 GitHalo.exe。",
                                    "Extract the update to a new folder, then run GitHalo.exe.",
                                )
                            } else {
                                tr("已打开新版本安装包。", "The update package is open.")
                            }
                            .to_owned(),
                        );
                    }
                    Err(message) => {
                        view.notice = Some(message.clone());
                        view.app_update = AppUpdateState::Error {
                            message,
                            release: Some(release),
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn has_update_notice(&self) -> bool {
        matches!(
            self.app_update,
            AppUpdateState::Available { .. }
                | AppUpdateState::Downloading { .. }
                | AppUpdateState::ReadyToRestart { .. }
        )
    }

    /// Show background update progress and the install entry inside More Actions.
    pub(super) fn update_menu_label(&self) -> Option<String> {
        Some(match &self.app_update {
            AppUpdateState::Available { release } => format!(
                "{} v{}…",
                tr("发现新版本", "Update available"),
                release.version
            ),
            AppUpdateState::Downloading { percent, stage, .. } => match stage {
                DownloadStage::Downloading => percent.map_or_else(
                    || tr("正在下载更新…", "Downloading update…").to_owned(),
                    |p| format!("{} {p}%", tr("下载更新", "Downloading update")),
                ),
                DownloadStage::VerifyingChecksum => tr("校验更新…", "Verifying update…").to_owned(),
                DownloadStage::ExtractingApp => tr("解压更新…", "Extracting update…").to_owned(),
                DownloadStage::VerifyingSignature => {
                    tr("验证更新签名…", "Verifying signature…").to_owned()
                }
            },
            AppUpdateState::ReadyToRestart { prepared } => {
                let verb = if prepared.can_in_place_restart() {
                    tr("重启更新", "Restart to update")
                } else {
                    tr("安装更新", "Install update")
                };
                format!("{verb} v{}…", prepared.release.version)
            }
            _ => return None,
        })
    }

    /// 内置「软件更新」模态对话框。
    pub(super) fn app_update_dialog(&self, cx: &mut Context<Self>) -> Div {
        let current_ver = env!("CARGO_PKG_VERSION");

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon(Icon::Refresh, theme().brand))
                    .child(
                        div()
                            .text_size(px(14.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme().text))
                            .child(tr("软件更新", "Software Update")),
                    ),
            )
            .child(
                div()
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .bg(rgb(theme().card))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .font_family(crate::ui::history::mono_font())
                    .text_size(px(11.))
                    .text_color(rgb(theme().subtle))
                    .child(format!("{} v{current_ver}", tr("当前", "Current"))),
            );

        let body: Div = match &self.app_update {
            AppUpdateState::Idle | AppUpdateState::Checking => div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(
                    div()
                        .px(px(14.))
                        .py(px(18.))
                        .rounded(px(8.))
                        .bg(rgb(theme().card))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(div().size(px(8.)).rounded(px(999.)).bg(rgb(theme().brand)))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(rgb(theme().text))
                                .child(tr("正在检查最新版本…", "Checking for the latest version…")),
                        ),
                )
                .child(div().flex().justify_end().child(
                    text_button("update-close-checking", tr("关闭", "Close"), false).on_click(
                        cx.listener(|view, _, window, cx| {
                            view.close_overlay(window, cx);
                        }),
                    ),
                )),
            AppUpdateState::UpToDate { version } => {
                let display_ver = if version.is_empty() {
                    current_ver
                } else {
                    version.as_str()
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme().success_bg))
                            .border_1()
                            .border_color(rgb(theme().success_border))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme().success))
                                    .child(tr("当前已是最新版本", "GitHalo is up to date")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme().muted))
                                    .child(if is_zh() {
                                        format!("当前使用的 GitHalo v{display_ver} 已是最新版本。")
                                    } else {
                                        format!(
                                            "GitHalo v{display_ver} is currently the newest version available."
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                text_button(
                                    "update-recheck",
                                    tr("重新检查", "Check Again"),
                                    false,
                                )
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.start_update_check(true, cx);
                                })),
                            )
                            .child(
                                text_button("update-close-latest", tr("完成", "Done"), true)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.close_overlay(window, cx);
                                    })),
                            ),
                    )
            }
            AppUpdateState::Available { release } => {
                let release_clone = release.clone();
                let skip_ver = release.version.clone();
                let release_url = release.html_url.clone();
                let size_hint = release.asset_size.map(format_bytes);
                let notes_text = if release.notes.is_empty() {
                    tr("此版本未附带详细说明。", "No release notes provided.").to_owned()
                } else {
                    release.notes.clone()
                };
                let has_asset = release.asset_url.is_some();

                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(8.))
                            .bg(rgb(theme().brand_bg))
                            .border_1()
                            .border_color(rgb(theme().brand_border))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme().brand_text))
                                            .child(if is_zh() {
                                                format!("发现新版本 v{}", release.version)
                                            } else {
                                                format!("GitHalo v{} is available", release.version)
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(rgb(theme().muted))
                                            .child(match size_hint {
                                                Some(sz) if is_zh() => {
                                                    format!("安装包大小约 {sz}，下载后在后台校验")
                                                }
                                                Some(sz) => {
                                                    format!("Download size ~{sz}, verified in the background")
                                                }
                                                None => tr(
                                                    "在后台下载并校验更新包",
                                                    "Downloads and verifies the update in the background",
                                                )
                                                .to_owned(),
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .id("update-open-release-notes")
                                    .role(Role::Button)
                                    .tab_index(0)
                                    .px(px(7.))
                                    .py(px(3.))
                                    .rounded(px(5.))
                                    .text_size(px(11.))
                                    .text_color(rgb(theme().link))
                                    .hover(|s| s.bg(rgb(theme().hover)))
                                    .child(tr("发行说明 ↗", "Release Notes ↗"))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.open_url(&release_url);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("update-release-notes")
                            .max_h(px(210.))
                            .overflow_y_scroll()
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(7.))
                            .bg(rgb(theme().card))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(rgb(theme().text))
                            .child(notes_text),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                text_button(
                                    "update-skip-version",
                                    tr("跳过此版本", "Skip This Version"),
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        view.skip_update_version(skip_ver.clone(), window, cx);
                                    },
                                )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        text_button(
                                            "update-later",
                                            tr("稍后再说", "Later"),
                                            false,
                                        )
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.dismiss_update_toast(cx);
                                            view.close_overlay(window, cx);
                                        })),
                                    )
                                    .when(has_asset, |row| {
                                        row.child(
                                            text_button(
                                                "update-start-download",
                                                tr("下载更新", "Download Update"),
                                                true,
                                            )
                                            .on_click(cx.listener(
                                                move |view, _, _, cx| {
                                                    view.start_update_download(
                                                        release_clone.clone(),
                                                        cx,
                                                    );
                                                },
                                            )),
                                        )
                                    }),
                            ),
                    )
            }
            AppUpdateState::Downloading {
                release,
                downloaded,
                total,
                percent,
                stage,
                ..
            } => {
                let pct = percent.unwrap_or(0);
                let stage_label = match stage {
                    DownloadStage::Downloading => {
                        let bytes_text = match total {
                            Some(t) => {
                                format!("{} / {}", format_bytes(*downloaded), format_bytes(*t))
                            }
                            None => format_bytes(*downloaded),
                        };
                        if is_zh() {
                            format!(
                                "正在下载 GitHalo v{}（{bytes_text} · {pct}%）",
                                release.version
                            )
                        } else {
                            format!(
                                "Downloading GitHalo v{} ({bytes_text} · {pct}%)",
                                release.version
                            )
                        }
                    }
                    DownloadStage::VerifyingChecksum => {
                        tr("正在校验安装包完整性…", "Verifying package integrity…").to_owned()
                    }
                    DownloadStage::ExtractingApp => {
                        tr("正在准备新版本应用…", "Preparing application bundle…").to_owned()
                    }
                    DownloadStage::VerifyingSignature => {
                        tr("正在校验安全签名…", "Verifying application signature…").to_owned()
                    }
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(14.))
                            .rounded(px(8.))
                            .bg(rgb(theme().card))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme().text))
                                    .child(stage_label),
                            )
                            .child(
                                div()
                                    .h(px(7.))
                                    .w_full()
                                    .rounded(px(999.))
                                    .bg(rgb(theme().border))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(pct as f32 / 100.0))
                                            .rounded(px(999.))
                                            .bg(rgb(theme().brand)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme().subtle))
                                    .child(tr(
                                        "可以关闭弹窗继续工作，右下角状态栏会持续显示下载进度与更新提示。",
                                        "You may close this dialog; progress stays visible in the bottom-right status bar.",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                text_button(
                                    "update-cancel-download",
                                    tr("取消下载", "Cancel"),
                                    false,
                                )
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.cancel_update_download(cx);
                                })),
                            )
                            .child(
                                text_button(
                                    "update-hide-downloading",
                                    tr("后台下载", "Continue in Background"),
                                    true,
                                )
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.dismiss_update_toast(cx);
                                    view.close_overlay(window, cx);
                                })),
                            ),
                    )
            }
            AppUpdateState::ReadyToRestart { prepared } => {
                let in_place = prepared.can_in_place_restart();
                let ver = &prepared.release.version;
                let desc = if in_place {
                    if is_zh() {
                        format!(
                            "GitHalo v{ver} 已下载并通过完整性与安全签名校验。点击下方按钮将自动完成更新并重新启动。"
                        )
                    } else {
                        format!(
                            "GitHalo v{ver} is downloaded and verified. Click below to finish updating and relaunch."
                        )
                    }
                } else if is_zh() {
                    format!("GitHalo v{ver} 已下载并校验完成。点击下方按钮打开更新包。")
                } else {
                    format!("GitHalo v{ver} is downloaded and verified. Open the package below.")
                };
                let primary_label = if in_place {
                    tr("立即重启并更新", "Restart & Update Now")
                } else {
                    tr("打开更新包", "Open Update Package")
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(14.))
                            .rounded(px(8.))
                            .bg(rgb(theme().success_bg))
                            .border_1()
                            .border_color(rgb(theme().success_border))
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme().success))
                                    .child(if is_zh() {
                                        format!("新版本 v{ver} 已准备就绪")
                                    } else {
                                        format!("GitHalo v{ver} is ready to install")
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(rgb(theme().text))
                                    .child(desc),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                text_button("update-restart-later", tr("稍后", "Later"), false)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.dismiss_update_toast(cx);
                                        view.close_overlay(window, cx);
                                    })),
                            )
                            .child(
                                text_button("update-install-now", primary_label, true).on_click(
                                    cx.listener(|view, _, window, cx| {
                                        view.request_restart_update(window, cx);
                                    }),
                                ),
                            ),
                    )
            }
            AppUpdateState::Error { message, release } => {
                let retry_release = release.clone();
                let open_url = release
                    .as_ref()
                    .map(|r| r.html_url.clone())
                    .unwrap_or_else(|| RELEASES_PAGE_URL.to_owned());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(12.))
                            .rounded(px(8.))
                            .bg(rgb(theme().danger_bg))
                            .border_1()
                            .border_color(rgb(theme().danger_border))
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(rgb(theme().error))
                            .child(message.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                text_button(
                                    "update-open-releases-fallback",
                                    tr("手动下载", "Download Manually"),
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |_, _, _, cx| {
                                        cx.open_url(&open_url);
                                    },
                                )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        text_button(
                                            "update-close-error",
                                            tr("关闭", "Close"),
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(|view, _, window, cx| {
                                                view.close_overlay(window, cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        text_button("update-retry", tr("重试", "Retry"), true)
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                if let Some(rel) = retry_release.clone() {
                                                    view.start_update_download(rel, cx);
                                                } else {
                                                    view.start_update_check(true, cx);
                                                }
                                            })),
                                    ),
                            ),
                    )
            }
        };

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(header)
            .child(body)
    }

    /// 渲染主窗口右下角状态栏右侧常驻更新胶囊（带实时迷你进度条），
    /// 即使折叠悬浮卡片也能随时把握下载进度并一键重展。
    pub(super) fn render_status_bar_update_pill(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let info = status_bar_pill_summary(&self.app_update)?;
        let t = theme();
        let (bg, border, fg, accent) = match info.tone {
            UpdateTone::Neutral => (t.card, t.border, t.muted, t.brand),
            UpdateTone::Brand => (t.brand_bg, t.brand_border, t.brand_text, t.brand),
            UpdateTone::Success => (t.success_bg, t.success_border, t.success, t.success),
            UpdateTone::Danger => (t.danger_bg, t.danger_border, t.error, t.error),
        };
        let tip = info.tooltip.clone();

        Some(
            div()
                .id("status-bar-update-pill")
                .role(Role::Button)
                .tab_index(0)
                .cursor_pointer()
                .flex_shrink_0()
                .h(px(19.))
                .px(px(8.))
                .rounded(px(999.))
                .bg(rgb(bg))
                .border_1()
                .border_color(rgb(border))
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(fg))
                .hover(move |s| s.border_color(rgb(accent)))
                .tooltip(tooltip(tip))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|view, _, window, cx| {
                    view.reopen_update_toast_or_dialog(window, cx);
                }))
                .child(div().size(px(5.)).rounded_full().bg(rgb(accent)))
                .child(div().whitespace_nowrap().child(info.label))
                .when_some(info.progress, |pill_div, ratio| {
                    pill_div.child(
                        div()
                            .w(px(36.))
                            .h(px(4.))
                            .rounded(px(999.))
                            .bg(rgb(t.border_strong))
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(ratio.clamp(0.0, 1.0)))
                                    .rounded(px(999.))
                                    .bg(rgb(accent)),
                            ),
                    )
                })
                .into_any_element(),
        )
    }

    /// 渲染主窗口右下角非模态悬浮更新通知卡片，覆盖发现新版本、下载/校验进度、
    /// 就绪重启更新及下载重试四阶段。
    pub(super) fn render_update_toast(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !should_show_update_toast(
            &self.app_update,
            self.update_toast_dismissed,
            self.overlay.is_some(),
            self.fullscreen_diff.is_some(),
        ) {
            return None;
        }
        let t = theme();
        let current_ver = env!("CARGO_PKG_VERSION");

        let (accent_bar, content): (u32, Div) = match &self.app_update {
            AppUpdateState::Available { release } => {
                let release_dl = release.clone();
                let release_skip = release.version.clone();
                let open_url = release.html_url.clone();
                let has_asset = release.asset_url.is_some();
                let excerpt = release_notes_excerpt(&release.notes, 2, 110);
                let subtitle = if !excerpt.is_empty() {
                    excerpt
                } else if let Some(sz) = release.asset_size {
                    let sz_text = format_bytes(sz);
                    if is_zh() {
                        format!("安装包约 {sz_text}，可在后台下载并完成签名校验")
                    } else {
                        format!("Installer ~{sz_text}; downloads and verifies in background")
                    }
                } else {
                    tr(
                        "有可用的客户端新版本，可在后台下载并完成签名校验。",
                        "A new version is available to download and verify in the background.",
                    )
                    .to_owned()
                };

                let card = div()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .flex_1()
                                    .child(icon_sized(Icon::Download, t.brand, 14.))
                                    .child(
                                        elide(if is_zh() {
                                            format!("发现新版本 v{}", release.version)
                                        } else {
                                            format!("Update v{} Available", release.version)
                                        })
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(t.text)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(pill(
                                        format!("v{current_ver} → v{}", release.version),
                                        t.brand_bg,
                                        t.brand_border,
                                        t.brand_text,
                                    ))
                                    .child(
                                        icon_button(
                                            "update-toast-dismiss",
                                            Icon::Close,
                                            tr("收起至右下角状态栏", "Minimize to status bar"),
                                        )
                                        .size(px(20.))
                                        .on_click(
                                            cx.listener(|view, _, _, cx| {
                                                view.dismiss_update_toast(cx);
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(rgb(t.muted))
                            .child(subtitle),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                text_button(
                                    "update-toast-skip",
                                    tr("跳过此版本", "Skip Version"),
                                    false,
                                )
                                .h(px(23.))
                                .px(px(7.))
                                .text_size(px(11.))
                                .on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        view.skip_update_version(release_skip.clone(), window, cx);
                                    },
                                )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        text_button(
                                            "update-toast-details",
                                            tr("详情", "Details"),
                                            false,
                                        )
                                        .h(px(23.))
                                        .px(px(8.))
                                        .text_size(px(11.))
                                        .on_click(
                                            cx.listener(|view, _, window, cx| {
                                                view.open_update_dialog(window, cx);
                                            }),
                                        ),
                                    )
                                    .child(if has_asset {
                                        text_button(
                                            "update-toast-download",
                                            tr("下载更新", "Update"),
                                            true,
                                        )
                                        .h(px(23.))
                                        .px(px(9.))
                                        .text_size(px(11.))
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                view.start_update_download(release_dl.clone(), cx);
                                            }),
                                        )
                                    } else {
                                        text_button(
                                            "update-toast-manual",
                                            tr("查看发布页 ↗", "Release Page ↗"),
                                            true,
                                        )
                                        .h(px(23.))
                                        .px(px(9.))
                                        .text_size(px(11.))
                                        .on_click(
                                            cx.listener(move |_, _, _, cx| {
                                                cx.open_url(&open_url);
                                            }),
                                        )
                                    }),
                            ),
                    );
                (t.brand, card)
            }
            AppUpdateState::Downloading {
                release,
                downloaded,
                total,
                percent,
                stage,
                ..
            } => {
                let ratio = download_stage_progress_ratio(*stage, *percent);
                let pct_text = match stage {
                    DownloadStage::Downloading => format!("{}%", percent.unwrap_or(0)),
                    DownloadStage::VerifyingChecksum => "SHA-256".to_owned(),
                    DownloadStage::ExtractingApp => tr("解压", "Extract").to_owned(),
                    DownloadStage::VerifyingSignature => tr("验签", "Verify").to_owned(),
                };
                let title = match stage {
                    DownloadStage::Downloading => {
                        if is_zh() {
                            format!("正在下载更新 v{}", release.version)
                        } else {
                            format!("Downloading v{}", release.version)
                        }
                    }
                    DownloadStage::VerifyingChecksum => {
                        tr("正在校验更新包完整性…", "Verifying package checksum…").to_owned()
                    }
                    DownloadStage::ExtractingApp => {
                        tr("正在准备新版本应用…", "Extracting application bundle…").to_owned()
                    }
                    DownloadStage::VerifyingSignature => {
                        tr("正在验证代码签名…", "Verifying application signature…").to_owned()
                    }
                };
                let detail = match stage {
                    DownloadStage::Downloading => match total {
                        Some(tot) => {
                            format!("{} / {}", format_bytes(*downloaded), format_bytes(*tot))
                        }
                        None => format_bytes(*downloaded),
                    },
                    _ => {
                        if is_zh() {
                            format!(
                                "目标版本 GitHalo v{}，完成后可一键重启生效",
                                release.version
                            )
                        } else {
                            format!("Preparing GitHalo v{} for installation", release.version)
                        }
                    }
                };

                let card = div()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .flex_1()
                                    .child(icon_sized(Icon::Refresh, t.brand, 13.5))
                                    .child(
                                        elide(title)
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(t.text)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .font_family(crate::ui::history::mono_font())
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(t.brand_text))
                                            .child(pct_text),
                                    )
                                    .child(
                                        icon_button(
                                            "update-toast-minimize-dl",
                                            Icon::Close,
                                            tr("收起至右下角状态栏", "Minimize to status bar"),
                                        )
                                        .size(px(20.))
                                        .on_click(
                                            cx.listener(|view, _, _, cx| {
                                                view.dismiss_update_toast(cx);
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .h(px(5.))
                            .w_full()
                            .rounded(px(999.))
                            .bg(rgb(t.border))
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(ratio))
                                    .rounded(px(999.))
                                    .bg(rgb(t.brand)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                elide(detail)
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.))
                                    .text_color(rgb(t.subtle)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        text_button(
                                            "update-toast-cancel-dl",
                                            tr("取消", "Cancel"),
                                            false,
                                        )
                                        .h(px(22.))
                                        .px(px(7.))
                                        .text_size(px(11.))
                                        .on_click(
                                            cx.listener(|view, _, _, cx| {
                                                view.cancel_update_download(cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        text_button(
                                            "update-toast-dl-details",
                                            tr("详情", "Details"),
                                            false,
                                        )
                                        .h(px(22.))
                                        .px(px(7.))
                                        .text_size(px(11.))
                                        .on_click(
                                            cx.listener(|view, _, window, cx| {
                                                view.open_update_dialog(window, cx);
                                            }),
                                        ),
                                    ),
                            ),
                    );
                (t.brand, card)
            }
            AppUpdateState::ReadyToRestart { prepared } => {
                let in_place = prepared.can_in_place_restart();
                let ver = &prepared.release.version;
                let primary_label = if in_place {
                    tr("立即重启更新", "Restart & Update")
                } else {
                    tr("打开更新包", "Open Package")
                };
                let desc = if in_place {
                    tr(
                        "已完成下载、SHA-256 校验与安全签名验证，重启客户端即可生效。",
                        "Downloaded and verified. Restart GitHalo to finish updating.",
                    )
                } else {
                    tr(
                        "新版本更新包已就绪，点击下方按钮打开安装包。",
                        "Update package is verified and ready to open.",
                    )
                };

                let card = div()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.))
                                    .min_w_0()
                                    .flex_1()
                                    .child(div().size(px(7.)).rounded_full().bg(rgb(t.success)))
                                    .child(
                                        elide(if is_zh() {
                                            format!("新版本 v{ver} 已准备就绪")
                                        } else {
                                            format!("GitHalo v{ver} Ready")
                                        })
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(t.text)),
                                    ),
                            )
                            .child(
                                icon_button(
                                    "update-toast-dismiss-ready",
                                    Icon::Close,
                                    tr("收起至右下角状态栏", "Minimize to status bar"),
                                )
                                .size(px(20.))
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.dismiss_update_toast(cx);
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(rgb(t.muted))
                            .child(desc),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                text_button("update-toast-later", tr("稍后", "Later"), false)
                                    .h(px(23.))
                                    .px(px(8.))
                                    .text_size(px(11.))
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.dismiss_update_toast(cx);
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        text_button(
                                            "update-toast-ready-details",
                                            tr("详情", "Details"),
                                            false,
                                        )
                                        .h(px(23.))
                                        .px(px(8.))
                                        .text_size(px(11.))
                                        .on_click(
                                            cx.listener(|view, _, window, cx| {
                                                view.open_update_dialog(window, cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        text_button("update-toast-restart", primary_label, true)
                                            .h(px(23.))
                                            .px(px(9.))
                                            .text_size(px(11.))
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                view.request_restart_update(window, cx);
                                            })),
                                    ),
                            ),
                    );
                (t.success, card)
            }
            AppUpdateState::Error {
                message,
                release: Some(rel),
            } => {
                let retry_rel = rel.clone();
                let err_excerpt = release_notes_excerpt(message, 2, 110);
                let card = div()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.))
                                    .min_w_0()
                                    .flex_1()
                                    .child(div().size(px(7.)).rounded_full().bg(rgb(t.error)))
                                    .child(
                                        elide(tr("更新下载失败", "Update Failed"))
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(t.error)),
                                    ),
                            )
                            .child(
                                icon_button(
                                    "update-toast-dismiss-err",
                                    Icon::Close,
                                    tr("关闭提示", "Dismiss"),
                                )
                                .size(px(20.))
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.dismiss_update_toast(cx);
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(rgb(t.muted))
                            .child(err_excerpt),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(6.))
                            .child(
                                text_button(
                                    "update-toast-err-details",
                                    tr("详情", "Details"),
                                    false,
                                )
                                .h(px(23.))
                                .px(px(8.))
                                .text_size(px(11.))
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.open_update_dialog(window, cx);
                                    },
                                )),
                            )
                            .child(
                                text_button("update-toast-retry", tr("重试", "Retry"), true)
                                    .h(px(23.))
                                    .px(px(9.))
                                    .text_size(px(11.))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.start_update_download(retry_rel.clone(), cx);
                                    })),
                            ),
                    );
                (t.error, card)
            }
            _ => return None,
        };

        Some(
            div()
                .id("app-update-toast")
                .absolute()
                .right(px(14.))
                .bottom(px(34.))
                .w(px(336.))
                .rounded(px(10.))
                .bg(rgb(t.panel))
                .border_1()
                .border_color(rgb(t.border_strong))
                .shadow(popup_shadow())
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(div().h(px(2.)).w_full().bg(rgb(accent_bar)))
                .child(content)
                .into_any_element(),
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum UpdateTone {
    Neutral,
    Brand,
    Success,
    Danger,
}

#[derive(Clone, Debug, PartialEq)]
struct StatusBarUpdatePill {
    label: String,
    tooltip: String,
    tone: UpdateTone,
    progress: Option<f32>,
}

fn should_show_update_toast(
    state: &AppUpdateState,
    dismissed: bool,
    has_overlay: bool,
    fullscreen_diff: bool,
) -> bool {
    if dismissed || has_overlay || fullscreen_diff {
        return false;
    }
    matches!(
        state,
        AppUpdateState::Available { .. }
            | AppUpdateState::Downloading { .. }
            | AppUpdateState::ReadyToRestart { .. }
            | AppUpdateState::Error {
                release: Some(_),
                ..
            }
    )
}

fn download_stage_progress_ratio(stage: DownloadStage, percent: Option<u8>) -> f32 {
    match stage {
        DownloadStage::Downloading => (percent.unwrap_or(0) as f32 / 100.0).clamp(0.0, 1.0),
        DownloadStage::VerifyingChecksum => 0.94,
        DownloadStage::ExtractingApp => 0.97,
        DownloadStage::VerifyingSignature => 0.99,
    }
}

fn status_bar_pill_summary(state: &AppUpdateState) -> Option<StatusBarUpdatePill> {
    match state {
        AppUpdateState::Idle | AppUpdateState::UpToDate { .. } => None,
        AppUpdateState::Checking => Some(StatusBarUpdatePill {
            label: tr("检查更新…", "Checking updates…").to_owned(),
            tooltip: tr(
                "正在检查新版本，点击查看详情",
                "Checking for updates — click for details",
            )
            .to_owned(),
            tone: UpdateTone::Neutral,
            progress: None,
        }),
        AppUpdateState::Available { release } => Some(StatusBarUpdatePill {
            label: if is_zh() {
                format!("可更新 v{}", release.version)
            } else {
                format!("Update v{}", release.version)
            },
            tooltip: if is_zh() {
                format!("发现新版本 v{}，点击展开更新卡片", release.version)
            } else {
                format!(
                    "GitHalo v{} is available — click to open update prompt",
                    release.version
                )
            },
            tone: UpdateTone::Brand,
            progress: None,
        }),
        AppUpdateState::Downloading { percent, stage, .. } => {
            let ratio = download_stage_progress_ratio(*stage, *percent);
            let label = match stage {
                DownloadStage::Downloading => percent.map_or_else(
                    || tr("下载更新…", "Updating…").to_owned(),
                    |p| format!("{} {p}%", tr("更新中", "Updating")),
                ),
                DownloadStage::VerifyingChecksum => tr("校验更新…", "Verifying…").to_owned(),
                DownloadStage::ExtractingApp => tr("解压更新…", "Extracting…").to_owned(),
                DownloadStage::VerifyingSignature => tr("验签中…", "Signing…").to_owned(),
            };
            Some(StatusBarUpdatePill {
                label,
                tooltip: tr(
                    "更新在后台进行，点击展开进度卡片或查看详情",
                    "Update in progress — click to expand progress",
                )
                .to_owned(),
                tone: UpdateTone::Brand,
                progress: Some(ratio),
            })
        }
        AppUpdateState::ReadyToRestart { prepared } => {
            let ver = &prepared.release.version;
            Some(StatusBarUpdatePill {
                label: if prepared.can_in_place_restart() {
                    format!("{} v{ver}", tr("重启更新", "Restart to Update"))
                } else {
                    format!("{} v{ver}", tr("更新就绪", "Update Ready"))
                },
                tooltip: tr(
                    "新版本已下载并校验，点击立即安装或查看详情",
                    "Update verified and ready — click to install",
                )
                .to_owned(),
                tone: UpdateTone::Success,
                progress: None,
            })
        }
        AppUpdateState::Error {
            release: Some(_), ..
        } => Some(StatusBarUpdatePill {
            label: tr("更新失败 · 重试", "Update Failed").to_owned(),
            tooltip: tr(
                "下载更新出错，点击查看详情或重试",
                "Update failed — click to view details or retry",
            )
            .to_owned(),
            tone: UpdateTone::Danger,
            progress: None,
        }),
        AppUpdateState::Error { release: None, .. } => None,
    }
}

fn release_notes_excerpt(notes: &str, max_lines: usize, max_chars: usize) -> String {
    let mut parts = Vec::new();
    for raw_line in notes.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cleaned = trimmed
            .trim_start_matches('#')
            .trim_start()
            .trim_start_matches(['-', '*', '•'])
            .trim();
        if cleaned.is_empty() {
            continue;
        }
        parts.push(cleaned);
        if parts.len() >= max_lines {
            break;
        }
    }
    let joined = parts.join(" · ");
    let total_chars = joined.chars().count();
    if total_chars > max_chars && max_chars > 1 {
        let truncated: String = joined.chars().take(max_chars - 1).collect();
        format!("{truncated}…")
    } else {
        joined
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_release(version: &str) -> ReleaseInfo {
        ReleaseInfo {
            version: version.to_owned(),
            tag_name: format!("v{version}"),
            name: format!("v{version}"),
            notes: "### Highlights\n- Faster Diff rendering\n- Code font settings\n".to_owned(),
            html_url: "https://github.com/chobitsX/githalo/releases".to_owned(),
            published_at: None,
            asset_name: Some("GitHalo.dmg".to_owned()),
            asset_url: Some("https://example.com/GitHalo.dmg".to_owned()),
            asset_size: Some(12 * 1024 * 1024),
            sha256_url: None,
        }
    }

    #[test]
    fn should_show_update_toast_respects_state_dismissed_and_blockers() {
        let rel = sample_release("1.0.0");
        assert!(!should_show_update_toast(
            &AppUpdateState::Idle,
            false,
            false,
            false
        ));
        assert!(!should_show_update_toast(
            &AppUpdateState::Checking,
            false,
            false,
            false
        ));
        assert!(!should_show_update_toast(
            &AppUpdateState::UpToDate {
                version: "1.0.0".to_owned()
            },
            false,
            false,
            false
        ));
        assert!(!should_show_update_toast(
            &AppUpdateState::Error {
                message: "offline".to_owned(),
                release: None,
            },
            false,
            false,
            false
        ));

        let available = AppUpdateState::Available {
            release: rel.clone(),
        };
        assert!(should_show_update_toast(&available, false, false, false));
        assert!(!should_show_update_toast(&available, true, false, false));
        assert!(!should_show_update_toast(&available, false, true, false));
        assert!(!should_show_update_toast(&available, false, false, true));

        let err_with_release = AppUpdateState::Error {
            message: "timeout".to_owned(),
            release: Some(rel),
        };
        assert!(should_show_update_toast(
            &err_with_release,
            false,
            false,
            false
        ));
    }

    #[test]
    fn status_bar_pill_summary_tracks_each_update_stage() {
        let rel = sample_release("1.2.0");
        assert!(status_bar_pill_summary(&AppUpdateState::Idle).is_none());
        assert!(
            status_bar_pill_summary(&AppUpdateState::UpToDate {
                version: "1.2.0".to_owned()
            })
            .is_none()
        );

        let checking = status_bar_pill_summary(&AppUpdateState::Checking).unwrap();
        assert_eq!(checking.tone, UpdateTone::Neutral);
        assert!(checking.progress.is_none());

        let available = status_bar_pill_summary(&AppUpdateState::Available {
            release: rel.clone(),
        })
        .unwrap();
        assert_eq!(available.tone, UpdateTone::Brand);
        assert!(available.label.contains("1.2.0"));

        let downloading = status_bar_pill_summary(&AppUpdateState::Downloading {
            release: rel.clone(),
            downloaded: 42,
            total: Some(100),
            percent: Some(42),
            stage: DownloadStage::Downloading,
            cancel: Arc::new(AtomicBool::new(false)),
        })
        .unwrap();
        assert_eq!(downloading.tone, UpdateTone::Brand);
        assert!(downloading.label.contains("42%"));
        assert!((downloading.progress.unwrap() - 0.42).abs() < 0.001);

        let verifying = status_bar_pill_summary(&AppUpdateState::Downloading {
            release: rel.clone(),
            downloaded: 100,
            total: Some(100),
            percent: Some(100),
            stage: DownloadStage::VerifyingSignature,
            cancel: Arc::new(AtomicBool::new(false)),
        })
        .unwrap();
        assert!(verifying.progress.unwrap() > 0.95);

        let err_dl = status_bar_pill_summary(&AppUpdateState::Error {
            message: "checksum mismatch".to_owned(),
            release: Some(rel),
        })
        .unwrap();
        assert_eq!(err_dl.tone, UpdateTone::Danger);
    }

    #[test]
    fn release_notes_excerpt_cleans_markdown_and_truncates() {
        let md = "\n## What's Changed\n- Custom code font\n* Faster startup\n- Extra line\n";
        assert_eq!(
            release_notes_excerpt(md, 2, 120),
            "What's Changed · Custom code font"
        );
        let short = release_notes_excerpt(md, 2, 10);
        assert!(short.ends_with('…'));
        assert!(short.chars().count() <= 10);
    }
}
