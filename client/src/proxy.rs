//! 全局与按仓库隔离的代理配置解析、凭据脱敏、Git 命令注入与后台异步探测。
//!
//! - 进程内使用 `OnceLock<RwLock<CompiledProxyRouting>>` 缓存预编译路径规则，
//!   使 `git_command` / `bare_git_command` 与侧边栏悬停摘要在热路径上完全零磁盘 I/O。
//! - 仅作用于运行时进程环境变量与 `GIT_CONFIG_COUNT`，绝不修改用户仓库的 `.git/config`。

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use crate::git_env::{expand_tilde, match_key_starts_with, path_match_key};
use crate::i18n::{AppPreferences, is_zh, tr};
use crate::wsl::GitCommandExt as _;

mod probe;
pub use probe::{ProxyProbeResult, probe_proxy_connectivity, probe_proxy_connectivity_cancellable};

const ROUTE_WAIT_LIMIT: Duration = Duration::from_secs(5);

/// 全局默认代理模式。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GlobalProxyMode {
    /// 不主动注入代理环境变量或 `http.proxy`，完全跟随系统与用户 `.gitconfig`。
    #[default]
    System,
    /// 强制直连：清除大小写代理变量、设置 `NO_PROXY=*`，并注入 `http.proxy=` 覆盖全局 Git 配置。
    Direct,
    /// 使用显式配置的全局代理 URL（可搭配 `no_proxy` 绕过列表）。
    Custom,
}

impl GlobalProxyMode {
    pub fn as_key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Direct => "direct",
            Self::Custom => "custom",
        }
    }

    pub fn from_key(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "direct" | "none" => Self::Direct,
            "custom" => Self::Custom,
            _ => Self::System,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => tr("跟随系统默认", "System Default"),
            Self::Direct => tr("强制直连", "Direct (Bypass Proxy)"),
            Self::Custom => tr("自定义代理", "Custom Proxy"),
        }
    }
}

/// 单个仓库（及其嵌套子仓）的显式代理覆盖策略。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RepoProxyRule {
    /// 强制直连（忽略全局代理、环境变量与全局 Git 配置）。
    Direct,
    /// 使用指定代理服务器地址（如 `http://127.0.0.1:7890` / `socks5h://127.0.0.1:1080`）。
    Custom(String),
}

impl RepoProxyRule {
    pub fn display_value(&self) -> String {
        match self {
            Self::Direct => tr("强制直连（绕过代理）", "Direct (Bypass Proxy)").to_owned(),
            Self::Custom(url) => redact_proxy_url(url),
        }
    }
}

/// 全局代理设置与按仓库覆盖映射输入。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProxySettings {
    pub global_mode: GlobalProxyMode,
    pub global_url: String,
    pub global_no_proxy: String,
    pub apply_to_updates: bool,
    pub repo_proxies: BTreeMap<String, RepoProxyRule>,
}

impl Default for ProxySettings {
    fn default() -> Self {
        Self {
            global_mode: GlobalProxyMode::System,
            global_url: String::new(),
            global_no_proxy: String::new(),
            apply_to_updates: true,
            repo_proxies: BTreeMap::new(),
        }
    }
}

impl ProxySettings {
    pub fn from_preferences(prefs: &AppPreferences) -> Self {
        Self {
            global_mode: prefs.proxy_mode,
            global_url: prefs.proxy_url.clone(),
            global_no_proxy: prefs.proxy_no_proxy.clone(),
            apply_to_updates: prefs.proxy_apply_to_updates,
            repo_proxies: prefs.repo_proxies.clone(),
        }
    }
}

/// 解析后的实际生效代理来源。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EffectiveProxySource {
    RepositoryExplicit { matched_repo_root: String },
    RepositoryInherited { matched_repo_root: String },
    Global,
    SystemDefault,
}

/// 解析后的实际生效代理执行策略。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum EffectiveProxyPolicy {
    #[default]
    SystemDefault,
    Direct,
    Custom {
        url: String,
        no_proxy: Option<String>,
    },
}

impl EffectiveProxyPolicy {
    pub fn from_repo_rule(rule: &RepoProxyRule) -> Result<Self, String> {
        match rule {
            RepoProxyRule::Direct => Ok(Self::Direct),
            RepoProxyRule::Custom(raw) => Ok(Self::Custom {
                url: validate_proxy_url(raw)?,
                no_proxy: None,
            }),
        }
    }
}

/// 查询某路径得到的完整代理结果（策略 + 来源）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EffectiveProxy {
    pub policy: EffectiveProxyPolicy,
    pub source: EffectiveProxySource,
}

impl EffectiveProxy {
    /// 仅在非系统默认时返回供侧边栏悬停摘要展示的简洁脱敏文本。
    pub fn hover_summary(&self) -> Option<String> {
        match &self.policy {
            EffectiveProxyPolicy::SystemDefault => None,
            EffectiveProxyPolicy::Direct => Some(tr("代理：直连", "Proxy: Direct").to_owned()),
            EffectiveProxyPolicy::Custom { url, .. } => {
                let safe = redact_proxy_url(url);
                Some(if is_zh() {
                    format!("代理：{safe}")
                } else {
                    format!("Proxy: {safe}")
                })
            }
        }
    }

    /// 返回适用于菜单或状态芯片的简短脱敏标签（不含「代理：」前缀）。
    pub fn short_label(&self) -> String {
        match &self.policy {
            EffectiveProxyPolicy::SystemDefault => tr("跟随系统默认", "System Default").to_owned(),
            EffectiveProxyPolicy::Direct => tr("强制直连", "Direct").to_owned(),
            EffectiveProxyPolicy::Custom { url, .. } => redact_proxy_url(url),
        }
    }
}

#[derive(Clone, Debug)]
struct CompiledProxyEntry {
    match_key: Vec<OsString>,
    matched_repo_root: String,
    policy: EffectiveProxyPolicy,
}

#[derive(Clone, Debug, Default)]
pub struct CompiledProxyRouting {
    global_policy: EffectiveProxyPolicy,
    apply_to_updates: bool,
    overrides: Vec<CompiledProxyEntry>,
}

impl CompiledProxyRouting {
    pub fn apply(self) {
        begin_settings_update().apply(self);
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum RoutingStatus {
    #[default]
    Ready,
    Applying,
    Failed,
}

#[derive(Default)]
struct RoutingState {
    active: Arc<CompiledProxyRouting>,
    generation: u64,
    status: RoutingStatus,
}

#[derive(Default)]
struct ProxyRoutingStore {
    state: Mutex<RoutingState>,
    changed: Condvar,
}

impl ProxyRoutingStore {
    fn snapshot(&self) -> Arc<CompiledProxyRouting> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .active
            .clone()
    }

    fn network_snapshot(&self, timeout: Duration) -> Result<Arc<CompiledProxyRouting>, String> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |state| {
                state.status == RoutingStatus::Applying
            })
            .unwrap_or_else(|poison| poison.into_inner());
        match state.status {
            RoutingStatus::Ready => Ok(state.active.clone()),
            RoutingStatus::Applying => Err(tr(
                "代理设置仍在应用，请稍后重试",
                "Proxy settings are still being applied. Try again shortly.",
            )
            .to_owned()),
            RoutingStatus::Failed => Err(tr(
                "代理设置应用失败，请重新保存设置",
                "Proxy settings could not be applied. Save them again to retry.",
            )
            .to_owned()),
        }
    }

    fn begin(&self) -> ProxySettingsUpdate<'_> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.generation = state.generation.wrapping_add(1);
        state.status = RoutingStatus::Applying;
        ProxySettingsUpdate {
            store: self,
            generation: state.generation,
        }
    }
}

pub struct ProxySettingsUpdate<'a> {
    store: &'a ProxyRoutingStore,
    generation: u64,
}

impl ProxySettingsUpdate<'_> {
    pub fn apply(self, routing: CompiledProxyRouting) -> bool {
        let mut state = self
            .store
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if state.generation != self.generation {
            return false;
        }
        let previous = std::mem::replace(&mut state.active, Arc::new(routing));
        state.status = RoutingStatus::Ready;
        drop(state);
        self.store.changed.notify_all();
        drop(previous);
        true
    }
}

impl Drop for ProxySettingsUpdate<'_> {
    fn drop(&mut self) {
        let mut state = self
            .store
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if state.generation == self.generation && state.status == RoutingStatus::Applying {
            state.status = RoutingStatus::Failed;
            self.store.changed.notify_all();
        }
    }
}

fn routing_store() -> &'static ProxyRoutingStore {
    static PROXY_ROUTING: OnceLock<ProxyRoutingStore> = OnceLock::new();
    PROXY_ROUTING.get_or_init(ProxyRoutingStore::default)
}

pub fn begin_settings_update() -> ProxySettingsUpdate<'static> {
    routing_store().begin()
}

/// 初始化或热更新内存中的代理路由快照。
pub fn apply_settings(settings: &ProxySettings) {
    begin_settings_update().apply(compile_settings(settings));
}

/// 在后台线程将持久化配置编译为零 I/O 的内存路由表。
pub fn compile_settings(settings: &ProxySettings) -> CompiledProxyRouting {
    let global_policy = match settings.global_mode {
        GlobalProxyMode::System => EffectiveProxyPolicy::SystemDefault,
        GlobalProxyMode::Direct => EffectiveProxyPolicy::Direct,
        GlobalProxyMode::Custom => match validate_proxy_url(&settings.global_url) {
            Ok(url) => {
                let no_proxy = validate_no_proxy(&settings.global_no_proxy)
                    .ok()
                    .filter(|s| !s.is_empty());
                EffectiveProxyPolicy::Custom { url, no_proxy }
            }
            Err(_) => EffectiveProxyPolicy::SystemDefault,
        },
    };

    let mut overrides = Vec::new();
    for (repo_raw, rule) in &settings.repo_proxies {
        if repo_raw.trim().is_empty() {
            continue;
        }
        let Ok(policy) = EffectiveProxyPolicy::from_repo_rule(rule) else {
            continue;
        };
        let distro = crate::wsl::distro_for_path(Path::new(repo_raw));
        let expanded_repo = expand_tilde(if distro.is_some() {
            repo_raw
        } else {
            repo_raw.trim()
        });
        let lexical_key = path_match_key(&expanded_repo);
        if !lexical_key.is_empty() {
            overrides.push(CompiledProxyEntry {
                match_key: lexical_key.clone(),
                matched_repo_root: repo_raw.clone(),
                policy: policy.clone(),
            });
        }
        // 非 WSL 路径补充规范化键以兼容 macOS `/var` -> `/private/var` 等符号链接；
        // WSL 路径避免在此处访问 UNC 共享以免唤醒已停止的发行版。
        if distro.is_none()
            && let Ok(canonical_repo) = fs::canonicalize(&expanded_repo)
        {
            let canonical_key = path_match_key(&canonical_repo);
            if !canonical_key.is_empty() && canonical_key != lexical_key {
                overrides.push(CompiledProxyEntry {
                    match_key: canonical_key,
                    matched_repo_root: repo_raw.clone(),
                    policy,
                });
            }
        }
    }

    overrides.sort_by(|a, b| {
        b.match_key
            .len()
            .cmp(&a.match_key.len())
            .then_with(|| a.matched_repo_root.cmp(&b.matched_repo_root))
    });

    CompiledProxyRouting {
        global_policy,
        apply_to_updates: settings.apply_to_updates,
        overrides,
    }
}

/// 纯内存查询指定路径最终生效的代理策略与来源，绝不触发磁盘 I/O。
pub fn effective_proxy_for(path: Option<&Path>) -> EffectiveProxy {
    effective_proxy_from(&routing_store().snapshot(), path)
}

pub fn inherited_proxy_for(path: &Path) -> EffectiveProxy {
    let mut effective = effective_proxy_for(path.parent());
    if let EffectiveProxySource::RepositoryExplicit { matched_repo_root } = effective.source {
        effective.source = EffectiveProxySource::RepositoryInherited { matched_repo_root };
    }
    effective
}

/// Network commands wait on their worker for the route selected by the user.
/// Local reads and renders can continue with the last published snapshot.
pub(crate) fn network_proxy_for(path: Option<&Path>) -> Result<EffectiveProxy, String> {
    let routing = routing_store().network_snapshot(ROUTE_WAIT_LIMIT)?;
    Ok(effective_proxy_from(&routing, path))
}

fn effective_proxy_from(routing: &CompiledProxyRouting, path: Option<&Path>) -> EffectiveProxy {
    if let Some(target_path) = path
        && !routing.overrides.is_empty()
    {
        let query_key = path_match_key(target_path);
        if !query_key.is_empty()
            && let Some(hit) = routing
                .overrides
                .iter()
                .find(|entry| match_key_starts_with(&query_key, &entry.match_key))
        {
            let source = if hit.match_key == query_key {
                EffectiveProxySource::RepositoryExplicit {
                    matched_repo_root: hit.matched_repo_root.clone(),
                }
            } else {
                EffectiveProxySource::RepositoryInherited {
                    matched_repo_root: hit.matched_repo_root.clone(),
                }
            };
            return EffectiveProxy {
                policy: hit.policy.clone(),
                source,
            };
        }
    }

    let source = match &routing.global_policy {
        EffectiveProxyPolicy::SystemDefault => EffectiveProxySource::SystemDefault,
        EffectiveProxyPolicy::Direct | EffectiveProxyPolicy::Custom { .. } => {
            EffectiveProxySource::Global
        }
    };
    EffectiveProxy {
        policy: routing.global_policy.clone(),
        source,
    }
}

/// 返回显式匹配当前路径的偏好键名列表，用于删除覆写时清理多格式键。
pub fn explicit_override_roots(path: &Path) -> Vec<String> {
    let query_key = path_match_key(path);
    routing_store()
        .snapshot()
        .overrides
        .iter()
        .filter(|entry| entry.match_key == query_key)
        .map(|entry| entry.matched_repo_root.clone())
        .collect()
}

/// 若已启用全局代理联动更新且非系统默认，则返回全局代理策略供自动更新模块使用。
pub fn global_updater_proxy() -> Result<Option<EffectiveProxyPolicy>, String> {
    let routing = routing_store().network_snapshot(ROUTE_WAIT_LIMIT)?;
    let enabled =
        routing.apply_to_updates && routing.global_policy != EffectiveProxyPolicy::SystemDefault;
    Ok(enabled.then(|| routing.global_policy.clone()))
}

/// 仅供集成测试使用：仅更新特定测试仓库的代理覆写条目，保留其他条目以免干扰并发测试。
pub fn set_test_repo_proxy(repo_root: &Path, rule: Option<RepoProxyRule>) {
    let canonical_key =
        path_match_key(&fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf()));
    let lexical_key = path_match_key(repo_root);
    let mut state = routing_store()
        .state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let guard = Arc::make_mut(&mut state.active);
    guard
        .overrides
        .retain(|entry| entry.match_key != canonical_key && entry.match_key != lexical_key);

    if let Some(rule) = rule
        && let Ok(policy) = EffectiveProxyPolicy::from_repo_rule(&rule)
    {
        let root_str = repo_root.to_string_lossy().into_owned();
        if !lexical_key.is_empty() {
            guard.overrides.push(CompiledProxyEntry {
                match_key: lexical_key.clone(),
                matched_repo_root: root_str.clone(),
                policy: policy.clone(),
            });
        }
        if !canonical_key.is_empty() && canonical_key != lexical_key {
            guard.overrides.push(CompiledProxyEntry {
                match_key: canonical_key,
                matched_repo_root: root_str,
                policy,
            });
        }
        guard.overrides.sort_by(|a, b| {
            b.match_key
                .len()
                .cmp(&a.match_key.len())
                .then_with(|| a.matched_repo_root.cmp(&b.matched_repo_root))
        });
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ParsedProxyUrl {
    scheme: String,
    userinfo: Option<String>,
    host: String,
    port: u16,
}

impl ParsedProxyUrl {
    fn formatted(&self) -> String {
        let auth_prefix = match &self.userinfo {
            Some(user) => format!("{user}@"),
            None => String::new(),
        };
        if self.host.contains(':') {
            format!(
                "{}://{auth_prefix}[{}]:{}",
                self.scheme, self.host, self.port
            )
        } else {
            format!("{}://{auth_prefix}{}:{}", self.scheme, self.host, self.port)
        }
    }
}

fn parse_proxy_parts(raw: &str) -> Result<ParsedProxyUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(tr(
            "请输入代理服务器地址（如 http://127.0.0.1:7890 或 socks5h://127.0.0.1:1080）",
            "Enter a proxy URL (e.g. http://127.0.0.1:7890 or socks5h://127.0.0.1:1080)",
        )
        .to_owned());
    }
    if trimmed
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(tr(
            "代理地址不能包含空格或控制字符",
            "Proxy URL cannot contain whitespace or control characters",
        )
        .to_owned());
    }

    let Some((raw_scheme, rest)) = trimmed.split_once("://") else {
        return Err(tr(
            "代理地址须以 http://、https://、socks5:// 或 socks5h:// 开头",
            "Proxy URL must start with http://, https://, socks5://, or socks5h://",
        )
        .to_owned());
    };
    let scheme = raw_scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "socks5" | "socks5h") {
        return Err(tr(
            "仅支持 http://、https://、socks5:// 或 socks5h:// 代理协议",
            "Only http://, https://, socks5://, and socks5h:// proxy schemes are supported",
        )
        .to_owned());
    }

    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.is_empty() || rest.contains(['/', '?', '#', '\\']) {
        return Err(tr(
            "代理地址格式无效，请使用 scheme://host:port 格式",
            "Invalid proxy URL format; expected scheme://host:port",
        )
        .to_owned());
    }

    let (userinfo, host_port) = match rest.rsplit_once('@') {
        Some((user, hp)) => {
            if user.is_empty() {
                return Err(tr(
                    "代理认证用户名不能为空",
                    "Proxy authentication username cannot be empty",
                )
                .to_owned());
            }
            (Some(user.to_owned()), hp)
        }
        None => (None, rest),
    };

    let (host, port_raw) = if let Some(after_bracket) = host_port.strip_prefix('[') {
        let Some((ipv6, suffix)) = after_bracket.split_once(']') else {
            return Err(tr(
                "IPv6 代理主机括号未闭合",
                "Unclosed bracket in IPv6 proxy host",
            )
            .to_owned());
        };
        let Some(port_str) = suffix.strip_prefix(':') else {
            return Err(tr(
                "请在代理主机后指定端口号（例如 :7890）",
                "Specify a port number after the proxy host (e.g. :7890)",
            )
            .to_owned());
        };
        (ipv6, port_str)
    } else {
        let Some((h, p)) = host_port.rsplit_once(':') else {
            return Err(tr(
                "请在代理主机后指定端口号（例如 :7890）",
                "Specify a port number after the proxy host (e.g. :7890)",
            )
            .to_owned());
        };
        if h.contains(':') {
            return Err(tr(
                "IPv6 地址请使用方括号包裹，例如 http://[::1]:7890",
                "Wrap IPv6 hosts in brackets, e.g. http://[::1]:7890",
            )
            .to_owned());
        }
        (h, p)
    };

    if host.is_empty() || host.contains(['@', '[', ']']) {
        return Err(tr("代理主机名无效", "Invalid proxy hostname").to_owned());
    }
    let port = port_raw
        .parse::<u16>()
        .ok()
        .filter(|&p| p > 0)
        .ok_or_else(|| {
            tr(
                "代理端口号无效（需为 1–65535 之间的整数）",
                "Invalid proxy port (expected an integer between 1 and 65535)",
            )
            .to_owned()
        })?;

    Ok(ParsedProxyUrl {
        scheme,
        userinfo,
        host: host.to_owned(),
        port,
    })
}

/// 校验并规范化代理服务器 URL（支持 `http` / `https` / `socks5` / `socks5h`）。
pub fn validate_proxy_url(raw: &str) -> Result<String, String> {
    parse_proxy_parts(raw).map(|parts| parts.formatted())
}

/// 校验并规范化 `no_proxy` 列表，按逗号分隔清洗空白与空项。
pub fn validate_no_proxy(raw: &str) -> Result<String, String> {
    if raw.bytes().any(|b| b.is_ascii_control()) {
        return Err(tr(
            "绕过代理列表中不能包含换行或控制字符",
            "Bypass list cannot contain line breaks or control characters",
        )
        .to_owned());
    }
    let items: Vec<&str> = raw
        .split([',', ';', ' ', '\t'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    Ok(items.join(","))
}

/// 判断代理 URL 是否内嵌了认证凭据。
pub fn proxy_url_has_credentials(raw: &str) -> bool {
    parse_proxy_parts(raw)
        .map(|parts| parts.userinfo.is_some())
        .unwrap_or_else(|_| {
            raw.split_once("://")
                .map(|(_, rest)| rest.contains('@'))
                .unwrap_or(false)
        })
}

/// 脱敏代理 URL 中的认证密码（如 `http://user:secret@host:8080` -> `http://user:***@host:8080`）。
pub fn redact_proxy_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return trimmed.to_owned();
    };
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(auth_end);
    let Some((userinfo, host_port)) = authority.rsplit_once('@') else {
        return trimmed.to_owned();
    };
    let masked_user = match userinfo.split_once(':') {
        Some((user, _)) if !user.is_empty() => format!("{user}:***"),
        _ => "***".to_owned(),
    };
    format!("{scheme}://{masked_user}@{host_port}{tail}")
}

/// 脱敏文本中可能出现的敏感代理 URL 与普通内嵌凭据 URL。
pub(crate) fn redact_proxy_secrets(text: &str, active_proxy_url: Option<&str>) -> String {
    let mut out = crate::git::redact_urls_in_text(text);
    if let Some(proxy_url) = active_proxy_url {
        let safe = redact_proxy_url(proxy_url);
        if safe != proxy_url {
            out = out.replace(proxy_url, &safe);
        }
    }
    out
}

/// 判断目标主机名是否命中 `no_proxy` 规则列表。
pub fn no_proxy_matches_host(no_proxy: &str, target_host: &str) -> bool {
    let host = strip_ipv6_brackets(target_host.trim()).to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    for raw_pat in no_proxy.split([',', ';', ' ', '\t']) {
        let pat = strip_ipv6_brackets(raw_pat.trim()).to_ascii_lowercase();
        if pat.is_empty() {
            continue;
        }
        if pat == "*" || host == pat {
            return true;
        }
        if let Some(suffix) = pat.strip_prefix('*') {
            if let Some(bare) = suffix.strip_prefix('.') {
                if host.ends_with(suffix) || host == bare {
                    return true;
                }
            } else if host.ends_with(suffix) {
                return true;
            }
            continue;
        }
        if let Some(bare) = pat.strip_prefix('.') {
            if host.ends_with(&pat) || host == bare {
                return true;
            }
            continue;
        }
        if host.ends_with(&format!(".{pat}")) {
            return true;
        }
    }
    false
}

fn strip_ipv6_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
}

const PROXY_ENV_KEYS: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

/// 向 `Command` 安全追加 `GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_*` / `GIT_CONFIG_VALUE_*` 配置项，
/// 绝不覆写调用前已经注入的条目，并同步登记 WSL2 `WSLENV` 转发。
pub(crate) fn append_git_config_entries(command: &mut Command, entries: &[(&OsStr, &OsStr)]) {
    if entries.is_empty() {
        return;
    }
    let existing_count = command
        .get_envs()
        .find_map(|(k, v)| (k == OsStr::new("GIT_CONFIG_COUNT")).then_some(v).flatten())
        .and_then(|v| v.to_str())
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0);

    let new_count = existing_count + entries.len();
    command.env("GIT_CONFIG_COUNT", new_count.to_string());
    let mut extra_vars = Vec::with_capacity(entries.len() * 2 + 1);
    extra_vars.push("GIT_CONFIG_COUNT".to_owned());

    for (offset, (key, value)) in entries.iter().enumerate() {
        let index = existing_count + offset;
        let key_var = format!("GIT_CONFIG_KEY_{index}");
        let val_var = format!("GIT_CONFIG_VALUE_{index}");
        command.env(&key_var, key);
        command.env(&val_var, value);
        extra_vars.push(key_var);
        extra_vars.push(val_var);
    }
    crate::wsl::append_wslenv(command, &extra_vars);
}

/// 将指定代理策略应用到 Git 命令（同时覆写 `http.proxy`、`git-lfs` 环境变量与 WSL2 转发）。
pub(crate) fn apply_proxy_policy_to_git_command(
    command: &mut Command,
    policy: &EffectiveProxyPolicy,
    remote: Option<&OsStr>,
) {
    let proxy_value = match policy {
        EffectiveProxyPolicy::SystemDefault => return,
        EffectiveProxyPolicy::Direct => OsStr::new(""),
        EffectiveProxyPolicy::Custom { url, .. } => OsStr::new(url),
    };
    if let Some(remote) = remote {
        // Git applies a named remote's proxy after URL-matched http.* options.
        let mut key = OsString::from("remote.");
        key.push(remote);
        key.push(".proxy");
        append_git_config_entries(
            command,
            &[(OsStr::new("http.proxy"), proxy_value), (&key, proxy_value)],
        );
    } else {
        append_git_config_entries(command, &[(OsStr::new("http.proxy"), proxy_value)]);
    }

    let is_wsl = crate::wsl::is_wsl_command(command);
    match policy {
        EffectiveProxyPolicy::SystemDefault => {}
        EffectiveProxyPolicy::Direct => {
            if is_wsl {
                crate::wsl::strip_wslenv_vars(
                    command,
                    &["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"],
                );
            }
            for key in PROXY_ENV_KEYS {
                command.env_remove(key);
            }
            command.env("NO_PROXY", "*").env("no_proxy", "*");
            if is_wsl {
                crate::wsl::append_wslenv(command, &["NO_PROXY".to_owned()]);
            }
        }
        EffectiveProxyPolicy::Custom { url, no_proxy } => {
            if is_wsl {
                crate::wsl::strip_wslenv_vars(
                    command,
                    &["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"],
                );
            }
            for key in PROXY_ENV_KEYS {
                command.env(key, url);
            }
            let mut wsl_vars = vec![
                "HTTP_PROXY".to_owned(),
                "HTTPS_PROXY".to_owned(),
                "ALL_PROXY".to_owned(),
            ];
            if let Some(bypass) = no_proxy.as_deref().filter(|s| !s.is_empty()) {
                command.env("NO_PROXY", bypass).env("no_proxy", bypass);
                wsl_vars.push("NO_PROXY".to_owned());
            } else {
                command.env_remove("NO_PROXY").env_remove("no_proxy");
            }
            if is_wsl {
                crate::wsl::append_wslenv(command, &wsl_vars);
            }
        }
    }
}

/// 按仓库或目标路径从内存路由查找生效代理并注入到 Git 命令。
pub(crate) fn apply_proxy_for_path(command: &mut Command, path: Option<&Path>) {
    let effective = effective_proxy_for(path);
    apply_proxy_policy_to_git_command(command, &effective.policy, None);
}

/// 对仓库本地 `.git/config` 代理配置与远端协议类型的只读诊断摘要。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RepoProxyInspection {
    /// 仓库自身 `.git/config` 显式配置的 `http.proxy`（已脱敏）。
    pub local_git_http_proxy: Option<String>,
    /// 首个 HTTP/HTTPS 远端（优先 `origin`）：`(remote_name, redacted_url)`。
    pub sample_http_remote: Option<(String, String)>,
    /// 仓库存在远端但全部为 SSH 协议（HTTP/SOCKS 代理对其不生效）。
    pub ssh_only_remotes: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RemoteProtocol {
    Http,
    Ssh,
    Other,
}

fn classify_remote_protocol(url: &str) -> RemoteProtocol {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return RemoteProtocol::Http;
    }
    if lower.starts_with("ssh://") {
        return RemoteProtocol::Ssh;
    }
    if !trimmed.contains("://")
        && let Some((left, right)) = trimmed.split_once(':')
        && !left.is_empty()
        && !left.contains(['/', '\\'])
        && !right.is_empty()
    {
        return RemoteProtocol::Ssh;
    }
    RemoteProtocol::Other
}

fn clean_probe_git_command(root: &Path) -> Command {
    let mut cmd = crate::git_env::command_for_path(Some(root));
    for variable in [
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        "GIT_DIR",
        "GIT_WORK_TREE",
    ] {
        cmd.env_remove(variable);
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS", "")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("LC_ALL", "C");
    cmd
}

/// 在后台线程中检查仓库 `.git/config` 本地 `http.proxy` 及远端协议构成（绝不修改仓库）。
pub fn inspect_repo_proxy(root: &Path) -> RepoProxyInspection {
    let mut info = RepoProxyInspection::default();
    let git_root = crate::platform::git_path_for(root, root);

    let mut cfg_cmd = clean_probe_git_command(root);
    cfg_cmd
        .stdin(Stdio::null())
        .args(["--no-pager", "-C"])
        .arg(&git_root)
        .args(["config", "--local", "--get", "http.proxy"]);
    if let Ok(output) = cfg_cmd.git_output()
        && output.status.success()
    {
        let raw = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if !raw.is_empty() {
            info.local_git_http_proxy = Some(redact_proxy_url(&raw));
        }
    }

    let mut rem_cmd = clean_probe_git_command(root);
    rem_cmd
        .stdin(Stdio::null())
        .args(["--no-pager", "-C"])
        .arg(&git_root)
        .args(["remote", "-v"]);
    if let Ok(output) = rem_cmd.git_output()
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        let mut first_http: Option<(String, String)> = None;
        let mut origin_http: Option<(String, String)> = None;
        let mut saw_ssh = false;
        let mut saw_http = false;

        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some((name, rest)) = trimmed.split_once(['\t', ' ']) else {
                continue;
            };
            let rest = rest.trim_start();
            let (url, kind) = rest
                .rsplit_once(' ')
                .map(|(u, k)| (u.trim(), k.trim()))
                .unwrap_or((rest, "(fetch)"));
            if kind != "(fetch)" {
                continue;
            }
            match classify_remote_protocol(url) {
                RemoteProtocol::Http => {
                    saw_http = true;
                    let entry = (name.to_owned(), redact_proxy_url(url));
                    if name == "origin" && origin_http.is_none() {
                        origin_http = Some(entry);
                    } else if first_http.is_none() {
                        first_http = Some(entry);
                    }
                }
                RemoteProtocol::Ssh => {
                    saw_ssh = true;
                }
                RemoteProtocol::Other => {}
            }
        }
        info.sample_http_remote = origin_http.or(first_http);
        info.ssh_only_remotes = !saw_http && saw_ssh;
    }

    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_uses_the_latest_completed_proxy_settings() {
        let store = ProxyRoutingStore::default();
        let stale = store.begin();
        let current = store.begin();
        assert!(!stale.apply(CompiledProxyRouting::default()));
        assert_eq!(
            store.snapshot().global_policy,
            EffectiveProxyPolicy::SystemDefault
        );
        assert!(store.network_snapshot(Duration::ZERO).is_err());

        let routing = CompiledProxyRouting {
            global_policy: EffectiveProxyPolicy::Direct,
            ..CompiledProxyRouting::default()
        };
        std::thread::scope(|scope| {
            let lookup = scope.spawn(|| store.network_snapshot(Duration::from_secs(1)).unwrap());
            assert!(current.apply(routing));
            assert_eq!(
                lookup.join().unwrap().global_policy,
                EffectiveProxyPolicy::Direct
            );
        });
    }

    #[test]
    fn validates_and_normalizes_supported_proxy_urls() {
        assert_eq!(
            validate_proxy_url("  HTTP://127.0.0.1:7890/  ").unwrap(),
            "http://127.0.0.1:7890"
        );
        assert_eq!(
            validate_proxy_url("SOCKS5H://[::1]:1080").unwrap(),
            "socks5h://[::1]:1080"
        );
        assert_eq!(
            validate_proxy_url("https://alice:p@ss@proxy.corp.local:8443").unwrap(),
            "https://alice:p@ss@proxy.corp.local:8443"
        );

        assert!(validate_proxy_url("").is_err());
        assert!(validate_proxy_url("127.0.0.1:7890").is_err());
        assert!(validate_proxy_url("ftp://127.0.0.1:21").is_err());
        assert!(validate_proxy_url("http://127.0.0.1").is_err());
        assert!(validate_proxy_url("http://127.0.0.1:0").is_err());
        assert!(validate_proxy_url("http://127.0.0.1:99999").is_err());
        assert!(validate_proxy_url("http://127.0.0.1:7890/extra").is_err());
        // 尾部换行会被 trim 清洗，中间换行则拒绝
        assert!(validate_proxy_url("http://127.0.0.1:7890\n").is_ok());
        assert!(validate_proxy_url("http://127.0.0.1:7890\nfoo").is_err());
    }

    #[test]
    fn redacts_proxy_credentials_and_validates_no_proxy() {
        assert_eq!(
            redact_proxy_url("http://alice:secret123@proxy.corp:8080"),
            "http://alice:***@proxy.corp:8080"
        );
        assert_eq!(
            redact_proxy_url("socks5://token@127.0.0.1:1080"),
            "socks5://***@127.0.0.1:1080"
        );
        assert_eq!(
            redact_proxy_url("http://127.0.0.1:7890"),
            "http://127.0.0.1:7890"
        );

        assert_eq!(
            validate_no_proxy(" localhost, 127.0.0.1 ; .corp.local ").unwrap(),
            "localhost,127.0.0.1,.corp.local"
        );
        assert!(validate_no_proxy("localhost\n127.0.0.1").is_err());

        let no_proxy = "localhost,127.0.0.1,.corp.local,git.internal,*.dev.net";
        assert!(no_proxy_matches_host(no_proxy, "localhost"));
        assert!(no_proxy_matches_host(no_proxy, "127.0.0.1"));
        assert!(no_proxy_matches_host(no_proxy, "code.corp.local"));
        assert!(no_proxy_matches_host(no_proxy, "corp.local"));
        assert!(no_proxy_matches_host(no_proxy, "sub.git.internal"));
        assert!(no_proxy_matches_host(no_proxy, "a.dev.net"));
        assert!(!no_proxy_matches_host(no_proxy, "github.com"));
        assert!(no_proxy_matches_host("*", "github.com"));
    }

    #[test]
    fn three_tier_priority_and_nested_inheritance_work_across_native_and_wsl() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let parent = root.join("work/corp");
        let child_override = parent.join("external-oss");
        let child_inherit = parent.join("internal-svc");
        let outside = root.join("personal/app");
        let sibling = root.join("work/corp2");
        fs::create_dir_all(&child_override).unwrap();
        fs::create_dir_all(&child_inherit).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&sibling).unwrap();

        let mut repo_proxies = BTreeMap::new();
        repo_proxies.insert(parent.to_string_lossy().into_owned(), RepoProxyRule::Direct);
        repo_proxies.insert(
            child_override.to_string_lossy().into_owned(),
            RepoProxyRule::Custom("socks5h://127.0.0.1:1080".to_owned()),
        );
        repo_proxies.insert(
            r"\\wsl.localhost\Ubuntu\home\alice\ws".to_owned(),
            RepoProxyRule::Custom("http://192.168.1.2:7890".to_owned()),
        );

        let routing = compile_settings(&ProxySettings {
            global_mode: GlobalProxyMode::Custom,
            global_url: "http://127.0.0.1:7890".to_owned(),
            global_no_proxy: "localhost,.corp.local".to_owned(),
            apply_to_updates: true,
            repo_proxies,
        });

        // 1. 最深子仓显式覆盖胜出，且不误继承全局 `no_proxy`
        let hit_child = effective_proxy_from(&routing, Some(&child_override));
        assert_eq!(
            hit_child.policy,
            EffectiveProxyPolicy::Custom {
                url: "socks5h://127.0.0.1:1080".to_owned(),
                no_proxy: None,
            }
        );
        assert!(matches!(
            hit_child.source,
            EffectiveProxySource::RepositoryExplicit { .. }
        ));

        // 2. 同父仓下的未显式覆盖子仓继承父仓 `Direct`
        let hit_inherit = effective_proxy_from(&routing, Some(&child_inherit));
        assert_eq!(hit_inherit.policy, EffectiveProxyPolicy::Direct);
        assert!(matches!(
            hit_inherit.source,
            EffectiveProxySource::RepositoryInherited { .. }
        ));

        // 3. 名前缀相似兄弟目录不误命中父仓，而是跟随全局代理（含 no_proxy）
        let hit_sibling = effective_proxy_from(&routing, Some(&sibling));
        assert_eq!(
            hit_sibling.policy,
            EffectiveProxyPolicy::Custom {
                url: "http://127.0.0.1:7890".to_owned(),
                no_proxy: Some("localhost,.corp.local".to_owned()),
            }
        );
        assert_eq!(hit_sibling.source, EffectiveProxySource::Global);

        // 4. WSL 不同 UNC 变体命中同一条代理规则
        let wsl_hit = effective_proxy_from(
            &routing,
            Some(Path::new(r"\\?\UNC\wsl$\Ubuntu\home\alice\ws\pkg")),
        );
        assert_eq!(
            wsl_hit.policy,
            EffectiveProxyPolicy::Custom {
                url: "http://192.168.1.2:7890".to_owned(),
                no_proxy: None,
            }
        );
        assert!(matches!(
            wsl_hit.source,
            EffectiveProxySource::RepositoryInherited { .. }
        ));
    }

    #[test]
    fn append_git_config_entries_and_proxy_policy_preserve_all_entries() {
        let mut cmd = Command::new("git");
        apply_proxy_policy_to_git_command(
            &mut cmd,
            &EffectiveProxyPolicy::Custom {
                url: "http://user:pass@127.0.0.1:7890".to_owned(),
                no_proxy: Some("localhost,.local".to_owned()),
            },
            Some(OsStr::new("origin")),
        );
        append_git_config_entries(
            &mut cmd,
            &[(OsStr::new("remote.origin.mirror"), OsStr::new("false"))],
        );

        let envs: Vec<(String, Option<String>)> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|val| val.to_string_lossy().into_owned()),
                )
            })
            .collect();

        let find_env = |name: &str| {
            envs.iter()
                .find(|(k, _)| k == name)
                .and_then(|(_, v)| v.as_deref())
                .map(str::to_owned)
        };
        assert_eq!(find_env("GIT_CONFIG_COUNT").as_deref(), Some("3"));
        assert_eq!(find_env("GIT_CONFIG_KEY_0").as_deref(), Some("http.proxy"));
        assert_eq!(
            find_env("GIT_CONFIG_VALUE_0").as_deref(),
            Some("http://user:pass@127.0.0.1:7890")
        );
        assert_eq!(
            find_env("GIT_CONFIG_KEY_1").as_deref(),
            Some("remote.origin.proxy")
        );
        assert_eq!(
            find_env("GIT_CONFIG_VALUE_1").as_deref(),
            Some("http://user:pass@127.0.0.1:7890")
        );
        assert_eq!(
            find_env("GIT_CONFIG_KEY_2").as_deref(),
            Some("remote.origin.mirror")
        );
        assert_eq!(find_env("GIT_CONFIG_VALUE_2").as_deref(), Some("false"));
        assert_eq!(
            find_env("HTTPS_PROXY").as_deref(),
            Some("http://user:pass@127.0.0.1:7890")
        );
        assert_eq!(find_env("NO_PROXY").as_deref(), Some("localhost,.local"));

        // 测试 Direct 清理环境变量与设置 NO_PROXY=*
        let mut direct_cmd = crate::wsl::wsl_git_command("Ubuntu", None);
        crate::wsl::append_wslenv(
            &mut direct_cmd,
            &["HTTP_PROXY".into(), "https_proxy".into()],
        );
        apply_proxy_policy_to_git_command(&mut direct_cmd, &EffectiveProxyPolicy::Direct, None);

        let direct_envs: Vec<(String, Option<String>)> = direct_cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|val| val.to_string_lossy().into_owned()),
                )
            })
            .collect();
        let find_direct = |name: &str| direct_envs.iter().find(|(k, _)| k == name);
        assert_eq!(
            find_direct("GIT_CONFIG_VALUE_0").and_then(|(_, v)| v.as_deref()),
            Some("")
        );
        assert_eq!(
            find_direct("HTTP_PROXY").and_then(|(_, v)| v.as_deref()),
            None
        );
        assert_eq!(
            find_direct("NO_PROXY").and_then(|(_, v)| v.as_deref()),
            Some("*")
        );
        let wslenv = find_direct("WSLENV")
            .and_then(|(_, v)| v.as_deref())
            .unwrap();
        assert!(!wslenv.to_ascii_uppercase().contains("HTTP_PROXY"));
        assert!(!wslenv.to_ascii_uppercase().contains("HTTPS_PROXY"));
        assert!(wslenv.split(':').any(|item| item == "NO_PROXY/u"));
        assert!(wslenv.split(':').any(|item| item == "GIT_CONFIG_KEY_0/u"));
    }

    #[test]
    fn classify_remote_protocol_distinguishes_http_and_ssh() {
        assert_eq!(
            classify_remote_protocol("https://github.com/chobitsX/githalo.git"),
            RemoteProtocol::Http
        );
        assert_eq!(
            classify_remote_protocol("http://git.internal/team/app.git"),
            RemoteProtocol::Http
        );
        assert_eq!(
            classify_remote_protocol("git@github.com:chobitsX/githalo.git"),
            RemoteProtocol::Ssh
        );
        assert_eq!(
            classify_remote_protocol("ssh://git@gitlab.corp:2222/a/b.git"),
            RemoteProtocol::Ssh
        );
        assert_eq!(
            classify_remote_protocol("/tmp/local-bare.git"),
            RemoteProtocol::Other
        );
    }
}
