//! Optional public project lookup. Never send a local commit, branch, author,
//! credential or raw remote URL to a hosting provider. Fetch one bounded page
//! from the default branch, then match locally by normalized author address.
use super::{Author, Digest, Files, Sha256};
use crate::git::{read_command, read_process::read_bounded};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

const PAGE_LIMIT: usize = 1024 * 1024;
const REMOTE_LIMIT: usize = 2048;
const AUTHORS: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    GitHub,
    GitLab,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    service: Service,
    host: String,
    path: String,
    key: String,
}

impl Project {
    pub fn service(&self) -> Service {
        self.service
    }
    pub fn key(&self) -> &str {
        &self.key
    }
    pub fn is_public_host(&self) -> bool {
        matches!(self.host.as_str(), "github.com" | "gitlab.com")
    }
    pub fn label(&self) -> String {
        format!("{}/{}", self.host, self.path)
    }

    /// Call from a worker only. get-url resolves insteadOf and never fetches.
    pub fn detect(root: &Path, cancel: &AtomicBool) -> Option<Self> {
        let mut command = read_command(root);
        command.args(["remote", "get-url", "origin"]);
        let start = Instant::now();
        let bytes = read_bounded(command, None, REMOTE_LIMIT, &|| {
            !cancel.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(3)
        })?;
        let url = std::str::from_utf8(&bytes)
            .ok()?
            .trim_end_matches(['\n', '\r']);
        Self::parse(url)
    }

    fn parse(remote: &str) -> Option<Self> {
        // Parse only unambiguous clone URLs. Reject URL credentials, aliases,
        // path escapes and dot segments before any URL normalization.
        if remote.len() > REMOTE_LIMIT || !remote.is_ascii() {
            return None;
        }
        let (host, path) = if let Some(s) = remote.strip_prefix("https://") {
            let (host, path) = s.split_once('/')?;
            (host.strip_suffix(":443").unwrap_or(host), path)
        } else if let Some(s) = remote.strip_prefix("ssh://") {
            let (host, path) = s.strip_prefix("git@").unwrap_or(s).split_once('/')?;
            let host = match host.split_once(':') {
                Some((h, p)) if p.parse::<u16>().ok()? != 0 => h,
                Some(_) => return None,
                None => host,
            };
            (host, path)
        } else {
            remote.strip_prefix("git@")?.split_once(':')?
        };
        let host = host.to_ascii_lowercase();
        if host.len() > 253
            || !host.contains('.')
            || !host.split('.').all(|s| {
                !s.is_empty()
                    && s.len() <= 63
                    && !s.starts_with('-')
                    && !s.ends_with('-')
                    && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return None;
        }
        if url::Host::parse(&host).ok()? != url::Host::Domain(host.clone()) {
            return None;
        }
        let path = path.strip_suffix('/').unwrap_or(path);
        let path = path.strip_suffix(".git").unwrap_or(path);
        let count = path.split('/').count();
        if !(2..=20).contains(&count)
            || path.len() > 512
            || !path.split('/').all(|part| {
                !part.is_empty()
                    && !matches!(part, "." | ".." | "-")
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
        {
            return None;
        }
        let service = if host == "github.com" && count == 2 {
            Service::GitHub
        } else if host == "gitlab.com"
            || host.starts_with("gitlab.") && host.matches('.').count() >= 2
        {
            Service::GitLab
        } else {
            return None;
        };
        let key = format!("{:x}", Sha256::digest(format!("avatar-v1/{host}/{path}")));
        Some(Self {
            service,
            host,
            path: path.into(),
            key,
        })
    }

    fn endpoint(&self) -> String {
        match self.service {
            Service::GitHub => format!(
                "https://api.github.com/repos/{}/commits?per_page={AUTHORS}",
                self.path
            ),
            Service::GitLab => {
                let query = format!(
                    r#"{{project(fullPath:"{}"){{repository{{commits(ref:"HEAD",first:{AUTHORS}){{nodes{{authorEmail author{{username avatarUrl}}}}}}}}}}}}"#,
                    self.path
                );
                let encoded = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("query", &query)
                    .finish();
                format!("https://{}/api/graphql?{encoded}", self.host)
            }
        }
    }

    pub fn lookup(&self, cancel: &Arc<AtomicBool>) -> Option<Directory> {
        let bytes = crate::updater::fetch_avatar(&self.endpoint(), PAGE_LIMIT, cancel)?;
        if cancel.load(Ordering::Acquire) {
            return None;
        }
        self.decode(&bytes)
    }

    fn decode(&self, data: &[u8]) -> Option<Directory> {
        if data.len() > PAGE_LIMIT {
            return None;
        }
        let mut urls = HashMap::new();
        let mut accounts = std::collections::BTreeMap::new();
        let mut insert = |author: Author, login: String, url: String| {
            if login.is_empty() || login.len() > 128 || login.chars().any(|c| !c.is_ascii_graphic())
            {
                return;
            }
            if let std::collections::hash_map::Entry::Vacant(slot) = urls.entry(author.clone()) {
                accounts.entry(login).or_insert(author);
                slot.insert(url);
            }
        };
        match self.service {
            Service::GitHub => {
                let rows: Vec<GitHubCommit> = serde_json::from_slice(data).ok()?;
                for row in rows.into_iter().take(AUTHORS) {
                    if let Some(user) = row.author.filter(|u| u.id > 0)
                        && let Some(author) = row.commit.author.and_then(|a| Author::new(&a.email))
                    {
                        // Never follow arbitrary links from a response.
                        insert(
                            author,
                            user.login,
                            format!(
                                "https://avatars.githubusercontent.com/u/{}?s={}",
                                user.id,
                                super::EDGE
                            ),
                        );
                    }
                }
            }
            Service::GitLab => {
                let response: GitLabResponse = serde_json::from_slice(data).ok()?;
                for row in response
                    .data
                    .project
                    .repository
                    .commits
                    .nodes
                    .into_iter()
                    .take(AUTHORS)
                {
                    if let Some(author) = Author::new(&row.author_email)
                        && let Some(user) = row.author
                        && let Some(url) = user.avatar_url
                        && let Some(url) = self.upload(&url)
                    {
                        insert(author, user.username, url);
                    }
                }
            }
        }
        Some(Directory {
            key: self.key.clone(),
            service: self.service,
            urls,
            accounts: accounts.into_iter().collect(),
        })
    }

    fn upload(&self, url: &str) -> Option<String> {
        let origin = format!("https://{}", self.host);
        let path = url.strip_prefix(&origin).unwrap_or(url);
        // GitLab appends a numeric cache version to user uploads. Do not
        // forward response-supplied query strings to the image endpoint.
        let path = match path.split_once('?') {
            None => path,
            Some((path, query)) => {
                let version = query.strip_prefix("v=")?;
                if version.is_empty()
                    || version.len() > 20
                    || !version.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                path
            }
        };
        let rest = path.strip_prefix("/uploads/-/system/user/avatar/")?;
        let (id, filename) = rest.split_once('/')?;
        if id.is_empty()
            || !id.bytes().all(|b| b.is_ascii_digit())
            || filename.len() > 255
            || filename.is_empty()
            || matches!(filename, "." | "..")
            || !filename
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return None;
        }
        Some(format!("{origin}{path}?width={}", super::EDGE))
    }
}

#[derive(Deserialize)]
struct GitHubCommit {
    commit: GitHubDetails,
    author: Option<GitHubUser>,
}
#[derive(Deserialize)]
struct GitHubDetails {
    author: Option<GitHubIdentity>,
}
#[derive(Deserialize)]
struct GitHubIdentity {
    email: String,
}
#[derive(Deserialize)]
struct GitHubUser {
    login: String,
    id: u64,
}
#[derive(Deserialize)]
struct GitLabResponse {
    data: GitLabData,
}
#[derive(Deserialize)]
struct GitLabData {
    project: GitLabProject,
}
#[derive(Deserialize)]
struct GitLabProject {
    repository: GitLabRepository,
}
#[derive(Deserialize)]
struct GitLabRepository {
    commits: GitLabCommits,
}
#[derive(Deserialize)]
struct GitLabCommits {
    nodes: Vec<GitLabCommit>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GitLabCommit {
    author_email: String,
    author: Option<GitLabUser>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GitLabUser {
    username: String,
    avatar_url: Option<String>,
}

/// Keep the account map in memory only. Each thumbnail is scoped to the
/// approved project and account, separately from email-based downloads.
pub struct Directory {
    key: String,
    service: Service,
    urls: HashMap<Author, String>,
    accounts: Vec<(String, Author)>,
}

impl Directory {
    pub fn accounts(&self) -> &[(String, Author)] {
        &self.accounts
    }

    pub fn service(&self) -> Service {
        self.service
    }
    pub fn contains(&self, author: &Author) -> bool {
        self.urls.contains_key(author)
    }
    pub fn is_empty(&self) -> bool {
        self.urls.is_empty()
    }
    /// One image request per address. If the project knows the account,
    /// use it exclusively. Never retry a failed download on another host.
    pub fn files_for(&self, author: &Author, allow_email: bool) -> Files {
        if allow_email && !self.contains(author) {
            return author.files();
        }
        self.files(author)
    }
    pub fn files(&self, author: &Author) -> Files {
        let mut files = author.files();
        files.url = self.urls.get(author).cloned();
        let url = files.url.as_deref().unwrap_or_default();
        let digest = Sha256::digest(format!("{}\n{}\n{}", self.key, author.0, url));
        files.cache.set_file_name(format!("{digest:x}.png"));
        files
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_binds_to_the_project_across_clone_transports() {
        let p = Project::parse("https://github.com/org/project.git/").unwrap();
        assert_eq!(p, Project::parse("git@GitHub.com:org/project").unwrap());
        assert_eq!(
            p,
            Project::parse("ssh://git@github.com:22/org/project.git").unwrap()
        );
        assert_ne!(
            p.key(),
            Project::parse("git@github.com:org/other.git")
                .unwrap()
                .key()
        );
        assert_eq!(
            p.endpoint(),
            "https://api.github.com/repos/org/project/commits?per_page=100"
        );
        let p = Project::parse("ssh://git@gitlab.example.org:2222/group/sub/project.git").unwrap();
        assert_eq!(p.label(), "gitlab.example.org/group/sub/project");
        let url = url::Url::parse(&p.endpoint()).unwrap();
        assert_eq!(url.host_str(), Some("gitlab.example.org"));
        assert_eq!(url.path(), "/api/graphql");
        assert_eq!(
            url.query_pairs().next().unwrap().1,
            r#"{project(fullPath:"group/sub/project"){repository{commits(ref:"HEAD",first:100){nodes{authorEmail author{username avatarUrl}}}}}}"#
        );
    }

    #[test]
    fn ambiguous_or_credential_bearing_origins_stay_offline() {
        for bad in [
            "file:///a/b",
            "git@github.com.evil.example:org/project",
            "https://github.com/token@private/repo",
            "https://token@github.com/owner/repo",
            "https://github.com:4444/org/repo",
            "http://github.com/org/app",
            "https://gitlab.com/org/repo?token=x",
            "https://gitlab.com/../api/graphql",
            "https://gitlab.org.0/group/project",
            "git@gitlab.com:g/a%2fb",
            "https://gitlab.com/group//project",
            "ssh://git@127.0.0.1/path/repo",
            "git@github.com:org/repo\nmore",
            "https://gitlab.com/org/foo\"){}",
        ] {
            assert!(Project::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn github_only_matches_linked_authors_never_committers_or_names() {
        let data=br#"[
          {"author":{"login":"linked","id":321,"avatar_url":"https://other.invalid/"},"commit":{"author":{"email":" A@example.org "}}},
          {"author":{"login":"linked","id":321},"commit":{"author":{"email":"other@example.org"}}},
          {"author":null,"committer":{"login":"linked","id":321},"commit":{"author":{"name":"linked","email":"b@example.org"}}}
        ]"#;
        let a = Author::new("a@example.org").unwrap();
        let b = Author::new("b@example.org").unwrap();
        let p = Project::parse("git@github.com:o/r.git").unwrap();
        let dir = p.decode(data).unwrap();
        assert_eq!(dir.accounts().len(), 1);
        assert!(dir.contains(&a));
        assert!(!dir.contains(&b));
        assert_eq!(
            dir.files(&a).url.unwrap(),
            "https://avatars.githubusercontent.com/u/321?s=128"
        );
        assert!(dir.files_for(&b, false).url.is_none());
        assert_eq!(dir.files_for(&b, true).url, b.files().url);
        assert_eq!(dir.files_for(&a, true).url, dir.files_for(&a, false).url);
        let email = a.files();
        assert_ne!(dir.files(&a).cache, email.cache);
        assert_eq!(dir.files(&a).local, email.local);
        let second = Project::parse("git@github.com:o/second.git")
            .unwrap()
            .decode(data)
            .unwrap();
        assert_ne!(dir.files(&a).cache, second.files(&a).cache);
    }

    #[test]
    fn gitlab_only_downloads_same_host_user_uploads() {
        let project = Project::parse("https://gitlab.com/g/sub/app.git").unwrap();
        let data=br#"{"data":{"project":{"repository":{"commits":{"nodes":[
          {"authorEmail":"a@example.org","author":{"username":"alice","avatarUrl":"/uploads/-/system/user/avatar/31/photo.png?v=1738096000"}},
          {"authorEmail":"b@example.org","author":{"username":"bob","avatarUrl":"https://other.invalid/uploads/-/system/user/avatar/32/photo.png"}},
          {"authorEmail":"c@example.org","author":null}
        ]}}}}}"#;
        let dir = project.decode(data).unwrap();
        assert_eq!(dir.accounts().len(), 1);
        let url = "https://gitlab.com/uploads/-/system/user/avatar/31/photo.png";
        let thumbnail = format!("{url}?width=128");
        assert_eq!(
            dir.files(&Author::new("a@example.org").unwrap())
                .url
                .as_deref(),
            Some(thumbnail.as_str())
        );
        assert_eq!(project.upload(url).as_deref(), Some(thumbnail.as_str()));
        for bad in [
            "//foo.bar/image.png",
            "/uploads/-/system/user/avatar/4/..",
            "/uploads/-/system/user/avatar/1/a?token=x",
            "/uploads/-/system/user/avatar/1/a?v=5&next=other",
            "/uploads/-/system/user/avatar/1/a?v=",
            "/uploads/-/system/user/avatar/1/x%2Fy",
            "https://gitlab.com.example.org/uploads/-/system/user/avatar/1/a.png",
        ] {
            assert!(project.upload(bad).is_none());
        }
        assert!(project.decode(br#"{"data":{"project":null}}"#).is_none());
    }

    #[test]
    fn bounded_page_and_cancelled_lookup_never_issue_followup_calls() {
        let p = Project::parse("git@github.com:o/r.git").unwrap();
        assert!(p.lookup(&Arc::new(AtomicBool::new(true))).is_none());
        assert!(p.decode(&vec![0; PAGE_LIMIT + 1]).is_none());
        assert!(p.decode(b"[]").unwrap().is_empty());
        let rows: Vec<_> = (0..120)
            .map(|i| {
                serde_json::json!({
                    "commit":{"author":{"email":format!("a{i}@example.org")}},
                    "author":{"login":format!("person{i}"),"id":i+1}
                })
            })
            .collect();
        let d = p.decode(&serde_json::to_vec(&rows).unwrap()).unwrap();
        assert_eq!(d.accounts().len(), AUTHORS);
        assert!(!d.contains(&Author::new("a100@example.org").unwrap()));
    }
}
