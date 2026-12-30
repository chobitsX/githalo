//! Per-worktree, read-only branch totals. All enumeration, comparison and
//! sorting happens in the summary pool. A snapshot never authorizes a write.
use super::{
    HEADS, IncomingRange, RemoteOperation, RemotePreview, checked, os_string, read_command, run,
};
use crate::worktree::{SyncCounts, SyncStatus, UpstreamConfig, UpstreamStatus, WorktreeTarget};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::Path;

const MAX_REFS: usize = 32_768;
const MAX_BRANCHES: usize = 4096;
const MAX_ARG_BYTES: usize = 12_000;
const MAX_REFSPEC_RULES: usize = 128;
// Each extra comparison base adds one output column for every row in a batch.
const MAX_EXTRA_BASES: usize = 16;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Destination {
    pub remote: OsString,
    pub reference: OsString,
    pub label: String,
    tracking: OsString,
    oid: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BranchDelta {
    pub reference: OsString,
    pub name: String,
    pub current: bool,
    pub occupied: bool,
    pub pull: Option<Destination>,
    pub push: Option<Destination>,
    pub counts: SyncCounts,
    pub push_diverged: bool,
    compare_push_by_oid: bool,
    oid: String,
}

impl BranchDelta {
    pub fn destination(&self, op: RemoteOperation) -> Option<&Destination> {
        match op {
            RemoteOperation::Pull => self.pull.as_ref(),
            RemoteOperation::Push => self.push.as_ref(),
        }
    }

    pub fn count(&self, op: RemoteOperation) -> u64 {
        match op {
            RemoteOperation::Pull => self.counts.behind,
            RemoteOperation::Push => self.counts.ahead,
        }
    }

    /// The commits counted by `counts.behind`.
    pub fn incoming_range(&self) -> Option<IncomingRange> {
        self.pull
            .as_ref()
            .map(|upstream| IncomingRange::new(&self.oid, &upstream.oid))
    }

    /// A push may target a different remote or branch from the pull upstream.
    pub fn review_range(&self, kind: RemoteOperation) -> Option<IncomingRange> {
        match kind {
            RemoteOperation::Pull => self.incoming_range(),
            RemoteOperation::Push => self
                .push
                .as_ref()
                .map(|d| IncomingRange::new(&d.oid, &self.oid)),
        }
    }

    pub fn matches(&self, preview: &RemotePreview) -> bool {
        self.reference == preview.branch_ref()
            && self.current == preview.is_current_branch()
            && self.oid == preview.head_oid()
            && self.destination(preview.kind()).is_some_and(|dest| {
                dest.remote == preview.remote()
                    && dest.reference == preview.remote_ref()
                    && preview.tracking_oid() == Some(dest.oid.as_str())
            })
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct BranchSummary {
    pub target: WorktreeTarget,
    pub totals: SyncCounts,
    pub branches: Vec<BranchDelta>,
    pub incomplete: bool,
    current: Option<usize>,
    pull: Vec<usize>,
    push: Vec<usize>,
}

impl BranchSummary {
    pub fn current(&self) -> Option<&BranchDelta> {
        self.current.map(|i| &self.branches[i])
    }

    // for-each-ref sorts raw ref names. Look up only the visible branch rows.
    pub fn branch(&self, name: &OsStr, oid: &str) -> Option<&BranchDelta> {
        self.for_action(Some(name)).filter(|b| b.oid == oid)
    }

    /// None identifies the current branch. An explicit ref must always match exactly.
    pub fn for_action(&self, reference: Option<&OsStr>) -> Option<&BranchDelta> {
        let Some(reference) = reference else {
            return self.current();
        };
        let index = self
            .branches
            .binary_search_by(|b| {
                b.reference
                    .as_encoded_bytes()
                    .cmp(reference.as_encoded_bytes())
            })
            .ok()?;
        self.branches.get(index)
    }

    pub fn candidates(&self, op: RemoteOperation) -> &[usize] {
        match op {
            RemoteOperation::Pull => &self.pull,
            RemoteOperation::Push => &self.push,
        }
    }
}

#[derive(Default)]
struct Policy {
    mode: Vec<u8>,
    rules: HashMap<OsString, Vec<OsString>>,
    fetch: HashMap<OsString, Vec<OsString>>,
    mirrors: HashSet<OsString>,
}

impl Policy {
    fn read(root: &Path, head: Option<&OsStr>) -> Option<(Self, bool)> {
        // With no branch remote, a missing upstream is unambiguous. If a
        // configured remote has no matching ref, let the regular status read
        // distinguish missing mappings from a deleted upstream.
        let pattern = if head.is_some() {
            r"^(push\.default|remote\..*\.(push|fetch|mirror)|branch\..*\.remote)$"
        } else {
            r"^(push\.default|remote\..*\.(push|fetch|mirror))$"
        };
        let out =
            run(read_command(root).args(["config", "--null", "--get-regexp", pattern])).ok()?;
        if !out.status.success() && (out.status.code() != Some(1) || !out.stderr.is_empty()) {
            return None;
        }
        let mut policy = Self::default();
        let mut configured = false;
        for entry in out.stdout.split(|&c| c == 0).filter(|r| !r.is_empty()) {
            let (key, value) = super::split_at_byte(entry, b'\n').unwrap_or((entry, b"true"));
            if let Some(name) = key.strip_prefix(b"branch.") {
                configured |= name.strip_suffix(b".remote") == head.map(OsStr::as_encoded_bytes);
                continue;
            }
            if key == b"push.default" {
                policy.mode = value.to_ascii_lowercase();
                continue;
            }
            let key = key.strip_prefix(b"remote.")?;
            if let Some(remote) = key.strip_suffix(b".push") {
                policy
                    .rules
                    .entry(os_string(remote).ok()?)
                    .or_default()
                    .push(os_string(value).ok()?);
            } else if let Some(remote) = key.strip_suffix(b".fetch") {
                policy
                    .fetch
                    .entry(os_string(remote).ok()?)
                    .or_default()
                    .push(os_string(value).ok()?);
            } else if let Some(remote) = key.strip_suffix(b".mirror")
                && !matches!(value, b"false" | b"no" | b"off" | b"0")
            {
                policy.mirrors.insert(os_string(remote).ok()?);
            }
        }
        Some((policy, configured))
    }

    fn simple(&self) -> bool {
        matches!(self.mode.as_slice(), b"" | b"simple")
    }

    fn command(&self, root: &Path) -> std::process::Command {
        let mut cmd = read_command(root);
        cmd.env("LC_ALL", "C").env("GIT_NO_LAZY_FETCH", "1");
        // In a triangular workflow Git may leave %(push) empty for simple.
        // Ask for the same-name ref, then apply the same-remote check below.
        if self.simple() {
            cmd.args(["-c", "push.default=current"]);
        }
        cmd.args(["for-each-ref", "--sort=refname"]);
        cmd
    }

    fn push_ref(
        &self,
        reference: &OsStr,
        remote: &OsStr,
        upstream: &OsStr,
        merge: &OsStr,
        current: bool,
    ) -> Option<OsString> {
        if remote.is_empty() || remote == "." || self.mirrors.contains(remote) {
            return None;
        }
        if let Some(rules) = self.rules.get(remote) {
            let short = os_string(reference.as_encoded_bytes().strip_prefix(HEADS)?).ok()?;
            // Avoid rescanning unbounded user configuration for every local branch.
            if rules.len() > MAX_REFSPEC_RULES {
                return None;
            }
            return super::remote::configured_push_ref(reference, &short, rules, current)
                .ok()
                .filter(|r| r.as_encoded_bytes().starts_with(HEADS));
        }
        match self.mode.as_slice() {
            b"current" => Some(reference.into()),
            b"" | b"simple" if remote != upstream || merge.is_empty() || merge == reference => {
                Some(reference.into())
            }
            b"upstream" | b"tracking" if upstream == remote && !merge.is_empty() => {
                Some(merge.into())
            }
            _ => None,
        }
    }
}

fn destination(
    remote: &OsStr,
    reference: &OsStr,
    tracking: &OsStr,
    refs: &HashMap<OsString, String>,
) -> Option<Destination> {
    if remote.is_empty() || reference.is_empty() || tracking.is_empty() {
        return None;
    }
    let oid = refs.get(tracking)?.clone();
    let branch = reference.to_string_lossy();
    let branch = branch.strip_prefix("refs/heads/").unwrap_or(&branch);
    let label = if remote == "." {
        branch.to_owned()
    } else {
        format!("{}/{branch}", remote.to_string_lossy())
    };
    Some(Destination {
        remote: remote.into(),
        reference: reference.into(),
        tracking: tracking.into(),
        label,
        oid,
    })
}

fn read_refs(
    target: &WorktreeTarget,
    policy: &Policy,
    max_refs: usize,
) -> Option<(Vec<BranchDelta>, bool)> {
    const FORMAT: &str = concat!(
        "--format=%(refname)%00%(objectname)%00%(HEAD)%00%(symref)%00",
        "%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)%00",
        "%(push)%00%(push:remotename)%00%(worktreepath)%00",
    );
    let output = checked(
        policy
            .command(&target.root)
            .arg(format!("--count={}", max_refs + 1))
            .args([FORMAT, "--", "refs/heads/", "refs/remotes/"]),
        crate::tr!(BRANCH_FAILED_READ_BRANCHES_TAGS),
    )
    .ok()?;
    let mut refs = HashMap::new();
    let mut locals = Vec::new();
    let mut bytes = output.as_slice();
    let mut seen = 0;
    while !bytes.is_empty() {
        seen += 1;
        if seen > max_refs {
            return None;
        }
        let mut next = || {
            let (field, tail) = super::split_at_byte(bytes, 0)?;
            bytes = tail;
            Some(field)
        };
        let name = next()?;
        let oid = next()?;
        let current = next()? == b"*";
        let symbolic = next()?;
        let pull = next()?;
        let upstream = next()?;
        let merge = next()?;
        let push = next()?;
        let push_remote = next()?;
        let occupied = !next()?.is_empty() && !current;
        bytes = bytes
            .strip_prefix(b"\r\n")
            .or_else(|| bytes.strip_prefix(b"\n"))?;
        if !symbolic.is_empty() {
            continue;
        }
        let reference = os_string(name).ok()?;
        let oid = super::object_id(oid).ok()?;
        refs.insert(reference.clone(), oid.clone());
        if let Some(short) = name.strip_prefix(HEADS) {
            if locals.len() >= MAX_BRANCHES {
                return None;
            }
            locals.push((
                reference,
                String::from_utf8_lossy(short).into_owned(),
                oid,
                current,
                occupied,
                os_string(pull).ok()?,
                os_string(upstream).ok()?,
                os_string(merge).ok()?,
                os_string(push).ok()?,
                os_string(push_remote).ok()?,
            ));
        }
    }
    let mut incomplete = false;
    let mut branches = Vec::with_capacity(locals.len());
    let mut default_remote = None;
    for (
        reference,
        name,
        oid,
        current,
        occupied,
        tracking,
        upstream,
        merge,
        push_ref,
        mut push_remote,
    ) in locals
    {
        let pull = destination(&upstream, &merge, &tracking, &refs);
        // Without a configured upstream Git can omit the remote name too.
        // Resolve the preview's default once for all explicit push rules.
        if push_remote.is_empty() && !policy.rules.is_empty() {
            push_remote = default_remote
                .get_or_insert_with(|| {
                    super::remote::default_remote(&target.root).unwrap_or_default()
                })
                .clone();
        }
        // Git may leave %(push) empty for HEAD or shorthand refspecs. Use the
        // same fetch mapping as the preview, never assume refs/remotes/<name>.
        let compare_push_by_oid = push_ref.is_empty() && policy.rules.contains_key(&push_remote);
        let push = policy
            .push_ref(&reference, &push_remote, &upstream, &merge, current)
            .and_then(|r| {
                if !compare_push_by_oid {
                    return destination(&push_remote, &r, &push_ref, &refs);
                }
                let rules = policy.fetch.get(&push_remote)?;
                if rules.len() > MAX_REFSPEC_RULES {
                    return None;
                }
                let mapped =
                    super::remote::mapped_tracking_ref(r.as_encoded_bytes(), rules).ok()??;
                if !mapped.as_encoded_bytes().starts_with(b"refs/remotes/") {
                    return None;
                }
                destination(&push_remote, &r, &mapped, &refs)
            });
        incomplete |= pull.is_none() || push.is_none();
        branches.push(BranchDelta {
            reference,
            name,
            current,
            occupied,
            pull,
            push,
            counts: SyncCounts::from_left_right(0, 0),
            push_diverged: false,
            compare_push_by_oid,
            oid,
        });
    }
    Some((branches, incomplete))
}

fn compare_batch(
    root: &Path,
    policy: &Policy,
    branches: &mut [BranchDelta],
    changed: &[usize],
    extra_bases: &[String],
) -> Option<()> {
    const FORMAT: &str = concat!(
        "--format=%(refname)%00%(objectname)%00",
        "%(upstream:track,nobracket)%00%(push:track,nobracket)%00",
    );
    let mut format = FORMAT.to_owned();
    for oid in extra_bases {
        format.push_str(&format!("%(ahead-behind:{oid})%00"));
    }
    let output = checked(
        policy
            .command(root)
            .arg(format)
            .arg("--")
            .args(changed.iter().map(|&i| &branches[i].reference)),
        crate::tr!(BRANCH_FAILED_READ_BRANCHES_TAGS),
    )
    .ok()?;
    let mut rows = output.split(|&b| b == b'\n').filter(|l| !l.is_empty());
    for &i in changed {
        let b = &mut branches[i];
        let mut parts = rows.next()?.split(|&c| c == 0);
        if parts.next()? != b.reference.as_encoded_bytes() || parts.next()? != b.oid.as_bytes() {
            return None;
        }
        let (pull_ahead, behind, gone) = super::parse_upstream_track(parts.next()?);
        let push_track = parts.next()?;
        // Missing/changed comparisons must not be cached as synchronized.
        if let Some(dest) = &b.pull {
            if gone || (dest.oid == b.oid) != (pull_ahead == 0 && behind == 0) {
                return None;
            }
            b.counts.behind = behind as u64;
        }
        if let Some(dest) = &b.push {
            let (ahead, push_behind, push_gone) = if b.compare_push_by_oid && dest.oid != b.oid {
                let column = extra_bases.iter().position(|oid| *oid == dest.oid)?;
                let counts = std::str::from_utf8(parts.nth(column)?).ok()?;
                let (ahead, behind) = counts.split_once(' ')?;
                (ahead.parse().ok()?, behind.parse().ok()?, false)
            } else {
                super::parse_upstream_track(push_track)
            };
            if push_gone || (dest.oid == b.oid) != (ahead == 0 && push_behind == 0) {
                return None;
            }
            b.counts.ahead = ahead as u64;
            b.push_diverged = ahead > 0 && push_behind > 0;
        }
    }
    rows.next().is_none().then_some(())
}

pub(crate) fn read_summary(
    target: &WorktreeTarget,
    previous: Option<&BranchSummary>,
) -> Option<BranchSummary> {
    let (policy, _) = Policy::read(&target.root, None)?;
    let (mut branches, incomplete) = read_refs(target, &policy, MAX_REFS)?;
    let old: HashMap<_, _> = previous
        .filter(|p| p.target == *target)
        .into_iter()
        .flat_map(|p| &p.branches)
        .map(|b| (b.reference.as_os_str(), b))
        .collect();
    let mut changed = Vec::new();
    for (i, b) in branches.iter_mut().enumerate() {
        if let Some(prior) = old.get(b.reference.as_os_str())
            && b.oid == prior.oid
            && b.pull == prior.pull
            && b.push == prior.push
        {
            b.counts = prior.counts;
            b.push_diverged = prior.push_diverged;
        } else if b.pull.iter().chain(&b.push).any(|d| d.oid != b.oid) {
            changed.push(i);
        }
    }
    // Bound argv on Windows too. Only changed comparisons enter the history walk.
    let mut pending = changed.as_slice();
    while !pending.is_empty() {
        let mut bytes = 0;
        let mut extra_bases = Vec::new();
        let len = pending
            .iter()
            .take_while(|&&i| {
                let branch = &branches[i];
                bytes += branch.reference.len() + 3;
                if bytes > MAX_ARG_BYTES {
                    return false;
                }
                if branch.compare_push_by_oid
                    && let Some(dest) = &branch.push
                    && dest.oid != branch.oid
                    && !extra_bases.contains(&dest.oid)
                {
                    if extra_bases.len() == MAX_EXTRA_BASES {
                        return false;
                    }
                    extra_bases.push(dest.oid.clone());
                }
                true
            })
            .count();
        if len == 0 {
            return None;
        }
        compare_batch(
            &target.root,
            &policy,
            &mut branches,
            &pending[..len],
            &extra_bases,
        )?;
        pending = &pending[len..];
    }
    Some(summarize(target, branches, incomplete))
}

/// A fresh clone normally needs no graph walks. One ref enumeration then
/// supplies both the current branch and the sidebar totals. Never infer a
/// zero delta when a configured destination is missing or has a different tip.
pub(crate) fn recovered_branches(
    target: &WorktreeTarget,
    head: &OsStr,
    verified_oid: &str,
) -> Option<(SyncStatus, BranchSummary)> {
    let name = os_string(head.as_encoded_bytes().strip_prefix(HEADS)?).ok()?;
    let (policy, configured) = Policy::read(&target.root, Some(&name))?;
    if !policy.rules.is_empty() {
        return None;
    }
    // Don't turn the status lane into a full ref scan for a large repo.
    const RECOVERY_REF_LIMIT: usize = 512;
    let (branches, incomplete) = read_refs(target, &policy, RECOVERY_REF_LIMIT)?;
    let branch = branches.iter().find(|b| b.current)?;
    if branch.reference != head
        || branch.oid != verified_oid
        || branches
            .iter()
            .any(|b| b.pull.iter().chain(&b.push).any(|d| d.oid != b.oid))
    {
        return None;
    }
    let upstream = match &branch.pull {
        Some(dest) => UpstreamStatus::Resolved {
            config: UpstreamConfig {
                remote: dest.remote.clone(),
                merge_ref: dest.reference.clone(),
            },
            tracking_ref: dest.tracking.clone(),
            oid: dest.oid.clone(),
            comparison: Ok(SyncCounts::from_left_right(0, 0)),
        },
        None if !configured => UpstreamStatus::NotConfigured,
        None => return None,
    };
    let status = SyncStatus::Branch {
        branch_ref: branch.reference.clone(),
        head_oid: branch.oid.clone(),
        upstream,
    };
    Some((status, summarize(target, branches, incomplete)))
}

fn summarize(
    target: &WorktreeTarget,
    branches: Vec<BranchDelta>,
    incomplete: bool,
) -> BranchSummary {
    let mut totals = SyncCounts::from_left_right(0, 0);
    let mut ranked = |op| {
        let mut entries = Vec::new();
        for (i, b) in branches.iter().enumerate() {
            let n = b.count(op);
            if n == 0 {
                continue;
            }
            match op {
                RemoteOperation::Pull => totals.behind = totals.behind.saturating_add(n),
                RemoteOperation::Push => totals.ahead = totals.ahead.saturating_add(n),
            }
            entries.push(i);
        }
        entries.sort_by_key(|&i| {
            (
                !branches[i].current,
                std::cmp::Reverse(branches[i].count(op)),
            )
        });
        entries
    };
    let pull = ranked(RemoteOperation::Pull);
    let push = ranked(RemoteOperation::Push);
    BranchSummary {
        target: target.clone(),
        current: branches.iter().position(|b| b.current),
        branches,
        totals,
        incomplete,
        pull,
        push,
    }
}
