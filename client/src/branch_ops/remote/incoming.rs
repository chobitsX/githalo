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

/// The excluded tip and the included tip. Push uses its own destination as the base.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IncomingRange {
    base: String,
    tip: String,
}

impl IncomingRange {
    pub(in crate::branch_ops) fn new(base: &str, tip: &str) -> Self {
        Self {
            base: base.to_owned(),
            tip: tip.to_owned(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IncomingCommits {
    /// Unknown until the count finishes, or if only the count failed.
    pub total: Option<u64>,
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
    read_progressive(target, range, |_| {})
}

fn bounded(mut value: String, limit: usize) -> String {
    if value.len() <= limit {
        return value;
    }
    value.truncate(value.floor_char_boundary(limit));
    value.push('…');
    value.shrink_to_fit();
    value
}

// Keep the page even when the history walk is too expensive. Re-count after
// deepening a shallow clone, which can change reachability without moving refs.
pub(crate) fn read_progressive(
    target: &WorktreeTarget,
    range: &IncomingRange,
    publish: impl FnOnce(&IncomingCommits),
) -> Result<IncomingCommits, String> {
    let IncomingRange { base, tip } = range;
    let command = || {
        let mut command = read_command(&target.root);
        use_stored_history(&mut command);
        command
    };
    let mut latest = read_commit_range(command(), base, tip, INCOMING_LIMIT + 1)?;
    let more = latest.len() > INCOMING_LIMIT;
    latest.truncate(INCOMING_LIMIT);
    // At most 50 * (512 + 128 + two ellipses + OID) bytes of text per page.
    for item in &mut latest {
        item.subject = bounded(std::mem::take(&mut item.subject), 512);
        item.author = bounded(std::mem::take(&mut item.author), 128);
    }
    let mut page = IncomingCommits {
        total: (!more).then_some(latest.len() as u64),
        latest,
    };
    if more {
        publish(&page);
        page.total = checked(
            command().args(["rev-list", "--count", &format!("{base}..{tip}"), "--"]),
            tr!(REPO_READ_INCOMING_COMMITS),
        )
        .ok()
        .and_then(|bytes| std::str::from_utf8(&bytes).ok()?.trim().parse().ok())
        .filter(|&n| n > INCOMING_LIMIT as u64);
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_review_fields_are_bounded_on_utf8_boundaries() {
        let long = bounded("界".repeat(100_000), 512);
        assert_eq!(long.len(), 513);
        assert!(long.ends_with('…'));
        assert!(long.capacity() < 1024);
        assert_eq!(bounded("abc".into(), 3), "abc");
    }
}
