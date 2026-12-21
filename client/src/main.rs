// Let the test harness and its Git subprocesses share the runner's console.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod ui;

use githalo::i18n::{self, AppPreferences};
use githalo::theme::{self, ThemePreference};
use githalo::tr;
use gpui::{
    AppContext as _, Bounds, Pixels, QuitMode, Size, TitlebarOptions, WindowAppearance,
    WindowBounds, WindowOptions, point, px, size,
};

use ui::DesktopView;

const PREFERRED_WINDOW_SIZE: Size<Pixels> = size(px(1320.), px(810.));
const MIN_WINDOW_SIZE: Size<Pixels> = size(px(740.), px(460.));

fn fit_windows_client_area(work: Bounds<Pixels>) -> (Bounds<Pixels>, Size<Pixels>) {
    // GPUI adds the Windows title bar and borders outside the client area.
    // Both the work area and this frame allowance are in logical pixels.
    let available = work.size - size(px(32.), px(64.));
    let client = PREFERRED_WINDOW_SIZE.min(&available.max(&size(px(1.), px(1.))));
    // A fixed minimum can force the frame off-screen at very high scaling.
    let minimum = MIN_WINDOW_SIZE.min(&client);
    (Bounds::centered_at(work.center(), client), minimum)
}

fn main() {
    if githalo::spreadsheet::run_worker() {
        return;
    }
    let prefs = AppPreferences::load(&AppPreferences::default_path());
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

    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            cx.set_window_appearance(initial_appearance);
            ui::bind_keys(cx);
            let (bounds, minimum) = if cfg!(windows)
                && let Some(display) = cx.primary_display()
            {
                fit_windows_client_area(display.visible_bounds())
            } else {
                (
                    Bounds::centered(None, PREFERRED_WINDOW_SIZE, cx),
                    MIN_WINDOW_SIZE,
                )
            };
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(minimum),
                #[cfg(target_os = "linux")]
                app_id: Some("dev.githalo.app".into()),
                titlebar: Some(TitlebarOptions {
                    title: Some("GitHalo".into()),
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: cfg!(target_os = "macos")
                        .then(|| point(px(12.), px(13.))),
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
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_keeps_preferred_size_when_the_frame_fits() {
        let work = Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1032.)));
        let (bounds, minimum) = fit_windows_client_area(work);
        assert_eq!(bounds.size, PREFERRED_WINDOW_SIZE);
        assert_eq!(bounds.center(), work.center());
        assert_eq!(minimum, MIN_WINDOW_SIZE);
    }

    #[test]
    fn windows_fits_the_frame_at_125_percent_and_respects_work_area_origin() {
        // 1920 × 1020 physical work area at 125% scaling.
        let work = Bounds::new(point(px(0.), px(48.)), size(px(1536.), px(816.)));
        let (bounds, minimum) = fit_windows_client_area(work);
        assert_eq!(bounds.size, size(px(1320.), px(752.)));
        assert_eq!(bounds.center(), work.center());
        assert_eq!(minimum, MIN_WINDOW_SIZE);
    }

    #[test]
    fn windows_relaxes_only_the_minimum_dimensions_that_do_not_fit() {
        let work = Bounds::new(point(px(0.), px(0.)), size(px(960.), px(492.)));
        let (bounds, minimum) = fit_windows_client_area(work);
        assert_eq!(bounds.size, size(px(928.), px(428.)));
        assert_eq!(minimum, size(px(740.), px(428.)));

        let narrow = Bounds::new(point(px(0.), px(0.)), size(px(720.), px(600.)));
        let (bounds, minimum) = fit_windows_client_area(narrow);
        assert_eq!(bounds.size, size(px(688.), px(536.)));
        assert_eq!(minimum, size(px(688.), px(460.)));
    }
}
