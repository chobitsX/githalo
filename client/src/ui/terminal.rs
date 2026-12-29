//! External terminals are scoped to the clicked worktree. Directory probing,
//! process startup and reaping never run on the GPUI thread.
use super::*;
use githalo::platform::terminal;
use gpui::PathPromptOptions;
use std::path::Component;

mod apps;
mod editor;
mod picker;
mod settings;
pub(super) use editor::Editor;
use githalo::i18n::TerminalProfiles;
use githalo::platform::terminal::{LaunchOptions, Launcher, OpenMode};

use apps::Program;
use githalo::i18n::TerminalPreference;

pub(super) enum TestFeedback {
    Running,
    Started,
    Failed(String),
}

#[derive(Default)]
pub(super) struct TerminalState {
    pub preference: TerminalPreference,
    pub profiles: TerminalProfiles,
    program: Option<Program>,
    pub feedback: Option<TestFeedback>,
    cache: Option<(Instant, Vec<Program>)>,
    pending: BTreeSet<(String, PathBuf, Arc<LaunchOptions>)>,
    generation: u64,
}

impl TerminalState {
    pub fn new(preference: TerminalPreference, profiles: TerminalProfiles) -> Self {
        Self {
            preference,
            profiles,
            ..Self::default()
        }
    }
    fn next_id(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }
    pub(super) fn clear_test(&mut self) {
        if matches!(self.feedback.take(), Some(TestFeedback::Running)) {
            // A late completion must not reappear in a new settings session.
            self.next_id();
        }
    }
    fn cached(&self) -> Option<Vec<Program>> {
        let (time, items) = self.cache.as_ref()?;
        (time.elapsed() < Duration::from_secs(60)).then(|| items.clone())
    }
}

#[derive(Clone)]
enum Purpose {
    Open(Target),
    Settings,
}

pub(super) struct Picker {
    purpose: Purpose,
    programs: Vec<Program>,
    selected: usize,
    detected_count: usize,
    busy: bool,
    unavailable: bool,
    error: Option<String>,
    id: u64,
    pub show: bool,
    scroll: gpui::ScrollHandle,
    directory: Option<PathBuf>,
}

impl Picker {
    pub(super) fn is_settings(&self) -> bool {
        matches!(self.purpose, Purpose::Settings)
    }

    pub(super) fn loading(&self) -> bool {
        self.programs.is_empty()
    }

    fn new(purpose: Purpose, id: u64, unavailable: bool) -> Self {
        Self {
            purpose,
            id,
            unavailable,
            programs: Vec::new(),
            selected: 0,
            detected_count: 0,
            busy: false,
            error: None,
            show: false,
            scroll: gpui::ScrollHandle::new(),
            directory: None,
        }
    }
    fn populate(&mut self, items: Vec<Program>, preference: &TerminalPreference) {
        let selected = preference
            .path()
            .and_then(|path| items.iter().position(|p| p.path == path));
        self.unavailable |=
            matches!(preference, TerminalPreference::Program(_)) && selected.is_none();
        self.selected = selected.unwrap_or_default();
        self.detected_count = items.len();
        self.programs = items;
        self.show = true;
    }
    fn reveal(&self) {
        self.scroll
            .scroll_to_item(self.selected + usize::from(self.unavailable));
    }
    fn auto_open(&self) -> bool {
        matches!(self.purpose, Purpose::Open(_))
            && !self.unavailable
            && self.programs.len() == 1
            && self.programs[0].path.is_empty()
    }
    fn select_custom(&mut self, program: Program) {
        if let Some(index) = self.programs.iter().position(|p| p.path == program.path) {
            self.selected = index;
        } else {
            // The final slot is reserved for an application chosen manually.
            self.programs.truncate(self.detected_count);
            self.programs.push(program);
            self.selected = self.programs.len() - 1;
        }
        self.error = None;
        self.reveal();
    }
}

enum Launch {
    Direct(Target),
    Test,
    Selection { id: u64, remember: bool },
}

fn choice(path: String) -> TerminalPreference {
    if path.is_empty() {
        TerminalPreference::System
    } else {
        TerminalPreference::Program(path)
    }
}

#[derive(Clone)]
pub(super) enum Target {
    Registered(WorktreeTarget),
    Active(WorktreeTarget, PathBuf),
    Linked(WorktreeTarget, PathBuf),
}

impl Target {
    fn resolve(&self, workspace: &Workspace) -> Option<PathBuf> {
        match self {
            Self::Registered(t) => workspace
                .repo(t.id)
                .filter(|row| row.target == *t)
                .map(|_| t.root.clone()),
            Self::Active(t, relative) => {
                if workspace.active_target() != Some(t)
                    || relative
                        .components()
                        .any(|c| !matches!(c, Component::Normal(_)))
                {
                    return None;
                }
                if relative.as_os_str().is_empty() {
                    Some(t.root.clone())
                } else {
                    Some(t.root.join(relative))
                }
            }
            Self::Linked(owner, path) => {
                let (target, list) = workspace.repo_ops.worktrees.as_ref()?;
                (workspace.owner_target().as_ref() == Some(owner)
                    && target == owner
                    && list
                        .iter()
                        .any(|wt| wt.path == *path && wt.prunable.is_none()))
                .then(|| path.clone())
            }
        }
    }
}

pub(super) fn menu_item(target: Target, cx: &mut Context<DesktopView>) -> AnyElement {
    overlay::menu_item(
        "open-in-terminal",
        tr!(WORKTREE_OPEN_TERMINAL),
        None,
        cx,
        move |v, _, w, cx| {
            v.close_overlay(w, cx);
            v.request_terminal(target.clone(), w, cx);
        },
    )
}

impl DesktopView {
    pub(super) fn open_active_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(t) = self.workspace.active_target() {
            self.request_terminal(Target::Active(t.clone(), PathBuf::new()), window, cx);
        }
    }

    pub(super) fn edit_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_terminal(Purpose::Settings, false, window, cx);
    }

    pub(super) fn test_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(t) = self.workspace.active_target() {
            let program = if self.wsl_terminal_active() {
                Some("")
            } else {
                self.terminal.preference.path()
            };
            if let Some(path) = program {
                self.launch_terminal(t.root.clone(), path.to_owned(), Launch::Test, window, cx);
            }
        }
    }

    fn request_terminal(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = target.resolve(&self.workspace) else {
            self.notice = Some(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE).into());
            cx.notify();
            return;
        };
        #[cfg(windows)]
        if githalo::wsl::is_wsl_path(&dir) {
            self.launch_terminal(dir, String::new(), Launch::Direct(target), window, cx);
            return;
        }
        if let Some(program) = self.terminal.preference.path() {
            self.launch_terminal(dir, program.to_owned(), Launch::Direct(target), window, cx);
        } else {
            self.pick_terminal(Purpose::Open(target), false, window, cx);
        }
    }

    fn pick_terminal(
        &mut self,
        purpose: Purpose,
        unavailable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.terminal.next_id();
        self.terminal.feedback = None;
        if unavailable {
            self.terminal.cache = None;
        }
        let mut picker = Picker::new(purpose, id, unavailable);
        if let Purpose::Open(target) = &picker.purpose {
            let Some(dir) = target.resolve(&self.workspace) else {
                self.notice = Some(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE).into());
                cx.notify();
                return;
            };
            picker.directory = Some(dir);
        }
        self.open_confirmation(Dialog::Terminal(Box::new(picker)), window, cx);
        if let Some(items) = self.terminal.cached() {
            self.present_terminals(items, id, window, cx);
            return;
        }

        // Don't flash a modal when only the system terminal is available.
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let _ = weak.update(cx, |v, cx| {
                if let Some(Overlay::Dialog(Dialog::Terminal(form))) = &mut v.overlay
                    && form.id == id
                    && !form.show
                {
                    form.show = true;
                    cx.notify();
                }
            });
        })
        .detach();
        let saved = self.terminal.preference.clone();
        let scan = cx.background_spawn(async move { apps::discover(saved.path()) });
        cx.spawn_in(window, async move |weak, cx| {
            let items = scan.await;
            let _ = weak.update_in(cx, |v, w, cx| {
                if v.terminal.generation != id {
                    return;
                }
                v.terminal.cache = Some((Instant::now(), items.clone()));
                v.present_terminals(items, id, w, cx);
            });
        })
        .detach();
    }

    fn present_terminals(
        &mut self,
        items: Vec<Program>,
        id: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Overlay::Dialog(Dialog::Terminal(form))) = &mut self.overlay else {
            return;
        };
        if form.id != id {
            return;
        }
        form.populate(items, &self.terminal.preference);
        self.overlay_focus.focus(w, cx);
        if !form.unavailable {
            form.reveal();
        }
        if form.auto_open() {
            self.confirm_terminal(false, w, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn return_to_terminal_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match &self.overlay {
            Some(Overlay::Dialog(Dialog::Terminal(form))) if form.is_settings() => {}
            Some(Overlay::Dialog(Dialog::TerminalOptions(_))) => {}
            _ => return false,
        }
        self.overlay = Some(Overlay::Dialog(Dialog::Settings));
        self.overlay_focus.focus(window, cx);
        cx.notify();
        true
    }

    fn set_terminal(&mut self, pref: TerminalPreference, cx: &mut Context<Self>) {
        self.terminal.clear_test();
        if self.terminal.preference != pref {
            if let TerminalPreference::Program(path) = &pref
                && self
                    .terminal
                    .cache
                    .as_ref()
                    .is_some_and(|(_, apps)| !apps.iter().any(|a| a.path == *path))
            {
                self.terminal.cache = None;
            }
            self.terminal.preference = pref;
            self.save_preferences();
        }
        cx.notify();
    }

    fn confirm_terminal(&mut self, save: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::Terminal(form))) = &mut self.overlay else {
            return;
        };
        if form.busy || self.path_prompt_open {
            return;
        }
        let Some(program) = form.programs.get(form.selected).map(|p| p.path.clone()) else {
            return;
        };
        match &form.purpose {
            Purpose::Settings => {
                self.set_terminal(
                    if save {
                        choice(program)
                    } else {
                        TerminalPreference::Ask
                    },
                    cx,
                );
                self.close_overlay(w, cx);
            }
            Purpose::Open(t) => {
                let Some(dir) = t.resolve(&self.workspace) else {
                    form.error =
                        Some(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE).into());
                    cx.notify();
                    return;
                };
                let target = t.clone();
                let action = if form.auto_open() {
                    self.close_overlay(w, cx);
                    Launch::Direct(target)
                } else {
                    form.busy = true;
                    form.error = None;
                    Launch::Selection {
                        id: form.id,
                        remember: save,
                    }
                };
                self.launch_terminal(dir, program, action, w, cx);
            }
        }
    }

    fn launch_terminal(
        &mut self,
        dir: PathBuf,
        program: String,
        action: Launch,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let options = Arc::new(self.terminal.profiles.options(&program));
        let request = (program.clone(), dir.clone(), options.clone());
        if !self.terminal.pending.insert(request.clone()) {
            if let Some(Overlay::Dialog(Dialog::Terminal(form))) = &mut self.overlay {
                form.busy = false;
                cx.notify();
            }
            return;
        }
        let started = Instant::now();
        let generation = self.terminal.next_id();
        let origin = self.workspace.active_target().cloned();
        let path = dir.clone();
        let executable = PathBuf::from(&program);
        self.terminal.feedback = matches!(action, Launch::Test).then_some(TestFeedback::Running);
        cx.notify();
        let executor = cx.background_executor().clone();
        let task = cx.background_spawn(async move {
            let mut child =
                terminal::launch_with_options(&executable, &path, &options).map_err(|reason| {
                    let missing =
                        !executable.as_os_str().is_empty() && !terminal::valid_program(&executable);
                    (reason, missing)
                })?;
            // Wait briefly for launcher errors, never for a shell session.
            for _ in 0..6 {
                executor.timer(Duration::from_millis(30)).await;
                match child.try_wait() {
                    Ok(Some(status)) if status.success() => return Ok(()),
                    Ok(Some(status)) => return Err((status.to_string(), false)),
                    Ok(None) => {}
                    Err(e) => return Err((e.to_string(), false)),
                }
            }
            #[cfg(unix)]
            executor
                .clone()
                .spawn(async move {
                    while matches!(child.try_wait(), Ok(None)) {
                        executor.timer(Duration::from_secs(3)).await;
                    }
                })
                .detach();
            Ok(())
        });
        cx.spawn_in(w, async move |weak, cx| {
            let result = task.await;
            if result.is_ok()
                && let Some(remaining) = Duration::from_millis(250).checked_sub(started.elapsed())
            {
                cx.background_executor().timer(remaining).await;
            }
            let _ = weak.update_in(cx, |v, window, cx| {
                v.terminal.pending.remove(&request);
                if v.terminal.generation != generation {
                    return;
                }
                let missing = matches!(result, Err((_, true)));
                let result = result.map_err(|(reason, _)| {
                    tr_format!(TerminalLaunchError, path = dir.display(), reason)
                });
                match action {
                    Launch::Selection { id, remember } => {
                        let Some(Overlay::Dialog(Dialog::Terminal(form))) = &mut v.overlay else {
                            return;
                        };
                        if form.id != id {
                            return;
                        }
                        form.busy = false;
                        if let Err(message) = result {
                            form.error = Some(message);
                            v.terminal.cache = None;
                        } else {
                            if remember {
                                v.set_terminal(choice(program), cx);
                            }
                            v.close_overlay(window, cx);
                        }
                    }
                    Launch::Test => {
                        v.terminal.feedback = if origin.as_ref() == v.workspace.active_target() {
                            Some(match result {
                                Ok(()) => TestFeedback::Started,
                                Err(message) => TestFeedback::Failed(message),
                            })
                        } else {
                            None
                        };
                    }
                    Launch::Direct(target) => {
                        if origin.as_ref() != v.workspace.active_target() {
                            return;
                        }
                        if missing
                            && v.overlay.is_none()
                            && v.popup_menu_kind.is_none()
                            && target.resolve(&v.workspace).as_ref() == Some(&dir)
                        {
                            v.pick_terminal(Purpose::Open(target), true, window, cx);
                        } else if let Err(error) = result {
                            v.notice = Some(error);
                        } else {
                            return;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn browse_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::Terminal(form))) = &self.overlay else {
            return;
        };
        if form.busy || self.path_prompt_open {
            return;
        }
        let id = form.id;
        self.path_prompt_open = true;
        self.suppress_activation_reload(Duration::from_secs(2));
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr!(TERMINAL_CHOOSE).into()),
        });
        cx.spawn(async move |weak, cx| {
            let picked = prompt.await;
            let _ = weak.update(cx, |v, cx| {
                v.path_prompt_open = false;
                v.suppress_activation_reload(Duration::from_millis(1500));
                cx.notify();
            });
            let Ok(Ok(Some(paths))) = picked else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let valid = cx
                .background_executor()
                .spawn(async move { terminal::valid_program(&path).then(|| Program::load(&path)) })
                .await;
            let _ = weak.update(cx, |v, cx| {
                if let Some(Overlay::Dialog(Dialog::Terminal(f))) = &mut v.overlay
                    && f.id == id
                    && !f.busy
                {
                    if let Some(program) = valid {
                        f.select_custom(program)
                    } else {
                        f.error = Some(tr!(TERMINAL_INVALID).into());
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app(path: &str) -> Program {
        Program {
            path: path.into(),
            icon: None,
        }
    }
    fn opening() -> Purpose {
        Purpose::Open(Target::Registered(WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: "test".into(),
            path_revision: 1,
        }))
    }
    #[test]
    fn only_the_single_system_choice_can_skip_the_picker() {
        let mut form = Picker::new(opening(), 1, false);
        assert!(!form.auto_open());
        form.populate(vec![app("")], &TerminalPreference::Ask);
        assert!(form.auto_open());
        form.populate(vec![app(""), app("other")], &TerminalPreference::Ask);
        assert!(!form.auto_open());
        let mut missing = Picker::new(opening(), 2, false);
        missing.populate(vec![app("")], &choice("gone".into()));
        assert!(missing.unavailable && !missing.auto_open());
        let mut settings = Picker::new(Purpose::Settings, 3, false);
        settings.populate(vec![app("")], &TerminalPreference::System);
        assert!(!settings.auto_open());
    }

    #[test]
    fn picker_selection_is_local_until_confirmed_and_custom_slots_are_bounded() {
        let pref = choice("saved".into());
        let mut f = Picker::new(opening(), 1, false);
        f.populate(vec![app(""), app("saved")], &pref);
        assert_eq!(f.selected, 1);
        f.move_selection(true);
        assert_eq!(f.selected, 0);
        f.select_custom(app("alt"));
        f.select_custom(app("next"));
        assert_eq!(f.programs.len(), 3);
        assert_eq!(f.programs[f.selected].path, "next");
        f.select_custom(app("saved"));
        assert_eq!(f.selected, 1);
        assert_eq!(pref.path(), Some("saved"));
        assert_eq!(choice(String::new()), TerminalPreference::System);
    }

    #[test]
    fn closing_settings_discards_in_flight_tests_but_keeps_the_preference() {
        let mut state = TerminalState::new(TerminalPreference::System, TerminalProfiles::default());
        let request = state.next_id();
        state.feedback = Some(TestFeedback::Running);
        state.clear_test();
        assert!(state.feedback.is_none());
        assert_ne!(state.generation, request);
        let next = state.generation;
        state.feedback = Some(TestFeedback::Started);
        state.clear_test();
        assert!(state.feedback.is_none());
        assert_eq!(state.generation, next);
        assert_eq!(state.preference, TerminalPreference::System);
    }

    #[test]
    fn slow_discovery_does_not_present_an_empty_settings_picker() {
        let mut form = Picker::new(Purpose::Settings, 1, false);
        assert!(form.is_settings() && form.loading());
        form.show = true;
        assert!(form.loading());
        form.populate(vec![app("")], &TerminalPreference::System);
        assert!(form.is_settings() && !form.loading() && !form.auto_open());
        assert!(!Picker::new(opening(), 2, false).is_settings());
    }

    #[test]
    fn terminal_cache_expires_without_forgetting_the_preference() {
        let mut state = TerminalState::new(TerminalPreference::System, TerminalProfiles::default());
        state.cache = Some((Instant::now(), vec![app("")]));
        assert!(state.cached().is_some());
        state.cache = Some((Instant::now() - Duration::from_secs(61), vec![app("")]));
        assert!(state.cached().is_none());
        assert_eq!(state.preference, TerminalPreference::System);
    }

    #[test]
    fn entries_are_bound_to_the_clicked_target_and_revision() {
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _) = Workspace::new(temp.path().join("workspace.sqlite3"));
        let target = |id, name| WorktreeTarget {
            id: WorktreeId::new(id).unwrap(),
            root: temp.path().join(name),
            path_revision: 1,
        };
        let a = target(1, "A");
        let b = target(2, "B");
        ws.repos = vec![
            githalo::workspace::RepoRow::test_stub(a.clone()),
            githalo::workspace::RepoRow::test_stub(b.clone()),
        ];
        ws.selected = Some(a.id);
        let registered = Target::Registered(b.clone());
        let project = Target::Active(a.clone(), "src/lib".into());
        assert_eq!(registered.resolve(&ws), Some(b.root.clone()));
        assert_eq!(project.resolve(&ws), Some(a.root.join("src/lib")));
        assert_eq!(Target::Active(a.clone(), "../B".into()).resolve(&ws), None);
        ws.selected = Some(b.id);
        assert_eq!(project.resolve(&ws), None);
        ws.repos[1].target.path_revision += 1;
        assert_eq!(registered.resolve(&ws), None);
    }
}
