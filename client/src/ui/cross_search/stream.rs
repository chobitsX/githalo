//! The worker owns the evolving result set. At most one partial snapshot is
//! queued, and only the live generation can update selection or preview.
use super::*;
use githalo::cross_history::Progress;
use githalo::worktree::WorktreeTarget;
use std::collections::HashMap;

struct Page {
    results: Arc<Results>,
    repos: usize,
    oid_width: usize,
    progress: Option<Progress>,
}

impl Page {
    fn new(results: Arc<Results>, progress: Option<Progress>) -> Self {
        let repos = results
            .hits
            .iter()
            .map(|h| h.target.id)
            .collect::<HashSet<_>>()
            .len();
        let oid_width = distinct_prefix(&results.hits[..results.hash_count]);
        Self {
            results,
            repos,
            progress,
            oid_width,
        }
    }
}

// Equal IDs across clones share the same abbreviation. Distinct IDs in an
// ambiguous result must stay distinguishable even when they match past digit 10.
fn distinct_prefix(hits: &[Arc<Hit>]) -> usize {
    let mut ids: Vec<_> = hits.iter().map(|h| h.oid.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.windows(2)
        .map(|pair| {
            pair[0]
                .bytes()
                .zip(pair[1].bytes())
                .take_while(|(a, b)| a == b)
                .count()
                + 1
        })
        .max()
        .unwrap_or(0)
        .max(10)
}

// Sort path components from the leaf up. Only the two neighbors can require
// a longer distinguishing suffix. Compute once per search, never per frame.
fn labels(targets: &[WorktreeTarget]) -> HashMap<WorktreeId, String> {
    let mut sorted: Vec<_> = targets.iter().collect();
    sorted.sort_unstable_by(|a, b| a.root.iter().rev().cmp(b.root.iter().rev()));
    sorted
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let shared = |other: &&WorktreeTarget| {
                t.root
                    .iter()
                    .rev()
                    .zip(other.root.iter().rev())
                    .take_while(|(a, b)| a == b)
                    .count()
            };
            let before = i
                .checked_sub(1)
                .and_then(|j| sorted.get(j))
                .map_or(0, shared);
            let after = sorted.get(i + 1).map_or(0, shared);
            let n = (before.max(after) + 1).max(2);
            let path = t
                .root
                .iter()
                .rev()
                .take(n)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<std::path::PathBuf>();
            (t.id, path.display().to_string())
        })
        .collect()
}

impl DesktopView {
    pub(super) fn start_cross(&mut self, more: bool, retry: bool, cx: &mut Context<Self>) {
        let state = &mut self.cross;
        let query = match Query::parse(
            state.start.read(cx).text(),
            state.end.read(cx).text(),
            state.term.read(cx).text(),
        ) {
            Ok(q) => q,
            Err(e) => {
                state.warning = Some(e);
                cx.notify();
                return;
            }
        };
        if state.normal.is_some() && query.term.is_empty() {
            return;
        }
        let retry =
            retry && state.complete && !state.dirty && state.applied.as_ref() == Some(&query);
        let mut targets = state
            .scope
            .iter()
            .filter_map(|&i| self.workspace.repo(i).map(|r| r.target.clone()))
            .collect::<Vec<_>>();
        if targets.is_empty() {
            state.warning = Some(tr!(CROSS_CHOOSE).into());
            cx.notify();
            return;
        }
        // Path repair, removal or a different active scope invalidates partial retry data.
        let retry = retry && state.searched.as_ref() == targets.as_slice();
        let limit = if more {
            (state.limit * 2).min(MAX_HITS)
        } else if retry {
            state.limit
        } else {
            100
        };
        let hash = query.hash_prefix();
        let reuse = !retry
            && state.complete
            && hash.is_some()
            && state.applied.as_ref().is_some_and(|q| {
                q.hash_prefix() == hash && (more || q.start != query.start || q.end != query.end)
            })
            && state.searched.as_ref() == targets.as_slice();
        let searched: Arc<[WorktreeTarget]> = targets.clone().into();
        if retry {
            targets.retain(|t| state.results.failures.contains_key(&t.id));
        }
        if let Some(current) = self.workspace.selected
            && let Some(index) = targets.iter().position(|t| t.id == current)
        {
            targets[..=index].rotate_right(1);
        }
        let previous = state.results.clone();
        let id = begin(&mut state.run);
        let token = id.clone();
        state.progress = None;
        state.warning = None;
        state.stopped = false;
        state.flyout = Flyout::None;
        state.preview.read = None;
        state.preview.requested_file = None;
        state.dirty = true;
        let (tx, rx) = async_channel::bounded(1);
        let q = query.clone();
        let all = searched.clone();
        cx.background_spawn(async move {
            let paths = if q.is_hash() {
                Arc::new(labels(&all))
            } else {
                Arc::default()
            };
            let base = if retry {
                (*previous).clone()
            } else if reuse {
                previous.hashes_only()
            } else {
                Results::default()
            };
            let result =
                base.search_progressive(targets, q, limit, &token, reuse, |progress, results| {
                    if !token.load(Ordering::Acquire) {
                        let _ = tx.force_send((
                            Page::new(Arc::new(results.clone()), Some(progress)),
                            paths.clone(),
                        ));
                    }
                });
            if !token.load(Ordering::Acquire) {
                let _ = tx.send((Page::new(Arc::new(result), None), paths)).await;
            }
        })
        .detach();
        cx.spawn(async move |weak, cx| {
            let mut first = true;
            while let Ok((page, paths)) = rx.recv().await {
                let finished = page.progress.is_none();
                let keep = weak.update(cx, |v, cx| {
                    let s = &mut v.cross;
                    if !live(&s.run, &id) {
                        return false;
                    }
                    s.progress = page.progress;
                    if !finished && page.results.hits.is_empty() {
                        cx.notify();
                        return true;
                    }
                    if finished {
                        s.run = None;
                    }
                    let previous = s.hit();
                    let matches = |h: &Arc<Hit>| {
                        previous.is_some_and(|old| old.target == h.target && old.oid == h.oid)
                    };
                    let same = page
                        .results
                        .hits
                        .get(s.selected)
                        .is_some_and(matches)
                        .then_some(s.selected)
                        .or_else(|| page.results.hits.iter().position(matches));
                    let index = same.unwrap_or(0);
                    // Keep the user's row at the same viewport position when a
                    // newer message is inserted or an ID is recovered by Retry.
                    let anchor = (!first && same.is_some() && s.selected != index).then(|| {
                        (
                            s.row_for_hit(s.selected),
                            s.row_for_hit(s.results.hits.len() - 1) + 1,
                        )
                    });
                    if first {
                        s.applied = Some(query.clone());
                        s.applied_scope = s.scope.clone();
                        s.searched = searched.clone();
                        s.paths = paths;
                        s.limit = limit;
                    }
                    s.results = page.results;
                    s.repos_hit = page.repos;
                    s.oid_width = page.oid_width;
                    s.complete = finished;
                    s.dirty = false;
                    s.selected = index;
                    if let Some((row, count)) = anchor {
                        crate::ui::scrollbar::preserve_anchor(
                            &s.scroll,
                            count,
                            row,
                            s.row_for_hit(index),
                        );
                    }
                    if s.results.hits.is_empty() {
                        s.preview = Preview::default();
                    } else if first || same.is_none() {
                        if !more && !retry && (same.is_none() || !reuse) {
                            s.scroll.scroll_to_item(
                                if index == 0 { 0 } else { s.row_for_hit(index) },
                                ScrollStrategy::Top,
                            );
                        }
                        let ready = s.preview.shown.as_ref().is_some_and(|shown| {
                            s.hit()
                                .is_some_and(|h| shown.target == h.target && shown.oid == h.oid)
                        }) && s.preview.error.is_none();
                        if !ready {
                            v.select_hit(index, cx);
                        }
                    }
                    first = false;
                    cx.notify();
                    true
                });
                if !matches!(keep, Ok(true)) || finished {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_named_clones_use_the_shortest_unambiguous_suffix() {
        let paths = ["shop/src/api", "demo/src/api", "other/api", "shop/ui"];
        let targets = paths
            .iter()
            .enumerate()
            .map(|(i, p)| WorktreeTarget {
                id: WorktreeId::new(i as i64 + 1).unwrap(),
                root: std::path::Path::new("shared").join(p),
                path_revision: 1,
            })
            .collect::<Vec<_>>();
        let labels = labels(&targets);
        for (t, expected) in targets.iter().zip(paths) {
            assert_eq!(labels[&t.id].replace('\\', "/"), expected);
        }
    }
}
