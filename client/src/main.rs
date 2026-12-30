// Let the test harness and its Git subprocesses share the runner's console.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod ui;

use githalo::i18n::{self, AppPreferences, WindowPlacement};
use githalo::theme::{self, ThemePreference};
use githalo::tr;
use gpui::{
    AppContext as _, Bounds, Pixels, QuitMode, Size, TitlebarOptions, WindowAppearance,
    WindowBounds, WindowOptions, point, px, size,
};

use ui::DesktopView;

const PREFERRED_WINDOW_SIZE: Size<Pixels> = size(px(1320.), px(810.));
const MIN_WINDOW_SIZE: Size<Pixels> = size(px(740.), px(460.));

fn fit_window(
    work: Bounds<Pixels>,
    saved: Option<WindowPlacement>,
    windows: bool,
) -> (Bounds<Pixels>, Size<Pixels>) {
    // GPUI adds the Windows title bar and borders outside the client area.
    // Both the work area and this frame allowance are in logical pixels.
    let frame = if windows {
        size(px(32.), px(64.))
    } else {
        Size::default()
    };
    let available = (work.size - frame).max(&size(px(1.), px(1.)));
    // A fixed minimum can force the frame off-screen at very high scaling.
    let minimum = MIN_WINDOW_SIZE.min(&available);
    let wanted = saved.map_or(PREFERRED_WINDOW_SIZE, |p| {
        size(px(p.width as f32), px(p.height as f32))
    });
    let client = wanted.max(&minimum).min(&available);
    let mut bounds = Bounds::centered_at(work.center(), client);
    if let Some(p) = saved {
        let area = Bounds::centered_at(work.center(), available);
        let last = point(area.right() - client.width, area.bottom() - client.height);
        bounds.origin = point(px(p.x as f32), px(p.y as f32))
            .max(&area.origin)
            .min(&last);
    }
    (bounds, minimum)
}

fn initial_window(
    saved: Option<WindowPlacement>,
    cx: &gpui::App,
) -> (WindowBounds, Size<Pixels>, Option<gpui::DisplayId>) {
    let target = saved.and_then(|p| p.display).and_then(|id| {
        cx.displays()
            .into_iter()
            .find(|d| d.uuid().is_ok_and(|uuid| uuid.as_u128() == id))
    });
    let missing = target.is_none() && saved.is_some_and(|p| p.display.is_some());
    let Some(display) = target.or_else(|| cx.primary_display()) else {
        return (
            WindowBounds::centered(PREFERRED_WINDOW_SIZE, cx),
            MIN_WINDOW_SIZE,
            None,
        );
    };
    let work = display.visible_bounds();
    let (mut bounds, minimum) = fit_window(work, saved, cfg!(windows));
    if missing {
        bounds = Bounds::centered_at(work.center(), bounds.size);
    }
    let state = if saved.is_some_and(|p| p.maximized) {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    };
    (state, minimum, Some(display.id()))
}

fn main() {
    if githalo::spreadsheet::run_worker() {
        return;
    }
    let load_profile = cfg!(windows);
    let prefs = (!load_profile).then(|| AppPreferences::load(&AppPreferences::default_path()));
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            if let Some(prefs) = prefs {
                open_workspace(prefs, cx);
            } else {
                ui::startup::begin(cx);
            }
        });
}

fn open_workspace(prefs: AppPreferences, cx: &mut gpui::App) {
    i18n::apply_preference(prefs.language);
    theme::apply_preference(prefs.theme);
    githalo::git_env::apply_settings(&githalo::git_env::GitBinarySettings::from_preferences(
        &prefs,
    ));
    githalo::code_style::apply_code_style(&prefs.code_style_snapshot());
    let startup_proxy = if prefs.repo_proxies.is_empty() {
        githalo::proxy::apply_settings(&githalo::proxy::ProxySettings::from_preferences(&prefs));
        None
    } else {
        Some(githalo::proxy::begin_settings_update())
    };

    let initial_appearance = match prefs.theme {
        ThemePreference::System => std::env::var("GITHALO_THEME")
            .ok()
            .and_then(|raw| theme::parse_theme_hint(&raw))
            .map(|mode| match mode {
                theme::ThemeMode::Dark => WindowAppearance::Dark,
                theme::ThemeMode::Light => WindowAppearance::Light,
            }),
        ThemePreference::Dark => Some(WindowAppearance::Dark),
        ThemePreference::Light => Some(WindowAppearance::Light),
    };

    cx.set_window_appearance(initial_appearance);
    ui::bind_keys(cx);
    let (bounds, minimum, display_id) = initial_window(prefs.window_placement, cx);
    let options = WindowOptions {
        display_id,
        window_bounds: Some(bounds),
        window_min_size: Some(minimum),
        #[cfg(target_os = "linux")]
        app_id: Some("dev.githalo.app".into()),
        titlebar: Some(TitlebarOptions {
            title: Some("GitHalo".into()),
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: cfg!(target_os = "macos").then(|| point(px(12.), px(13.))),
        }),
        app_owns_titlebar_drag: cfg!(target_os = "macos"),
        ..Default::default()
    };

    if let Err(error) = cx.open_window(options, |window, cx| {
        cx.new(|cx| DesktopView::new(window, prefs, startup_proxy, cx))
    }) {
        let message = format!("{}: {error:#}", tr!(MAIN_FAILED_OPEN_GITHALO_WINDOW));
        #[cfg(windows)]
        githalo::platform::show_startup_error(&message);
        eprintln!("{message}");
        std::process::exit(1);
    }

    cx.activate(true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_a_resized_window_on_a_display_left_of_the_primary() {
        let work = Bounds::new(point(px(-1920.), px(32.)), size(px(1920.), px(1048.)));
        let saved = WindowPlacement {
            display: Some(1),
            x: -1745,
            y: 75,
            width: 1520,
            height: 900,
            maximized: false,
        };
        for windows in [true, false] {
            let (bounds, minimum) = fit_window(work, Some(saved), windows);
            assert_eq!(bounds.origin, point(px(-1745.), px(75.)));
            assert_eq!(bounds.size, size(px(1520.), px(900.)));
            assert_eq!(minimum, MIN_WINDOW_SIZE);
        }
    }

    #[test]
    fn resized_work_area_keeps_the_title_bar_and_windows_frame_reachable() {
        let work = Bounds::new(point(px(0.), px(48.)), size(px(1024.), px(650.)));
        let saved = WindowPlacement {
            display: None,
            x: i32::MIN,
            y: i32::MAX,
            width: u32::MAX,
            height: 12,
            maximized: true,
        };
        let (bounds, _) = fit_window(work, Some(saved), true);
        assert_eq!(bounds.origin, point(px(16.), px(206.)));
        assert_eq!(bounds.size, size(px(992.), px(460.)));
        let (bounds, _) = fit_window(work, Some(saved), false);
        assert_eq!(bounds.origin, point(px(0.), px(238.)));
        assert_eq!(bounds.size, size(px(1024.), px(460.)));
    }

    #[test]
    fn windows_keeps_preferred_size_when_the_frame_fits() {
        let work = Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1032.)));
        let (bounds, minimum) = fit_window(work, None, true);
        assert_eq!(bounds.size, PREFERRED_WINDOW_SIZE);
        assert_eq!(bounds.center(), work.center());
        assert_eq!(minimum, MIN_WINDOW_SIZE);
    }

    #[test]
    fn windows_fits_the_frame_at_125_percent_and_respects_work_area_origin() {
        // 1920 × 1020 physical work area at 125% scaling.
        let work = Bounds::new(point(px(0.), px(48.)), size(px(1536.), px(816.)));
        let (bounds, minimum) = fit_window(work, None, true);
        assert_eq!(bounds.size, size(px(1320.), px(752.)));
        assert_eq!(bounds.center(), work.center());
        assert_eq!(minimum, MIN_WINDOW_SIZE);
    }

    #[test]
    fn windows_relaxes_only_the_minimum_dimensions_that_do_not_fit() {
        let work = Bounds::new(point(px(0.), px(0.)), size(px(960.), px(492.)));
        let (bounds, minimum) = fit_window(work, None, true);
        assert_eq!(bounds.size, size(px(928.), px(428.)));
        assert_eq!(minimum, size(px(740.), px(428.)));

        let narrow = Bounds::new(point(px(0.), px(0.)), size(px(720.), px(600.)));
        let (bounds, minimum) = fit_window(narrow, None, true);
        assert_eq!(bounds.size, size(px(688.), px(536.)));
        assert_eq!(minimum, size(px(688.), px(460.)));
    }
}
