//! Git expands a named remote into *every* push URL. A partial selection
//! must therefore never reach "git push <configured remote>".
use super::*;
use std::collections::HashSet;

const MAX_ADDRESSES: usize = 32;
const MAX_OUTPUT: u64 = 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PushAddress(RemoteEndpoint);

impl PushAddress {
    pub fn display(&self) -> &OsStr {
        &self.0.display
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddressStatus {
    Pending,
    Checking,
    Sending(Option<u8>),
    Pushed,
    Failed,
    Rejected,
    Stopped,
}

impl AddressStatus {
    pub fn failed(self) -> bool {
        matches!(self, Self::Rejected | Self::Failed)
    }
}

impl RemotePreview {
    pub fn push_addresses(&self) -> &[PushAddress] {
        self.selection.as_ref().map_or(&[], |s| &s.addresses)
    }

    // Non-interactive callers must keep failing closed on an ambiguous
    // destination. The interactive path has its own explicit confirmation.
    pub(super) fn single_destination(self) -> Result<Self, String> {
        if self.push_addresses().is_empty() {
            Ok(self)
        } else {
            Err(tr!(PUSH_URL_PICK).into())
        }
    }

    pub fn valid_address_indices(&self, indices: &[usize]) -> bool {
        let len = self.push_addresses().len();
        !indices.is_empty()
            && indices.len() <= len
            && indices.iter().all(|&i| i < len)
            && indices.windows(2).all(|v| v[0] < v[1])
    }
}

pub(super) fn resolve(
    state: &WorktreeState,
    remote: &OsStr,
    expected: usize,
) -> Result<Vec<PushAddress>, String> {
    if expected > MAX_ADDRESSES {
        return Err(tr_format!(PushUrlLimit, limit = MAX_ADDRESSES));
    }
    // Check the NUL-delimited config independently. Newlines in a URL
    // must not be interpreted as two destinations in get-url's output.
    let invalid = tr!(PUSH_URL_INVALID);
    let mut configured = config_values(&state.target.root, &remote_key(remote, ".pushurl"))?;
    if configured.is_empty() {
        configured = config_values(&state.target.root, &remote_key(remote, ".url"))?;
    }
    if configured.len() != expected || configured.iter().any(|v| !valid(v.as_encoded_bytes())) {
        return Err(invalid.into());
    }
    let mut cmd = state.command();
    cmd.args(["remote", "get-url", "--push", "--all", "--"])
        .arg(remote);
    let out = crate::git::auto_fetch::bounded_output(&mut cmd, MAX_OUTPUT).map_err(|_| invalid)?;
    if !out.status.success() {
        return Err(invalid.into());
    }
    let pack = config_values(&state.target.root, &remote_key(remote, ".receivepack"))?
        .into_iter()
        .next();
    let mut seen = HashSet::new();
    let mut result = Vec::with_capacity(expected);
    for line in out
        .stdout
        .strip_suffix(b"\n")
        .ok_or(invalid)?
        .split(|&c| c == b'\n')
    {
        let raw = line.strip_suffix(b"\r").unwrap_or(line);
        if result.len() == expected || !valid(raw) || !seen.insert(raw) {
            return Err(invalid.into());
        }
        result.push(PushAddress(RemoteEndpoint {
            url: os_string(raw)?,
            display: display_url(raw)?,
            pack: pack.clone(),
        }));
    }
    if result.len() != expected {
        return Err(invalid.into());
    }
    Ok(result)
}

fn valid(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.len() <= 16 * 1024 && !bytes.iter().any(u8::is_ascii_control)
}

// Never change persisted config or let a partial push advance the named
// remote's shared tracking ref. A process-private alias works even on Git
// versions which append rather than replace -c remote.name.pushurl.
pub(super) fn isolated_command(
    preview: &RemotePreview,
    endpoint: &RemoteEndpoint,
) -> Result<(Command, OsString), String> {
    let name = OsString::from(format!("githalo-once-{}", operation_id()));
    let token = OsString::from(format!("githalo:address-{}", operation_id()));
    let rewrite = config_key("url.", &endpoint.url, ".insteadof");
    let url = remote_key(&name, ".url");
    let push = remote_key(&name, ".pushurl");
    let entries: &[(&OsStr, &OsStr)] = &[(&rewrite, &token), (&url, &token), (&push, &token)];
    let mut probe = preview.state.command();
    command_config(&mut probe, entries);
    // Older Git lists command-scoped remotes in -v, but get-url only
    // accepts persisted names. Verify the exact single push line locally.
    probe.env("LC_ALL", "C").args(["remote", "-v"]);
    let resolved = crate::git::auto_fetch::bounded_output(&mut probe, MAX_OUTPUT)
        .map_err(|_| tr!(PUSH_URL_INVALID))?;
    let mut urls = resolved.stdout.split(|&b| b == b'\n').filter_map(|line| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        line.strip_prefix(name.as_encoded_bytes())?
            .strip_prefix(b"\t")?
            .strip_suffix(b" (push)")
    });
    if !resolved.status.success()
        || urls.next() != Some(endpoint.url.as_encoded_bytes())
        || urls.next().is_some()
    {
        return Err(tr!(PUSH_URL_INVALID).into());
    }
    let mut cmd = preview.state.remote_command(&name)?;
    command_config(&mut cmd, entries);
    // Inherit Git's per-remote proxy settings only when GitHalo has not
    // supplied an explicit proxy policy of its own.
    if matches!(
        crate::proxy::network_proxy_for(Some(&preview.worktree().root))?.policy,
        crate::proxy::EffectiveProxyPolicy::SystemDefault
    ) {
        for suffix in [".proxy", ".proxyauthmethod"] {
            if let Some(value) = preferred_config(
                &preview.worktree().root,
                &remote_key(preview.remote(), suffix),
            )? {
                command_config(&mut cmd, &[(&remote_key(&name, suffix), &value)]);
            }
        }
    }
    Ok((cmd, name))
}

/// One reliable write job, sequential transfers, no automatic retries. A
/// transport error on A doesn't prevent B, but changed inputs stop the batch.
pub(crate) fn run_address_push(
    preview: &RemotePreview,
    indices: &[usize],
    mut update: impl FnMut(usize, AddressStatus),
) -> Result<Vec<AddressStatus>, String> {
    if !preview.valid_address_indices(indices) {
        return Err(tr!(PUSH_URL_PICK).into());
    }
    let options = PushOptions {
        force_with_lease: false,
        up_to_oid: preview.push_limit().map(str::to_owned),
    };
    let mut states = vec![AddressStatus::Stopped; indices.len()];
    for (row, &index) in indices.iter().enumerate() {
        update(row, AddressStatus::Checking);
        // Limit local verification only. Never time out an accepted write.
        let life = Arc::new(());
        let checked = crate::git::auto_fetch::with_timeout(
            Arc::downgrade(&life),
            Duration::from_secs(10),
            || verify_preview(preview),
        );
        if checked.is_err() {
            break;
        }
        update(row, AddressStatus::Sending(None));
        let endpoint = &preview.push_addresses()[index].0;
        let result = push_one(preview, endpoint, &options, &mut |progress| {
            if progress.percent.is_some() {
                update(row, AddressStatus::Sending(progress.percent));
            }
        });
        // Do not forward untrusted stderr or credential-bearing URLs to
        // another row or an aggregate notification.
        states[row] = match result {
            Ok(_) => AddressStatus::Pushed,
            Err(PushFailure::Rejected(_)) => AddressStatus::Rejected,
            Err(PushFailure::Other(_)) => AddressStatus::Failed,
        };
        update(row, states[row]);
    }
    Ok(states)
}
