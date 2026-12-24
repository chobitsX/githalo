//! Shared portraits for visible history rows and details. No filesystem or
//! network work on the paint path, including the first lookup for an address.
use super::*;
use crate::ui::overlay::menu_item;
use githalo::avatars::{self, Author, Picture};
use gpui::{Entity, Image, ImageFormat, PathPromptOptions, StyledImage, img};
use std::time::{Duration, Instant};

/// Limit simultaneous reads and queued authors during rapid scrolling.
const WORKERS: usize = 2;
// Leave only a short backlog when scrolling past authors on a slow connection.
const QUEUED: usize = 8;
/// Includes misses, so offline redraws never create a retry loop.
const CAPACITY: usize = 256;
const RETRY: Duration = Duration::from_secs(600);

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone)]
struct Job {
    author: Author,
    cancel: Arc<AtomicBool>,
    refresh: bool,
}

impl Job {
    fn stop(&self) {
        self.cancel.store(true, Ordering::Release);
    }
}

// Only the UI thread owns the queue. Worker wakeups carry no identity,
// so a full backlog never prevents newer visible authors from replacing it.
#[derive(Default)]
struct Requests {
    queued: VecDeque<Job>,
    running: HashMap<Author, Job>,
    visible: HashSet<Author>,
}

impl Requests {
    fn enqueue(&mut self, author: &Author, refresh: bool, priority: bool) -> bool {
        if !refresh {
            self.visible.insert(author.clone());
        }
        if let Some(job) = self.running.get(author) {
            if !refresh || job.refresh {
                return false;
            }
            self.discard(author);
        }
        if let Some(i) = self.queued.iter().position(|j| &j.author == author) {
            if !refresh && !priority {
                return false;
            }
            let mut job = self.queued.remove(i).unwrap();
            job.refresh |= refresh;
            self.queued.push_front(job);
            return true;
        }
        if self.queued.len() == QUEUED {
            let stale = self
                .queued
                .iter()
                .rposition(|j| !j.refresh && !self.visible.contains(&j.author));
            let index = stale.or_else(|| {
                (priority || refresh)
                    .then(|| self.queued.iter().rposition(|j| !j.refresh))
                    .flatten()
            });
            let Some(index) = index else {
                return false;
            };
            self.queued.remove(index);
        }
        let job = Job {
            author: author.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            refresh,
        };
        if priority || refresh {
            self.queued.push_front(job);
        } else {
            self.queued.push_back(job);
        }
        true
    }

    fn take(&mut self) -> Option<Job> {
        while let Some(job) = self.queued.pop_front() {
            if job.refresh || self.visible.contains(&job.author) {
                self.running.insert(job.author.clone(), job.clone());
                return Some(job);
            }
        }
        None
    }

    fn current(&self, job: &Job) -> bool {
        self.running
            .get(&job.author)
            .is_some_and(|request| Arc::ptr_eq(&request.cancel, &job.cancel))
            && !job.cancel.load(Ordering::Acquire)
    }

    fn discard(&mut self, author: &Author) {
        self.queued.retain(|j| &j.author != author);
        if let Some(job) = self.running.remove(author) {
            job.stop();
        }
    }

    fn reset(&mut self) {
        self.queued.clear();
        self.visible.clear();
        for job in self.running.drain().map(|(_, v)| v) {
            job.stop();
        }
    }
}

impl Drop for Requests {
    fn drop(&mut self) {
        self.reset();
    }
}

struct Entry {
    loaded: Instant,
    image: Option<Arc<Image>>,
    local: bool,
}

pub(in crate::ui) struct Portraits {
    wake: async_channel::Sender<()>,
    requests: RefCell<Requests>,
    entries: HashMap<Author, Entry>,
    editing: HashSet<Author>,
    online: bool,
    owner: Option<WorktreeId>,
    last_scroll: Pixels,
    quiet_after: Instant,
    notify_pending: bool,
    pub(super) clearing: bool,
}

impl Portraits {
    pub(in crate::ui) fn new(cx: &mut Context<DesktopView>) -> Self {
        let (wake, rx) = async_channel::bounded::<()>(WORKERS);
        for _ in 0..WORKERS {
            let rx = rx.clone();
            cx.spawn(async move |weak, cx| {
                while rx.recv().await.is_ok() {
                    let Ok(Some((job, online, delay))) = weak.update(cx, |view, _| {
                        let state = &mut view.portraits;
                        let pending = state.requests.get_mut();
                        let job = pending.take()?;
                        if !pending.queued.is_empty() {
                            let _ = state.wake.try_send(());
                        }
                        let delay = state.quiet_after.saturating_duration_since(Instant::now());
                        Some((job, state.online, delay))
                    }) else {
                        continue;
                    };
                    // Wait only while the log is moving. Recheck visibility
                    // before a network request can leave the machine.
                    if online && !job.refresh && !delay.is_zero() {
                        cx.background_executor().timer(delay).await;
                    }
                    let Ok(true) = weak.update(cx, |view, _| {
                        let req = view.portraits.requests.get_mut();
                        if !req.current(&job) {
                            return false;
                        }
                        if !job.refresh && !req.visible.contains(&job.author) {
                            req.discard(&job.author);
                            return false;
                        }
                        true
                    }) else {
                        continue;
                    };
                    let task = job.clone();
                    let result = cx
                        .background_spawn(async move {
                            task.author.files().load(online, task.refresh, &task.cancel)
                        })
                        .await;
                    let _ = weak.update(cx, |view, cx| {
                        let state = &mut view.portraits;
                        if !state.requests.get_mut().current(&job) {
                            return;
                        }
                        state.requests.get_mut().running.remove(&job.author);
                        match result {
                            Ok(None) if job.refresh => {
                                view.notice = Some(tr!(LOG_AVATAR_FETCH_FAILED).into())
                            }
                            Ok(picture) => state.store(job.author, picture, cx),
                            Err(_) => {
                                state.store(job.author.clone(), None, cx);
                                if let Some(entry) = state.entries.get_mut(&job.author) {
                                    entry.local = true;
                                }
                                if job.refresh {
                                    view.notice = Some(tr!(LOG_AVATAR_LOCAL_FAILED).into());
                                }
                            }
                        }
                        if !state.notify_pending {
                            state.notify_pending = true;
                            cx.spawn(async move |weak, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(16))
                                    .await;
                                let _ = weak.update(cx, |view, cx| {
                                    view.portraits.notify_pending = false;
                                    cx.notify();
                                });
                            })
                            .detach();
                        }
                    });
                }
            })
            .detach();
        }
        Self {
            wake,
            requests: RefCell::default(),
            entries: HashMap::new(),
            editing: HashSet::new(),
            online: false,
            owner: None,
            last_scroll: px(0.),
            quiet_after: Instant::now(),
            notify_pending: false,
            clearing: false,
        }
    }

    pub(in crate::ui) fn begin_frame(
        &mut self,
        owner: Option<WorktreeId>,
        online: bool,
        offset: Pixels,
        cx: &mut App,
    ) {
        let online = online && owner.is_some() && !self.clearing;
        if self.online != online {
            self.invalidate(cx);
            self.online = online;
        } else if self.owner != owner {
            self.requests.get_mut().reset();
        }
        self.owner = owner;
        self.requests.get_mut().visible.clear();
        if self.last_scroll != offset {
            self.last_scroll = offset;
            self.quiet_after = Instant::now() + Duration::from_millis(100);
        }
    }

    pub(super) fn invalidate(&mut self, cx: &mut App) {
        self.requests.get_mut().reset();
        self.entries.retain(|_, e| {
            if e.local {
                return true;
            }
            if let Some(image) = e.image.take() {
                image.remove_asset(cx);
            }
            false
        });
    }

    fn request(&self, author: &Author, refresh: bool, priority: bool) {
        if self
            .requests
            .borrow_mut()
            .enqueue(author, refresh, priority)
        {
            let _ = self.wake.try_send(());
        }
    }

    fn discard(&mut self, author: &Author, cx: &mut App) {
        self.requests.get_mut().discard(author);
        if let Some(image) = self.entries.remove(author).and_then(|e| e.image) {
            image.remove_asset(cx);
        }
    }

    /// Cache both successful reads and misses, bounding the GPUI asset cache too.
    fn store(&mut self, author: Author, result: Option<Picture>, cx: &mut App) {
        self.discard(&author, cx);
        if self.entries.len() >= CAPACITY
            && let Some((oldest, _)) = self.entries.iter().min_by_key(|(_, e)| e.loaded)
        {
            self.discard(&oldest.clone(), cx);
        }
        let local = result.as_ref().is_some_and(|p| p.local);
        let image = result.map(|p| Arc::new(Image::from_bytes(ImageFormat::Png, p.png)));
        self.entries.insert(
            author,
            Entry {
                loaded: Instant::now(),
                image,
                local,
            },
        );
    }

    /// Return a fixed-size picture or initials while disk, network or decoding is pending.
    fn render(&self, author: &Author, name: &str, size: f32, priority: bool) -> Div {
        if let Some(entry) = self.entries.get(author) {
            if let Some(image) = &entry.image {
                if self.online
                    && !entry.local
                    && entry.loaded.elapsed() >= avatars::REFRESH
                    && !self.editing.contains(author)
                {
                    self.request(author, false, priority);
                }
                let name = name.to_owned();
                let fallback = move || initials_avatar(&name, size).into_any_element();
                return div().size(px(size)).flex_shrink_0().child(
                    img(image.clone())
                        .size_full()
                        .rounded(px(size / 2.))
                        .with_loading(fallback.clone())
                        .with_fallback(fallback),
                );
            }
            if entry.loaded.elapsed() < RETRY {
                return initials_avatar(name, size);
            }
        }
        if !self.editing.contains(author) {
            self.request(author, false, priority);
        }
        initials_avatar(name, size)
    }

    /// In lists, keep primary clicks for selection. Capture the actual author
    /// on secondary clicks so subsequent changes of selection are irrelevant.
    pub(super) fn picture(
        &self,
        commit: &Commit,
        size: f32,
        entity: &Entity<DesktopView>,
        window: &Window,
    ) -> Div {
        let Some(author) = Author::new(&commit.author_email) else {
            return initials_avatar(&commit.author, size);
        };
        self.render(&author, &commit.author, size, false)
            .on_mouse_down(
                MouseButton::Right,
                window.listener_for(entity, move |view, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    view.open_menu(MenuKind::AuthorAvatar(author.clone()), e.position, w, cx);
                }),
            )
    }
}

/// File assignments and removals are independent of the global network switch.
enum Change {
    Choose(PathBuf),
    Remove,
    Refresh,
}

impl DesktopView {
    pub(super) fn portrait_button(&self, commit: &Commit, cx: &mut Context<Self>) -> AnyElement {
        let Some(author) = Author::new(&commit.author_email) else {
            return initials_avatar(&commit.author, 18.).into_any_element();
        };
        let picture = self.portraits.render(&author, &commit.author, 18., true);
        // Keep the previous details visible during a short read, but block edits
        // until the displayed author belongs to the current selection.
        if self.history_details.holding {
            return picture.into_any_element();
        }
        let right = author.clone();
        picture
            .id("commit-author-picture")
            .role(Role::Button)
            .tab_index(0)
            .aria_label(tr!(LOG_AVATAR_TITLE))
            .cursor_pointer()
            .tooltip(tooltip(tr!(LOG_AVATAR_TITLE).into()))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    view.open_menu(MenuKind::AuthorAvatar(right.clone()), e.position, w, cx);
                }),
            )
            .on_click(cx.listener(move |view, e: &gpui::ClickEvent, w, cx| {
                cx.stop_propagation();
                view.open_menu(MenuKind::AuthorAvatar(author.clone()), e.position(), w, cx);
            }))
            .into_any_element()
    }

    /// Offer only actions available for the picture that was clicked.
    pub(in crate::ui) fn avatar_menu(
        &self,
        author: &Author,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let entry = self.portraits.entries.get(author);
        let key = author.clone();
        let mut items = vec![menu_item(
            "avatar-pick",
            tr!(LOG_AVATAR_CHOOSE),
            entry.and_then(|e| {
                if e.local && e.image.is_none() {
                    Some(tr!(LOG_AVATAR_BROKEN).to_owned())
                } else if e.local {
                    Some(tr!(LOG_AVATAR_LOCAL).to_owned())
                } else if e.image.is_some() {
                    Some(tr!(LOG_AVATAR_WEB).to_owned())
                } else {
                    None
                }
            }),
            cx,
            move |view, _, w, cx| {
                let author = key.clone();
                view.begin_path_prompt(w, cx, move |view, cx| view.picture_file(author, None, cx));
            },
        )];
        let local = entry.is_some_and(|e| e.local);
        if local || self.portraits.online {
            let key = author.clone();
            let label = if local {
                tr!(LOG_AVATAR_REMOVE)
            } else {
                tr!(LOG_AVATAR_REFRESH)
            };
            items.push(menu_item(
                "avatar-reset",
                label,
                None,
                cx,
                move |view, _, w, cx| {
                    view.close_overlay(w, cx);
                    view.change_picture(
                        key.clone(),
                        if local {
                            Change::Remove
                        } else {
                            Change::Refresh
                        },
                        cx,
                    );
                },
            ));
        }
        if let Some(image) = entry.and_then(|e| e.image.clone()) {
            let key = author.clone();
            items.push(menu_item(
                "avatar-save",
                tr!(LOG_AVATAR_SAVE),
                None,
                cx,
                move |view, _, w, cx| {
                    let author = key.clone();
                    let image = image.clone();
                    view.begin_path_prompt(w, cx, move |view, cx| {
                        view.picture_file(author, Some(image), cx)
                    });
                },
            ));
        }
        items
    }

    /// The save dialog captures the displayed PNG. Import targets the original
    /// author even if selection changes before the native picker returns.
    fn picture_file(&mut self, author: Author, export: Option<Arc<Image>>, cx: &mut Context<Self>) {
        cx.spawn(async move |weak, cx| {
            let path = if export.is_some() {
                let directory = cx
                    .background_spawn(async {
                        dirs::picture_dir()
                            .or_else(dirs::home_dir)
                            .unwrap_or_default()
                    })
                    .await;
                cx.update(|app| app.prompt_for_new_path(&directory, Some("avatar.png")))
                    .await
                    .ok()
                    .and_then(Result::ok)
            } else {
                cx.update(|app| {
                    app.prompt_for_paths(PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some(tr!(LOG_AVATAR_CHOOSE).into()),
                    })
                })
                .await
                .ok()
                .and_then(Result::ok)
                .map(|paths| paths.and_then(|v| v.into_iter().next()))
            };
            let _ = weak.update(cx, |view, cx| {
                view.path_prompt_open = false;
                view.suppress_activation_reload(Duration::from_millis(1500));
                if path.is_none() {
                    view.notice = Some(tr!(LOG_AVATAR_DIALOG_FAILED).into());
                    cx.notify();
                }
            });
            let Some(Some(path)) = path else { return };
            if let Some(image) = export {
                if cx
                    .background_spawn(async move { avatars::save(&path, &image.bytes) })
                    .await
                    .is_err()
                {
                    let _ = weak.update(cx, |view, cx| {
                        view.notice = Some(tr!(LOG_AVATAR_SAVE_FAILED).into());
                        cx.notify();
                    });
                }
            } else {
                let _ = weak.update(cx, |view, cx| {
                    view.change_picture(author, Change::Choose(path), cx)
                });
            }
        })
        .detach();
    }

    /// A local change supersedes older reads of the same author. Do not serialize
    /// unrelated authors or issue a second download while a lookup is pending.
    fn change_picture(&mut self, author: Author, change: Change, cx: &mut Context<Self>) {
        let remove = matches!(change, Change::Remove);
        let state = &mut self.portraits;
        if matches!(change, Change::Refresh) {
            if state.online && !state.editing.contains(&author) {
                state.request(&author, true, true);
            }
            return;
        }
        if !state.editing.insert(author.clone()) {
            return;
        }
        state.requests.get_mut().discard(&author);
        let key = author.clone();
        let task = cx.background_spawn(async move {
            let files = key.files();
            match change {
                Change::Choose(path) => files.set_local(&path).map(Some),
                Change::Remove => files.remove_local().map(|_| None),
                Change::Refresh => unreachable!(),
            }
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |view, cx| {
                let state = &mut view.portraits;
                state.editing.remove(&author);
                match result {
                    Ok(Some(picture)) => state.store(author, Some(picture), cx),
                    Ok(None) => state.discard(&author, cx),
                    Err(_) => {
                        view.notice = Some(
                            if remove {
                                tr!(LOG_AVATAR_REMOVE_FAILED)
                            } else {
                                tr!(LOG_AVATAR_LOCAL_FAILED)
                            }
                            .into(),
                        )
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn disable_and_clear_avatars(&mut self, cx: &mut Context<Self>) {
        if self.portraits.clearing {
            return;
        }
        self.portraits.clearing = true;
        self.history_display.online_avatars = false;
        self.portraits.invalidate(cx);
        self.save_preferences();
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_spawn(async { avatars::clear_downloads() })
                .await;
            let _ = weak.update(cx, |view, cx| {
                view.portraits.clearing = false;
                view.notice = Some(
                    if result.is_ok() {
                        tr!(LOG_AVATAR_CLEARED)
                    } else {
                        tr!(LOG_AVATAR_CLEAR_FAILED)
                    }
                    .into(),
                );
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn author(i: usize) -> Author {
        Author::new(&format!("user{i}@example.invalid")).unwrap()
    }

    #[test]
    fn repeated_rows_share_a_read_and_old_jobs_cannot_publish() {
        let mut requests = Requests::default();
        let a = author(1);
        for _ in 0..200 {
            requests.enqueue(&a, false, false);
        }
        assert_eq!(requests.queued.len(), 1);
        let old = requests.take().unwrap();
        assert!(requests.current(&old));
        requests.reset();
        assert!(old.cancel.load(Ordering::Acquire));
        requests.enqueue(&a, false, false);
        let new = requests.take().unwrap();
        assert!(!requests.current(&old));
        assert!(requests.current(&new));
        requests.discard(&a);
        assert!(!requests.current(&new));
    }

    #[test]
    fn latest_viewport_displaces_only_unsent_automatic_lookups() {
        let mut r = Requests::default();
        r.enqueue(&author(1000), true, true);
        for i in 0..20 {
            r.enqueue(&author(i), false, false);
        }
        assert_eq!(r.queued.len(), QUEUED);
        r.visible.clear();
        for i in 40..60 {
            r.enqueue(&author(i), false, false);
        }
        assert_eq!(r.queued.len(), QUEUED);
        assert!(r.take().unwrap().refresh);
        for _ in 1..QUEUED {
            let job = r.take().unwrap();
            assert!(r.visible.contains(&job.author));
        }
        assert!(r.take().is_none());
    }

    #[test]
    fn manual_refresh_replaces_a_running_lookup_and_is_itself_cancellable() {
        let mut r = Requests::default();
        let a = author(1);
        r.enqueue(&a, false, false);
        let old = r.take().unwrap();
        r.enqueue(&a, true, true);
        let refresh = r.take().unwrap();
        assert!(old.cancel.load(Ordering::Acquire));
        assert!(refresh.refresh && r.current(&refresh));
        r.reset();
        assert!(refresh.cancel.load(Ordering::Acquire));
    }
}
