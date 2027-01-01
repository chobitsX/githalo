//! One local enumeration. The resulting names and redacted URLs are presentation
//! data. Only remote_endpoint and the reviewed refspec can authorize a write.
use super::*;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};

const MAX_TARGETS: usize = 4096;
const MAX_BYTES: u64 = 1024 * 1024;
const MAX_LINE_BYTES: usize = 16 * 1024;

// A partial clone adds its filter after the fetch marker. Match from the
// right because the address itself can contain spaces and "(fetch)".
fn fetch_url(value: &[u8]) -> Option<&[u8]> {
    if let Some(url) = value.strip_suffix(b" (fetch)") {
        return Some(url);
    }
    const FILTER: &[u8] = b" (fetch) [";
    let value = value.strip_suffix(b"]")?;
    let pos = value.windows(FILTER.len()).rposition(|w| w == FILTER)?;
    (pos + FILTER.len() < value.len()).then_some(&value[..pos])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushDestination {
    pub name: String,
    pub url: String,
    pub multiple: bool,
    pub address_count: usize,
    pub(crate) fetch: String,
    pub(crate) same_endpoint: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushTargets {
    pub worktree: WorktreeTarget,
    pub entries: Vec<PushDestination>,
    pub default: Option<String>,
    // Detect changes even when two URLs have the same safe display text.
    pub(crate) version: [u8; 32],
}

impl PushTargets {
    pub(crate) fn valid_name(name: &str) -> bool {
        !name.is_empty()
            && name.len() <= 1024
            && !name.starts_with('-')
            && !name.chars().any(|c| c.is_control() || c.is_whitespace())
    }

    /// Reserve room for the longest suffix Git writes in `remote -v`.
    pub(crate) fn fits_address(name: &str, url: &str) -> bool {
        name.len() + url.len() + "\t (fetch)".len() <= MAX_LINE_BYTES
    }

    pub fn requires_choice(&self) -> bool {
        !matches!(self.entries.as_slice(), [only] if !only.multiple)
    }

    pub fn find(&self, name: &str) -> Option<&PushDestination> {
        let i = self
            .entries
            .binary_search_by(|entry| entry.name.as_str().cmp(name))
            .ok()?;
        self.entries.get(i)
    }

    pub(crate) fn read(target: &WorktreeTarget, mut cmd: Command) -> Result<Self, String> {
        cmd.env("LC_ALL", "C").args(["remote", "-v"]);
        let output = crate::git::auto_fetch::bounded_output(&mut cmd, MAX_BYTES)
            .map_err(|_| tr!(PUSH_CATALOG_FAILED))?;
        if !output.status.success() {
            return Err(tr!(PUSH_CATALOG_FAILED).into());
        }
        Self::parse(target, &output.stdout)
    }

    fn parse(target: &WorktreeTarget, data: &[u8]) -> Result<Self, String> {
        #[derive(Default)]
        struct Pair<'a> {
            fetch: Option<&'a [u8]>,
            push: Option<&'a [u8]>,
            count: usize,
        }
        let invalid = tr!(PUSH_CATALOG_FAILED);
        let mut entries = BTreeMap::<&str, Pair<'_>>::new();
        for line in data.split(|&c| c == b'\n').filter(|s| !s.is_empty()) {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let tab = line.iter().position(|&c| c == b'\t').ok_or(invalid)?;
            let name = std::str::from_utf8(&line[..tab]).map_err(|_| invalid)?;
            if line.len() > MAX_LINE_BYTES || !Self::valid_name(name) {
                return Err(invalid.into());
            }
            let pair = entries.entry(name).or_default();
            let value = &line[tab + 1..];
            if let Some(url) = value.strip_suffix(b" (push)") {
                pair.count += 1;
                pair.push.get_or_insert(url);
            } else if !value.is_empty() {
                let url = fetch_url(value).ok_or(invalid)?;
                if pair.fetch.replace(url).is_some() {
                    return Err(invalid.into());
                }
            }
            if entries.len() > MAX_TARGETS {
                return Err(invalid.into());
            }
        }
        let entries = entries
            .into_iter()
            .map(|(name, pair)| {
                let fetch = pair.fetch.unwrap_or_default();
                let push = pair.push.unwrap_or_default();
                Ok(PushDestination {
                    name: name.to_owned(),
                    url: display_url(push)?.to_string_lossy().into_owned(),
                    fetch: display_url(fetch)?.to_string_lossy().into_owned(),
                    multiple: pair.count > 1,
                    address_count: pair.count,
                    same_endpoint: !fetch.is_empty() && fetch == push,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            worktree: target.clone(),
            entries,
            default: None,
            version: Sha256::digest(data).into(),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PushSelection {
    pub targets: Arc<PushTargets>,
    pub explicit: bool,
    pub limit: Option<String>,
    pub addresses: Vec<PushAddress>,
}

impl RemotePreview {
    pub fn can_lease(&self) -> bool {
        self.tracking_ref.is_some()
            && self.expected_tracking_oid.is_some()
            && self
                .push_targets()
                .and_then(|list| list.find(self.remote.to_str()?))
                .is_some_and(|row| row.same_endpoint)
    }

    pub fn push_targets(&self) -> Option<&Arc<PushTargets>> {
        self.selection.as_ref().map(|s| &s.targets)
    }

    pub fn selected_remote(&self) -> Option<&OsStr> {
        self.selection.as_ref()?.explicit.then_some(self.remote())
    }

    pub fn push_limit(&self) -> Option<&str> {
        self.selection.as_ref()?.limit.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::WorktreeId;
    fn parse(raw: &[u8]) -> Result<PushTargets, String> {
        PushTargets::parse(
            &WorktreeTarget {
                id: WorktreeId::new(1).unwrap(),
                path_revision: 1,
                root: ".".into(),
            },
            raw,
        )
    }
    #[test]
    fn candidate_snapshot_is_bounded_and_does_not_treat_a_partial_list_as_one_remote() {
        let mut raw = String::new();
        for i in 0..MAX_TARGETS {
            raw.push_str(&format!(
                "r{i}\tlocal.git (fetch)\nr{i}\tlocal.git (push)\n"
            ));
        }
        let catalog = parse(raw.as_bytes()).unwrap();
        assert_eq!(catalog.entries.len(), MAX_TARGETS);
        assert!(catalog.find("r4095").unwrap().same_endpoint);
        raw.push_str("other\tanother.git (fetch)\n");
        assert!(parse(raw.as_bytes()).is_err());
        assert!(parse(b"origin\tlocal.git (push)\nother").is_err());
        assert!(parse(b"origin\tlocal.git (push)\n\xff\tother.git (push)\n").is_err());
    }
    #[test]
    fn partial_clone_filters_belong_to_the_fetch_record_not_the_address() {
        for filter in [
            "blob:none",
            "blob:limit=1024",
            "tree:0",
            "combine:blob:none+tree:1",
        ] {
            let path = "../project (fetch) [archive] #2.git";
            let raw = format!("origin\t{path} (fetch) [{filter}]\r\norigin\t{path} (push)\r\n");
            let row = parse(raw.as_bytes()).unwrap().entries.remove(0);
            assert_eq!(row.fetch, path);
            assert!(row.same_endpoint);
            assert!(!row.multiple);
        }
        let redacted = parse(
            b"origin\thttps://user:a@host/repo (fetch) [blob:none]\norigin\thttps://user:b@host/repo (push)\n",
        )
        .unwrap();
        let row = &redacted.entries[0];
        assert_eq!(row.fetch, "https://host/repo");
        assert_eq!(row.fetch, row.url);
        assert!(!row.same_endpoint);
        for invalid in [
            "r\tone (fetch) [blob:none]\nr\ttwo (fetch)\n",
            "r\tone (fetch)\nr\ttwo (fetch) [tree:0]\n",
            "r\tone (fetch) [blob:none\n",
            "r\tone (fetch) []\n",
            "r\tone (fetch) unknown\n",
        ] {
            assert!(parse(invalid.as_bytes()).is_err());
        }
    }

    #[test]
    fn catalog_detects_credential_changes_without_exposing_the_values() {
        let first =
            parse(b"backup\thttps://user:one@example.invalid/team?key=private (push)\n").unwrap();
        let next =
            parse(b"backup\thttps://user:two@example.invalid/team?key=private (push)\n").unwrap();
        assert_eq!(first.entries[0].url, "https://example.invalid/team");
        assert_eq!(first.entries, next.entries);
        assert_ne!(first.version, next.version);
        let ssh = parse(
            b"team\tgit@host.test:org/repo.git (fetch)\nteam\tgit@host.test:org/repo.git (push)\n",
        )
        .unwrap();
        assert_eq!(ssh.entries[0].url, "host.test:org/repo.git");
    }
}
