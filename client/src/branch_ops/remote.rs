//! Resolve configured targets and run the confirmed single-ref operation.

use crate::i18n::msg;
use crate::tr;
use crate::tr_format;
use crate::wsl::GitCommandExt as _;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::{HEADS, STALE, WorktreeState, exact_ref_oid, operation_failure, optional_os};
use crate::git::{
    FetchOutcome, checked, commit_oid, config_values, failure, is_oid, line_content, os_string,
    read_command, ref_exists, refspec_match, run, split_at_byte,
};
use crate::worktree::{UpstreamConfig, WorktreeTarget};

mod addresses;
mod incoming;
mod recovery;
mod targets;
pub(crate) use addresses::run_address_push;
pub use addresses::{AddressStatus, PushAddress};
pub(crate) use incoming::read_progressive;
pub use incoming::{INCOMING_LIMIT, IncomingCommits, IncomingRange, read_incoming};
use recovery::fast_forward;
use std::sync::Arc;
use targets::PushSelection;
pub use targets::{PushDestination, PushTargets};

/// Throttled real-time progress snapshot emitted while a remote Pull or Push is running.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteProgress {
    pub percent: Option<u8>,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemoteOperation {
    Pull,
    Push,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PullStrategy {
    #[default]
    FastForwardOnly,
    Merge,
    Rebase,
}

impl PullStrategy {
    pub fn label(self) -> &'static str {
        match self {
            Self::FastForwardOnly => {
                tr!(REMOTE_FAST_FORWARD_FF_ONLY)
            }
            Self::Merge => tr!(REMOTE_MERGE),
            Self::Rebase => tr!(REMOTE_REBASE),
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::FastForwardOnly => tr!(REMOTE_UPDATE_ONLY_WHEN_BRANCH_CAN_FAST_FORWARD),
            Self::Merge => tr!(REMOTE_CREATE_MERGE_COMMIT_WHEN_DIVERGED_CONFLICTS_OPEN),
            Self::Rebase => tr!(REMOTE_REPLAY_LOCAL_COMMITS_ONTO_UPSTREAM_AUTOSTASH_KEEP),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PushOptions {
    pub force_with_lease: bool,
    pub up_to_oid: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemotePreview {
    kind: RemoteOperation,
    selection: Option<PushSelection>,
    state: WorktreeState,
    branch_ref: OsString,
    branch_oid: String,
    is_current_branch: bool,
    known_diverged: bool,
    remote: OsString,
    remote_ref: OsString,
    endpoint: Option<RemoteEndpoint>,
    tracking_ref: Option<OsString>,
    /// 预览期固化的本地跟踪引用 OID，供 Push `--force-with-lease` 防后台 Fetch 竞态绕过。
    expected_tracking_oid: Option<String>,
    outgoing: Option<Vec<(String, String)>>,
}

impl RemotePreview {
    /// Up to seven local commits compared with the actual push target's tracking ref.
    pub fn outgoing(&self) -> Option<&[(String, String)]> {
        self.outgoing.as_deref()
    }

    pub fn kind(&self) -> RemoteOperation {
        self.kind
    }

    pub fn worktree(&self) -> &WorktreeTarget {
        &self.state.target
    }

    pub fn branch_ref(&self) -> &OsStr {
        &self.branch_ref
    }

    pub fn head_oid(&self) -> &str {
        &self.branch_oid
    }

    pub(super) fn tracking_oid(&self) -> Option<&str> {
        self.expected_tracking_oid.as_deref()
    }

    pub fn is_current_branch(&self) -> bool {
        self.is_current_branch
    }

    pub fn is_known_diverged(&self) -> bool {
        self.known_diverged
    }

    /// `.` is Git's name for an upstream in the same local repository.
    pub fn remote(&self) -> &OsStr {
        &self.remote
    }

    pub fn remote_ref(&self) -> &OsStr {
        &self.remote_ref
    }

    /// The effective URL with authority credentials and query removed.
    pub fn remote_url(&self) -> Option<&OsStr> {
        self.endpoint
            .as_ref()
            .map(|endpoint| endpoint.display.as_os_str())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RemoteOutcome {
    Pulled {
        head_oid: String,
        fetched: Option<FetchOutcome>,
    },
    PulledWithConflict {
        strategy: PullStrategy,
        fetched: Option<FetchOutcome>,
    },
    Pushed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteFailure {
    pub message: String,
    /// Pull may have already updated the upstream tracking ref before its fast-forward failed.
    pub fetched: Option<FetchOutcome>,
}

impl std::fmt::Display for RemoteFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for RemoteFailure {}

impl From<String> for Box<RemoteFailure> {
    fn from(message: String) -> Self {
        Box::new(RemoteFailure {
            message,
            fetched: None,
        })
    }
}

#[derive(Clone, Eq, PartialEq)]
struct RemoteEndpoint {
    url: OsString,
    display: OsString,
    pack: Option<OsString>,
}

impl std::fmt::Debug for RemoteEndpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("RemoteEndpoint")
            .field(&self.display)
            .finish()
    }
}

pub fn preview_pull(target: &WorktreeTarget) -> Result<RemotePreview, String> {
    preview_pull_for_branch(target, None)
}

pub fn preview_pull_branch(
    target: &WorktreeTarget,
    branch_ref: &OsStr,
) -> Result<RemotePreview, String> {
    preview_pull_for_branch(target, Some(branch_ref))
}

fn preview_pull_for_branch(
    target: &WorktreeTarget,
    requested_branch: Option<&OsStr>,
) -> Result<RemotePreview, String> {
    let state = WorktreeState::read(target)?;
    let (branch_ref, branch_oid, is_current_branch) =
        resolve_target_branch(&state, requested_branch, true)?;
    let root = &target.root;
    let name = branch_name(&branch_ref)?;
    let non_current_label = (!is_current_branch).then(|| name.to_string_lossy().into_owned());
    let merge_refs = config_values(root, &branch_key(&name, ".merge"))?;
    let remote_ref = upstream_ref(&merge_refs, non_current_label.as_deref())?.to_os_string();
    check_ref(root, &remote_ref)?;
    let remote = fetch_remote(root, &name)?;
    let (endpoint, tracking_ref, upstream_oid) = if remote == "." {
        let oid = exact_ref_oid(&state, &remote_ref)?;
        (None, None, Some(oid))
    } else {
        let endpoint = remote_endpoint(&state, &remote, RemoteOperation::Pull)?;
        let tracking_ref = tracking_ref(&state, &remote, &remote_ref, RemoteOperation::Pull)?;
        let upstream_oid = tracking_ref
            .as_deref()
            .map(|reference| optional_tracking_oid(&state, reference))
            .transpose()?
            .flatten();
        (Some(endpoint), tracking_ref, upstream_oid)
    };
    // The current branch can diverge too. The preview is prepared on the
    // Git worker; render and confirmation use this one immutable result.
    let known_diverged = if let Some(upstream_oid) = upstream_oid.as_deref()
        && upstream_oid != branch_oid
    {
        !is_ancestor(&state, &branch_oid, upstream_oid)?
            && !is_ancestor(&state, upstream_oid, &branch_oid)?
    } else {
        false
    };
    Ok(RemotePreview {
        kind: RemoteOperation::Pull,
        selection: None,
        state,
        branch_ref,
        branch_oid,
        is_current_branch,
        known_diverged,
        remote,
        remote_ref,
        endpoint,
        tracking_ref,
        expected_tracking_oid: upstream_oid,
        outgoing: None,
    })
}

pub fn preview_push(target: &WorktreeTarget) -> Result<RemotePreview, String> {
    preview_push_review(target, None, None, None, |_| {})?.single_destination()
}

pub fn preview_push_branch(
    target: &WorktreeTarget,
    branch_ref: &OsStr,
) -> Result<RemotePreview, String> {
    preview_push_review(target, Some(branch_ref), None, None, |_| {})?.single_destination()
}

/// Review a single configured remote for this invocation only.
pub fn preview_push_to(
    target: &WorktreeTarget,
    branch: Option<&OsStr>,
    remote: &OsStr,
) -> Result<RemotePreview, String> {
    preview_push_review(target, branch, Some(remote), None, |_| {})
}

pub(crate) fn preview_push_review(
    target: &WorktreeTarget,
    requested_branch: Option<&OsStr>,
    requested_remote: Option<&OsStr>,
    limit: Option<&str>,
    publish: impl FnOnce(Arc<PushTargets>),
) -> Result<RemotePreview, String> {
    let state = WorktreeState::read(target)?;
    let mut targets = PushTargets::read(target, state.command())?;
    let root = &target.root;
    let source = resolve_target_branch(&state, requested_branch, false);
    let configured = source
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|(reference, _, _)| {
            let name = branch_name(reference)?;
            let fallback = match targets.entries.as_slice() {
                [one] => OsString::from(&one.name),
                _ => OsString::from("origin"),
            };
            let fetch = preferred_config(root, &branch_key(&name, ".remote"))?;
            let default = preferred_config(root, &branch_key(&name, ".pushremote"))?
                .or(preferred_config(root, OsStr::new("remote.pushdefault"))?)
                .or_else(|| fetch.clone())
                .or_else(|| {
                    (targets.entries.len() == 1 || targets.find("origin").is_some())
                        .then(|| fallback.clone())
                });
            Ok((fetch.unwrap_or(fallback), default))
        });
    if let Ok((_, Some(default))) = &configured {
        targets.default = default
            .to_str()
            .filter(|name| targets.find(name).is_some())
            .map(str::to_owned);
    }
    let targets = Arc::new(targets);
    publish(targets.clone());
    if targets.entries.is_empty() {
        return Err(tr!(SETTINGS_NO_REMOTES_CONFIGURED).into());
    }
    let (branch_ref, branch_oid, is_current_branch) = source?;
    let (fetch_remote, default) = configured?;
    let name = branch_name(&branch_ref)?;
    let non_current_label = (!is_current_branch).then(|| name.to_string_lossy().into_owned());
    let remote = requested_remote
        .or(default.as_deref())
        .ok_or(tr!(PUSH_CHOOSE_TARGET))?
        .to_os_string();
    if remote == "." {
        return Err(tr!(REMOTE_PUSH_TARGET_LOCAL_BRANCH_REPOSITORY_CONFIGURE_PUSH_REMOTE).into());
    }
    let candidate = remote
        .to_str()
        .and_then(|name| targets.find(name))
        .ok_or(tr!(PUSH_TARGET_MISSING))?;
    if config_bool(root, &remote_key(&remote, ".mirror"))? {
        return Err(tr!(REMOTE_MIRRORS_PUSHES_CANNOT_DETERMINE_SINGLE_BRANCH_PUSH).into());
    }
    let explicit = config_values(root, &remote_key(&remote, ".push"))?;
    let remote_ref = if explicit.is_empty() {
        default_push_ref(
            root,
            &branch_ref,
            &name,
            remote == fetch_remote,
            non_current_label.as_deref(),
        )?
    } else {
        configured_push_ref(&branch_ref, &name, &explicit, is_current_branch)?
    };
    if !remote_ref.as_encoded_bytes().starts_with(HEADS) {
        return Err(tr!(REMOTE_NORMAL_PUSH_REQUIRES_REMOTE_BRANCH_ITS_TARGET).into());
    }
    check_ref(root, &remote_ref)?;
    let (endpoint, addresses) = if candidate.multiple {
        (
            None,
            addresses::resolve(&state, &remote, candidate.address_count)?,
        )
    } else {
        (
            Some(remote_endpoint(&state, &remote, RemoteOperation::Push)?),
            Vec::new(),
        )
    };
    // A named push also updates its local tracking ref. Check it before Git
    // can follow a symbolic ref or write into the local branch/tag namespaces.
    // One fetch ref is not evidence about the history of several servers.
    let tracking_ref = if addresses.is_empty() {
        tracking_ref(&state, &remote, &remote_ref, RemoteOperation::Push)?
    } else {
        None
    };
    let expected_tracking_oid = tracking_ref
        .as_deref()
        .map(|reference| optional_tracking_oid(&state, reference))
        .transpose()?
        .flatten();
    let tip = match limit {
        Some(oid) => checked_push_limit(&state, &branch_oid, oid)?,
        None => branch_oid.clone(),
    };
    let outgoing = expected_tracking_oid
        .as_ref()
        .filter(|_| candidate.same_endpoint)
        .and_then(|base| {
            let range = format!("{base}..{tip}");
            let output = checked(
                state.command().args([
                    "log",
                    "-7",
                    "--no-show-signature",
                    "--no-notes",
                    "--format=%H%x09%s",
                    &range,
                    "--",
                ]),
                tr!(REMOTE_FAILED_READ_COMMITS_PUSH),
            )
            .ok()?;
            Some(
                String::from_utf8_lossy(&output)
                    .lines()
                    .filter_map(|l| l.split_once('\t'))
                    .map(|(oid, subject)| (oid.to_owned(), subject.to_owned()))
                    .collect(),
            )
        });
    Ok(RemotePreview {
        kind: RemoteOperation::Push,
        selection: Some(PushSelection {
            targets,
            explicit: requested_remote.is_some(),
            limit: limit.map(str::to_owned),
            addresses,
        }),
        state,
        branch_ref,
        branch_oid,
        is_current_branch,
        known_diverged: false,
        remote,
        remote_ref,
        endpoint,
        tracking_ref,
        expected_tracking_oid,
        outgoing,
    })
}

fn resolve_target_branch(
    state: &WorktreeState,
    requested: Option<&OsStr>,
    reject_other_worktree: bool,
) -> Result<(OsString, String, bool), String> {
    let Some(req) = requested else {
        let branch = checked_out_branch(state)?.to_os_string();
        let oid = state
            .head_oid
            .clone()
            .ok_or(tr!(COMMON_CURRENT_BRANCH_HAS_NO_COMMITS))?;
        return Ok((branch, oid, true));
    };
    let name = branch_name(req)?;
    direct_ref(state, req)?;
    let oid = exact_ref_oid(state, req)?;
    let is_current = state.branch_ref.as_deref() == Some(req);
    if !is_current
        && reject_other_worktree
        && let Some(path) = checked_out_worktree_for_branch(state, req)?
    {
        let current_root = state
            .target
            .root
            .canonicalize()
            .unwrap_or_else(|_| state.target.root.clone());
        if path != current_root {
            return Err(tr_format!(
                RemoteBranchCheckedOutWorktreeSwitchThatWorktreePull,
                name = name.to_string_lossy(),
                path = crate::platform::display_path(&path).display()
            ));
        }
    }
    Ok((req.to_os_string(), oid, is_current))
}

fn checked_out_worktree_for_branch(
    state: &WorktreeState,
    reference: &OsStr,
) -> Result<Option<PathBuf>, String> {
    let output = checked(
        state
            .command()
            .env("LC_ALL", "C")
            .args([
                "for-each-ref",
                "--count=1",
                "--format=%(worktreepath)%00",
                "--",
            ])
            .arg(reference),
        tr!(REMOTE_FAILED_CHECK_WHICH_WORKTREE_HAS_BRANCH_CHECKED_OUT),
    )?;
    if output.is_empty() {
        return Ok(None);
    }
    let Some((raw_path, _)) = split_at_byte(&output, 0) else {
        return Ok(None);
    };
    let Some(os_path) = optional_os(raw_path)? else {
        return Ok(None);
    };
    let path = crate::platform::resolve_git_output_path(&state.target.root, &os_path);
    Ok(Some(path.canonicalize().unwrap_or(path)))
}

fn is_ancestor(state: &WorktreeState, ancestor: &str, descendant: &str) -> Result<bool, String> {
    let mut cmd = state.command();
    use_stored_history(&mut cmd);
    let output = run(cmd.args(["merge-base", "--is-ancestor", ancestor, descendant]))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(failure(tr!(REMOTE_FAILED_CHECK_BRANCH_ANCESTRY), &output)),
    }
}

fn checked_out_branch(state: &WorktreeState) -> Result<&OsStr, String> {
    let branch = state
        .branch_ref
        .as_deref()
        .ok_or(tr!(REMOTE_HEAD_DETACHED))?;
    if state.head_oid.is_none() {
        return Err(tr!(COMMON_CURRENT_BRANCH_HAS_NO_COMMITS).into());
    }
    Ok(branch)
}

fn branch_name(reference: &OsStr) -> Result<OsString, String> {
    os_string(
        reference
            .as_encoded_bytes()
            .strip_prefix(HEADS)
            .ok_or(tr!(COMMON_INVALID_LOCAL_BRANCH_REFERENCE))?,
    )
}

fn branch_key(name: &OsStr, suffix: &str) -> OsString {
    config_key("branch.", name, suffix)
}

fn remote_key(name: &OsStr, suffix: &str) -> OsString {
    config_key("remote.", name, suffix)
}

fn config_key(prefix: &str, name: &OsStr, suffix: &str) -> OsString {
    let mut key = OsString::from(prefix);
    key.push(name);
    key.push(suffix);
    key
}

fn preferred_config(root: &Path, key: &OsStr) -> Result<Option<OsString>, String> {
    Ok(config_values(root, key)?.pop())
}

fn config_bool(root: &Path, key: &OsStr) -> Result<bool, String> {
    let output = run(read_command(root)
        .args(["config", "--bool", "--get", "--"])
        .arg(key))?;
    match output.status.code() {
        Some(0) => Ok(line_content(&output.stdout)? == b"true"),
        Some(1) if output.stderr.is_empty() => Ok(false),
        _ => Err(failure(tr!(COMMON_FAILED_READ_GIT_CONFIGURATION), &output)),
    }
}

fn fetch_remote(root: &Path, name: &OsStr) -> Result<OsString, String> {
    if let Some(remote) = preferred_config(root, &branch_key(name, ".remote"))? {
        return Ok(remote);
    }
    default_remote(root)
}

pub(super) fn default_remote(root: &Path) -> Result<OsString, String> {
    let output = checked(
        read_command(root).arg("remote"),
        tr!(REMOTE_FAILED_READ_GIT_REMOTES),
    )?;
    if let Ok(remote) = line_content(&output)
        && !remote.contains(&b'\n')
    {
        return os_string(remote);
    }
    Ok("origin".into())
}

fn upstream_ref<'a>(
    references: &'a [OsString],
    non_current_name: Option<&str>,
) -> Result<&'a OsStr, String> {
    match references {
        [] => Err(match non_current_name {
            Some(name) => tr_format!(RemoteBranchHasNoUpstream, name),
            None => tr!(REMOTE_CURRENT_BRANCH_HAS_NO_UPSTREAM).into(),
        }),
        [reference] => Ok(reference),
        _ => Err(match non_current_name {
            Some(name) => tr_format!(RemoteBranchHasMultipleUpstreamsSelectSingleUpstream, name),
            None => tr!(REMOTE_CURRENT_BRANCH_HAS_MULTIPLE_UPSTREAMS_SELECT_SINGLE_UPSTREAM).into(),
        }),
    }
}

fn default_push_ref(
    root: &Path,
    branch: &OsStr,
    name: &OsStr,
    same_remote: bool,
    non_current_name: Option<&str>,
) -> Result<OsString, String> {
    let mode = preferred_config(root, OsStr::new("push.default"))?;
    let mode = mode.as_deref().unwrap_or_else(|| OsStr::new("simple"));
    match mode.as_encoded_bytes() {
        b"current" => Ok(branch.to_os_string()),
        b"simple" if !same_remote => Ok(branch.to_os_string()),
        b"simple" => {
            let merge = config_values(root, &branch_key(name, ".merge"))?;
            if !merge.is_empty() && upstream_ref(&merge, non_current_name)? != branch {
                return Err(tr!(REMOTE_LOCAL_UPSTREAM_BRANCH_NAMES_DIFFER_CANNOT_SELECT).into());
            }
            Ok(branch.to_os_string())
        }
        b"upstream" | b"tracking" if same_remote => {
            let merge = config_values(root, &branch_key(name, ".merge"))?;
            if merge.is_empty() && config_bool(root, OsStr::new("push.autosetupremote"))? {
                return Ok(branch.to_os_string());
            }
            Ok(upstream_ref(&merge, non_current_name)?.to_os_string())
        }
        b"upstream" | b"tracking" => {
            Err(tr!(REMOTE_PUSH_DEFAULT_UPSTREAM_REQUIRES_PUSHING_UPSTREAM_REMOTE).into())
        }
        b"matching" => {
            Err(tr!(REMOTE_PUSH_DEFAULT_MATCHING_CANNOT_SELECT_SINGLE_PUSH_TARGET).into())
        }
        b"nothing" => Err(tr!(REMOTE_PUSH_DEFAULT_NOTHING_NO_PUSH_TARGET_CONFIGURED).into()),
        _ => Err(tr_format!(
            RemoteUnrecognizedPushDefault,
            mode = mode.to_string_lossy()
        )),
    }
}

pub(super) fn configured_push_ref(
    branch: &OsStr,
    short_name: &OsStr,
    rules: &[OsString],
    is_current: bool,
) -> Result<OsString, String> {
    let branch = branch.as_encoded_bytes();
    let short_name = short_name.as_encoded_bytes();
    let mut target = None;
    for rule in rules {
        let rule = rule.as_encoded_bytes();
        if rule.starts_with(b"+") {
            return Err(tr!(REMOTE_HAS_FORCE_PUSH_RULE_CHECK_REMOTE_PUSH).into());
        }
        if let Some(excluded) = rule.strip_prefix(b"^") {
            if (is_current && excluded == b"HEAD")
                || refspec_match(excluded, branch).is_some()
                || refspec_match(excluded, short_name).is_some()
            {
                return Err(tr!(REMOTE_PUSH_RULES_EXCLUDE_SELECTED_BRANCH).into());
            }
            continue;
        }
        let (source, destination) = split_at_byte(rule, b':').unwrap_or((rule, rule));
        if source.is_empty() || destination.is_empty() {
            return Err(tr!(REMOTE_HAS_MATCHING_OR_DELETION_REFSPEC_CANNOT).into());
        }
        let wildcard = source.contains(&b'*');
        let capture = if wildcard {
            refspec_match(source, branch).or_else(|| refspec_match(source, short_name))
        } else {
            ((is_current && source == b"HEAD") || source == branch || source == short_name)
                .then_some(&[][..])
        };
        let Some(capture) = capture else { continue };
        let destination = if rule == b"HEAD" {
            branch.to_vec()
        } else if let Some((prefix, suffix)) = split_at_byte(destination, b'*') {
            [prefix, capture, suffix].concat()
        } else {
            destination.to_vec()
        };
        if destination == b"HEAD" || destination.starts_with(b"^") {
            return Err(tr!(REMOTE_CONFIGURED_PUSH_TARGET_MUST_BE_SPECIFIC_REMOTE_BRANCH).into());
        }
        let destination = if destination.starts_with(b"refs/") {
            os_string(&destination)?
        } else {
            os_string(&[HEADS, &destination].concat())?
        };
        if let Some(previous) = &target
            && *previous != destination
        {
            return Err(tr!(REMOTE_SELECTED_BRANCH_HAS_MULTIPLE_PUSH_TARGETS).into());
        }
        target = Some(destination);
    }
    target.ok_or_else(|| tr!(REMOTE_PUSH_RULES_DO_NOT_INCLUDE).into())
}

fn remote_endpoint(
    state: &WorktreeState,
    remote: &OsStr,
    kind: RemoteOperation,
) -> Result<RemoteEndpoint, String> {
    let output = if kind == RemoteOperation::Push {
        checked(
            state
                .command()
                .args(["remote", "get-url", "--push", "--all", "--"])
                .arg(remote),
            tr!(REMOTE_FAILED_READ_PUSH_REMOTE),
        )?
    } else {
        checked(
            state
                .command()
                .args(["remote", "get-url", "--"])
                .arg(remote),
            tr!(REMOTE_FAILED_READ_PULL_REMOTE),
        )?
    };
    let value = line_content(&output)?;
    if value.is_empty() || value.contains(&b'\n') || value.contains(&b'\r') {
        return Err(tr!(REMOTE_MUST_HAVE_SINGLE_VALID_URL).into());
    }
    let pack_key = match kind {
        RemoteOperation::Pull => ".uploadpack",
        RemoteOperation::Push => ".receivepack",
    };
    let pack = config_values(&state.target.root, &remote_key(remote, pack_key))?
        .into_iter()
        .next();
    Ok(RemoteEndpoint {
        url: os_string(value)?,
        display: display_url(value)?,
        pack,
    })
}

pub(crate) fn display_url(url: &[u8]) -> Result<OsString, String> {
    let Some(scheme) = url.windows(3).position(|window| window == b"://") else {
        // Only a colon before the first slash can introduce an scp-style
        // remote. Preserve local names, including '#' and Windows prefixes.
        let first = url.split(|b| *b == b'/').next().unwrap_or_default();
        if !first.contains(&b':')
            || url.starts_with(br"\\")
            || matches!(url, [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
        {
            return os_string(url);
        }
        let url = url
            .split(|b| matches!(b, b'?' | b'#'))
            .next()
            .unwrap_or_default();
        // Remove user information from scp-style destinations too.
        let authority = url.split(|b| *b == b'/').next().unwrap_or_default();
        if let Some(i) = authority.iter().rposition(|b| *b == b'@')
            && authority[i + 1..].contains(&b':')
        {
            return os_string(&url[i + 1..]);
        }
        return os_string(url);
    };
    let (prefix, address) = url.split_at(scheme + 3);
    let authority_end = address
        .iter()
        .position(|byte| matches!(byte, b'/' | b'?' | b'#'))
        .unwrap_or(address.len());
    let (authority, path) = address.split_at(authority_end);
    let host = &authority[authority
        .iter()
        .rposition(|&byte| byte == b'@')
        .map_or(0, |i| i + 1)..];
    let path = path
        .split(|byte| matches!(byte, b'?' | b'#'))
        .next()
        .unwrap_or_default();
    os_string(&[prefix, host, path].concat())
}

// Pure mapping shared with branch summaries. A preview must additionally
// validate the resulting reference before any operation can use it.
pub(super) fn mapped_tracking_ref(
    source: &[u8],
    rules: &[OsString],
) -> Result<Option<OsString>, String> {
    for rule in rules {
        let rule = rule.as_encoded_bytes();
        let rule = rule.strip_prefix(b"+").unwrap_or(rule);
        let Some((from, to)) = split_at_byte(rule, b':') else {
            continue;
        };
        let Some(capture) = refspec_match(from, source) else {
            continue;
        };
        if to.is_empty() {
            continue;
        }
        let name = match split_at_byte(to, b'*') {
            Some((prefix, suffix)) => os_string(&[prefix, capture, suffix].concat())?,
            None => os_string(to)?,
        };
        return Ok(Some(name));
    }
    Ok(None)
}

fn tracking_ref(
    state: &WorktreeState,
    remote: &OsStr,
    source: &OsStr,
    kind: RemoteOperation,
) -> Result<Option<OsString>, String> {
    let root = &state.target.root;
    let source = source.as_encoded_bytes();
    let rules = config_values(root, &remote_key(remote, ".fetch"))?;
    if kind == RemoteOperation::Pull
        && rules.iter().any(|rule| {
            rule.as_encoded_bytes()
                .strip_prefix(b"^")
                .is_some_and(|pattern| refspec_match(pattern, source).is_some())
        })
    {
        return Err(tr!(REMOTE_FETCH_RULES_EXCLUDE_SELECTED_REFERENCE).into());
    }
    if let Some(name) = mapped_tracking_ref(source, &rules)? {
        check_ref(root, &name)?;
        if [
            HEADS,
            b"refs/tags/",
            b"refs/replace/",
            b"refs/bisect/",
            b"refs/rewritten/",
            b"refs/worktree/",
        ]
        .iter()
        .any(|prefix| {
            name.as_encoded_bytes()
                .get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        }) {
            return Err(tr!(REMOTE_TRACKING_REFERENCE_CONFLICTS_LOCAL_GIT_REFERENCE).into());
        }
        direct_ref(state, &name)?;
        return Ok(Some(name));
    }
    Ok(None)
}

fn check_ref(root: &Path, reference: &OsStr) -> Result<(), String> {
    if !reference.as_encoded_bytes().starts_with(b"refs/") {
        return Err(tr!(REMOTE_FULLY_QUALIFIED_GIT_REFERENCE_REQUIRED).into());
    }
    checked(
        read_command(root).arg("check-ref-format").arg(reference),
        tr!(REMOTE_INVALID_GIT_REFERENCE_NAME),
    )
    .map(|_| ())
}

fn direct_ref(state: &WorktreeState, reference: &OsStr) -> Result<(), String> {
    let lookup = run(state
        .command()
        .args(["symbolic-ref", "--quiet", "--no-recurse"])
        .arg(reference))?;
    match lookup.status.code() {
        Some(1) => Ok(()),
        Some(0) => Err(tr!(REMOTE_TRACKING_REFERENCE_SYMBOLIC_CANNOT_BE_UPDATED_SAFELY).into()),
        _ => Err(failure(
            tr!(REMOTE_FAILED_INSPECT_TRACKING_REFERENCE),
            &lookup,
        )),
    }
}

fn optional_tracking_oid(
    state: &WorktreeState,
    reference: &OsStr,
) -> Result<Option<String>, String> {
    direct_ref(state, reference)?;
    if !ref_exists(&state.target.root, reference)? {
        return Ok(None);
    }
    exact_ref_oid(state, reference).map(Some)
}

pub fn run_remote(preview: &RemotePreview) -> Result<RemoteOutcome, Box<RemoteFailure>> {
    run_remote_with_options(
        preview,
        PullStrategy::FastForwardOnly,
        &PushOptions::default(),
    )
}

pub fn run_remote_with_options(
    preview: &RemotePreview,
    pull: PullStrategy,
    push: &PushOptions,
) -> Result<RemoteOutcome, Box<RemoteFailure>> {
    let mut noop = |_: RemoteProgress| {};
    run_remote_with_progress(preview, pull, push, &mut noop)
}

pub fn run_remote_with_progress(
    preview: &RemotePreview,
    pull: PullStrategy,
    push: &PushOptions,
    on_progress: &mut dyn FnMut(RemoteProgress),
) -> Result<RemoteOutcome, Box<RemoteFailure>> {
    verify_preview(preview)?;
    match preview.kind {
        RemoteOperation::Pull => run_pull(preview, pull, false, on_progress),
        RemoteOperation::Push => {
            run_push(preview, push, on_progress).map_err(Box::<RemoteFailure>::from)
        }
    }
}

// A direct action is always bound to a single tracked branch. The sidebar
// snapshot is a constraint, never an authorization to skip a fresh preview.
pub(crate) fn check_direct(
    preview: &RemotePreview,
    branch: &super::sync::BranchDelta,
) -> Result<(), String> {
    if preview.push_targets().is_some_and(|t| t.requires_choice()) {
        return Err(tr!(PUSH_CHOOSE_TARGET).into());
    }
    if !branch.matches(preview) || branch.occupied {
        return Err(tr!(COMMON_PREVIEW_CHANGED_SELECT_BRANCH_AGAIN).into());
    }
    if preview.endpoint.is_none() || preview.expected_tracking_oid.is_none() {
        return Err(tr!(DIRECT_SYNC_CHECK_TARGET).into());
    }
    match preview.kind {
        RemoteOperation::Pull => {
            if preview.known_diverged {
                return Err(tr!(DIRECT_SYNC_DIVERGED).into());
            }
            check_direct_checkout(preview)?;
        }
        RemoteOperation::Push => {
            // Triangular workflows, pushURL overrides, new branches and
            // non-fast-forward pushes all need an explicit review.
            if branch.push != branch.pull || preview.remote_ref != preview.branch_ref {
                return Err(tr!(DIRECT_SYNC_CHECK_TARGET).into());
            }
            let base = preview
                .tracking_oid()
                .ok_or(tr!(DIRECT_SYNC_CHECK_TARGET))?;
            if base != preview.head_oid() && !is_ancestor(&preview.state, base, preview.head_oid())?
            {
                return Err(tr!(DIRECT_SYNC_DIVERGED).into());
            }
            check_direct_operation(preview)?;
            check_direct_push_destination(preview)?;
        }
    }
    Ok(())
}

fn check_direct_push_destination(preview: &RemotePreview) -> Result<(), String> {
    let name = branch_name(preview.branch_ref())?;
    let root = &preview.worktree().root;
    let merge = config_values(root, &branch_key(&name, ".merge"))?;
    if merge.as_slice() != std::slice::from_ref(&preview.remote_ref)
        || fetch_remote(root, &name)? != preview.remote
        || remote_endpoint(&preview.state, &preview.remote, RemoteOperation::Pull)?.url
            != preview
                .endpoint
                .as_ref()
                .ok_or(tr!(DIRECT_SYNC_CHECK_TARGET))?
                .url
    {
        return Err(tr!(DIRECT_SYNC_CHECK_TARGET).into());
    }
    Ok(())
}

fn check_direct_operation(preview: &RemotePreview) -> Result<(), String> {
    if !preview.is_current_branch {
        return Ok(());
    }
    check_operation(&preview.state)
}

fn check_operation(state: &WorktreeState) -> Result<(), String> {
    let dir = &state.identity.git_dir;
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_LOG",
    ] {
        if dir.join(marker).try_exists().unwrap_or(true) {
            return Err(tr!(DIRECT_SYNC_BUSY).into());
        }
    }
    Ok(())
}

fn check_direct_checkout(preview: &RemotePreview) -> Result<(), String> {
    check_direct_operation(preview)?;
    if preview.is_current_branch
        && crate::git::read_local_changes_count(&preview.worktree().root)?.files != 0
    {
        return Err(tr!(DIRECT_SYNC_DIRTY).into());
    }
    Ok(())
}

pub(crate) fn check_batch_pull(preview: &RemotePreview) -> Result<(), String> {
    if !preview.is_current_branch || preview.kind != RemoteOperation::Pull {
        return Err(tr!(DIRECT_SYNC_CHECK_TARGET).into());
    }
    if preview.known_diverged {
        return Err(tr!(DIRECT_SYNC_DIVERGED).into());
    }
    check_batch_checkout(&preview.state)
}

pub(super) fn check_batch_checkout(state: &WorktreeState) -> Result<(), String> {
    check_operation(state)?;
    if crate::git::read_local_changes_count(&state.target.root)?.files != 0 {
        return Err(tr!(BATCH_DIRTY).into());
    }
    Ok(())
}

pub(crate) fn run_direct(
    preview: &RemotePreview,
    on_progress: &mut dyn FnMut(RemoteProgress),
) -> Result<RemoteOutcome, Box<RemoteFailure>> {
    verify_preview(preview)?;
    match preview.kind {
        RemoteOperation::Pull => {
            run_pull(preview, PullStrategy::FastForwardOnly, true, on_progress)
        }
        RemoteOperation::Push => {
            check_direct_operation(preview)?;
            check_direct_push_destination(preview)?;
            run_push(preview, &PushOptions::default(), on_progress).map_err(Into::into)
        }
    }
}

fn verify_preview(preview: &RemotePreview) -> Result<(), String> {
    let current = match (preview.kind, preview.is_current_branch) {
        (RemoteOperation::Pull, true) => preview_pull(preview.worktree()),
        (RemoteOperation::Pull, false) => {
            preview_pull_branch(preview.worktree(), preview.branch_ref())
        }
        (RemoteOperation::Push, _) => preview_push_review(
            preview.worktree(),
            (!preview.is_current_branch).then(|| preview.branch_ref()),
            preview.selected_remote(),
            preview.push_limit(),
            |_| {},
        ),
    }
    .map_err(|reason| tr_format!(RemoteValueReason, value = STALE.get(), reason))?;
    if current != *preview {
        return Err(STALE.get().into());
    }
    Ok(())
}

enum PullIntegration {
    Updated(String),
    Conflict,
}

fn integrate_pull(
    preview: &RemotePreview,
    oid: &str,
    strategy: PullStrategy,
) -> Result<PullIntegration, String> {
    if !preview.is_current_branch {
        if strategy != PullStrategy::FastForwardOnly {
            return Err(tr!(REMOTE_ONLY_FAST_FORWARD_UPDATES_FF_ONLY_ARE).into());
        }
        return fast_forward_non_current(preview, oid).map(PullIntegration::Updated);
    }
    match strategy {
        PullStrategy::FastForwardOnly => fast_forward(preview, oid).map(PullIntegration::Updated),
        PullStrategy::Merge => integrate_pull_merge(preview, oid),
        PullStrategy::Rebase => integrate_pull_rebase(preview, oid),
    }
}

fn fast_forward_non_current(preview: &RemotePreview, oid: &str) -> Result<String, String> {
    let state = &preview.state;
    state.verify()?;
    if let Some(path) = checked_out_worktree_for_branch(state, &preview.branch_ref)? {
        let short = preview
            .branch_ref
            .to_string_lossy()
            .trim_start_matches("refs/heads/")
            .to_owned();
        return Err(tr_format!(
            RemoteBranchCheckedOutWorktreeSwitchThatWorktreePullShortPath,
            short,
            path = crate::platform::display_path(&path).display()
        ));
    }
    let old = preview.head_oid();
    if exact_ref_oid(state, &preview.branch_ref)? != old {
        return Err(STALE.get().into());
    }
    if old == oid {
        return Ok(oid.to_owned());
    }
    if is_ancestor(state, old, oid)? {
        let output = run(state
            .command()
            .args(["update-ref", "--no-deref", "-m", "pull: fast-forward", "--"])
            .arg(&preview.branch_ref)
            .arg(oid)
            .arg(old))?;
        if !output.status.success() {
            return Err(operation_failure(
                tr!(REMOTE_FAILED_FAST_FORWARD_LOCAL_BRANCH),
                &output,
            ));
        }
        return Ok(oid.to_owned());
    }
    if is_ancestor(state, oid, old)? {
        return Ok(old.to_owned());
    }
    let short = preview
        .branch_ref
        .to_string_lossy()
        .trim_start_matches("refs/heads/")
        .to_owned();
    Err(tr_format!(
        RemoteLocalBranchHasDivergedItsUpstreamCheck,
        short
    ))
}

fn integrate_pull_merge(preview: &RemotePreview, oid: &str) -> Result<PullIntegration, String> {
    let state = &preview.state;
    state.verify()?;
    let mut command = state.command();
    use_stored_history(&mut command);
    // 清空当前分支可能配置的 `branch.<name>.mergeoptions`，避免意外触发 --squash 或 --ff-only。
    if let Ok(name) = branch_name(preview.branch_ref()) {
        let mut clear_opt = OsString::from("branch.");
        clear_opt.push(&name);
        clear_opt.push(".mergeoptions=");
        command.arg("-c").arg(clear_opt);
    }
    let output = run(command.env("GIT_EDITOR", "true").env("LC_ALL", "C").args([
        "-c",
        "core.editor=true",
        "-c",
        "submodule.recurse=false",
        "merge",
        "--no-edit",
        "--no-overwrite-ignore",
        "--",
        oid,
    ]))?;
    if output.status.success() {
        return Ok(PullIntegration::Updated(commit_oid(
            &state.target.root,
            preview.branch_ref(),
        )?));
    }
    if state.identity.git_dir.join("MERGE_HEAD").exists()
        || crate::merge_ops::read_state(&state.target)?.is_some()
    {
        return Ok(PullIntegration::Conflict);
    }
    Err(operation_failure(
        tr!(REMOTE_FAILED_MERGE_UPSTREAM_COMMIT),
        &output,
    ))
}

fn integrate_pull_rebase(preview: &RemotePreview, oid: &str) -> Result<PullIntegration, String> {
    let state = &preview.state;
    state.verify()?;
    let mut command = state.command();
    use_stored_history(&mut command);
    let output = run(command
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("LC_ALL", "C")
        .args([
            "-c",
            "core.editor=true",
            "-c",
            "submodule.recurse=false",
            "rebase",
            "--autostash",
            "--",
            oid,
        ]))?;
    if output.status.success() {
        return Ok(PullIntegration::Updated(commit_oid(
            &state.target.root,
            preview.branch_ref(),
        )?));
    }
    if state.identity.git_dir.join("rebase-merge").exists()
        || state.identity.git_dir.join("rebase-apply").exists()
    {
        return Ok(PullIntegration::Conflict);
    }
    // 识别 `--autostash` 弹出冲突：Rebase 本体已完成并移除了 rebase-merge，但弹出暂存的本地改动发生冲突。
    let stderr_text = String::from_utf8_lossy(&output.stderr);
    let has_unmerged = run(state.command().args(["ls-files", "--unmerged", "-z", "--"]))
        .ok()
        .is_some_and(|out| out.status.success() && !out.stdout.is_empty());
    if has_unmerged
        || stderr_text.contains("Applying autostash resulted in conflicts")
        || stderr_text.contains("autostash")
    {
        return Err(tr!(REMOTE_REBASE_COMPLETED_BUT_RESTORING_AUTOSTASHED_CHANGES_CAUSED).into());
    }
    Err(operation_failure(
        tr!(REMOTE_FAILED_REBASE_ONTO_UPSTREAM_COMMIT),
        &output,
    ))
}

fn run_pull(
    preview: &RemotePreview,
    strategy: PullStrategy,
    direct: bool,
    on_progress: &mut dyn FnMut(RemoteProgress),
) -> Result<RemoteOutcome, Box<RemoteFailure>> {
    if preview.endpoint.is_none() {
        on_progress(RemoteProgress {
            percent: None,
            detail: integrate_stage_label(strategy).to_owned(),
        });
        let oid = exact_ref_oid(&preview.state, &preview.remote_ref)?;
        return match integrate_pull(preview, &oid, strategy)? {
            PullIntegration::Updated(head_oid) => Ok(RemoteOutcome::Pulled {
                head_oid,
                fetched: None,
            }),
            PullIntegration::Conflict => Ok(RemoteOutcome::PulledWithConflict {
                strategy,
                fetched: None,
            }),
        };
    }
    let state = &preview.state;
    let tracking_before = preview
        .tracking_ref
        .as_deref()
        .map(|reference| optional_tracking_oid(state, reference))
        .transpose()?
        .flatten();
    let temporary_ref = format!("refs/githalo/pull/{}", operation_id());
    let mut fetched = None;
    on_progress(RemoteProgress {
        percent: None,
        detail: tr!(COMMON_CONNECTING_REMOTE_ACTION).to_owned(),
    });
    let result = fetch_for_pull(preview, &temporary_ref, on_progress).and_then(|oid| {
        // Network I/O can outlast a checkout, a commit, or a configuration edit.
        verify_preview(preview)?;
        fetched = match preview.tracking_ref.as_deref() {
            Some(reference)
                if update_tracking_ref(state, reference, &oid, tracking_before.as_deref())? =>
            {
                Some(FetchOutcome::Fetched {
                    config: UpstreamConfig {
                        remote: preview.remote.clone(),
                        merge_ref: preview.remote_ref.clone(),
                    },
                    tracking_ref: reference.to_os_string(),
                    oid: oid.clone(),
                })
            }
            _ => None,
        };
        on_progress(RemoteProgress {
            percent: None,
            detail: integrate_stage_label(strategy).to_owned(),
        });
        if direct {
            check_direct_checkout(preview)?;
        }
        integrate_pull(preview, &oid, strategy)
    });
    let cleanup = checked(
        state
            .command()
            .args(["update-ref", "--no-deref", "-d", &temporary_ref]),
        tr!(REMOTE_FAILED_CLEAN_UP_TEMPORARY_PULL_REFERENCE),
    );
    match (result, cleanup) {
        (Ok(PullIntegration::Updated(head_oid)), Ok(_)) => {
            Ok(RemoteOutcome::Pulled { head_oid, fetched })
        }
        (Ok(PullIntegration::Conflict), Ok(_)) => {
            Ok(RemoteOutcome::PulledWithConflict { strategy, fetched })
        }
        (Ok(PullIntegration::Updated(oid)), Err(cleanup)) => Err(Box::new(RemoteFailure {
            message: tr_format!(RemotePulled, oid, cleanup),
            fetched,
        })),
        (Ok(PullIntegration::Conflict), Err(cleanup)) => Err(Box::new(RemoteFailure {
            message: tr_format!(
                RemotePullCausedConflictsUseConflictBannerResolveThem,
                cleanup
            ),
            fetched,
        })),
        (Err(reason), Ok(_)) => Err(Box::new(RemoteFailure {
            message: reason,
            fetched,
        })),
        (Err(reason), Err(cleanup)) => Err(Box::new(RemoteFailure {
            message: tr_format!(RemoteReasonCleanup, reason, cleanup),
            fetched,
        })),
    }
}

fn integrate_stage_label(strategy: PullStrategy) -> &'static str {
    match strategy {
        PullStrategy::FastForwardOnly => {
            tr!(REMOTE_FAST_FORWARDING_LOCAL_BRANCH_ACTION)
        }
        PullStrategy::Merge => tr!(REMOTE_MERGING_REMOTE_COMMITS_ACTION),
        PullStrategy::Rebase => tr!(REMOTE_REBASING_ONTO_UPSTREAM_ACTION),
    }
}

fn fetch_for_pull(
    preview: &RemotePreview,
    temporary_ref: &str,
    on_progress: &mut dyn FnMut(RemoteProgress),
) -> Result<String, String> {
    let endpoint = preview.endpoint.as_ref().expect("remote Pull endpoint");
    let mut command = preview.state.remote_command(&preview.remote)?;
    pin_endpoint(&mut command, preview, endpoint)?;
    use_stored_history(&mut command);
    command
        .env("LC_ALL", "C")
        .args([
            "-c",
            "http.lowSpeedLimit=1000",
            "-c",
            "http.lowSpeedTime=30",
            "fetch",
            "--progress",
            "--porcelain",
            "--no-tags",
            "--no-prune",
            "--no-prune-tags",
            "--no-recurse-submodules",
            "--no-update-head-ok",
            "--no-auto-maintenance",
            "--no-write-commit-graph",
            "--no-write-fetch-head",
            "--refmap=",
            "--upload-pack",
        ])
        .arg(
            endpoint
                .pack
                .as_deref()
                .unwrap_or_else(|| OsStr::new("git-upload-pack")),
        );
    let mut refspec = preview.remote_ref.clone();
    refspec.push(":");
    refspec.push(temporary_ref);
    command.arg("--").arg(&preview.remote).arg(refspec);
    // Exclude Git's abbreviation fallbacks if the exact source was deleted.
    for (prefix, suffix) in [
        ("^refs/", ""),
        ("^refs/tags/", ""),
        ("^refs/heads/", ""),
        ("^refs/remotes/", ""),
        ("^refs/remotes/", "/HEAD"),
    ] {
        command.arg(config_key(prefix, &preview.remote_ref, suffix));
    }
    let output = run_streaming_progress(&mut command, on_progress)?;
    if !output.status.success() {
        return Err(redact_error(
            &failure(tr!(REMOTE_FAILED_PULL_UPSTREAM_REFERENCE), &output),
            endpoint,
        ));
    }
    exact_ref_oid(&preview.state, OsStr::new(temporary_ref))
}

fn update_tracking_ref(
    state: &WorktreeState,
    reference: &OsStr,
    oid: &str,
    before: Option<&str>,
) -> Result<bool, String> {
    let current = optional_tracking_oid(state, reference)?;
    if current.as_deref() == Some(oid) {
        return Ok(true);
    }
    if current.as_deref() != before {
        // A concurrent refresh owns this observation. Keep its tracking ref.
        return Ok(false);
    }
    let zero = "0".repeat(oid.len());
    let output = run(state
        .command()
        .args([
            "update-ref",
            "--no-deref",
            "-m",
            "pull: fetch upstream",
            "--",
        ])
        .arg(reference)
        .arg(oid)
        .arg(before.unwrap_or(&zero)))?;
    if output.status.success() {
        return Ok(true);
    }
    let current = optional_tracking_oid(state, reference)?;
    if current.as_deref() == before {
        return Err(failure(
            tr!(REMOTE_FAILED_UPDATE_TRACKING_REFERENCE),
            &output,
        ));
    }
    Ok(current.as_deref() == Some(oid))
}

fn checked_push_limit(state: &WorktreeState, head: &str, raw: &str) -> Result<String, String> {
    if !is_oid(raw.as_bytes()) {
        return Err(tr!(REMOTE_INVALID_COMMIT_ID_PUSH_LIMIT).into());
    }
    let resolved = commit_oid(&state.target.root, OsStr::new(raw))?;
    let mut ancestor = state.command();
    use_stored_history(&mut ancestor);
    if !run(ancestor.args(["merge-base", "--is-ancestor", &resolved, head]))?
        .status
        .success()
    {
        return Err(tr!(REMOTE_SELECTED_COMMIT_NOT_ANCESTOR_CURRENT_BRANCH_CANNOT).into());
    }
    Ok(resolved)
}

fn run_push(
    preview: &RemotePreview,
    options: &PushOptions,
    on_progress: &mut dyn FnMut(RemoteProgress),
) -> Result<RemoteOutcome, String> {
    let endpoint = preview.endpoint.as_ref().ok_or(tr!(PUSH_URL_PICK))?;
    push_one(preview, endpoint, options, on_progress).map_err(|err| match err {
        PushFailure::Rejected(message) | PushFailure::Other(message) => message,
    })
}

enum PushFailure {
    Rejected(String),
    Other(String),
}
impl From<String> for PushFailure {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}
impl From<&str> for PushFailure {
    fn from(message: &str) -> Self {
        Self::Other(message.to_owned())
    }
}

fn push_one(
    preview: &RemotePreview,
    endpoint: &RemoteEndpoint,
    options: &PushOptions,
    on_progress: &mut dyn FnMut(RemoteProgress),
) -> Result<RemoteOutcome, PushFailure> {
    if let Some(limit) = preview.push_limit()
        && options.up_to_oid.as_deref() != Some(limit)
    {
        return Err(STALE.get().into());
    }
    let push_oid = match options.up_to_oid.as_deref() {
        Some(raw) => checked_push_limit(&preview.state, preview.head_oid(), raw)?,
        None => preview.head_oid().to_owned(),
    };
    on_progress(RemoteProgress {
        percent: None,
        detail: tr!(COMMON_CONNECTING_REMOTE_ACTION_REMOTE).to_owned(),
    });
    let (mut command, destination) = if preview.push_addresses().is_empty() {
        let mut cmd = preview.state.remote_command(&preview.remote)?;
        pin_endpoint(&mut cmd, preview, endpoint)?;
        (cmd, preview.remote.clone())
    } else {
        if options.force_with_lease {
            return Err(tr!(PUSH_URL_INVALID).into());
        }
        addresses::isolated_command(preview, endpoint)?
    };
    use_stored_history(&mut command);
    let mut refspec = OsString::from(&push_oid);
    refspec.push(":");
    refspec.push(&preview.remote_ref);
    command.env("LC_ALL", "C").args([
        "-c",
        "http.lowSpeedLimit=1000",
        "-c",
        "http.lowSpeedTime=30",
        "push",
        "--progress",
        "--porcelain",
        "--no-force",
    ]);
    if options.force_with_lease {
        if preview.tracking_ref.is_none() {
            return Err(tr!(REMOTE_NO_LOCAL_TRACKING_REFERENCE_CONFIGURED_REMOTE_CANNOT).into());
        }
        // 使用预览期固化的跟踪引用 OID；若尚无本地跟踪记录则以空期望值要求远端引用不存在，绝不降级为无保护强推。
        let mut lease = OsString::from("--force-with-lease=");
        lease.push(&preview.remote_ref);
        lease.push(":");
        if let Some(expected_oid) = preview.expected_tracking_oid.as_deref() {
            lease.push(expected_oid);
        }
        command.arg(lease);
        command.arg("--force-if-includes");
    } else {
        command.arg("--no-force-with-lease");
        command.arg("--no-force-if-includes");
    }
    command
        .args([
            "--no-mirror",
            "--no-follow-tags",
            "--no-recurse-submodules",
            "--no-prune",
            "--receive-pack",
        ])
        .arg(
            endpoint
                .pack
                .as_deref()
                .unwrap_or_else(|| OsStr::new("git-receive-pack")),
        )
        .arg("--")
        .arg(&destination)
        .arg(refspec);
    let output = run_streaming_progress(&mut command, on_progress)?;
    if !output.status.success() {
        let reason = failure(tr!(REMOTE_PUSH_FAILED), &output);
        if let Some(detail) = output
            .stdout
            .split(|&byte| byte == b'\n')
            .filter(|line| line.starts_with(b"!\t"))
            .find_map(|line| line.split(|&byte| byte == b'\t').nth(2))
        {
            let error = redact_error(
                &tr_format!(
                    RemoteValueReasonValueReason,
                    value = String::from_utf8_lossy(detail),
                    reason
                ),
                endpoint,
            );
            // Use Git's C-locale porcelain rejection code for presentation
            // only. Keep the original diagnostic and never trigger a retry.
            return Err(PushFailure::Rejected(
                if matches!(
                    detail,
                    b"[rejected] (non-fast-forward)" | b"[rejected] (fetch first)"
                ) {
                    format!("{}\n{error}", tr!(DIRECT_SYNC_REMOTE_ADVANCED))
                } else {
                    error
                },
            ));
        }
        return Err(redact_error(&reason, endpoint).into());
    }
    Ok(RemoteOutcome::Pushed)
}

const PROGRESS_THROTTLE: Duration = Duration::from_millis(120);
const MAX_ERROR_STDERR_BYTES: usize = 64 * 1024;

/// Spawn a Git remote command, read stdout & stderr concurrently without pipe deadlocks, emit
/// throttled progress snapshots from stderr `\r`/`\n` chunks, and strip transient progress bars
/// from the returned `Output.stderr` so error messages stay clean.
fn run_streaming_progress(
    command: &mut Command,
    on_progress: &mut dyn FnMut(RemoteProgress),
) -> Result<Output, String> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.git_spawn().map_err(|e| e.to_string())?;
    let mut stdout_pipe = child.stdout.take().expect("piped Git stdout");
    let mut stderr_pipe = child.stderr.take().expect("piped Git stderr");

    std::thread::scope(|scope| {
        let stdout_thread = scope.spawn(move || {
            let mut buf = Vec::new();
            // Only a short porcelain rejection is needed. Keep draining so a
            // verbose remote cannot grow memory or block a push on a full pipe.
            let _ = stdout_pipe.by_ref().take(256 * 1024).read_to_end(&mut buf);
            let _ = std::io::copy(&mut stdout_pipe, &mut std::io::sink());
            buf
        });

        let mut error_stderr = Vec::new();
        let mut line_buf = Vec::with_capacity(256);
        let mut chunk = [0u8; 4096];
        let mut last_emit: Option<Instant> = None;
        let mut last_sent: Option<RemoteProgress> = None;

        let mut handle_line = |raw: &[u8], is_cr: bool| {
            let text = String::from_utf8_lossy(raw);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return;
            }
            if let Some(progress) = parse_git_progress_line(trimmed) {
                let now = Instant::now();
                let changed = last_sent.as_ref() != Some(&progress);
                let stage_changed = last_sent.as_ref().is_none_or(|prev| {
                    prev.percent.is_some() != progress.percent.is_some()
                        || progress.percent == Some(100)
                });
                let due = last_emit.is_none_or(|t| now.duration_since(t) >= PROGRESS_THROTTLE);
                if changed && (due || stage_changed) {
                    on_progress(progress.clone());
                    last_emit = Some(now);
                    last_sent = Some(progress);
                }
            } else if !is_cr {
                if error_stderr.len() + trimmed.len() + 1 > MAX_ERROR_STDERR_BYTES {
                    let drop_len = (error_stderr.len() + trimmed.len() + 1)
                        .saturating_sub(MAX_ERROR_STDERR_BYTES);
                    let mut keep_from = drop_len.min(error_stderr.len());
                    // 对齐 UTF-8 字符边界（跳过多字节续字节 0x80..0xC0），防止错误文本截断产生乱码。
                    while keep_from < error_stderr.len() && (error_stderr[keep_from] & 0xC0) == 0x80
                    {
                        keep_from += 1;
                    }
                    error_stderr.drain(..keep_from);
                }
                error_stderr.extend_from_slice(trimmed.as_bytes());
                error_stderr.push(b'\n');
            }
        };

        loop {
            match stderr_pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    for &byte in &chunk[..n] {
                        if byte == b'\r' || byte == b'\n' {
                            handle_line(&line_buf, byte == b'\r');
                            line_buf.clear();
                        } else if line_buf.len() < 1024 {
                            line_buf.push(byte);
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        if !line_buf.is_empty() {
            handle_line(&line_buf, false);
        }

        let status = child.wait().map_err(|e| e.to_string())?;
        let stdout = stdout_thread.join().unwrap_or_default();
        Ok(Output {
            status,
            stdout,
            stderr: error_stderr,
        })
    })
}

/// Parse standard Git `--progress` lines (both local and `remote:` prefixed) into concise
/// localized progress text and an optional `0..=100` percentage.
fn parse_git_progress_line(line: &str) -> Option<RemoteProgress> {
    let cleaned = line.strip_prefix("remote:").unwrap_or(line).trim();
    let (prefix, label) = [
        ("Receiving objects:", msg::REMOTE_RECEIVING_OBJECTS),
        ("Resolving deltas:", msg::REMOTE_RESOLVING_DELTAS),
        ("Writing objects:", msg::REMOTE_WRITING_OBJECTS),
        ("Compressing objects:", msg::REMOTE_COMPRESSING_OBJECTS),
        ("Counting objects:", msg::REMOTE_COUNTING_OBJECTS),
        ("Enumerating objects:", msg::REMOTE_ENUMERATING_OBJECTS),
        ("Unpacking objects:", msg::REMOTE_UNPACKING_OBJECTS),
        ("Updating files:", msg::REMOTE_UPDATING_FILES),
    ]
    .into_iter()
    .find_map(|(key, label)| cleaned.strip_prefix(key).map(|rest| (rest.trim(), label)))?;

    let stage = label.get();
    let rest_no_done = prefix.trim_end_matches(", done.").trim();
    let percent = rest_no_done
        .split_once('%')
        .and_then(|(num, _)| num.trim().parse::<u8>().ok())
        .map(|p| p.min(100));

    let detail = if rest_no_done.is_empty() {
        format!("{stage}…")
    } else {
        // Normalize Git's `, 4.12 MiB | 2.10 MiB/s` spacing into compact middle-dot separators.
        let compact = rest_no_done
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace(" | ", " · ")
            .replace(", ", " · ");
        format!("{stage} {compact}")
    };

    Some(RemoteProgress { percent, detail })
}

#[derive(Debug, PartialEq, Eq)]
enum PushUrlOverride {
    Replace,
    Set,
    Keep,
}

fn push_url_override(output: &[u8], expected: &[u8]) -> Result<PushUrlOverride, String> {
    // Git 2.43 appends an empty URL instead of resetting the list. Unlike
    // fetch, push visits every entry, including duplicates and empty ones.
    let mut urls = line_content(output)?
        .split(|&byte| byte == b'\n')
        .map(|url| url.strip_suffix(b"\r").unwrap_or(url));
    match (urls.next(), urls.next(), urls.next(), urls.next()) {
        (Some(url), None, None, None) if url == expected => Ok(PushUrlOverride::Replace),
        (Some(b""), Some(url), None, None) if url == expected => Ok(PushUrlOverride::Set),
        (Some(existing), Some(b""), Some(url), None) if existing == expected && url == expected => {
            Ok(PushUrlOverride::Keep)
        }
        _ => Err(STALE.get().into()),
    }
}

fn pin_endpoint(
    command: &mut Command,
    preview: &RemotePreview,
    endpoint: &RemoteEndpoint,
) -> Result<(), String> {
    // Keep the real remote name for hooks and tracking refs. A unique alias
    // avoids applying insteadOf a second time to the already resolved URL.
    let alias = OsString::from(format!("githalo:preview-{}", operation_id()));
    let rewrite = config_key("url.", &endpoint.url, ".insteadof");
    let url_key = remote_key(
        &preview.remote,
        match preview.kind {
            RemoteOperation::Pull => ".url",
            RemoteOperation::Push => ".pushurl",
        },
    );
    let mirror = remote_key(&preview.remote, ".mirror");
    let reset: &[(&OsStr, &OsStr)] = &[
        (&rewrite, &alias),
        (&url_key, OsStr::new("")),
        (&url_key, &alias),
    ];
    if preview.kind == RemoteOperation::Push {
        // Probe the selected Git locally, before any network traffic. Retrying
        // after a failed push could repeat a push that already reached a URL.
        let mut probe = preview.state.command();
        command_config(&mut probe, reset);
        let output = checked(
            probe
                .args(["remote", "get-url", "--push", "--all", "--"])
                .arg(&preview.remote),
            tr!(REMOTE_FAILED_VERIFY_PUSH_URL),
        )
        .map_err(|error| redact_error(&error, endpoint))?;
        match push_url_override(&output, endpoint.url.as_encoded_bytes())? {
            PushUrlOverride::Replace => command_config(command, reset),
            PushUrlOverride::Set => {
                command_config(command, &[(&rewrite, &alias), (&url_key, &alias)])
            }
            // Legacy Git already has exactly one explicit pushurl, identical
            // to the preview. Appending even that same address pushes twice.
            PushUrlOverride::Keep => {}
        }
    } else {
        command_config(command, reset);
    }
    command_config(command, &[(&mirror, OsStr::new("false"))]);
    Ok(())
}

fn command_config(command: &mut Command, entries: &[(&OsStr, &OsStr)]) {
    crate::proxy::append_git_config_entries(command, entries);
}

fn use_stored_history(command: &mut Command) {
    // Local replacement refs and grafts can make diverged commits appear
    // related. Fast-forward checks must use the parents stored in the objects.
    let null_device = if cfg!(windows) && !crate::wsl::is_wsl_command(command) {
        "NUL"
    } else {
        "/dev/null"
    };
    command
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_GRAFT_FILE", null_device)
        .args(["-c", "advice.graftFileDeprecated=false"]);
}

fn redact_error(reason: &str, endpoint: &RemoteEndpoint) -> String {
    let endpoint_masked = reason.replace(
        &*endpoint.url.to_string_lossy(),
        &endpoint.display.to_string_lossy(),
    );
    crate::git::redact_urls_in_text(&endpoint_masked)
}

fn operation_id() -> String {
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let sequence = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{}-{now}-{sequence}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_remote_names_keep_hashes_but_network_secrets_stay_hidden() {
        for path in [
            r"D:\中文 副本#A.git",
            "D:/中文 副本#B.git",
            r"\\server\share\mirror#1.git",
            r"\\?\D:\mirror#2.git",
            "/tmp/team#1/mirror.git",
            "../team#2.git",
            "mirror#3.git",
        ] {
            assert_eq!(display_url(path.as_bytes()).unwrap(), path);
        }
        for (raw, safe) in [
            ("git@host:org/repo#private", "host:org/repo"),
            (r"domain\user@host:org/repo#private", "host:org/repo"),
            ("x://name:key@host/repo#private", "x://host/repo"),
            ("host:org/repo?token=private", "host:org/repo"),
            ("ssh://git@host/team.git#private", "ssh://host/team.git"),
            (
                "https://u:key@host/repo?token=private#x",
                "https://host/repo",
            ),
        ] {
            assert_eq!(display_url(raw.as_bytes()).unwrap(), safe);
        }
    }

    #[test]
    fn push_url_probe_accepts_only_one_confirmed_destination_on_both_git_behaviors() {
        use PushUrlOverride::*;
        let classify = |output| push_url_override(output, b"confirmed");
        assert_eq!(classify(b"confirmed\n"), Ok(Replace));
        assert_eq!(classify(b"\nconfirmed\n"), Ok(Set));
        assert_eq!(classify(b"confirmed\n\nconfirmed\n"), Ok(Keep));
        assert_eq!(classify(b"confirmed\r\n\r\nconfirmed\r\n"), Ok(Keep));
        for unexpected in [
            b"".as_slice(),
            b"changed\n",
            b"\nchanged\n",
            b"changed\n\nconfirmed\n",
            b"confirmed\nconfirmed\n",
            b"confirmed\nother\n\nconfirmed\n",
            b"confirmed\n\nconfirmed\n\n",
        ] {
            assert!(classify(unexpected).is_err());
        }
    }

    #[test]
    fn parses_git_progress_lines_and_ignores_regular_errors() {
        let recv =
            parse_git_progress_line("Receiving objects:  45% (1200/2666), 4.12 MiB | 2.10 MiB/s")
                .expect("receiving progress");
        assert_eq!(recv.percent, Some(45));
        assert!(recv.detail.contains("45%"));
        assert!(recv.detail.contains("4.12 MiB"));

        let remote_count =
            parse_git_progress_line("remote: Compressing objects: 100% (42/42), done.")
                .expect("remote compressing progress");
        assert_eq!(remote_count.percent, Some(100));
        assert!(!remote_count.detail.contains("done."));

        let write =
            parse_git_progress_line("Writing objects:  68% (340/500), 1.85 MiB | 920 KiB/s")
                .expect("writing progress");
        assert_eq!(write.percent, Some(68));
        assert!(write.detail.contains("68%"));

        assert!(parse_git_progress_line("fatal: could not read Username").is_none());
        assert!(parse_git_progress_line("To ssh://example.com/repo.git").is_none());
    }
}
