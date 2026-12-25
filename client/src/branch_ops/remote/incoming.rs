//! Commits a Pull would bring in, read from local refs for display only.
//!
//! Keep this out of `RemotePreview`. Confirming a Pull rebuilds the preview and
//! requires an exact match, so a slow or failed log must not affect the write.

use super::{RemoteOperation, RemotePreview, use_stored_history};
use crate::git::{checked, is_oid, line_content, object_id, read_command, run};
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
    /// Immutable revision pair for read-only comparisons. Never accept revspecs
    /// (or option-like input) from the UI.
    pub fn between(base: &str, tip: &str) -> Option<Self> {
        (base.len() == tip.len() && is_oid(base.as_bytes()) && is_oid(tip.as_bytes()))
            .then(|| Self::new(base, tip))
    }

    pub fn reversed(&self) -> Self {
        Self::new(&self.tip, &self.base)
    }

    pub fn base(&self) -> &str {
        &self.base
    }
    pub fn tip(&self) -> &str {
        &self.tip
    }

    /// Only the upstream side, even if the two tips have diverged. Never
    /// substitute the endpoint diff when history is shallow or unrelated.
    pub fn common_ancestor(&self, target: &WorktreeTarget) -> Result<String, String> {
        if self.base == self.tip {
            return Ok(self.base.clone());
        }
        let mut cmd = read_command(&target.root);
        use_stored_history(&mut cmd);
        let result = run(cmd.args(["merge-base", &self.base, &self.tip]))?;
        if !result.status.success() {
            return Err(tr!(COMPARE_NO_ANCESTOR).into());
        }
        object_id(line_content(&result.stdout)?)
    }

    /// One bounded page. The extra row is just a lookahead, so even the
    /// first screen of a large range doesn't wait on a full count.
    pub fn page(
        &self,
        target: &WorktreeTarget,
        offset: usize,
    ) -> Result<(Vec<SyncCommitItem>, bool), String> {
        let mut cmd = read_command(&target.root);
        use_stored_history(&mut cmd);
        let mut items = read_commit_range(cmd, &self.base, &self.tip, offset, INCOMING_LIMIT + 1)?;
        let more = items.len() > INCOMING_LIMIT;
        items.truncate(INCOMING_LIMIT);
        for item in &mut items {
            item.subject = bounded(std::mem::take(&mut item.subject), 512);
            item.author = bounded(std::mem::take(&mut item.author), 128);
        }
        Ok((items, more))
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
    let (latest, more) = range.page(target, 0)?;
    let mut page = IncomingCommits {
        total: (!more).then_some(latest.len() as u64),
        latest,
    };
    if more {
        publish(&page);
        let mut cmd = read_command(&target.root);
        use_stored_history(&mut cmd);
        page.total = checked(
            cmd.args(["rev-list", "--count", &format!("{base}..{tip}"), "--"]),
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
