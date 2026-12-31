//! Only disposable local reads use this executor. Writers and remote operations
//! have separate queues, locks and completion paths.
use super::{Event, Job, Pool};
use crate::git::read_process::ReadScope;
use crate::tr;
use async_channel::{Receiver, Sender, bounded};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, AtomicUsize, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

pub(in crate::workspace) const LOCAL_LIMIT: Duration = Duration::from_secs(12);
pub(in crate::workspace) const STATUS_LIMIT: Duration = Duration::from_secs(6);
const CHECK_CANCEL: Duration = Duration::from_millis(40);

/// Each purpose gets one replaceable waiting slot per pool. A separate press
/// slot must never replace the selected history before mouse-up.
#[derive(Clone, Copy)]
pub(in crate::workspace) enum ReadKey {
    History,
    Press,
    AlternatePress,
    RecoveryHistory,
    FilePreview,
    FileHistory,
    FileBlame,
    CompareList,
    ComparePatch,
    StashFiles,
    StashDiff,
    ShelfDiff,
    Changes,
    CommitRefs,
    Patch,
    Branches,
    Working,
    WorkingDiff,
    RemoteReview,
    RemoteCatalog,
    Stashes,
    Shelves,
    CherryPick,
    Operations,
    Worktrees,
    LinkedStatus,
    RefProbe,
    ProjectStatus,
    FileIndex,
    FileMatches,
    Ignore,
    Tree,
    Metrics,
}

pub(super) const SLOT_COUNT: usize = ReadKey::Metrics as usize + 1;
const MAX_PENDING: usize = 32;
pub(super) type Slots = [OnceLock<(Sender<Job>, Receiver<Job>)>; SLOT_COUNT];
pub(super) struct Reads {
    workers: OnceLock<Workers>,
    pending: AtomicUsize,
    capacity: usize,
}

impl Reads {
    pub(super) fn new(threads: usize) -> Self {
        Self {
            workers: OnceLock::new(),
            pending: AtomicUsize::new(0),
            // A kernel filesystem call cannot always be interrupted. Reserve
            // bounded headroom for a different path if a worker is stuck.
            capacity: threads + 2,
        }
    }
}

struct Workers {
    jobs: Sender<Job>,
    occupied: Arc<AtomicUsize>,
    capacity: usize,
}

impl Workers {
    fn new(capacity: usize) -> Self {
        let (jobs, queue) = bounded::<Job>(capacity);
        let occupied = Arc::new(AtomicUsize::new(0));
        let mut started = 0;
        for _ in 0..capacity {
            let rx = queue.clone();
            let used = occupied.clone();
            if std::thread::Builder::new()
                .name("githalo-local-io".into())
                .spawn(move || {
                    while let Ok(job) = rx.recv_blocking() {
                        // A failed parser must not consume a worker permanently.
                        // Dropping its sender closes the waiting request.
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                        used.fetch_sub(1, Ordering::Release);
                    }
                })
                .is_ok()
            {
                started += 1;
            }
        }
        Self {
            jobs,
            occupied,
            capacity: started,
        }
    }

    fn submit(&self, job: Job) -> bool {
        if self
            .occupied
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < self.capacity).then_some(n + 1)
            })
            .is_err()
        {
            return false;
        }
        if self.jobs.try_send(job).is_err() {
            self.occupied.fetch_sub(1, Ordering::Release);
            return false;
        }
        true
    }
}

impl Reads {
    fn supervise(
        &self,
        limit: Duration,
        current: impl Fn() -> bool,
        failed: impl FnOnce(String) -> Event,
        read: impl FnOnce() -> Event + Send + 'static,
    ) -> Event {
        if !current() {
            return Event::Noop;
        }
        if limit.is_zero() {
            return failed(tr!(WORKSPACE_READ_TIMEOUT).into());
        }
        let workers = self.workers.get_or_init(|| Workers::new(self.capacity));
        let (send, recv) = mpsc::sync_channel(1);
        let scope = ReadScope::new();
        let worker = scope.clone();
        let start = Instant::now();
        if !workers.submit(Box::new(move || {
            let result = worker.enter(read);
            let _ = send.send(result);
        })) {
            return failed(tr!(WORKSPACE_READ_BUSY).into());
        }
        loop {
            let remaining = limit.saturating_sub(start.elapsed());
            if !current() || remaining.is_zero() {
                scope.cancel();
                return if current() {
                    failed(tr!(WORKSPACE_READ_TIMEOUT).into())
                } else {
                    Event::Noop
                };
            }
            match recv.recv_timeout(remaining.min(CHECK_CANCEL)) {
                Ok(result) if current() => return result,
                Ok(_) => return Event::Noop,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return failed(tr!(WORKSPACE_READ_BUSY).into());
                }
            }
        }
    }
}

impl Pool {
    /// A preview promoted to a pinned tab stops being replaceable. Move
    /// only a still-waiting read. The worker may already have claimed it.
    pub(in crate::workspace) fn pin_file_preview(&self) {
        if let Some((_, pending)) = self.slots[ReadKey::FilePreview as usize].get()
            && let Ok(job) = pending.try_recv()
        {
            self.execute(job);
        }
    }

    /// The UI never waits for capacity. Replacing the pending job leaves its
    /// existing wakeup in the FIFO, so a hot producer cannot starve its peers.
    fn replace(&self, key: ReadKey, not_before: Option<Instant>, job: Job) {
        let (send, recv) = self.slots[key as usize].get_or_init(|| bounded(1));
        if let Ok(None) = send.force_send(job) {
            let recv = recv.clone();
            let run: Job = Box::new(move || {
                // Keep the slot replaceable for the entire coalescing window.
                // Only its single background wakeup waits. No I/O slot is taken
                // and later selections cannot move the deadline.
                if let Some(until) = not_before {
                    std::thread::sleep(until.saturating_duration_since(Instant::now()));
                }
                if let Ok(job) = recv.try_recv() {
                    job();
                }
            });
            match self.priority.try_send(run) {
                Ok(()) => self.execute(|| {}),
                Err(err) => self.execute(err.into_inner()),
            }
        }
    }

    pub(in crate::workspace) fn read_latest(
        &self,
        key: ReadKey,
        latest: Arc<AtomicU64>,
        request: u64,
        failed: impl FnOnce(String) -> Event + Send + 'static,
        read: impl FnOnce() -> Event + Send + 'static,
    ) {
        self.replace_read(
            key,
            move || latest.load(Ordering::Relaxed) == request,
            failed,
            read,
        );
    }

    pub(in crate::workspace) fn replace_read(
        &self,
        key: ReadKey,
        current: impl Fn() -> bool + Send + 'static,
        failed: impl FnOnce(String) -> Event + Send + 'static,
        read: impl FnOnce() -> Event + Send + 'static,
    ) {
        self.replace_read_after(key, None, current, failed, read);
    }

    pub(in crate::workspace) fn replace_read_after(
        &self,
        key: ReadKey,
        not_before: Option<Instant>,
        current: impl Fn() -> bool + Send + 'static,
        failed: impl FnOnce(String) -> Event + Send + 'static,
        read: impl FnOnce() -> Event + Send + 'static,
    ) {
        if !current() {
            return;
        }
        let events = self.events.clone();
        let reads = self.reads.clone();
        let queued = Instant::now();
        self.replace(
            key,
            not_before,
            Box::new(move || {
                let result = reads.supervise(
                    LOCAL_LIMIT.saturating_sub(queued.elapsed()),
                    || !events.is_closed() && current(),
                    failed,
                    read,
                );
                if !matches!(result, Event::Noop) && current() {
                    let _ = events.send_blocking(super::Update(result));
                }
            }),
        );
    }

    pub(in crate::workspace) fn read_guarded(
        &self,
        limit: Duration,
        failed: impl FnOnce(String) -> Event + Send + 'static,
        read: impl FnOnce() -> Event + Send + 'static,
    ) {
        let reads = self.reads.clone();
        let events = self.events.clone();
        // Independent file reads cannot replace one another. Reject overload
        // with the request's own terminal event, never a stranded loading flag.
        if reads
            .pending
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_PENDING).then_some(n + 1)
            })
            .is_err()
        {
            let result = failed(tr!(WORKSPACE_READ_BUSY).into());
            if !matches!(result, Event::Noop) {
                let _ = events.try_send(super::Update(result));
            }
            return;
        }
        let queued = Instant::now();
        self.run(move || {
            reads.pending.fetch_sub(1, Ordering::Release);
            reads.supervise(
                limit.saturating_sub(queued.elapsed()),
                || !events.is_closed(),
                failed,
                read,
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::Update;

    fn receive(rx: &Receiver<Update>) -> String {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < until, "the worker did not settle");
            if let Ok(Update(Event::Error(message))) = rx.try_recv() {
                return message;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn blocked_pool() -> (Pool, Receiver<Update>, mpsc::Sender<()>) {
        let (tx, rx) = async_channel::unbounded();
        let pool = Pool::new("blocked-read", 1, tx);
        let (started, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        pool.execute(move || {
            started.send(()).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(10));
        });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        (pool, rx, release)
    }

    #[test]
    fn coalesced_review_uses_one_wakeup_and_only_the_final_selection() {
        let (pool, rx, release) = blocked_pool();
        let deadline = Instant::now() + Duration::from_millis(20);
        let reads = Arc::new(AtomicUsize::new(0));
        for i in 0..30 {
            let reads = reads.clone();
            pool.replace_read_after(
                ReadKey::RemoteReview,
                Some(deadline),
                || true,
                Event::Error,
                move || {
                    reads.fetch_add(1, Ordering::Relaxed);
                    Event::Error(i.to_string())
                },
            );
        }
        assert_eq!(pool.priority.len(), 1);
        release.send(()).unwrap();
        assert_eq!(receive(&rx), "29");
        assert_eq!(reads.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_thousand_pending_selections_share_one_slot_and_pass_background_work() {
        let (pool, rx, release) = blocked_pool();
        pool.run(|| Event::Error("background".into()));
        let current = Arc::new(AtomicU64::new(0));
        for request in 1..=1000 {
            current.store(request, Ordering::Relaxed);
            pool.read_latest(
                ReadKey::History,
                current.clone(),
                request,
                Event::Error,
                move || {
                    assert_eq!(request, 1000);
                    Event::Error("visible".into())
                },
            );
        }
        assert_eq!(pool.priority.len(), 1);
        assert_eq!(pool.jobs.len(), 2);
        release.send(()).unwrap();
        assert_eq!(receive(&rx), "visible");
        assert_eq!(receive(&rx), "background");
    }

    #[test]
    fn pinning_a_waiting_preview_preserves_it_across_more_selections() {
        let (pool, rx, release) = blocked_pool();
        pool.replace_read(
            ReadKey::FilePreview,
            || true,
            Event::Error,
            || Event::Error("pinned".into()),
        );
        pool.pin_file_preview();
        for _ in 0..120 {
            pool.replace_read(
                ReadKey::FilePreview,
                || true,
                Event::Error,
                || panic!("stale preview"),
            );
        }
        pool.replace_read(
            ReadKey::FilePreview,
            || true,
            Event::Error,
            || Event::Error("last".into()),
        );
        release.send(()).unwrap();
        let mut results = [receive(&rx), receive(&rx)];
        results.sort();
        assert_eq!(results, ["last", "pinned"]);
        drop(pool);
        assert!(rx.recv_blocking().is_err());
    }

    #[test]
    fn full_independent_queue_settles_overflow_and_keeps_reliable_jobs() {
        let (pool, rx, release) = blocked_pool();
        for _ in 0..MAX_PENDING {
            pool.read_guarded(LOCAL_LIMIT, Event::Error, || Event::Noop);
        }
        pool.read_guarded(LOCAL_LIMIT, Event::Error, || panic!("overflow ran"));
        pool.run(|| Event::Error("saved".into()));
        assert_eq!(receive(&rx), tr!(WORKSPACE_READ_BUSY));
        assert_eq!(pool.jobs.len(), MAX_PENDING + 1);
        release.send(()).unwrap();
        assert_eq!(receive(&rx), "saved");
    }

    #[test]
    fn stalled_disk_cannot_pin_the_lane_or_publish_a_late_result() {
        let (tx, rx) = async_channel::unbounded();
        let pool = Pool::new("offline-volume", 1, tx);
        let (release, wait) = mpsc::channel();
        pool.read_guarded(Duration::from_millis(160), Event::Error, move || {
            let _ = wait.recv_timeout(Duration::from_secs(10));
            Event::Error("expired".into())
        });
        assert_eq!(receive(&rx), tr!(WORKSPACE_READ_TIMEOUT));
        pool.read_guarded(LOCAL_LIMIT, Event::Error, || Event::Error("healthy".into()));
        assert_eq!(receive(&rx), "healthy");
        release.send(()).unwrap();
        drop(pool);
        assert!(rx.recv_blocking().is_err());
    }

    #[test]
    fn blocked_native_reads_have_a_hard_limit() {
        let reads = Reads::new(1);
        let mut gates: Vec<mpsc::Sender<()>> = Vec::new();
        for _ in 0..reads.capacity {
            let (release, wait) = mpsc::channel();
            gates.push(release);
            let result = reads.supervise(
                Duration::from_millis(50),
                || true,
                Event::Error,
                move || {
                    let _ = wait.recv_timeout(Duration::from_secs(5));
                    Event::Noop
                },
            );
            assert!(matches!(result,Event::Error(e) if e==tr!(WORKSPACE_READ_TIMEOUT)));
        }
        let result = reads.supervise(
            LOCAL_LIMIT,
            || true,
            Event::Error,
            || panic!("unbounded worker"),
        );
        assert!(matches!(result,Event::Error(e) if e==tr!(WORKSPACE_READ_BUSY)));
        drop(gates);
    }

    #[cfg(unix)]
    #[test]
    fn timed_out_git_wrappers_and_pipe_holders_are_stopped() {
        use crate::wsl::GitCommandExt as _;
        for script in [
            "sleep 20 & wait",
            "sleep 20 & exit 0",
            "exec 1>&- 2>&-; sleep 20",
        ] {
            let reads = Reads::new(1);
            let (tx, rx) = mpsc::channel();
            let result = reads.supervise(
                Duration::from_millis(240),
                || true,
                Event::Error,
                move || {
                    let _ = std::process::Command::new("sh")
                        .args(["-c", script])
                        .git_output();
                    let _ = tx.send(());
                    Event::Error("late".into())
                },
            );
            assert!(matches!(result,Event::Error(e) if e==tr!(WORKSPACE_READ_TIMEOUT)));
            rx.recv_timeout(Duration::from_secs(3))
                .expect("read or pipe still blocked");
        }
    }
}
