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

/// Pair each queued address with a serial so a late download cannot replace a
/// local choice or repopulate the display after online pictures are disabled.
#[derive(Default)]
struct Requests {
    next: u64,
    pending: HashMap<Author, u64>,
}

impl Requests {
    fn enqueue(&mut self, author: &Author, queue: &async_channel::Sender<(Author, u64)>) {
        if !self.pending.contains_key(author) && queue.try_send((author.clone(), self.next)).is_ok()
        {
            self.pending.insert(author.clone(), self.next);
            self.next = self.next.wrapping_add(1);
        }
    }

    fn current(&self, author: &Author, ticket: u64) -> bool {
        self.pending.get(author) == Some(&ticket)
    }
}

struct Entry {
    loaded: Instant,
    image: Option<Arc<Image>>,
    local: bool,
}

pub(in crate::ui) struct Portraits {
    queue: async_channel::Sender<(Author, u64)>,
    requests: RefCell<Requests>,
    entries: HashMap<Author, Entry>,
    editing: HashSet<Author>,
}

impl Portraits {
    /// Schedule bounded background reads for this window. Recheck consent
    /// when a worker starts, including for requests queued before a toggle.
    pub(in crate::ui) fn new(cx: &mut Context<DesktopView>) -> Self {
        let (queue, rx) = async_channel::bounded::<(Author, u64)>(QUEUED);
        for _ in 0..WORKERS {
            let rx = rx.clone();
            cx.spawn(async move |weak, cx| {
                while let Ok((author, ticket)) = rx.recv().await {
                    let Ok(Some(online)) = weak.update(cx, |view, cx| {
                        if !view.portraits.requests.get_mut().current(&author, ticket) {
                            // A full queue may now have room for newly visible authors.
                            cx.notify();
                            return None;
                        }
                        Some(view.history_display.online_avatars)
                    }) else {
                        continue;
                    };
                    let key = author.clone();
                    let result = cx
                        .background_spawn(async move { key.files().load(online, false) })
                        .await;
                    let _ = weak.update(cx, |view, cx| {
                        if view.portraits.requests.get_mut().current(&author, ticket) {
                            view.portraits.store(author, result, cx);
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
        Self {
            queue,
            requests: RefCell::default(),
            entries: HashMap::new(),
            editing: HashSet::new(),
        }
    }

    /// Retire outstanding reads and release decoded images when consent changes.
    pub(super) fn invalidate(&mut self, cx: &mut App) {
        self.requests.get_mut().pending.clear();
        for image in self.entries.drain().filter_map(|(_, e)| e.image) {
            image.remove_asset(cx);
        }
    }

    fn discard(&mut self, author: &Author, cx: &mut App) {
        self.requests.get_mut().pending.remove(author);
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
    fn render(&self, author: &Author, name: &str, size: f32) -> Div {
        if let Some(entry) = self.entries.get(author) {
            if let Some(image) = &entry.image {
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
            self.requests.borrow_mut().enqueue(author, &self.queue);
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
        self.render(&author, &commit.author, size).on_mouse_down(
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
        let picture = self.portraits.render(&author, &commit.author, 18.);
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
            None,
            cx,
            move |view, _, w, cx| {
                view.close_overlay(w, cx);
                view.picture_file(key.clone(), None, cx);
            },
        )];
        let local = entry.is_some_and(|e| e.local);
        if local || self.history_display.online_avatars {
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
                    view.close_overlay(w, cx);
                    view.picture_file(key.clone(), Some(image.clone()), cx);
                },
            ));
        }
        items
    }

    /// The save dialog captures the displayed PNG. Import targets the original
    /// author even if selection changes before the native picker returns.
    fn picture_file(&mut self, author: Author, export: Option<Arc<Image>>, cx: &mut Context<Self>) {
        if self.path_prompt_open {
            return;
        }
        self.path_prompt_open = true;
        self.suppress_activation_reload(Duration::from_secs(2));
        cx.spawn(async move |weak, cx| {
            let path = if export.is_some() {
                let directory = dirs::picture_dir()
                    .or_else(dirs::home_dir)
                    .unwrap_or_default();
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
        let refresh = matches!(change, Change::Refresh);
        let remove = matches!(change, Change::Remove);
        let state = &mut self.portraits;
        if refresh
            && (!self.history_display.online_avatars
                || state.requests.get_mut().pending.contains_key(&author))
        {
            return;
        }
        if !state.editing.insert(author.clone()) {
            return;
        }
        state.requests.get_mut().pending.remove(&author);
        let key = author.clone();
        let task = cx.background_spawn(async move {
            let files = key.files();
            match change {
                Change::Choose(path) => files.set_local(&path).map(Some),
                Change::Remove => files.remove_local().map(|_| None),
                Change::Refresh => files
                    .load(true, true)
                    .map(Some)
                    .ok_or_else(|| std::io::ErrorKind::NotFound.into()),
            }
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |view, cx| {
                let state = &mut view.portraits;
                state.editing.remove(&author);
                if !refresh || view.history_display.online_avatars {
                    match result {
                        Ok(Some(picture)) => state.store(author, Some(picture), cx),
                        Ok(None) => state.discard(&author, cx),
                        Err(_) => {
                            view.notice = Some(
                                if refresh {
                                    tr!(LOG_AVATAR_FETCH_FAILED)
                                } else if remove {
                                    tr!(LOG_AVATAR_REMOVE_FAILED)
                                } else {
                                    tr!(LOG_AVATAR_LOCAL_FAILED)
                                }
                                .into(),
                            )
                        }
                    }
                }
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
    fn repeated_rows_share_a_read_and_stale_tickets_cannot_overwrite_new_choices() {
        let (queue, rx) = async_channel::bounded(1);
        let author = Author::new("dev@example.org").unwrap();
        let other = Author::new("other@example.org").unwrap();
        let mut requests = Requests::default();
        for _ in 0..200 {
            requests.enqueue(&author, &queue);
        }
        requests.enqueue(&other, &queue);
        assert_eq!(requests.pending.len(), 1);
        let (_, old) = rx.try_recv().unwrap();
        assert!(rx.try_recv().is_err());
        requests.pending.clear();
        requests.enqueue(&author, &queue);
        let (_, new) = rx.try_recv().unwrap();
        assert!(!requests.current(&author, old));
        assert!(requests.current(&author, new));
        assert!(!requests.current(&other, new));
    }
}
