use std::ffi::OsStr;
use std::io::{Read, Seek as _};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use super::{
    EffectiveProxyPolicy, apply_proxy_policy_to_git_command, clean_probe_git_command,
    parse_proxy_parts, redact_proxy_secrets, redact_proxy_url,
};
use crate::i18n::{is_zh, tr};
use crate::wsl::GitCommandExt as _;

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProxyProbeResult {
    pub latency_ms: u64,
    pub summary: String,
    pub detail: Option<String>,
}

pub fn probe_proxy_connectivity(
    policy: &EffectiveProxyPolicy,
    repo_root: Option<&Path>,
    sample_http_remote: Option<&str>,
) -> Result<ProxyProbeResult, String> {
    probe(policy, repo_root, sample_http_remote, PROBE_TIMEOUT, None)
}

pub fn probe_proxy_connectivity_cancellable(
    policy: &EffectiveProxyPolicy,
    repo_root: Option<&Path>,
    sample_http_remote: Option<&str>,
    cancelled: &AtomicBool,
) -> Result<ProxyProbeResult, String> {
    probe(
        policy,
        repo_root,
        sample_http_remote,
        PROBE_TIMEOUT,
        Some(cancelled),
    )
}

struct ProbeDeadline<'a> {
    end: Instant,
    cancelled: Option<&'a AtomicBool>,
}

impl ProbeDeadline<'_> {
    fn remaining(&self) -> Result<Duration, String> {
        if self
            .cancelled
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return Err(tr("代理连通性测试已取消", "Proxy connectivity test cancelled").to_owned());
        }
        let remaining = self.end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(tr("网络连通性测试超时", "Network connectivity test timed out").to_owned());
        }
        Ok(remaining)
    }
}

fn probe(
    policy: &EffectiveProxyPolicy,
    repo_root: Option<&Path>,
    sample_http_remote: Option<&str>,
    timeout: Duration,
    cancelled: Option<&AtomicBool>,
) -> Result<ProxyProbeResult, String> {
    let started = Instant::now();
    let deadline = ProbeDeadline {
        end: started + timeout,
        cancelled,
    };
    if let (Some(root), Some(remote)) = (repo_root, sample_http_remote) {
        // Use the real Git transport so DNS, authentication, and WSL networking
        // are tested from the same context as Fetch or Pull.
        probe_remote(root, remote, policy, &deadline)?;
        let ms = started.elapsed().as_millis() as u64;
        let summary = match policy {
            EffectiveProxyPolicy::Custom { no_proxy: None, .. } if is_zh() => {
                format!("已通过代理连接 Git 远端（{ms} ms）")
            }
            EffectiveProxyPolicy::Custom { no_proxy: None, .. } => {
                format!("Reached Git remote through proxy ({ms} ms)")
            }
            EffectiveProxyPolicy::Direct if is_zh() => format!("已直连 Git 远端（{ms} ms）"),
            EffectiveProxyPolicy::Direct => format!("Reached Git remote directly ({ms} ms)"),
            _ if is_zh() => format!("按当前网络规则连接 Git 远端成功（{ms} ms）"),
            _ => format!("Reached Git remote with the current network settings ({ms} ms)"),
        };
        return Ok(ProxyProbeResult {
            latency_ms: ms,
            summary,
            detail: Some(format!(
                "{} {remote}",
                tr("已验证 Git 远端", "Verified Git remote")
            )),
        });
    }

    if let EffectiveProxyPolicy::Custom { url, .. } = policy {
        probe_proxy_port(url, &deadline)?;
        let ms = started.elapsed().as_millis() as u64;
        return Ok(ProxyProbeResult {
            latency_ms: ms,
            summary: if is_zh() {
                format!("代理端口可达（{ms} ms）")
            } else {
                format!("Proxy TCP connection succeeded ({ms} ms)")
            },
            detail: Some(redact_proxy_url(url)),
        });
    }

    Ok(ProxyProbeResult {
        latency_ms: 0,
        summary: if *policy == EffectiveProxyPolicy::Direct {
            tr("当前策略为强制直连", "Policy is set to Direct")
        } else {
            tr(
                "当前策略为跟随系统默认",
                "Policy follows system & Git defaults",
            )
        }
        .to_owned(),
        detail: Some(
            tr(
                "当前没有可测试的 HTTP/HTTPS 远端",
                "No HTTP/HTTPS remote available to test",
            )
            .to_owned(),
        ),
    })
}

fn probe_proxy_port(url: &str, deadline: &ProbeDeadline<'_>) -> Result<(), String> {
    let parts = parse_proxy_parts(url)?;
    let safe_url = redact_proxy_url(url);
    let addrs = if let Ok(ip) = parts.host.parse() {
        vec![SocketAddr::new(ip, parts.port)]
    } else {
        resolve_proxy_host(parts.host, parts.port, deadline)?
    };
    let mut failure = None;
    for addr in addrs {
        let remaining = deadline.remaining()?;
        match TcpStream::connect_timeout(&addr, remaining.min(Duration::from_secs(3))) {
            Ok(_) => return deadline.remaining().map(|_| ()),
            Err(err) => failure = Some(err.to_string()),
        }
    }
    deadline.remaining()?;
    Err(match failure {
        Some(err) => format!(
            "{} {safe_url} ({err})",
            tr("无法连接代理服务器", "Cannot connect to proxy")
        ),
        None => format!(
            "{} {safe_url}",
            tr(
                "代理主机没有可用地址",
                "Proxy host resolved to no addresses"
            )
        ),
    })
}

fn resolve_proxy_host(
    host: String,
    port: u16,
    deadline: &ProbeDeadline<'_>,
) -> Result<Vec<SocketAddr>, String> {
    // OS DNS lookup is blocking. Allow one lookup to finish in the background
    // so repeated tests cannot accumulate abandoned resolver threads.
    static DNS_LOOKUP: Mutex<()> = Mutex::new(());
    let (tx, rx) = mpsc::sync_channel(1);
    deadline.remaining()?;
    std::thread::Builder::new()
        .name("githalo-proxy-dns".to_owned())
        .spawn(move || {
            let result = match DNS_LOOKUP.try_lock() {
                Ok(_guard) => (host.as_str(), port)
                    .to_socket_addrs()
                    .map(|addrs| addrs.take(4).collect())
                    .map_err(|err| {
                        format!(
                            "{} {host} ({err})",
                            tr("无法解析代理主机", "Failed to resolve proxy host")
                        )
                    }),
                Err(_) => Err(tr(
                    "正在解析代理主机，请稍后重试",
                    "A proxy host lookup is still running",
                )
                .to_owned()),
            };
            let _ = tx.try_send(result);
        })
        .map_err(|err| err.to_string())?;
    loop {
        match rx.recv_timeout(deadline.remaining()?.min(POLL_INTERVAL)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(tr("代理主机解析已中断", "Proxy host lookup interrupted").to_owned());
            }
        }
    }
}

fn probe_remote(
    root: &Path,
    remote: &str,
    policy: &EffectiveProxyPolicy,
    deadline: &ProbeDeadline<'_>,
) -> Result<(), String> {
    // A network helper can outlive Git while holding its stderr pipe open.
    // Spool diagnostics so waiting for that helper cannot extend the deadline.
    let mut stderr = tempfile::tempfile().map_err(|err| err.to_string())?;
    let mut cmd = clean_probe_git_command(root);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(
            stderr.try_clone().map_err(|err| err.to_string())?,
        ))
        .args([
            "--no-pager",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.http.allow=always",
            "-c",
            "protocol.https.allow=always",
            "-C",
        ])
        .arg(crate::platform::git_path_for(root, root));
    apply_proxy_policy_to_git_command(&mut cmd, policy, Some(OsStr::new(remote)));
    cmd.args(["ls-remote", "--heads", "--", remote]);
    let status = run_probe_command(&mut cmd, deadline)?;
    if status.success() {
        return Ok(());
    }
    let mut diagnostics = Vec::new();
    stderr.rewind().map_err(|err| err.to_string())?;
    stderr
        .take(32 * 1024)
        .read_to_end(&mut diagnostics)
        .map_err(|err| err.to_string())?;
    let raw_err = String::from_utf8_lossy(&diagnostics);
    let proxy = match policy {
        EffectiveProxyPolicy::Custom { url, .. } => Some(url.as_str()),
        _ => None,
    };
    let safe_err = redact_proxy_secrets(raw_err.trim(), proxy);
    Err(format!(
        "{} {remote}: {safe_err}",
        tr("访问远端失败", "Could not reach Git remote")
    ))
}

fn run_probe_command(
    cmd: &mut Command,
    deadline: &ProbeDeadline<'_>,
) -> Result<std::process::ExitStatus, String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    deadline.remaining()?;
    let mut child = cmd.git_spawn().map_err(|err| {
        format!(
            "{} ({err})",
            tr(
                "无法启动 Git 测试远端",
                "Failed to start Git to test the remote"
            )
        )
    })?;
    #[cfg(windows)]
    let _job = ProbeJob::attach(&child);
    loop {
        let wait = deadline.remaining().and_then(|remaining| {
            child
                .try_wait()
                .map(|status| (remaining, status))
                .map_err(|err| err.to_string())
        });
        match wait {
            Ok((_, Some(status))) => return Ok(status),
            Ok((remaining, None)) => std::thread::sleep(remaining.min(POLL_INTERVAL)),
            Err(error) => {
                stop_probe(child);
                return Err(error);
            }
        }
    }
}

fn stop_probe(mut child: Child) {
    #[cfg(unix)]
    // SAFETY: process_group(0) makes the child's PID its group ID.
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    let _ = child.kill();
    if matches!(child.try_wait(), Ok(None)) {
        let _ = std::thread::Builder::new()
            .name("githalo-proxy-reap".to_owned())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

#[cfg(windows)]
struct ProbeJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl ProbeJob {
    fn attach(child: &Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::System::JobObjects::*;

        // SAFETY: arguments are null or point at initialized Win32 structures.
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return None;
            }
            let job = Self(handle);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            ) == 0
                || AssignProcessToJobObject(handle, child.as_raw_handle().cast()) == 0
            {
                return None;
            }
            Some(job)
        }
    }
}

#[cfg(windows)]
impl Drop for ProbeJob {
    fn drop(&mut self) {
        // SAFETY: this guard owns the job handle.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn deadline_stops_a_probe_with_a_running_child() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 5 & wait"]);
        let start = Instant::now();
        let deadline = ProbeDeadline {
            end: start + Duration::from_millis(200),
            cancelled: None,
        };
        assert_eq!(
            run_probe_command(&mut cmd, &deadline).unwrap_err(),
            tr("网络连通性测试超时", "Network connectivity test timed out"),
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
