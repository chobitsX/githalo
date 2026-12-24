//! Commits a Pull would bring in, read from local refs for display only.
//!
//! Keep this out of `RemotePreview`. Confirming a Pull rebuilds the preview and
//! requires an exact match, so a slow or failed log must not affect the write.

use super::{RemoteOperation, RemotePreview, use_stored_history};
use crate::git::{checked, read_command};
use crate::repo_admin::{SyncCommitItem, read_commit_range};
use crate::tr;
use crate::worktree::WorktreeTarget;

/// Rows listed in a Pull review. `IncomingCommits::total` covers the rest.
pub const INCOMING_LIMIT: usize = 50;

/// The local tip of a branch and its upstream tip, both as commit IDs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IncomingRange {
    local: String,
    upstream: String,
}

impl IncomingRange {
    pub(in crate::branch_ops) fn new(local: &str, upstream: &str) -> Self {
        Self {
            local: local.to_owned(),
            upstream: upstream.to_owned(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IncomingCommits {
    pub total: u64,
    /// The latest commits, newest first.
    pub latest: Vec<SyncCommitItem>,
}

impl RemotePreview {
    /// `None` means that this Pull has no local tracking ref to compare with,
    /// which differs from an empty range.
    pub fn incoming_range(&self) -> Option<IncomingRange> {
        (self.kind == RemoteOperation::Pull)
            .then_some(self.expected_tracking_oid.as_deref())
            .flatten()
            .map(|upstream| IncomingRange::new(&self.branch_oid, upstream))
    }
}

/// Read the incoming commits without fetching.
pub fn read_incoming(
    target: &WorktreeTarget,
    range: &IncomingRange,
) -> Result<IncomingCommits, String> {
    let IncomingRange { local, upstream } = range;
    // Match the ancestry used by the divergence and fast-forward checks.
    let command = || {
        let mut command = read_command(&target.root);
        use_stored_history(&mut command);
        command
    };
    let latest = read_commit_range(command(), local, upstream, INCOMING_LIMIT)?;
    let total = if latest.len() < INCOMING_LIMIT {
        latest.len() as u64
    } else {
        let count = checked(
            command().args(["rev-list", "--count", &format!("{local}..{upstream}"), "--"]),
            tr!(REPO_READ_INCOMING_COMMITS),
        )?;
        String::from_utf8_lossy(&count)
            .trim()
            .parse()
            .map_err(|_| tr!(COMMON_GIT_RETURNED_INCOMPLETE_COMMIT_LIST).to_owned())?
    };
    Ok(IncomingCommits { total, latest })
}
