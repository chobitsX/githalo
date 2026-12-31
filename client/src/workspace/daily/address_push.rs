//! A single worktree write covers the confirmed set of addresses. Only
//! redacted labels and immutable source identifiers survive the operation.
use super::*;
use crate::branch_ops::AddressStatus;

#[derive(Clone, Debug)]
pub struct AddressResult {
    pub index: usize,
    pub label: Arc<str>,
    pub status: AddressStatus,
}

#[derive(Clone, Debug)]
pub struct AddressReport {
    review_id: u64,
    version: [u8; 32],
    pub remote: String,
    pub branch: OsString,
    pub current: bool,
    pub destination: String,
    pub head: String,
    pub limit: Option<String>,
    pub rows: Vec<AddressResult>,
}

impl AddressReport {
    fn new(review_id: u64, preview: &RemotePreview, indices: &[usize]) -> Self {
        let addresses = preview.push_addresses();
        let rows = indices
            .iter()
            .map(|&index| AddressResult {
                index,
                label: Arc::from(addresses[index].display().to_string_lossy()),
                status: AddressStatus::Pending,
            })
            .collect();
        Self {
            review_id,
            version: preview.push_targets().expect("push catalog").version,
            remote: preview.remote().to_string_lossy().into_owned(),
            branch: preview.branch_ref().into(),
            current: preview.is_current_branch(),
            destination: preview
                .remote_ref()
                .to_string_lossy()
                .trim_start_matches("refs/heads/")
                .to_owned(),
            head: preview.head_oid().to_owned(),
            limit: preview.push_limit().map(str::to_owned),
            rows,
        }
    }

    pub fn matches(&self, p: &RemotePreview) -> bool {
        self.branch == p.branch_ref()
            && self.current == p.is_current_branch()
            && self.head == p.head_oid()
            && self.remote.as_str() == p.remote()
            && self.limit.as_deref() == p.push_limit()
            && p.remote_ref().to_string_lossy().strip_prefix("refs/heads/")
                == Some(self.destination.as_str())
            && p.push_targets().is_some_and(|t| self.version == t.version)
    }

    pub fn summary(&self) -> String {
        let sent = self
            .rows
            .iter()
            .filter(|r| r.status == AddressStatus::Pushed)
            .count();
        let failed = self.rows.iter().filter(|r| r.status.failed()).count();
        tr_format!(
            PushUrlResults,
            remote = self.remote,
            sent,
            failed,
            skipped = self.rows.len() - sent - failed
        )
    }

    pub fn retry_indices(&self) -> Vec<usize> {
        self.rows
            .iter()
            .filter(|r| r.status.failed() || r.status == AddressStatus::Stopped)
            .map(|r| r.index)
            .collect()
    }
}

impl Workspace {
    pub fn address_report(&self, target: &WorktreeTarget) -> Option<&Arc<AddressReport>> {
        self.writes
            .get(&target.id)
            .filter(|r| &r.target == target)?
            .addresses
            .as_ref()
    }

    pub(super) fn confirm_addresses(&mut self, id: u64, indices: Vec<usize>) {
        let Some(DailyReview {
            kind: ReviewKind::Remote(preview),
            ..
        }) = self.daily.review.as_ref().filter(|r| r.id == id)
        else {
            return;
        };
        if self.daily.direct_summary.is_some()
            || self.daily.preparing
            || self.active_target() != Some(preview.worktree())
            || !preview.valid_address_indices(&indices)
        {
            return;
        }
        let preview = preview.clone();
        let target = preview.worktree().clone();
        if !self.valid_target(&target) {
            return;
        }
        let worktree_id = target.id;
        let report = AddressReport::new(id, &preview, &indices);
        let label = tr_format!(
            PushUrlRunning,
            remote = report.remote,
            current = 1,
            total = indices.len()
        );
        let events = self.runtime.events_sender();
        let run = self.enqueue_write(target, WriteKind::Push, label, move |_| {
            branch_ops::run_address_push(&preview, &indices, |index, status| {
                let _ = events.try_send(super::super::Update(event(DailyEvent::AddressProgress {
                    id,
                    worktree_id,
                    index,
                    status,
                })));
            })
            .map(Effect::AddressResults)
        });
        match run {
            Ok(serial) => {
                if let Some(write) = self
                    .writes
                    .get_mut(&worktree_id)
                    .filter(|w| w.serial == serial)
                {
                    write.addresses = Some(Arc::new(report));
                }
            }
            Err(error) => self.daily_error(error),
        }
    }

    pub(super) fn address_progress(
        &mut self,
        id: u64,
        worktree_id: WorktreeId,
        index: usize,
        status: AddressStatus,
    ) {
        let Some(write) = self.writes.get_mut(&worktree_id).filter(|r| r.running()) else {
            return;
        };
        let Some(report) = write.addresses.as_mut().filter(|r| r.review_id == id) else {
            return;
        };
        let report = Arc::make_mut(report);
        let Some(row) = report.rows.get_mut(index) else {
            return;
        };
        row.status = status;
        if matches!(status, AddressStatus::Sending(_) | AddressStatus::Checking) {
            write.active.label = tr_format!(
                PushUrlRunning,
                remote = report.remote,
                current = index + 1,
                total = report.rows.len()
            );
            write.active.percent = match status {
                AddressStatus::Sending(percent) => percent,
                _ => None,
            };
        }
    }
}

impl WriteRecord {
    pub(super) fn finish_addresses(
        &mut self,
        states: Vec<AddressStatus>,
    ) -> Result<String, String> {
        let Some(report) = &mut self.addresses else {
            return Err(tr!(PUSH_URL_CHANGED).into());
        };
        let report = Arc::make_mut(report);
        if report.rows.len() != states.len() {
            return Err(tr!(PUSH_URL_CHANGED).into());
        }
        for (row, status) in report.rows.iter_mut().zip(states) {
            row.status = status;
        }
        let message = report.summary();
        if report
            .rows
            .iter()
            .all(|r| r.status == AddressStatus::Pushed)
        {
            Ok(message)
        } else {
            Err(message)
        }
    }
}
