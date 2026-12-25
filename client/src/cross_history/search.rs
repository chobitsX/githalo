//! One pool at a time. Publish the first ID immediately, then coalesce UI
//! snapshots. A slow message scan never delays an already resolved commit.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Hashes,
    Fragments,
    Messages,
}

#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub stage: Stage,
    pub done: usize,
    pub total: usize,
}

fn by_time(a: &Hit, b: &Hit) -> std::cmp::Ordering {
    b.timestamp
        .cmp(&a.timestamp)
        .then(a.target.id.cmp(&b.target.id))
        .then(a.oid.cmp(&b.oid))
}

impl Results {
    /// Reuse a completed ID pass only when the user edits the dates within
    /// the same set of worktrees. A fresh search rechecks the object stores.
    pub fn hashes_only(&self) -> Self {
        Self {
            hits: self.hits[..self.hash_count].to_vec(),
            hash_count: self.hash_count,
            hash_limited: self.hash_limited,
            fragment_search: self.fragment_search,
            fragment_limited: self.fragment_limited,
            hash_failures: self.hash_failures.clone(),
            failures: self.hash_failures.clone(),
            ..Self::default()
        }
    }

    fn merge_hashes(&mut self, hits: Vec<Hit>) {
        if hits.is_empty() {
            return;
        }
        // A failed ID pass may have yielded a message match. Retrying it
        // promotes that row instead of duplicating the worktree/commit pair.
        if self.hits.len() > self.hash_count {
            let new: BTreeSet<_> = hits.iter().map(|h| (h.target.id, h.oid.as_str())).collect();
            self.hits
                .retain(|h| !new.contains(&(h.target.id, h.oid.as_str())));
        }
        let room = MAX_HITS - self.hash_count;
        self.hash_limited |= hits.len() > room;
        let insert = self.hash_count;
        self.hash_count += hits.len().min(room);
        self.hits
            .splice(insert..insert, hits.into_iter().take(room).map(Arc::new));
    }

    fn merge_messages(&mut self, hits: Vec<Hit>, limited: bool, limit: usize) {
        self.limited |= limited;
        if hits.is_empty() {
            return;
        }
        self.hits.extend(hits.into_iter().map(Arc::new));
        let messages = &mut self.hits[self.hash_count..];
        messages.sort_unstable_by(|a, b| by_time(a, b));
        self.limited |= messages.len() > limit;
        self.hits.truncate(self.hash_count + limit);
    }

    pub fn search(
        self,
        targets: Vec<WorktreeTarget>,
        q: Query,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Self {
        self.search_progressive(targets, q, limit, cancel, false, |_, _| {})
    }

    /// For retries the caller supplies only failed worktrees and this
    /// receiver retains successful phases. All Git work runs off the UI.
    pub fn search_progressive(
        mut self,
        targets: Vec<WorktreeTarget>,
        q: Query,
        limit: usize,
        cancel: &AtomicBool,
        reuse_hashes: bool,
        mut publish: impl FnMut(Progress, &Results),
    ) -> Self {
        let limit = limit.clamp(1, MAX_HITS);
        let prefix = q.hash_prefix();
        let mut seen = BTreeSet::new();
        let targets: Vec<_> = targets.into_iter().filter(|t| seen.insert(t.id)).collect();
        let retry = !reuse_hashes && !self.failures.is_empty();
        let mut last = None;
        let mut sent_first = false;
        for stage in [Stage::Hashes, Stage::Fragments, Stage::Messages] {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            let hashes = stage != Stage::Messages;
            if hashes && (prefix.is_none() || reuse_hashes) {
                continue;
            }
            if stage == Stage::Hashes && retry && self.fragment_search {
                continue;
            }
            if stage == Stage::Fragments {
                // Full object IDs should never trigger a history walk on a miss.
                if retry && !self.fragment_search
                    || !retry
                        && (self.hash_count != 0
                            || !prefix
                                .as_ref()
                                .is_some_and(|s| matches!(s.len(),7..=39|41..=63)))
                {
                    continue;
                }
                self.fragment_search = true;
                // A failed prefix lookup is still a failure. Only retry it on request.
            }
            let skipped = |id: &WorktreeId| {
                if !retry && stage == Stage::Fragments && self.hash_failures.contains_key(id) {
                    return true;
                }
                retry
                    && if hashes {
                        !self.hash_failures.contains_key(id)
                    } else {
                        !self.message_failures.contains_key(id)
                    }
            };
            let targets: Vec<_> = targets.iter().filter(|t| !skipped(&t.id)).collect();
            let total = targets.len();
            if total == 0 {
                continue;
            }
            let mut direct = BTreeMap::<WorktreeId, BTreeSet<String>>::new();
            if !hashes {
                for h in &self.hits[..self.hash_count] {
                    direct.entry(h.target.id).or_default().insert(h.oid.clone());
                }
            }
            let jobs = std::sync::Mutex::new(targets.into_iter());
            let (send, recv) = std::sync::mpsc::sync_channel(3);
            thread::scope(|s| {
                for _ in 0..total.min(3) {
                    let tx = send.clone();
                    let (jobs, q, prefix, direct) = (&jobs, &q, prefix.as_deref(), &direct);
                    s.spawn(move || {
                        while !cancel.load(Ordering::Acquire) {
                            let Some(target) = jobs.lock().unwrap().next() else {
                                break;
                            };
                            let id = target.id;
                            let result = if stage == Stage::Fragments {
                                lookup::fragments(target.clone(), prefix.unwrap(), cancel)
                            } else if hashes {
                                lookup::commits(target.clone(), prefix.unwrap(), cancel)
                                    .map(|h| (h, false))
                            } else {
                                let excluded = direct.get(&id);
                                scan(
                                    target.clone(),
                                    q,
                                    cancel,
                                    limit + excluded.map_or(0, BTreeSet::len),
                                )
                                .map(|(mut hits, cut)| {
                                    if let Some(ids) = excluded {
                                        hits.retain(|h| !ids.contains(&h.oid));
                                    }
                                    (hits, cut)
                                })
                            };
                            if tx.send((id, result)).is_err() {
                                break;
                            }
                        }
                    });
                }
                drop(send);
                for (index, (id, result)) in recv.into_iter().enumerate() {
                    if cancel.load(Ordering::Acquire) {
                        break;
                    }
                    let failures = if hashes {
                        &mut self.hash_failures
                    } else {
                        &mut self.message_failures
                    };
                    failures.remove(&id);
                    match result {
                        Ok((hits, cut)) if hashes => {
                            self.fragment_limited |= cut;
                            self.merge_hashes(hits)
                        }
                        Ok((hits, cut)) => self.merge_messages(hits, cut, limit),
                        Err(e) => {
                            failures.insert(id, e);
                        }
                    }
                    if let Some(e) = self
                        .hash_failures
                        .get(&id)
                        .or_else(|| self.message_failures.get(&id))
                    {
                        self.failures.insert(id, e.clone());
                    } else {
                        self.failures.remove(&id);
                    }
                    let done = index + 1;
                    if prefix.is_some()
                        && ((!sent_first && !self.hits.is_empty())
                            || done == total
                            || last.is_some_and(|at: Instant| {
                                at.elapsed() >= Duration::from_millis(60)
                            })
                            || last.is_none())
                    {
                        publish(Progress { stage, done, total }, &self);
                        sent_first |= !self.hits.is_empty();
                        last = Some(Instant::now());
                    }
                }
            });
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(id: i64, oid: &str, timestamp: i64) -> Hit {
        Hit {
            target: Arc::new(WorktreeTarget {
                id: WorktreeId::new(id).unwrap(),
                root: "fixture".into(),
                path_revision: 1,
            }),
            oid: oid.to_owned(),
            subject: String::new(),
            body: String::new(),
            author: String::new(),
            timestamp,
            time: String::new(),
        }
    }

    #[test]
    fn newer_messages_never_displace_ids_or_matching_clones() {
        let mut r = Results::default();
        let first = "1234567aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let second = "1234567bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        r.merge_hashes(vec![hit(1, first, 1), hit(1, second, 1)]);
        r.merge_hashes(vec![hit(2, first, 1)]);
        r.merge_messages(vec![hit(2, "recent", 10), hit(1, "newest", 11)], false, 1);
        assert_eq!(r.hash_count, 3);
        assert!(r.limited);
        assert_eq!(r.hits.len(), 4);
        assert_eq!(r.hits[1].oid, second);
        assert_eq!(r.hits[2].target.id.get(), 2);
        assert_eq!(r.hits[3].oid, "newest");
    }
    #[test]
    fn retry_promotes_a_message_only_in_the_same_worktree() {
        let mut r = Results::default();
        r.merge_messages(vec![hit(1, "a", 1), hit(2, "a", 1)], false, 3);
        r.merge_hashes(vec![hit(2, "a", 1)]);
        assert_eq!(r.hash_count, 1);
        assert_eq!(r.hits.len(), 2);
        assert_eq!(r.hits[0].target.id.get(), 2);
        assert_eq!(r.hits[1].target.id.get(), 1);
    }
}
