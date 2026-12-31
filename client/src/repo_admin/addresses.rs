//! Keep configured values separate from rewritten endpoints. Never feed a
//! redacted label back into git config or silently replace a multi-valued key.
use super::*;
use crate::branch_ops::{PushTargets, display_url};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteEntry {
    pub name: String,
    pub fetch_url: String,
    pub push_url: String,
    pub multiple: bool,
    pub address_count: usize,
    pub edit: Option<EditableUrls>,
    version: [u8; 32],
    identity: WorktreeIdentity,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EditableUrls {
    /// A masked value is left blank, and preserved unless explicitly replaced.
    pub fetch: Option<String>,
    pub push: Option<String>,
    pub separate: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PushUrlEdit {
    Keep,
    Replace(String),
    FollowFetch,
}

#[derive(Default, PartialEq, Eq)]
struct Values {
    fetch: Vec<Vec<u8>>,
    push: Vec<Vec<u8>>,
}

fn values(checkout: &Checkout, local: bool) -> Result<BTreeMap<String, Values>, String> {
    let mut cmd = checkout.command();
    cmd.args(["config", "--null"]);
    if local {
        cmd.args(["--local", "--no-includes"]);
    }
    cmd.args(["--get-regexp", r"^remote\..+\.(url|pushurl)$"]);
    let out = git::auto_fetch::bounded_output(&mut cmd, 1024 * 1024)
        .map_err(|_| tr!(PUSH_CATALOG_FAILED))?;
    if !out.status.success() && !(out.status.code() == Some(1) && out.stdout.is_empty()) {
        return Err(tr!(PUSH_CATALOG_FAILED).into());
    }
    let mut map = BTreeMap::<String, Values>::new();
    for entry in out.stdout.split(|&c| c == 0).filter(|r| !r.is_empty()) {
        let i = entry
            .iter()
            .position(|&c| c == b'\n')
            .ok_or(tr!(PUSH_CATALOG_FAILED))?;
        let (name, kind) = std::str::from_utf8(&entry[..i])
            .ok()
            .and_then(|s| s.strip_prefix("remote."))
            .and_then(|s| s.rsplit_once('.'))
            .ok_or(tr!(PUSH_CATALOG_FAILED))?;
        let urls = map.entry(name.to_owned()).or_default();
        let target = if kind == "pushurl" {
            &mut urls.push
        } else {
            &mut urls.fetch
        };
        target.push(entry[i + 1..].to_vec());
    }
    Ok(map)
}

fn unmasked(bytes: &[u8]) -> Option<String> {
    let raw = std::str::from_utf8(bytes).ok()?;
    (raw == raw.trim()
        && !raw.chars().any(char::is_control)
        && display_url(bytes).ok()? == OsStr::new(raw))
    .then(|| raw.to_owned())
}

pub fn list_remotes(target: &WorktreeTarget) -> Result<Vec<RemoteEntry>, String> {
    let checkout = Checkout::read(target)?;
    let catalog = PushTargets::read(target, checkout.command())?;
    if catalog.entries.is_empty() {
        return Ok(Vec::new());
    }
    // Two fixed-size queries for the editor, not two per remote. A value
    // from an include, global file, or worktree overlay is not ours to edit.
    let all = values(&checkout, false)?;
    let local = values(&checkout, true)?;
    Ok(catalog
        .entries
        .into_iter()
        .map(|row| {
            let mut version = Sha256::new();
            version.update(catalog.version);
            let edit = local
                .get(&row.name)
                .filter(|v| {
                    !row.multiple
                        && v.fetch.len() == 1
                        && v.push.len() <= 1
                        && Some(*v) == all.get(&row.name)
                })
                .map(|v| {
                    version.update(&v.fetch[0]);
                    version.update([0]);
                    if let Some(push) = v.push.first() {
                        version.update(push);
                    }
                    EditableUrls {
                        fetch: unmasked(&v.fetch[0]),
                        push: v.push.first().and_then(|v| unmasked(v)),
                        separate: !v.push.is_empty(),
                    }
                });
            RemoteEntry {
                name: row.name,
                fetch_url: row.fetch,
                push_url: row.url,
                multiple: row.multiple,
                address_count: row.address_count,
                edit,
                version: version.finalize().into(),
                identity: checkout.identity.clone(),
            }
        })
        .collect())
}

pub(super) fn valid_url(url: &str) -> bool {
    !url.trim().is_empty() && !url.starts_with('-') && !url.chars().any(char::is_control)
}

pub(super) fn valid_remote_url(name: &str, url: &str) -> bool {
    PushTargets::fits_address(name, url) && valid_url(url)
}

fn set_one(checkout: &Checkout, name: &str, url: &str, push: bool) -> Result<(), String> {
    let mut cmd = checkout.command();
    cmd.args(["remote", "set-url"]);
    if push {
        cmd.arg("--push");
    }
    cmd.args(["--", name])
        .arg(crate::platform::git_location_for(
            &checkout.worktree.root,
            url,
        ));
    // Never forward stderr from an address write. It may echo the raw URL.
    if run(&mut cmd)?.status.success() {
        Ok(())
    } else if push {
        Err(tr!(REPO_FAILED_UPDATE_REMOTE_PUSH_URL).into())
    } else {
        Err(tr!(REPO_FAILED_UPDATE_REMOTE_URL).into())
    }
}

pub fn edit_remote(
    target: &WorktreeTarget,
    expected: &RemoteEntry,
    fetch: Option<&str>,
    push: &PushUrlEdit,
) -> Result<(), String> {
    let name = &expected.name;
    if fetch.is_some_and(|u| !valid_remote_url(name, u))
        || matches!(push, PushUrlEdit::Replace(u) if !valid_remote_url(name, u))
    {
        return Err(tr!(REPO_ENTER_VALID_REMOTE_URL).into());
    }
    let Some(edit) = &expected.edit else {
        return Err(tr!(ADDRESS_READ_ONLY).into());
    };
    let checkout = Checkout::read(target)?;
    if checkout.identity != expected.identity || !list_remotes(target)?.contains(expected) {
        return Err(tr!(ADDRESS_CHANGED).into());
    }
    if let Some(url) = fetch {
        set_one(&checkout, name, url, false)?;
    }
    let write_push = || match push {
        PushUrlEdit::Replace(url) => set_one(&checkout, name, url, true),
        PushUrlEdit::FollowFetch if edit.separate => {
            let status = run(checkout.command().args([
                "config",
                "--local",
                "--unset",
                &format!("remote.{name}.pushurl"),
            ]))?;
            if status.status.success() {
                Ok(())
            } else {
                Err(tr!(REPO_FAILED_UPDATE_REMOTE_PUSH_URL).into())
            }
        }
        _ => Ok(()),
    };
    match write_push() {
        Err(_) if fetch.is_some() => Err(tr!(ADDRESS_PARTIAL).into()),
        result => result,
    }
}

/// Compatibility entry point. No push address means preserve the existing one.
pub fn set_remote_url(
    target: &WorktreeTarget,
    name: &str,
    fetch_url: &str,
    push_url: Option<&str>,
) -> Result<(), String> {
    let entry = list_remotes(target)?
        .into_iter()
        .find(|e| e.name == name.trim())
        .ok_or(tr!(PUSH_TARGET_MISSING))?;
    let push = push_url
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map_or(PushUrlEdit::Keep, |v| PushUrlEdit::Replace(v.to_owned()));
    edit_remote(target, &entry, Some(fetch_url.trim()), &push)
}
