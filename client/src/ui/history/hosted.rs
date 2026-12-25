//! Repository-scoped consent and a small in-memory directory of public authors.
//! Normal history paints compare only the current selection and saved option.
use super::*;
use githalo::avatars::hosting::{Directory, Project};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

struct Cached {
    key: String,
    loaded: Instant,
    directory: Option<Arc<Directory>>,
}

impl Cached {
    fn fresh(&self) -> bool {
        self.loaded.elapsed()
            < if self.directory.is_some() {
                Duration::from_secs(1800)
            } else {
                Duration::from_secs(120)
            }
    }
}

#[derive(Default)]
pub(super) struct Hosting {
    target: Option<(WorktreeId, u64)>,
    checked: bool,
    pub(super) project: Option<Project>,
    pub(super) failed: bool,
    pub(super) changed: bool,
    pub(super) loading: bool,
    pending: Option<Arc<AtomicBool>>,
    directory: Option<Arc<Directory>>,
    recent: VecDeque<Cached>,
}

impl Drop for Hosting {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Hosting {
    fn cancel(&mut self) {
        if let Some(flag) = self.pending.take() {
            flag.store(true, Ordering::Release);
        }
        self.loading = false;
    }

    pub(super) fn pause(&mut self) {
        if self.pending.is_some() {
            self.cancel();
            self.checked = false;
        }
    }

    pub(super) fn reset(&mut self) {
        self.cancel();
        self.directory = None;
        self.failed = false;
        self.changed = false;
        self.checked = false;
    }

    pub(super) fn directory(&self) -> Option<Arc<Directory>> {
        self.directory.clone()
    }

    fn remember(&mut self, key: String, directory: Option<Arc<Directory>>) {
        self.recent.retain(|v| v.key != key);
        self.recent.push_front(Cached {
            key,
            loaded: Instant::now(),
            directory,
        });
        self.recent.truncate(12);
    }

    pub(super) fn retry(&mut self) {
        if let Some(p) = &self.project {
            self.recent.retain(|v| v.key != p.key());
        }
        self.reset();
    }
}

/// Existing grants have a narrower scope. Never silently add another
/// service when loading a profile created before the combined switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Access {
    Local,
    Email,
    Project,
    Automatic,
}

impl Access {
    fn resolve(local: bool, automatic: bool, project: bool, default: Self) -> Self {
        if local {
            Self::Local
        } else if automatic {
            Self::Automatic
        } else if project {
            Self::Project
        } else {
            default
        }
    }
    pub(super) fn enabled(self) -> bool {
        self != Self::Local
    }
    fn project(self) -> bool {
        matches!(self, Self::Project | Self::Automatic)
    }
    fn can_download(self, state: &Hosting) -> bool {
        match self {
            Self::Local => false,
            Self::Email => true,
            Self::Project => state.directory.is_some(),
            Self::Automatic => state.checked && !state.loading && !state.changed,
        }
    }
}

impl DesktopView {
    pub(super) fn default_avatar_access(&self) -> Access {
        if !self.history_display.online_avatars {
            Access::Local
        } else if self.automatic_avatar_default {
            Access::Automatic
        } else {
            Access::Email
        }
    }

    pub(super) fn avatar_access(&self) -> Access {
        let Some(id) = self.workspace.selected.map(|id| id.get()) else {
            return Access::Local;
        };
        Access::resolve(
            self.local_avatar_repos.contains(&id),
            self.automatic_avatar_repos.contains(&id),
            self.avatar_projects.contains_key(&id),
            self.default_avatar_access(),
        )
    }

    pub(super) fn update_avatar_access(&mut self, cx: &mut Context<Self>) {
        self.portraits.hosted.reset();
        self.portraits.hosted.project = None;
        self.portraits.invalidate(cx);
        self.save_preferences();
        cx.notify();
    }

    pub(in crate::ui) fn sync_portrait_source(&mut self, visible: bool, cx: &mut Context<Self>) {
        let target = self.active_worktree().map(|w| (w.id, w.path_revision));
        let access = self.avatar_access();
        // The popover is presentation only. Even opening it must not
        // read Git or contact any service. Start after readable history.
        let want = visible
            && access.project()
            && !self.workspace.commits.is_empty()
            && self.main_pane() == MainPane::History
            && ((self.history_display.avatars && self.history_display.author)
                || self.show_commit_details);
        if self.portraits.hosted.target != target {
            let state = &mut self.portraits.hosted;
            let was_project = state.directory.is_some();
            state.reset();
            state.target = target;
            state.project = None;
            if was_project {
                self.portraits.invalidate(cx);
            }
        }
        let state = &mut self.portraits.hosted;
        if !want {
            state.pause();
        }
        let online = access.can_download(state);
        if want
            && !state.checked
            && state.pending.is_none()
            && let Some(target) = self.active_worktree().cloned()
            && let Some(id) = self.workspace.selected
        {
            self.discover_avatar_project(target, id, cx);
        }
        let offset = self.log_scroll.0.borrow().base_handle.offset().y;
        self.portraits
            .begin_frame(target.map(|t| t.0), online, visible, offset, cx);
    }

    fn discover_avatar_project(
        &mut self,
        target: githalo::worktree::WorktreeTarget,
        id: WorktreeId,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.portraits.hosted;
        let token = Arc::new(AtomicBool::new(false));
        state.pending = Some(token.clone());
        state.loading = true;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            executor.timer(Duration::from_millis(100)).await;
            if token.load(Ordering::Acquire) {
                return;
            }
            let cancel = token.clone();
            let detected = executor
                .spawn(async move { Project::detect(&target.root, &cancel) })
                .await;
            let Ok(Some(project)) = view.update(cx, |view, cx| {
                let state = &mut view.portraits.hosted;
                if token.load(Ordering::Acquire) {
                    return None;
                }
                // A repository-specific grant can use a supported self-hosted
                // origin. The shared default is limited to public providers.
                let explicit = view.automatic_avatar_repos.contains(&id.get());
                let approval = view.avatar_projects.get(&id.get());
                state.project =
                    detected.filter(|p| approval.is_some() || explicit || p.is_public_host());
                state.checked = true;
                state.loading = false;
                state.changed = approval.is_some()
                    && state.project.as_ref().map(Project::key) != approval.map(String::as_str);
                state.failed = false;
                cx.notify();
                let Some(project) = state.project.as_ref().filter(|_| !state.changed) else {
                    state.pending = None;
                    return None;
                };
                let remember = explicit && approval.is_none();
                let request = if let Some(hit) = state
                    .recent
                    .iter()
                    .find(|r| r.key == project.key() && r.fresh())
                {
                    state.directory = hit.directory.clone();
                    state.failed = state.directory.is_none();
                    state.pending = None;
                    None
                } else {
                    state.loading = true;
                    Some(project.clone())
                };
                if remember {
                    view.avatar_projects
                        .insert(id.get(), project.key().to_owned());
                    view.save_preferences();
                }
                request
            }) else {
                return;
            };
            let cancel = token.clone();
            let key = project.key().to_owned();
            let directory = executor
                .spawn(async move { project.lookup(&cancel).map(Arc::new) })
                .await;
            let _ = view.update(cx, |view, cx| {
                if token.load(Ordering::Acquire) {
                    return;
                }
                let state = &mut view.portraits.hosted;
                state.remember(key, directory.clone());
                state.pending = None;
                state.loading = false;
                state.failed = directory.is_none();
                state.directory = directory;
                view.portraits.invalidate(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn consent_never_widens_on_migration_or_during_discovery() {
        use Access::*;
        assert_eq!(Access::resolve(false, false, false, Email), Email);
        assert_eq!(Access::resolve(false, false, true, Email), Project);
        assert_eq!(Access::resolve(false, true, true, Local), Automatic);
        assert_eq!(Access::resolve(true, true, true, Automatic), Local);
        let mut status = Hosting::default();
        assert!(!Automatic.can_download(&status));
        status.checked = true;
        status.loading = true;
        assert!(!Automatic.can_download(&status));
        status.loading = false;
        assert!(Automatic.can_download(&status));
        status.failed = true;
        assert!(Automatic.can_download(&status));
        assert!(!Project.can_download(&status));
        status.changed = true;
        assert!(!Automatic.can_download(&status));
        assert!(!Local.can_download(&status));
    }

    #[test]
    fn changing_sources_rejects_pending_work_and_bounds_failed_projects() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut state = Hosting::default();
        state.pending = Some(cancel.clone());
        state.reset();
        assert!(cancel.load(Ordering::Acquire));
        assert!(state.pending.is_none() && !state.checked);
        for n in 0..80 {
            state.remember(n.to_string(), None);
        }
        assert_eq!(state.recent.len(), 12);
        assert_eq!(state.recent[0].key, "79");
        assert!(state.recent[0].fresh());
        state.recent[0].loaded -= Duration::from_secs(121);
        assert!(!state.recent[0].fresh());
        state.remember("79".into(), None);
        assert_eq!(state.recent.len(), 12);
    }
}
