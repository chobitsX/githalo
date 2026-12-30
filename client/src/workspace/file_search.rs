//! Only the active worktree owns a search index. File enumeration survives
//! query edits, but neither a refresh nor a worktree switch can reuse it.
use super::{Event, Panel, Workspace, runtime::LatestRead};
use crate::project_files::search::{FileIndex, SearchError, SearchResults};
use std::path::PathBuf;
use std::sync::Arc;

pub(super) enum SearchUpdate {
    Index(u64, bool, Result<Arc<FileIndex>, SearchError>),
    Matches(u64, Result<(Arc<SearchResults>, usize), SearchError>),
}

#[derive(Default)]
pub struct FileSearch {
    query: String,
    deferred: bool,
    cursor: usize,
    anchor: Option<PathBuf>,
    include_ignored: bool,
    base: Option<Arc<FileIndex>>,
    extra: Option<Arc<FileIndex>>,
    listing: Option<(u64, bool)>,
    listing_read: LatestRead,
    matching: Option<u64>,
    match_read: LatestRead,
    results: Option<Arc<SearchResults>>,
    ready: bool,
    error: Option<SearchError>,
    extra_error: Option<SearchError>,
}

impl FileSearch {
    /// Invalidate an old match immediately, including a result already queued
    /// for delivery during the input debounce. Keep the shared listing alive.
    pub fn defer_query(&mut self) {
        self.deferred = true;
        self.match_read.cancel();
        self.matching = None;
        self.ready = false;
    }
    pub fn cursor(&self) -> usize {
        self.cursor
    }
    pub fn select(&mut self, index: usize) {
        if self.ready
            && let Some(hit) = self.results.as_ref().and_then(|r| r.get(index))
        {
            self.cursor = index;
            self.anchor = Some(hit.path);
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }
    pub fn includes_ignored(&self) -> bool {
        self.include_ignored
    }
    pub fn has_index(&self) -> bool {
        self.base.is_some()
    }
    pub fn results(&self) -> Option<&Arc<SearchResults>> {
        self.results.as_ref()
    }
    pub fn ready(&self) -> bool {
        self.ready
    }
    pub fn busy(&self) -> bool {
        self.listing.is_some() || self.matching.is_some()
    }
    pub fn error(&self) -> Option<SearchError> {
        self.error.or(self.extra_error)
    }
    pub fn searching_ignored(&self) -> bool {
        matches!(self.listing, Some((_, true)))
    }
}

impl Workspace {
    /// Empty the UI immediately on clear. Retain only the ordinary path cache
    /// until the next project refresh, never a list of ignored build outputs.
    pub fn set_file_search(&mut self, text: &str, include_ignored: bool) {
        let query = text.trim();
        if query.is_empty() || self.panel != Panel::ProjectFiles || self.active_target().is_none() {
            let base = self.file_search.base.take();
            self.file_search = FileSearch {
                base,
                ..Default::default()
            };
            return;
        }
        let state = &mut self.file_search;
        if !state.deferred && state.query == query && state.include_ignored == include_ignored {
            return;
        }
        state.match_read.cancel();
        state.matching = None;
        state.ready = false;
        state.deferred = false;
        if state.query != query {
            state.anchor = None;
        }
        state.query = query.to_owned();
        state.include_ignored = include_ignored;
        if !include_ignored {
            if state.searching_ignored() {
                state.listing_read.cancel();
                state.listing = None;
            }
            state.extra = None;
            state.extra_error = None;
        }
        if state.base.is_some() {
            state.error = None;
        }
        self.run_file_search();
    }

    pub(super) fn refresh_file_search(&mut self) {
        let prev = std::mem::take(&mut self.file_search);
        if self.panel == Panel::ProjectFiles && !prev.query.is_empty() {
            self.file_search.query = prev.query;
            self.file_search.deferred = prev.deferred;
            self.file_search.anchor = prev.anchor;
            self.file_search.cursor = prev.cursor;
            self.file_search.include_ignored = prev.include_ignored;
            // Display only. The old list cannot be activated until the new
            // worktree snapshot has been searched and published together.
            self.file_search.results = prev.results;
            self.run_file_search();
        }
    }

    fn run_file_search(&mut self) {
        if self.file_search.deferred {
            return;
        }
        let Some(target) = self.current_target() else {
            return;
        };
        let state = &self.file_search;
        let ignored = state.has_index();
        if state.listing.is_none()
            && state.error.is_none()
            && (!ignored
                || (state.include_ignored && state.extra.is_none() && state.extra_error.is_none()))
        {
            let tag = self.next_id();
            let current = self.file_search.listing_read.start();
            self.file_search.listing = Some((tag, ignored));
            self.runtime.prefetch.replace_read(
                super::runtime::ReadKey::FileIndex,
                current.clone(),
                move |_| {
                    Event::FileSearch(SearchUpdate::Index(tag, ignored, Err(SearchError::Timeout)))
                },
                move || {
                    if !current() {
                        return Event::Noop;
                    }
                    let result = FileIndex::read(&target.root, ignored, &current).map(Arc::new);
                    if !current() {
                        return Event::Noop;
                    }
                    Event::FileSearch(SearchUpdate::Index(tag, ignored, result))
                },
            );
        }
        let Some(base) = self.file_search.base.clone() else {
            return;
        };
        // A warm refresh replaces the old combined results atomically,
        // without flashing a regular-only intermediate list.
        if self.file_search.searching_ignored() && self.file_search.results.is_some() {
            return;
        }
        let tag = self.next_id();
        let state = &mut self.file_search;
        let current = state.match_read.start();
        let extra = state.extra.clone();
        let query = state.query.clone();
        let anchor = state.anchor.clone();
        state.matching = Some(tag);
        self.runtime.detail.replace_read(
            super::runtime::ReadKey::FileMatches,
            current.clone(),
            move |_| Event::FileSearch(SearchUpdate::Matches(tag, Err(SearchError::Timeout))),
            move || {
                if !current() {
                    return Event::Noop;
                }
                let result = base.matches(extra, &query, &current).map(|rows| {
                    let cursor = anchor
                        .as_deref()
                        .and_then(|path| rows.position(path))
                        .unwrap_or(0);
                    (Arc::new(rows), cursor)
                });
                if !current() {
                    return Event::Noop;
                }
                Event::FileSearch(SearchUpdate::Matches(tag, result))
            },
        );
    }

    pub(super) fn apply_file_search(&mut self, update: SearchUpdate) {
        let state = &mut self.file_search;
        match update {
            SearchUpdate::Index(tag, ignored, result) if state.listing == Some((tag, ignored)) => {
                state.listing = None;
                match result {
                    Ok(index) => {
                        if ignored {
                            state.extra = Some(index)
                        } else {
                            state.base = Some(index)
                        }
                        self.run_file_search();
                    }
                    Err(e) if ignored => {
                        state.extra_error = Some(e);
                        self.run_file_search();
                    }
                    Err(e) => state.error = Some(e),
                }
            }
            SearchUpdate::Matches(tag, result) if state.matching == Some(tag) => {
                state.matching = None;
                match result {
                    Ok((rows, cursor)) => {
                        state.cursor = cursor;
                        if state.anchor.is_some() {
                            state.anchor = rows.get(cursor).map(|h| h.path);
                        }
                        state.results = Some(rows);
                        state.ready = true;
                        state.error = None;
                    }
                    Err(e) => state.error = Some(e),
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_file_search_updates_cannot_restore_stale_rows() {
        let d = tempfile::tempdir().unwrap();
        let (mut w, _updates) = Workspace::new(d.path().join("db"));
        let index = Arc::new(FileIndex::default());
        let rows = Arc::new(index.clone().matches(None, "file", || true).unwrap());
        w.file_search.listing = Some((3, false));
        w.apply_file_search(SearchUpdate::Index(2, false, Ok(index)));
        assert!(!w.file_search.has_index());
        w.file_search.matching = Some(4);
        w.file_search.defer_query();
        w.apply_file_search(SearchUpdate::Matches(4, Ok((rows.clone(), 0))));
        assert!(!w.file_search.ready());
        assert!(w.file_search.results().is_none());
        w.file_search = FileSearch::default();
        w.apply_file_search(SearchUpdate::Index(3, false, Err(SearchError::Timeout)));
        assert_eq!(w.file_search.error(), None);

        w.file_search.listing = Some((5, false));
        w.file_search.results = Some(rows.clone());
        w.apply_file_search(SearchUpdate::Index(5, false, Err(SearchError::Timeout)));
        assert!(!w.file_search.ready());
        assert!(Arc::ptr_eq(w.file_search.results().unwrap(), &rows));
        assert_eq!(w.file_search.error(), Some(SearchError::Timeout));
        assert!(!w.file_search.busy());
    }
}
