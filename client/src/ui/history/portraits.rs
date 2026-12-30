//! Shared portraits for visible history rows and details. No filesystem or
//! network work on the paint path, including the first lookup for an address.
use super::hosted::Access;
use super::*;
use crate::ui::overlay::{HistoryPanel, Overlay, menu_item, menu_rule};
use githalo::avatars::{self, Author, Picture};
use gpui::{Entity, PathPromptOptions, RenderImage, img};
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
    /// A visible row missed a place in the bounded queue this frame.
    needs_refill: bool,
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
            self.needs_refill |= stale.is_none();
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

    /// A timer can expire in the middle of a longer scroll. Recheck both
    /// eligibility and the latest deadline before starting the worker.
    fn delay(
        &mut self,
        job: &Job,
        online: bool,
        quiet_after: Instant,
        now: Instant,
    ) -> Option<Duration> {
        if !self.current(job) {
            return None;
        }
        if !job.refresh && !self.visible.contains(&job.author) {
            self.discard(&job.author);
            return None;
        }
        Some(if online && !job.refresh {
            quiet_after.saturating_duration_since(now)
        } else {
            Duration::ZERO
        })
    }

    fn discard(&mut self, author: &Author) {
        self.queued.retain(|j| &j.author != author);
        if let Some(job) = self.running.remove(author) {
            job.stop();
        }
    }

    fn begin_frame(&mut self) {
        self.visible.clear();
        self.needs_refill = false;
    }

    fn reset(&mut self) {
        self.queued.clear();
        self.begin_frame();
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

struct Portrait {
    texture: Arc<RenderImage>,
    bytes: Vec<u8>,
}

impl Portrait {
    fn release(&self, cx: &mut App) {
        let texture = self.texture.clone();
        // During render the current window is borrowed out of App.
        cx.defer(move |cx| cx.drop_image(texture, None));
    }
}

struct Entry {
    loaded: Instant,
    image: Option<Arc<Portrait>>,
    local: bool,
}

pub(in crate::ui) struct Portraits {
    wake: async_channel::Sender<()>,
    requests: RefCell<Requests>,
    entries: HashMap<Author, Entry>,
    editing: HashSet<Author>,
    pub(super) hosted: super::hosted::Hosting,
    online: bool,
    owner: Option<WorktreeId>,
    last_scroll: Pixels,
    quiet_after: Instant,
    notify_pending: bool,
    paused: bool,
    pub(super) clearing: bool,
}

impl Portraits {
    pub(in crate::ui) fn changing_local_pictures(&self) -> bool {
        !self.editing.is_empty()
    }

    pub(in crate::ui) fn new(cx: &mut Context<DesktopView>) -> Self {
        let (wake, rx) = async_channel::bounded::<()>(WORKERS);
        for _ in 0..WORKERS {
            let rx = rx.clone();
            cx.spawn(async move |weak, cx| {
                'requests: while rx.recv().await.is_ok() {
                    let Ok(Some((job, online, directory, allow_email, mut delay))) =
                        weak.update(cx, |view, _| {
                            let allow_email = view.avatar_access() == Access::Automatic;
                            let state = &mut view.portraits;
                            let pending = state.requests.get_mut();
                            let job = pending.take()?;
                            if !pending.queued.is_empty() {
                                let _ = state.wake.try_send(());
                            }
                            let delay = pending.delay(
                                &job,
                                state.online,
                                state.quiet_after,
                                Instant::now(),
                            )?;
                            Some((
                                job,
                                state.online,
                                state.hosted.directory(),
                                allow_email,
                                delay,
                            ))
                        })
                    else {
                        continue;
                    };
                    while !delay.is_zero() {
                        cx.background_executor().timer(delay).await;
                        let Ok(Some(remaining)) = weak.update(cx, |view, _| {
                            let state = &mut view.portraits;
                            state.requests.get_mut().delay(
                                &job,
                                online,
                                state.quiet_after,
                                Instant::now(),
                            )
                        }) else {
                            continue 'requests;
                        };
                        delay = remaining;
                    }
                    let task = job.clone();
                    let result = cx
                        .background_spawn(async move {
                            let files = match directory {
                                Some(index) => index.files_for(&task.author, allow_email),
                                None => task.author.files(),
                            };
                            files.load(online, task.refresh, &task.cancel)
                        })
                        .await;
                    let _ = weak.update(cx, |view, cx| {
                        let state = &mut view.portraits;
                        if !state.requests.get_mut().current(&job) {
                            return;
                        }
                        state.requests.get_mut().running.remove(&job.author);
                        // Most authors have no local override. A negative
                        // read leaves initials unchanged, so normally it
                        // should not invalidate the entire desktop.
                        let repaint = job.refresh
                            || matches!(result, Ok(Some(_)))
                            || state.requests.get_mut().needs_refill
                            || state
                                .entries
                                .get(&job.author)
                                .is_some_and(|e| e.image.is_some())
                            || matches!(
                                view.overlay,
                                Some(
                                    Overlay::AvatarPicker { .. }
                                        | Overlay::Menu {
                                            kind: MenuKind::AuthorAvatar(_),
                                            ..
                                        }
                                )
                            );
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
                        if repaint && !state.notify_pending {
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
            hosted: Default::default(),
            online: false,
            owner: None,
            last_scroll: px(0.),
            quiet_after: Instant::now(),
            notify_pending: false,
            paused: true,
            clearing: false,
        }
    }

    pub(in crate::ui) fn pause(&mut self) {
        self.paused = true;
        self.hosted.pause();
        self.requests.get_mut().reset();
    }

    pub(in crate::ui) fn begin_frame(
        &mut self,
        owner: Option<WorktreeId>,
        online: bool,
        visible: bool,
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
        self.paused = !visible;
        self.requests.get_mut().begin_frame();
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
                image.release(cx);
            }
            false
        });
    }

    fn request(&self, author: &Author, refresh: bool, priority: bool) {
        if self.paused {
            return;
        }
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
            image.release(cx);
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
        let image = result.map(|p| {
            Arc::new(Portrait {
                texture: Arc::new(RenderImage::new(vec![image::Frame::new(p.bgra)])),
                bytes: p.png,
            })
        });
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
                return div().size(px(size)).flex_shrink_0().child(
                    img(image.texture.clone())
                        .size_full()
                        .rounded(px(size / 2.)),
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
    Copy(Arc<Portrait>),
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
        let status = if entry.is_some_and(|e| e.local && e.image.is_none()) {
            tr!(LOG_AVATAR_BROKEN).to_string()
        } else if let Some(picture) = entry.filter(|e| e.image.is_some()) {
            let source = if picture.local {
                tr!(LOG_AVATAR_LOCAL)
            } else if let Some(dir) = self
                .portraits
                .hosted
                .directory()
                .filter(|d| d.contains(author))
            {
                super::columns::service_label(dir.service())
            } else if author.github_address() {
                tr!(LOG_AVATAR_GITHUB)
            } else {
                tr!(LOG_AVATAR_GRAVATAR)
            };
            tr_format!(LogAvatarPictureSource, source)
        } else if self.portraits.hosted.loading {
            tr!(LOG_AVATAR_PENDING).to_string()
        } else if self.portraits.hosted.changed {
            tr!(LOG_AVATAR_PROJECT_CHANGED).to_string()
        } else if self.portraits.hosted.failed && !self.portraits.online {
            tr!(LOG_AVATAR_NO_PICTURE).to_string()
        } else if !self.portraits.online {
            tr!(LOG_AVATAR_INITIALS).to_string()
        } else if entry.is_none() {
            tr!(LOG_AVATAR_PENDING).to_string()
        } else {
            tr!(LOG_AVATAR_NO_PICTURE).to_string()
        };
        let mut items = vec![
            menu_item(
                "avatar-settings",
                tr!(LOG_AVATAR_SETTINGS),
                Some(status),
                cx,
                |view, _, w, cx| {
                    let at = view.avatar_anchor(w);
                    view.close_overlay(w, cx);
                    view.open_history_panel(at, HistoryPanel::AvatarsFromAuthor, w, cx);
                },
            ),
            menu_rule(),
            menu_item(
                "avatar-pick",
                tr!(LOG_AVATAR_CHOOSE),
                None,
                cx,
                move |view, _, w, cx| {
                    let author = key.clone();
                    view.begin_path_prompt(w, cx, move |view, cx| {
                        view.picture_file(author, None, cx)
                    });
                },
            ),
        ];
        if let Some(dir) = self.portraits.hosted.directory()
            && !dir.is_empty()
            && !dir.contains(author)
            && entry.is_none_or(|e| e.image.is_none())
        {
            let author = author.clone();
            items.push(menu_item(
                "avatar-from-project",
                tr!(LOG_AVATAR_REUSE),
                None,
                cx,
                move |view, _, w, cx| {
                    if !view
                        .portraits
                        .hosted
                        .directory()
                        .is_some_and(|d| Arc::ptr_eq(&dir, &d))
                    {
                        return;
                    }
                    let anchor = view.avatar_anchor(w);
                    view.close_overlay(w, cx);
                    view.remember_focus(w, cx);
                    view.overlay = Some(Overlay::AvatarPicker {
                        anchor,
                        author: author.clone(),
                        directory: dir.clone(),
                        selected: None,
                    });
                    view.overlay_focus.focus(w, cx);
                    cx.notify();
                },
            ));
        }
        let local = entry.is_some_and(|e| e.local);
        if local
            || (self.portraits.online
                && (self.avatar_access() == Access::Automatic
                    || self
                        .portraits
                        .hosted
                        .directory()
                        .is_none_or(|d| d.contains(author))))
        {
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

    fn avatar_anchor(&self, window: &Window) -> Point<Pixels> {
        let right = window.viewport_size().width - px(8.);
        match &self.overlay {
            Some(Overlay::Menu { anchor, .. }) => point((anchor.x + px(238.)).min(right), anchor.y),
            _ => point(right, window.rem_size() * 8.),
        }
    }

    /// Only show accounts explicitly linked by this project. Picking a
    /// thumbnail never merges identities or changes Git configuration.
    pub(in crate::ui) fn avatar_picker(
        &self,
        anchor: Point<Pixels>,
        author: &Author,
        dir: &Arc<avatars::hosting::Directory>,
        selected: Option<usize>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme();
        let directory = dir.clone();
        let count = dir.accounts().len();
        let rows = uniform_list(
            "project-avatar-list",
            count,
            cx.processor(move |view, range: Range<usize>, _, cx| {
                if !view
                    .portraits
                    .hosted
                    .directory()
                    .is_some_and(|d| Arc::ptr_eq(&d, &directory))
                {
                    return Vec::new();
                }
                range
                    .map(|index| {
                        let (name, key) = &directory.accounts()[index];
                        let selected = selected == Some(index);
                        let entry = view.portraits.entries.get(key);
                        let enabled = entry.is_some_and(|e| e.image.is_some());
                        div()
                            .id(("project-avatar", index))
                            .role(Role::RadioButton)
                            .aria_label(name.clone())
                            .aria_selected(selected)
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .px(px(10.))
                            .h(rems(2.18))
                            .rounded(px(5.))
                            .when(selected, |r| {
                                r.bg(rgb(t.brand_bg)).text_color(rgb(t.brand_text))
                            })
                            .child(view.portraits.render(key, name, 23., true))
                            .child(elide(name.clone()).flex_1().text_size(rems(0.8)))
                            .when(selected, |r| r.child(icon(Icon::Check, t.brand_text)))
                            .when(!enabled, |r| {
                                r.text_color(rgb(t.subtle)).child(
                                    elide(if entry.is_none() {
                                        tr!(COMMON_LOADING_ACTION)
                                    } else {
                                        tr!(LOG_AVATAR_UNAVAILABLE)
                                    })
                                    .text_size(rems(0.67)),
                                )
                            })
                            .when(enabled, |r| {
                                r.tab_index(0)
                                    .cursor_pointer()
                                    .hover(|r| r.bg(rgb(t.hover)))
                                    .focus_visible(|r| r.bg(rgb(t.active)))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(Overlay::AvatarPicker { selected, .. }) =
                                            &mut view.overlay
                                        {
                                            *selected = Some(index);
                                            cx.notify();
                                        }
                                    }))
                            })
                    })
                    .collect()
            }),
        )
        .h(rems(2.18 * count.min(6) as f32))
        .flex_shrink_0();
        let image = selected
            .and_then(|idx| dir.accounts().get(idx))
            .and_then(|(_, key)| self.portraits.entries.get(key)?.image.clone());
        let target = author.clone();
        let source = dir.clone();
        let save = command_button(
            "copy-project-avatar",
            tr!(LOG_AVATAR_ASSIGN),
            true,
            image.is_some(),
        )
        .when_some(image, |b, img| {
            b.on_click(cx.listener(move |view, _, w, cx| {
                if !view
                    .portraits
                    .hosted
                    .directory()
                    .is_some_and(|d| Arc::ptr_eq(&d, &source))
                {
                    return;
                }
                view.close_overlay(w, cx);
                view.change_picture(target.clone(), Change::Copy(img.clone()), cx);
            }))
        });
        let panel = div()
            .id("avatar-picker")
            .occlude()
            .track_focus(&self.overlay_focus)
            .tab_group()
            .w((window.rem_size() * 19.).min(window.viewport_size().width - px(16.)))
            .max_h(window.viewport_size().height - px(16.))
            .overflow_y_scroll()
            .p(px(8.))
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(t.border_strong))
            .shadow(crate::ui::overlay::popup_shadow())
            .bg(rgb(t.popup))
            .text_color(rgb(t.text))
            .child(
                div()
                    .px(px(8.))
                    .pt(px(5.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(rems(0.83))
                    .child(tr!(LOG_AVATAR_PICKER)),
            )
            .child(
                elide(author.address().to_owned())
                    .id("avatar-picker-address")
                    .text_ellipsis_middle()
                    .tooltip(tooltip(author.address().to_owned()))
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(rems(0.77))
                    .text_color(rgb(t.brand_text)),
            )
            .child(
                div()
                    .px(px(8.))
                    .pb(px(9.))
                    .line_height(rems(1.04))
                    .text_size(rems(0.71))
                    .text_color(rgb(t.muted))
                    .child(tr!(LOG_AVATAR_ASSIGN_SCOPE)),
            )
            .child(rows)
            .child(
                div()
                    .mt(px(6.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(rgb(t.border))
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-avatar-picker", tr!(COMMON_CANCEL), false)
                            .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                    )
                    .child(save),
            );
        gpui::anchored()
            .anchor(gpui::Anchor::TopRight)
            .position(anchor)
            .snap_to_window_with_margin(px(8.))
            .child(panel)
            .into_any_element()
    }

    /// The save dialog captures the displayed PNG. Import targets the original
    /// author even if selection changes before the native picker returns.
    fn picture_file(
        &mut self,
        author: Author,
        export: Option<Arc<Portrait>>,
        cx: &mut Context<Self>,
    ) {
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
                Change::Copy(image) => files.set_local_bytes(&image.bytes).map(Some),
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
        self.avatar_projects.clear();
        self.automatic_avatar_repos.clear();
        self.automatic_avatar_default = false;
        self.portraits.hosted = Default::default();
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
    fn continuous_scroll_extends_the_deadline_and_skips_stale_authors() {
        let mut queue = Requests::default();
        let now = Instant::now();
        let wait = Duration::from_millis(100);
        queue.enqueue(&author(1), false, false);
        let job = queue.take().unwrap();
        assert_eq!(queue.delay(&job, true, now + wait, now), Some(wait));
        assert_eq!(
            queue.delay(&job, true, now + wait + wait, now + wait),
            Some(wait)
        );
        assert_eq!(
            queue.delay(&job, true, now + wait, now + wait),
            Some(Duration::ZERO)
        );
        assert_eq!(
            queue.delay(&job, false, now + wait, now),
            Some(Duration::ZERO)
        );
        queue.begin_frame();
        assert!(queue.delay(&job, true, now + wait, now).is_none());
        assert!(job.cancel.load(Ordering::Acquire));
        queue.enqueue(&author(2), true, true);
        let refresh = queue.take().unwrap();
        assert_eq!(
            queue.delay(&refresh, true, now + wait, now),
            Some(Duration::ZERO)
        );
        queue.reset();
        assert!(queue.delay(&refresh, true, now + wait, now).is_none());
    }

    #[test]
    fn misses_need_a_repaint_only_to_admit_waiting_visible_rows() {
        let mut r = Requests::default();
        for i in 0..QUEUED {
            assert!(r.enqueue(&author(i), false, false));
        }
        assert!(!r.needs_refill);
        assert!(!r.enqueue(&author(QUEUED), false, false));
        assert!(r.needs_refill);
        r.begin_frame();
        assert!(r.enqueue(&author(QUEUED), false, false));
        assert!(!r.needs_refill);
        let job = r.take().unwrap();
        r.reset();
        assert!(job.cancel.load(Ordering::Acquire));
        assert!(r.take().is_none());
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
