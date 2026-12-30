//! Startup recovery owns no workspace, so a disconnected drive cannot be
//! mistaken for an empty installation and acquire a new SQLite database.
use super::{admin::storage::*, components::*};
use githalo::{
    i18n::{self, AppPreferences},
    profile::{self, Location, Paths, Problem, Recovery, Session, Target},
    tr,
};
use gpui::{
    App, Context, FontWeight, PathPromptOptions, Window, WindowBounds, WindowHandle, WindowOptions,
    div, prelude::*, px, rgb, size,
};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

type Loaded = Result<(Session, Box<AppPreferences>), Box<Recovery>>;

fn roots() -> Option<Paths> {
    let program = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let system = dirs::data_local_dir()?.join("githalo");
    Some(Paths { program, system })
}

fn load() -> Loaded {
    let paths = roots().ok_or_else(|| {
        Box::new(Recovery {
            paths: None,
            root: PathBuf::new(),
            problem: Problem::Read,
        })
    })?;
    let session = profile::discover(paths)?;
    let prefs = Box::new(session.preferences());
    Ok((session, prefs))
}

fn show(cx: &mut App, recovery: Option<Box<Recovery>>) -> Option<WindowHandle<Startup>> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(size(px(530.), px(420.)), cx)),
        window_min_size: Some(size(px(420.), px(340.))),
        ..Default::default()
    };
    match cx.open_window(options, |_, cx| {
        cx.new(|_| Startup {
            busy: recovery.is_none(),
            recovery,
            target: None,
            trusted: false,
        })
    }) {
        Ok(handle) => Some(handle),
        Err(_) => {
            #[cfg(windows)]
            githalo::platform::show_startup_error(tr!(DATA_READ_ERROR));
            cx.quit();
            None
        }
    }
}

fn launch(session: Session, prefs: AppPreferences, cx: &mut App) {
    profile::install(session);
    crate::open_workspace(prefs, cx);
}

pub(crate) fn begin(cx: &mut App) {
    i18n::apply_preference(Default::default());
    let done = Rc::new(Cell::new(false));
    let pending = Rc::new(RefCell::new(None));
    let slot = pending.clone();
    let complete = done.clone();
    let task = cx.background_executor().spawn(async { load() });
    let delay = cx.background_executor().timer(Duration::from_millis(160));
    cx.spawn(async move |cx| {
        delay.await;
        if !complete.get() {
            *slot.borrow_mut() = cx.update(|cx| show(cx, None));
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let result = task.await;
        done.set(true);
        let window = pending.borrow_mut().take();
        match result {
            Ok((session, prefs)) => {
                cx.update(|cx| launch(session, *prefs, cx));
                if let Some(w) = window {
                    let _ = w.update(cx, |_, w, _| w.remove_window());
                }
            }
            Err(error) => {
                if let Some(w) = window {
                    let _ = w.update(cx, |v, _, cx| {
                        v.recovery = Some(error);
                        v.busy = false;
                        cx.notify();
                    });
                } else {
                    cx.update(|cx| {
                        show(cx, Some(error));
                    });
                }
            }
        }
    })
    .detach();
}

struct Startup {
    recovery: Option<Box<Recovery>>,
    target: Option<Target>,
    trusted: bool,
    busy: bool,
}

impl Startup {
    fn retry(&mut self, w: &mut Window, cx: &mut Context<Self>, switch: bool) {
        if self.busy {
            return;
        }
        let reopen = if switch {
            if !self.trusted {
                return;
            }
            self.recovery
                .as_ref()
                .and_then(|e| e.paths.clone())
                .zip(self.target.clone())
        } else {
            None
        };
        self.busy = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            if let Some((paths, t)) = reopen {
                paths.reconnect(&t).map_err(|problem| {
                    Box::new(Recovery {
                        paths: Some(paths),
                        root: t.root,
                        problem,
                    })
                })?;
            }
            load()
        });
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |v, w, cx| match result {
                Ok((session, prefs)) => {
                    launch(session, *prefs, cx);
                    w.remove_window();
                }
                Err(e) => {
                    v.recovery = Some(e);
                    v.busy = false;
                    v.target = None;
                    v.trusted = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn locate(&mut self, cx: &mut Context<Self>) {
        let Some(paths) = self.recovery.as_ref().and_then(|e| e.paths.clone()) else {
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        self.trusted = false;
        cx.notify();
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr!(DATA_CHOOSE_DIALOG).into()),
        });
        let executor = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            let result = if let Ok(Ok(Some(picked))) = prompt.await
                && let Some(p) = picked.into_iter().next()
            {
                Some(
                    executor
                        .spawn(async move { paths.inspect(Location::Custom(p), None, true) })
                        .await,
                )
            } else {
                None
            };
            let _ = view.update(cx, |v, cx| {
                v.busy = false;
                v.target = None;
                match result {
                    Some(Ok(t)) => v.target = Some(t),
                    Some(Err(problem)) => {
                        if let Some(error) = &mut v.recovery {
                            error.problem = problem;
                        }
                    }
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Startup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme();
        let mut body = div().flex().flex_col().gap(px(13.)).p(px(23.));
        let mut buttons = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .p(px(15.))
            .border_t_1()
            .border_color(rgb(t.border));
        if self.busy {
            body = body.child(tr!(DATA_STARTUP));
        } else if let Some(target) = &self.target {
            body = body
                .child(summary_card(target))
                .child(caption(tr!(DATA_SWITCH_NOTE)))
                .child(
                    trust_button(self.trusted).on_click(cx.listener(|v, _, _, cx| {
                        v.trusted = !v.trusted;
                        cx.notify();
                    })),
                );
            buttons = buttons
                .child(
                    text_button("data-back", tr!(DATA_BACK), false).on_click(cx.listener(
                        |v, _, _, cx| {
                            v.target = None;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    command_button("data-reopen", tr!(DATA_SWITCH_ONLY), true, self.trusted)
                        .when(self.trusted, |b| {
                            b.on_click(cx.listener(|v, _, w, cx| v.retry(w, cx, true)))
                        }),
                );
        } else if let Some(error) = &self.recovery {
            body = body
                .child(
                    div()
                        .text_size(px(19.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tr!(DATA_RECOVERY)),
                )
                .child(path_line("data-missing", &error.root))
                .child(caption(error.problem.message()).text_color(rgb(t.warning)))
                .child(caption(tr!(DATA_RETRY_SAFE)));
            buttons = buttons
                .child(text_button("quit", tr!(DATA_QUIT), false).on_click(|_, _, cx| cx.quit()))
                .child(div().flex_1())
                .child(
                    text_button("retry", tr!(COMMON_RETRY), false)
                        .on_click(cx.listener(|v, _, w, cx| v.retry(w, cx, false))),
                )
                .when(error.paths.is_some(), |d| {
                    d.child(
                        text_button("locate", tr!(DATA_LOCATE), true)
                            .on_click(cx.listener(|v, _, _, cx| v.locate(cx))),
                    )
                });
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .text_size(px(14.))
            .text_color(rgb(t.text))
            .bg(rgb(t.panel))
            .child(
                div()
                    .id("data-startup")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .when(!self.busy, |d| d.child(buttons))
    }
}
