//! Cross-repository work is an explicit, reviewed set of independent writes.
//! A review owns its targets and permissions. Sidebar state is never read by a worker.
use super::{Event, Workspace, WriteKind, daily::Effect};
use crate::branch_ops::{self, NewBranchPlan, RemoteOutcome, RemotePreview};
use crate::worktree::{WorktreeId, WorktreeTarget};
use crate::{git, tr};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::SystemTime,
};

const PARALLEL: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatchOperation {
    Pull,
    CreateBranch(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchPhase {
    Checking,
    Review,
    Running,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchStatus {
    Checking,
    Ready,
    Blocked,
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Excluded,
}

enum Plan {
    Pull(Box<RemotePreview>),
    Branch(NewBranchPlan),
}

struct Prepared {
    plan: Plan,
    common: PathBuf,
    branch: String,
    head: String,
    destination: String,
}

pub(super) struct Checked {
    id: u64,
    index: usize,
    result: Result<Prepared, String>,
}

pub struct BatchRow {
    pub target: WorktreeTarget,
    pub name: String,
    pub branch: String,
    pub head: String,
    pub destination: String,
    pub status: BatchStatus,
    pub included: bool,
    pub detail: Option<String>,
    prepared: Option<Prepared>,
}

pub struct RepoBatch {
    pub id: u64,
    pub operation: BatchOperation,
    pub phase: BatchPhase,
    pub rows: Vec<BatchRow>,
    pub checked: usize,
    pub included: usize,
    pub blocked: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub cancelled: usize,
    pending: VecDeque<usize>,
    active: BTreeMap<u64, usize>,
    scanning: usize,
    owner: Arc<()>,
    unsaved: Option<WorktreeId>,
}

impl RepoBatch {
    pub(super) fn owns(&self, serial: u64) -> bool {
        self.active.contains_key(&serial)
    }
    pub fn completed(&self) -> usize {
        self.succeeded + self.failed + self.cancelled
    }
    pub fn can_retry(&self) -> bool {
        self.phase == BatchPhase::Finished && self.blocked + self.failed + self.cancelled > 0
    }
    pub fn can_stop(&self) -> bool {
        self.phase == BatchPhase::Running && !self.pending.is_empty()
    }
    fn block(&mut self, index: usize, message: String) {
        let row = &mut self.rows[index];
        row.prepared = None;
        row.included = false;
        row.detail = Some(git::redact_urls_in_text(&message));
        row.status = BatchStatus::Blocked;
        self.blocked += 1;
    }
    fn finish_review(&mut self) {
        // Choose in display order, never in the order workers happened to finish.
        let mut common = BTreeSet::new();
        for i in 0..self.rows.len() {
            let row = &mut self.rows[i];
            if let Some(plan) = row.prepared.as_ref() {
                if !common.insert(plan.common.clone()) {
                    self.block(i, tr!(BATCH_SHARED).into());
                } else {
                    row.included = true;
                    self.included += 1;
                }
            }
        }
        self.phase = BatchPhase::Review;
    }
}

fn short_branch(name: &std::ffi::OsStr) -> String {
    name.to_string_lossy()
        .trim_start_matches("refs/heads/")
        .to_owned()
}

fn prepare(target: &WorktreeTarget, op: &BatchOperation) -> Result<Prepared, String> {
    let common = git::common_dir(&target.root)?;
    let (plan, branch, head, destination) = match op {
        BatchOperation::Pull => {
            let preview = branch_ops::preview_pull(target)?;
            branch_ops::check_batch_pull(&preview)?;
            let branch = short_branch(preview.branch_ref());
            let head = preview.head_oid().to_owned();
            let remote = preview.remote().to_string_lossy();
            let upstream = short_branch(preview.remote_ref());
            let destination = if remote == "." {
                upstream
            } else {
                format!("{remote}/{upstream}")
            };
            (Plan::Pull(Box::new(preview)), branch, head, destination)
        }
        BatchOperation::CreateBranch(name) => {
            let preview = NewBranchPlan::prepare(target, name)?;
            let branch = preview
                .branch()
                .map(short_branch)
                .unwrap_or_else(|| "HEAD".into());
            let head = preview.head().to_owned();
            (Plan::Branch(preview), branch, head, name.clone())
        }
    };
    Ok(Prepared {
        common,
        plan,
        branch,
        head,
        destination,
    })
}

impl Prepared {
    fn execute(
        self,
        target: &WorktreeTarget,
        mut report: Box<dyn FnMut(String, Option<u8>) + Send>,
    ) -> Result<Effect, String> {
        if git::common_dir(&target.root)? != self.common {
            return Err(tr!(COMMON_PREVIEW_CHANGED_SELECT_BRANCH_AGAIN).into());
        }
        match self.plan {
            Plan::Branch(plan) => {
                plan.execute()?;
                Ok(Effect::Changed(format!(
                    "{} {}",
                    tr!(COMMON_CREATED_SWITCHED),
                    self.destination
                )))
            }
            Plan::Pull(preview) => {
                branch_ops::check_batch_pull(&preview)?;
                let (head, fetched) =
                    match branch_ops::run_direct(&preview, &mut |p| report(p.detail, p.percent)) {
                        Ok(RemoteOutcome::Pulled { head_oid, fetched }) => (Ok(head_oid), fetched),
                        Err(e) if e.fetched.is_some() => (Err(e.message), e.fetched),
                        Err(e) => return Err(e.message),
                        _ => return Err(tr!(COMMON_PREVIEW_CHANGED_SELECT_BRANCH_AGAIN).into()),
                    };
                Ok(Effect::Pulled {
                    branch_name: self.branch,
                    is_current_branch: true,
                    head,
                    conflict: None,
                    fetched,
                    at: SystemTime::now(),
                })
            }
        }
    }
}

impl Workspace {
    pub fn repo_batch(&self) -> Option<&RepoBatch> {
        self.repo_batch.as_ref()
    }

    /// Targets are captured at selection time. An ID that was subsequently
    /// repaired or removed must not silently refer to the replacement path.
    pub fn prepare_repo_batch(
        &mut self,
        targets: Vec<WorktreeTarget>,
        operation: BatchOperation,
        unsaved: Option<WorktreeId>,
    ) {
        if self
            .repo_batch
            .as_ref()
            .is_some_and(|b| b.phase == BatchPhase::Running)
        {
            return;
        }
        let id = self.next_id();
        let mut seen = BTreeSet::new();
        let mut rows = Vec::new();
        let mut pending = VecDeque::new();
        for target in targets {
            if !seen.insert(target.id) {
                continue;
            }
            let repo = self.repo(target.id).filter(|repo| repo.target == target);
            let reason = if repo.is_none() {
                Some(tr!(
                    WORKING_WORKTREE_REGISTRATION_OR_PATH_CHANGED_SELECT_AGAIN
                ))
            } else if Some(target.id) == unsaved {
                Some(tr!(EDITOR_SAVE_DRAFT_FIRST))
            } else if self.writing(target.id) || repo.is_some_and(|r| r.fetching) {
                Some(tr!(BATCH_BUSY))
            } else {
                None
            };
            if reason.is_none() {
                pending.push_back(rows.len());
            }
            rows.push(BatchRow {
                name: repo
                    .map(|r| r.name.clone())
                    .unwrap_or_else(|| target.root.display().to_string()),
                branch: repo.map(|r| r.branch.clone()).unwrap_or_default(),
                target,
                head: String::new(),
                destination: String::new(),
                status: if reason.is_some() {
                    BatchStatus::Blocked
                } else {
                    BatchStatus::Checking
                },
                detail: reason.map(str::to_owned),
                included: false,
                prepared: None,
            });
        }
        if rows.is_empty() {
            return;
        }
        let blocked = rows.len() - pending.len();
        self.repo_batch = Some(RepoBatch {
            id,
            operation,
            phase: BatchPhase::Checking,
            rows,
            pending,
            owner: Arc::new(()),
            unsaved: None,
            active: BTreeMap::new(),
            checked: blocked,
            included: 0,
            blocked,
            scanning: 0,
            succeeded: 0,
            failed: 0,
            cancelled: 0,
        });
        self.pump_batch_checks();
    }

    fn pump_batch_checks(&mut self) {
        let Some(batch) = self.repo_batch.as_mut() else {
            return;
        };
        while batch.scanning < PARALLEL {
            let Some(index) = batch.pending.pop_front() else {
                break;
            };
            let id = batch.id;
            let target = batch.rows[index].target.clone();
            let op = batch.operation.clone();
            let owner = Arc::downgrade(&batch.owner);
            batch.scanning += 1;
            self.runtime.scan.run(move || {
                if owner.strong_count() == 0 {
                    return Event::Noop;
                }
                let result = prepare(&target, &op);
                if owner.strong_count() == 0 {
                    return Event::Noop;
                }
                Event::BatchChecked(Box::new(Checked { id, index, result }))
            });
        }
        if batch.checked == batch.rows.len() {
            batch.finish_review();
        }
    }

    pub(super) fn apply_batch_check(&mut self, checked: Checked) {
        let Some(batch) = self
            .repo_batch
            .as_mut()
            .filter(|b| b.id == checked.id && b.phase == BatchPhase::Checking)
        else {
            return;
        };
        let index = checked.index;
        let row = &mut batch.rows[index];
        if row.status != BatchStatus::Checking {
            return;
        }
        batch.scanning -= 1;
        batch.checked += 1;
        match checked.result {
            Ok(prepared) => {
                row.branch = prepared.branch.clone();
                row.destination = prepared.destination.clone();
                row.head = prepared.head.clone();
                row.status = BatchStatus::Ready;
                row.prepared = Some(prepared);
            }
            Err(e) => batch.block(index, e),
        }
        self.pump_batch_checks();
    }

    pub fn toggle_batch_row(&mut self, id: u64, index: usize) {
        if let Some(batch) = self
            .repo_batch
            .as_mut()
            .filter(|b| b.id == id && b.phase == BatchPhase::Review)
            && let Some(row) = batch
                .rows
                .get_mut(index)
                .filter(|r| r.status == BatchStatus::Ready)
        {
            row.included = !row.included;
            if row.included {
                batch.included += 1;
            } else {
                batch.included -= 1;
            }
        }
    }

    pub fn confirm_repo_batch(&mut self, id: u64, unsaved: Option<WorktreeId>) {
        let Some(batch) = self
            .repo_batch
            .as_mut()
            .filter(|b| b.id == id && b.phase == BatchPhase::Review && b.included != 0)
        else {
            return;
        };
        batch.phase = BatchPhase::Running;
        for i in 0..batch.rows.len() {
            let row = &mut batch.rows[i];
            if row.status != BatchStatus::Ready {
                continue;
            }
            if !row.included {
                row.status = BatchStatus::Excluded;
                row.prepared = None;
            } else if Some(row.target.id) == unsaved {
                batch.included -= 1;
                batch.block(i, tr!(EDITOR_SAVE_DRAFT_FIRST).into());
            } else {
                row.status = BatchStatus::Queued;
                batch.pending.push_back(i);
            }
        }
        self.pump_batch_writes();
    }

    /// The dialog can run in the background. Sample the editor only when
    /// this update can actually advance the queue, never on progress ticks.
    pub fn guard_batch_editor(&mut self, update: &super::Update, dirty: impl FnOnce() -> bool) {
        if let Some(batch) = self.repo_batch.as_mut()
            && batch.can_stop()
            && let Event::Daily(event) = &update.0
            && let super::daily::DailyEvent::Written { serial, .. } = event.as_ref()
            && batch.owns(*serial)
        {
            batch.unsaved = self.selected.filter(|_| dirty());
        }
    }

    fn pump_batch_writes(&mut self) {
        let Some(mut batch) = self.repo_batch.take() else {
            return;
        };
        while batch.active.len() < PARALLEL {
            let Some(i) = batch.pending.pop_front() else {
                break;
            };
            let row = &mut batch.rows[i];
            let target = row.target.clone();
            let prepared = row.prepared.take().expect("only reviewed rows are queued");
            let (kind, label) = match &batch.operation {
                BatchOperation::Pull => (WriteKind::Pull, tr!(BATCH_PULL)),
                BatchOperation::CreateBranch(_) => (WriteKind::Other, tr!(BATCH_CREATE)),
            };
            let submitted = if batch.unsaved == Some(target.id) {
                Err(tr!(EDITOR_SAVE_DRAFT_FIRST).into())
            } else if self.repo(target.id).is_some_and(|r| r.target == target) {
                self.enqueue_write(target.clone(), kind, label.to_owned(), move |report| {
                    prepared.execute(&target, report)
                })
            } else {
                Err(tr!(WORKING_WORKTREE_REGISTRATION_OR_PATH_CHANGED_SELECT_AGAIN).into())
            };
            match submitted {
                Ok(serial) => {
                    row.status = BatchStatus::Running;
                    batch.active.insert(serial, i);
                }
                Err(e) => {
                    row.status = BatchStatus::Failed;
                    row.detail = Some(e);
                    batch.failed += 1;
                }
            }
        }
        if batch.pending.is_empty() && batch.active.is_empty() {
            batch.phase = BatchPhase::Finished;
        }
        self.repo_batch = Some(batch);
    }

    pub(super) fn finish_batch_write(&mut self, serial: u64, result: Result<String, String>) {
        let Some(batch) = self.repo_batch.as_mut() else {
            return;
        };
        let Some(index) = batch.active.remove(&serial) else {
            return;
        };
        let row = &mut batch.rows[index];
        match result {
            Ok(message) => {
                row.status = BatchStatus::Succeeded;
                row.detail = Some(message);
                batch.succeeded += 1;
            }
            Err(e) => {
                row.status = BatchStatus::Failed;
                row.detail = Some(git::redact_urls_in_text(&e));
                batch.failed += 1;
            }
        }
        self.pump_batch_writes();
    }

    pub fn stop_repo_batch(&mut self, id: u64) {
        if let Some(batch) = self
            .repo_batch
            .as_mut()
            .filter(|b| b.id == id && b.phase == BatchPhase::Running)
        {
            for i in batch.pending.drain(..) {
                batch.rows[i].status = BatchStatus::Cancelled;
                batch.rows[i].prepared = None;
                batch.cancelled += 1;
            }
        }
    }
    pub fn dismiss_repo_batch(&mut self, id: u64) {
        if self
            .repo_batch
            .as_ref()
            .is_some_and(|b| b.id == id && b.phase != BatchPhase::Running)
        {
            self.repo_batch = None;
        }
    }
}
