use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use githalo::git::{fetch_all_remotes, read_sync};
use githalo::proxy::{
    EffectiveProxyPolicy, EffectiveProxySource, RepoProxyRule, effective_proxy_for,
    inspect_repo_proxy, probe_proxy_connectivity, set_test_repo_proxy,
};
use githalo::repo_admin::{add_remote, clone_repository_with_proxy, init_repository};
use githalo::worktree::{WorktreeId, WorktreeTarget};
use tempfile::tempdir;

struct ProxyGuard(Vec<PathBuf>);

impl ProxyGuard {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn track(&mut self, path: PathBuf) {
        self.0.push(path);
    }
}

impl Drop for ProxyGuard {
    fn drop(&mut self) {
        for path in &self.0 {
            set_test_repo_proxy(path, None);
        }
    }
}

/// 极简本地 HTTP 记录器：既可模拟 HTTP Proxy，也可模拟 HTTP Git 远端靶机。
struct MockHttpListener {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl MockHttpListener {
    fn spawn() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback port");
        listener.set_nonblocking(true).expect("set nonblocking");
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let req_store = Arc::clone(&requests);
        let stop_flag = Arc::clone(&stop);
        let worker = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        let mut buf = [0u8; 2048];
                        // An interrupted read is not an empty request. In
                        // particular, don't send a 502 before recording it.
                        let read = loop {
                            match stream.read(&mut buf) {
                                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {
                                    continue;
                                }
                                result => break result,
                            }
                        };
                        if let Ok(n) = read
                            && n > 0
                        {
                            let raw = String::from_utf8_lossy(&buf[..n]);
                            if let Some(first_line) = raw.lines().next() {
                                req_store.lock().unwrap().push(first_line.to_owned());
                            }
                        }
                        let _ = stream.write_all(
                            b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            requests,
            stop,
            worker: Some(worker),
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn take_requests(&self) -> Vec<String> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

impl Drop for MockHttpListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = std::net::TcpStream::connect(self.addr);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn run_git_local(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn clone_with_proxy_routes_traffic_to_proxy_and_redacts_credentials_on_failure() {
    let proxy = MockHttpListener::spawn();
    let target = MockHttpListener::spawn();
    let dir = tempdir().unwrap();
    let dest = dir.path().join("cloned-repo");

    let policy = EffectiveProxyPolicy::Custom {
        url: format!("http://alice:topsecret_pass@{}", proxy.addr),
        no_proxy: None,
    };
    let remote_url = format!("{}/team/demo.git", target.url());
    let err = clone_repository_with_proxy(&remote_url, &dest, None, Some(&policy))
        .expect_err("mock proxy returns 502 so clone should fail cleanly");

    let proxy_hits = proxy.take_requests();
    let target_hits = target.take_requests();
    assert!(
        !proxy_hits.is_empty(),
        "expected git clone to hit mock proxy, got none; error={err}"
    );
    assert!(
        target_hits.is_empty(),
        "expected git clone NOT to bypass proxy directly, target_hits={target_hits:?}"
    );
    assert!(
        !err.contains("topsecret_pass"),
        "clone error leaked proxy password: {err}"
    );
}

#[cfg(unix)]
#[test]
fn clone_proxy_overrides_config_loaded_after_destination_initialization() {
    use std::os::unix::fs::PermissionsExt;

    struct GitOverride(PathBuf);
    impl Drop for GitOverride {
        fn drop(&mut self) {
            githalo::git_env::set_test_repo_override(&self.0, None);
        }
    }

    let requested_proxy = MockHttpListener::spawn();
    let conditional_proxy = MockHttpListener::spawn();
    let target = MockHttpListener::spawn();
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let destination = root.join("conditional-clone");
    let remote_url = format!("{}/group/repo.git", target.url());
    std::fs::write(
        root.join("global.ini"),
        format!(
            "[clone]\n    defaultRemoteName = corp\n[includeIf \"gitdir:{}/.git\"]\n    path = late.ini\n",
            destination.display()
        ),
    ).unwrap();
    std::fs::write(
        root.join("late.ini"),
        format!(
            "[remote \"corp\"]\n    proxy = {0}\n[http \"{remote_url}\"]\n    proxy = {0}\n",
            conditional_proxy.url()
        ),
    )
    .unwrap();
    let wrapper = root.join("git-with-conditional-config");
    std::fs::write(
        &wrapper,
        "#!/bin/sh\nGIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=\"${0%/*}/global.ini\" exec git \"$@\"\n",
    ).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let override_guard = GitOverride(destination.clone());
    githalo::git_env::set_test_repo_override(&override_guard.0, Some(&wrapper));

    let policy = EffectiveProxyPolicy::Custom {
        url: requested_proxy.url(),
        no_proxy: None,
    };
    clone_repository_with_proxy(&remote_url, &destination, None, Some(&policy)).unwrap_err();
    assert!(!requested_proxy.take_requests().is_empty());
    assert!(conditional_proxy.take_requests().is_empty());
    assert!(target.take_requests().is_empty());
}

#[test]
fn per_repo_proxy_supports_parent_inheritance_and_direct_bypass_over_local_gitconfig() {
    let proxy = MockHttpListener::spawn();
    let target = MockHttpListener::spawn();
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    let parent = init_repository(&root.join("corp"), Some("main")).unwrap();
    let child_inherit = init_repository(&parent.join("services/api"), Some("main")).unwrap();
    let child_direct = init_repository(&parent.join("services/intranet"), Some("main")).unwrap();

    let remote_url = format!("{}/group/repo.git", target.url());
    let parent_target = WorktreeTarget {
        id: WorktreeId::new(101).unwrap(),
        root: parent.clone(),
        path_revision: 1,
    };
    let inherit_target = WorktreeTarget {
        id: WorktreeId::new(102).unwrap(),
        root: child_inherit.clone(),
        path_revision: 1,
    };
    let direct_target = WorktreeTarget {
        id: WorktreeId::new(103).unwrap(),
        root: child_direct.clone(),
        path_revision: 1,
    };

    add_remote(&parent_target, "origin", &remote_url).unwrap();
    add_remote(&inherit_target, "origin", &remote_url).unwrap();
    add_remote(&direct_target, "origin", &remote_url).unwrap();

    // 即便子仓自己的 `.git/config` 显式配置了 `http.proxy`，设为 Direct 后仍须强制直连绕过。
    run_git_local(
        &child_direct,
        &["config", "--local", "http.proxy", &proxy.url()],
    );

    let mut guard = ProxyGuard::new();
    guard.track(parent.clone());
    guard.track(child_direct.clone());
    set_test_repo_proxy(&parent, Some(RepoProxyRule::Custom(proxy.url())));
    set_test_repo_proxy(&child_direct, Some(RepoProxyRule::Direct));

    let eff_parent = effective_proxy_for(Some(&parent));
    assert!(matches!(
        eff_parent.source,
        EffectiveProxySource::RepositoryExplicit { .. }
    ));
    let eff_inherit = effective_proxy_for(Some(&child_inherit));
    assert!(matches!(
        eff_inherit.source,
        EffectiveProxySource::RepositoryInherited { .. }
    ));
    let eff_direct = effective_proxy_for(Some(&child_direct));
    assert_eq!(eff_direct.policy, EffectiveProxyPolicy::Direct);

    // 1. 继承父仓的 `child_inherit` 触发真实 fetch：流量全部经过 Mock Proxy，直连靶机无请求。
    let snap_inherit = read_sync(&inherit_target);
    let _ = fetch_all_remotes(&snap_inherit);
    assert!(
        !proxy.take_requests().is_empty(),
        "inherited child repo fetch should traverse parent's mock proxy"
    );
    assert!(
        target.take_requests().is_empty(),
        "inherited child repo should not bypass mock proxy"
    );

    // 2. 显式配置为 `Direct` 的 `child_direct` 触发真实 fetch：完全绕过父仓代理及自身 `.git/config`，直达靶机！
    let snap_direct = read_sync(&direct_target);
    let _ = fetch_all_remotes(&snap_direct);
    assert!(
        proxy.take_requests().is_empty(),
        "direct-mode child repo must bypass both parent proxy and local .git/config http.proxy"
    );
    assert!(
        !target.take_requests().is_empty(),
        "direct-mode child repo should hit target HTTP listener directly"
    );

    // 3. `probe_proxy_connectivity` 即使无远端时也能成功完成代理端口 TCP 握手测速。
    let tcp_probe = probe_proxy_connectivity(
        &EffectiveProxyPolicy::Custom {
            url: proxy.url(),
            no_proxy: None,
        },
        None,
        None,
    )
    .expect("mock proxy TCP handshake probe should succeed");
    assert!(!tcp_probe.summary.is_empty());
}

#[test]
fn explicit_repo_proxy_overrides_git_url_and_remote_proxy_settings() {
    let app_proxy = MockHttpListener::spawn();
    let git_proxy = MockHttpListener::spawn();
    let target = MockHttpListener::spawn();
    let dir = tempdir().unwrap();
    let root = init_repository(&dir.path().join("repo"), Some("main")).unwrap();
    let worktree = WorktreeTarget {
        id: WorktreeId::new(104).unwrap(),
        root: root.clone(),
        path_revision: 1,
    };
    let remote_url = format!("{}/group/repo.git", target.url());
    add_remote(&worktree, "origin", &remote_url).unwrap();
    run_git_local(
        &root,
        &[
            "config",
            "--local",
            &format!("http.{remote_url}.proxy"),
            &git_proxy.url(),
        ],
    );

    let mut guard = ProxyGuard::new();
    guard.track(root.clone());
    set_test_repo_proxy(&root, Some(RepoProxyRule::Custom(app_proxy.url())));

    let snapshot = read_sync(&worktree);
    let _ = fetch_all_remotes(&snapshot);
    assert!(
        !app_proxy.take_requests().is_empty(),
        "Fetch must use the app proxy"
    );
    assert!(git_proxy.take_requests().is_empty());

    run_git_local(
        &root,
        &["config", "--local", "remote.origin.proxy", &git_proxy.url()],
    );
    let policy = effective_proxy_for(Some(&root)).policy;
    let _ = probe_proxy_connectivity(&policy, Some(&root), Some("origin"));
    assert!(
        !app_proxy.take_requests().is_empty(),
        "Test must use the same app proxy as Fetch"
    );
    assert!(git_proxy.take_requests().is_empty());
    assert!(target.take_requests().is_empty());

    let _ = probe_proxy_connectivity(
        &EffectiveProxyPolicy::SystemDefault,
        Some(&root),
        Some("origin"),
    );
    assert!(
        !git_proxy.take_requests().is_empty(),
        "System mode must preserve Git proxy settings"
    );
    assert!(app_proxy.take_requests().is_empty());
    assert!(target.take_requests().is_empty());
}

#[test]
fn inspect_repo_proxy_detects_local_proxy_redaction_and_ssh_only_remotes() {
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    let http_repo = init_repository(&root.join("http-repo"), Some("main")).unwrap();
    run_git_local(
        &http_repo,
        &[
            "config",
            "--local",
            "http.proxy",
            "http://bob:hunter2@proxy.internal:8080",
        ],
    );
    let http_target = WorktreeTarget {
        id: WorktreeId::new(201).unwrap(),
        root: http_repo.clone(),
        path_revision: 1,
    };
    add_remote(
        &http_target,
        "origin",
        "https://alice:tok@example.com/a/b.git",
    )
    .unwrap();

    let http_info = inspect_repo_proxy(&http_repo);
    assert_eq!(
        http_info.local_git_http_proxy.as_deref(),
        Some("http://bob:***@proxy.internal:8080")
    );
    assert_eq!(
        http_info.sample_http_remote,
        Some((
            "origin".to_owned(),
            "https://alice:***@example.com/a/b.git".to_owned()
        ))
    );
    assert!(!http_info.ssh_only_remotes);

    let ssh_repo = init_repository(&root.join("ssh-repo"), Some("main")).unwrap();
    let ssh_target = WorktreeTarget {
        id: WorktreeId::new(202).unwrap(),
        root: ssh_repo.clone(),
        path_revision: 1,
    };
    add_remote(&ssh_target, "origin", "git@github.com:chobitsX/githalo.git").unwrap();

    let ssh_info = inspect_repo_proxy(&ssh_repo);
    assert!(ssh_info.local_git_http_proxy.is_none());
    assert!(ssh_info.sample_http_remote.is_none());
    assert!(ssh_info.ssh_only_remotes);
}
