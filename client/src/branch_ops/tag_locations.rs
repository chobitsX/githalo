//! A read-only, point-in-time comparison with one configured fetch remote.
//! A local tag has no remote-tracking counterpart. Never infer absence from
//! fetch, an incomplete advertisement, or the target of a peeled tag.
use super::{BranchSnapshot, TagBranch, WorktreeState};
use crate::git::{is_oid, read_process::read_bounded, worktree_identity};
use crate::history::{CommitRef, CommitRefKind};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    ffi::OsStr,
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_NAMES: usize = 200_000;
const MAX_LINE: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TagRemotes {
    pub(super) names: Vec<String>,
    multiple_push_urls: bool,
    fingerprint: [u8; 32],
}

impl TagRemotes {
    // This replaces the existing remote-name query in read_branches.
    // Keep only names and a digest, never URLs containing credentials.
    pub(super) fn read(state: &WorktreeState) -> Option<Self> {
        let mut cmd = state.command();
        cmd.env("LC_ALL", "C").args(["remote", "-v"]);
        let out = crate::git::run(&mut cmd).ok()?;
        if !out.status.success() {
            return None;
        }
        let mut push_count = 0;
        let mut names: Vec<_> = out
            .stdout
            .split(|&c| c == b'\n')
            .inspect(|line| {
                if line.ends_with(b" (push)") || line.ends_with(b" (push)\r") {
                    push_count += 1;
                }
            })
            .filter_map(|line| line.iter().position(|&b| b == b'\t').map(|i| &line[..i]))
            .filter_map(|name| std::str::from_utf8(name).ok())
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_whitespace))
            .map(str::to_owned)
            .collect();
        names.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        names.dedup();
        Some(Self {
            multiple_push_urls: push_count > 1,
            names,
            fingerprint: Sha256::digest(&out.stdout).into(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagSource(
    crate::worktree::WorktreeTarget,
    crate::git::WorktreeIdentity,
    [u8; 32],
);
impl TagSource {
    pub fn matches_target(&self, t: &crate::worktree::WorktreeTarget) -> bool {
        self.0 == *t
    }
}

impl BranchSnapshot {
    // Presentation hint only. The write path never trusts the snapshot.
    pub fn has_push_choices(&self) -> bool {
        self.tag_remotes.multiple_push_urls || self.tag_remotes.names.len() > 1
    }

    pub fn tag_source(&self) -> TagSource {
        TagSource(
            self.state.target.clone(),
            self.state.identity.clone(),
            self.tag_remotes.fingerprint,
        )
    }
    pub fn tag_version(&self) -> [u8; 32] {
        self.tag_version
    }
    pub fn tag_remotes(&self) -> &[String] {
        &self.tag_remotes.names
    }
    pub fn same_tag_source(&self, other: &Self) -> bool {
        self.worktree() == other.worktree()
            && self.state.identity == other.state.identity
            && self.tag_remotes.fingerprint == other.tag_remotes.fingerprint
    }
    pub fn same_local_tags(&self, other: &Self) -> bool {
        self.tag_version == other.tag_version
    }
    // for-each-ref --sort=refname sorts by the original full ref bytes.
    pub fn local_tag(&self, name: &str) -> Option<&TagBranch> {
        let index = self
            .tags
            .binary_search_by(|tag| {
                tag.reference.as_encoded_bytes()[super::TAGS.len()..].cmp(name.as_bytes())
            })
            .ok()?;
        self.tags.get(index)
    }
    pub fn read_remote_tags(
        &self,
        remote: &str,
        live: impl Fn() -> bool + Sync,
    ) -> Result<RemoteTags, TagReadError> {
        let start = Instant::now();
        let active = || live() && start.elapsed() < TIMEOUT;
        let failure = || {
            if start.elapsed() >= TIMEOUT {
                TagReadError::Timeout
            } else {
                TagReadError::Unavailable
            }
        };
        let valid = || {
            active()
                && self.tag_remotes.names.iter().any(|n| n == remote)
                && worktree_identity(&self.worktree().root).as_ref().ok()
                    == Some(&self.state.identity)
                && TagRemotes::read(&self.state)
                    .is_some_and(|r| r.fingerprint == self.tag_remotes.fingerprint)
        };
        if !valid() {
            return Err(failure());
        }
        let mut cmd = self
            .state
            .remote_command(OsStr::new(remote))
            .map_err(|_| failure())?;
        cmd.env("GCM_INTERACTIVE", "Never").args([
            "-c",
            "credential.interactive=false",
            "ls-remote",
            "--tags",
            "--",
            remote,
        ]);
        let bytes = read_bounded(cmd, None, MAX_BYTES, &active).ok_or_else(failure)?;
        let result = RemoteTags::parse(&bytes, active);
        if !valid() {
            return Err(failure());
        }
        result
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum TagReadError {
    Unavailable,
    Timeout,
    Limit,
    Invalid,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct RemoteTag {
    pub raw: String,
    peeled: Option<String>,
}

impl RemoteTag {
    pub fn target(&self) -> &str {
        self.peeled.as_deref().unwrap_or(&self.raw)
    }
}

#[derive(Debug)]
pub struct RemoteTags {
    entries: HashMap<String, RemoteTag>,
    pub weight: usize,
}

impl RemoteTags {
    pub fn same_entries(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
    pub fn get(&self, name: &str) -> Option<&RemoteTag> {
        self.entries.get(name)
    }
    fn parse(bytes: &[u8], active: impl Fn() -> bool) -> Result<Self, TagReadError> {
        use TagReadError::*;
        if bytes.len() > MAX_BYTES {
            return Err(Limit);
        }
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            return Err(Invalid);
        }
        let mut entries = HashMap::<String, RemoteTag>::new();
        let mut oid_len = None;
        for (i, line) in bytes.split_inclusive(|&b| b == b'\n').enumerate() {
            if i % 1024 == 0 && !active() {
                return Err(Timeout);
            }
            if line.len() > MAX_LINE || i >= 2 * MAX_NAMES {
                return Err(Limit);
            }
            let line = std::str::from_utf8(&line[..line.len() - 1]).map_err(|_| Invalid)?;
            let (oid, r) = line
                .trim_end_matches('\r')
                .split_once('\t')
                .ok_or(Invalid)?;
            if !is_oid(oid.as_bytes())
                || *oid_len.get_or_insert(oid.len()) != oid.len()
                || oid.bytes().all(|b| b == b'0')
            {
                return Err(Invalid);
            }
            let tag = r.strip_prefix("refs/tags/").ok_or(Invalid)?;
            let peeled = tag.strip_suffix("^{}");
            let name = peeled.unwrap_or(tag);
            if name.is_empty()
                || name
                    .bytes()
                    .any(|b| b <= 32 || b == 127 || b"~^:?*[\\\\ ".contains(&b))
                || name.contains("..")
                || name.contains("@{")
                || name.ends_with('.')
                || name
                    .split('/')
                    .any(|p| p.is_empty() || p.starts_with('.') || p.ends_with(".lock"))
            {
                return Err(Invalid);
            }
            let entry = entries.entry(name.to_owned()).or_default();
            if peeled.is_some() {
                if entry.peeled.replace(oid.to_ascii_lowercase()).is_some() {
                    return Err(Invalid);
                }
            } else if entry.raw.is_empty() {
                entry.raw = oid.to_ascii_lowercase()
            } else {
                return Err(Invalid);
            }
            if entries.len() > MAX_NAMES {
                return Err(Limit);
            }
        }
        if entries.values().any(|e| e.raw.is_empty()) {
            return Err(Invalid);
        }
        let weight = bytes.len() * 2 + entries.capacity() * 112;
        Ok(Self { entries, weight })
    }
    /// Local changes only require rebuilding the projection, not another network request.
    pub fn local_projection(
        &self,
        snapshot: &BranchSnapshot,
        live: impl Fn() -> bool,
    ) -> Option<RemoteOnly> {
        let mut names = Vec::new();
        for (i, (name, tag)) in self.entries.iter().enumerate() {
            if i % 512 == 0 && !live() {
                return None;
            }
            if snapshot.local_tag(name).is_none() {
                names.push((tag.target(), name.as_str()));
            }
        }
        names.sort_unstable();
        let mut direct = HashMap::new();
        for group in names.chunk_by(|a, b| a.0 == b.0) {
            if !live() {
                return None;
            }
            let refs = group
                .iter()
                .map(|(_, name)| CommitRef {
                    name: (*name).to_owned(),
                    kind: CommitRefKind::Tag,
                })
                .collect();
            direct.insert(group[0].0.to_owned(), Arc::new(refs));
        }
        names.sort_unstable_by_key(|r| r.1);
        let weight = names
            .iter()
            .map(|(_, name)| name.len() * 2 + 96)
            .sum::<usize>()
            + direct.capacity() * 128;
        Some(RemoteOnly {
            weight,
            names: names.into_iter().map(|(_, n)| n.to_owned()).collect(),
            direct,
        })
    }
}

/// Remote-only names are never local refspecs. Only exact target IDs can be
/// attached to commits without fetching objects or traversing remote history.
#[derive(Default)]
pub struct RemoteOnly {
    pub weight: usize,
    pub names: Vec<String>,
    pub direct: HashMap<String, Arc<Vec<CommitRef>>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_locations_require_complete_unambiguous_advertisements() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let z = "0".repeat(40);
        for bad in [
            format!("{a}\trefs/tags/bad"),
            format!("{a}\trefs/tags/x^{{}}\n"),
            format!("{z}\trefs/tags/x\n"),
            format!("{a}\trefs/tags/x\n{a}\trefs/tags/x\n"),
            format!("{a}\trefs/tags/x\n{b}\trefs/heads/x\n"),
            format!("{a}\trefs/tags/..\n"),
            format!("{a}\trefs/tags/x\n{}\trefs/tags/y\n", "a".repeat(64)),
        ] {
            assert_eq!(
                RemoteTags::parse(bad.as_bytes(), || true).unwrap_err(),
                TagReadError::Invalid
            );
        }
        let very_long = format!("{a}\trefs/tags/{}\n", "x".repeat(MAX_LINE));
        assert_eq!(
            RemoteTags::parse(very_long.as_bytes(), || true).unwrap_err(),
            TagReadError::Limit
        );
        let reversed = format!("{b}\trefs/tags/r^{{}}\r\n{a}\trefs/tags/r\r\n");
        let tags = RemoteTags::parse(reversed.as_bytes(), || true).unwrap();
        assert_eq!(tags.get("r").unwrap().target(), b);
        assert_eq!(tags.get("r").unwrap().raw, a);
        assert!(RemoteTags::parse(b"", || true).unwrap().entries.is_empty());
        let sha256 = format!("{}\trefs/tags/R\n", "b".repeat(64));
        assert!(
            RemoteTags::parse(sha256.as_bytes(), || true)
                .unwrap()
                .get("R")
                .is_some()
        );
        assert!(RemoteTags::parse(reversed.as_bytes(), || false).is_err());
    }
}
