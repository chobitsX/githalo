//! Choices live only for the current dialog. Only rows returned by the
//! latest successful scan may contribute to an import.
use githalo::nested::{DiscoveredNestedRepo, ScanMode};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct RepoChoices {
    pub(super) repos: Vec<DiscoveredNestedRepo>,
    pub(super) visible: Vec<usize>,
    pub(super) selected: BTreeSet<PathBuf>,
    search_keys: Vec<String>,
    // Only completed scans own choices. While scanning, the UI can show
    // the last results but cannot import them. None means never visited,
    // distinct from a user explicitly clearing every checkbox.
    mode: Option<ScanMode>,
    other_selection: Option<BTreeSet<PathBuf>>,
    pub(super) hidden: usize,
    pub(super) reviewing: bool,
}

impl RepoChoices {
    /// Folder refresh is opt-in, including when every proposal is an addition.
    /// Never build a throwaway selection set just to clear it in the first frame.
    pub(super) fn unchecked(repos: Vec<DiscoveredNestedRepo>) -> Self {
        Self {
            visible: (0..repos.len()).collect(),
            repos,
            ..Self::default()
        }
    }

    pub(super) fn quick(repos: Vec<DiscoveredNestedRepo>) -> Self {
        let mut list = Self::default();
        list.replace(repos, ScanMode::Quick, "");
        list
    }

    pub(super) fn replace(
        &mut self,
        repos: Vec<DiscoveredNestedRepo>,
        mode: ScanMode,
        query: &str,
    ) {
        let previous = match self.mode.replace(mode) {
            None => None,
            Some(last) if last == mode => Some(std::mem::take(&mut self.selected)),
            Some(_) => self
                .other_selection
                .replace(std::mem::take(&mut self.selected)),
        };
        // Never carry Quick's defaults into Deep. On a return visit or
        // refresh only restore paths still present in the new scan.
        if let Some(mut paths) = previous {
            self.selected = repos.iter().filter_map(|r| paths.take(&r.root)).collect();
        } else if mode == ScanMode::Quick {
            self.selected = repos.iter().map(|r| r.root.clone()).collect();
        }
        self.repos = repos;
        self.search_keys.clear();
        self.refilter(query);
    }

    pub(super) fn refilter(&mut self, text: &str) {
        self.reviewing = false;
        self.visible.clear();
        self.hidden = 0;
        let query = text.trim().to_lowercase();
        if query.is_empty() {
            self.visible.extend(0..self.repos.len());
            return;
        }
        if self.search_keys.is_empty() {
            self.search_keys = self
                .repos
                .iter()
                .map(|r| r.relative_path.to_lowercase())
                .collect();
        }
        // Toggling a visible row cannot change how many choices are hidden.
        // Recompute this count only when the filter or scan results change.
        for (i, key) in self.search_keys.iter().enumerate() {
            if key.contains(&query) {
                self.visible.push(i);
            } else if self.selected.contains(&self.repos[i].root) {
                self.hidden += 1;
            }
        }
    }

    pub(super) fn review(&mut self) {
        self.reviewing = true;
        self.hidden = 0;
        // Keep the same rows while reviewing, so an accidental uncheck can
        // be undone in place and the remaining items never jump.
        self.visible.clear();
        self.visible.extend(
            self.repos
                .iter()
                .enumerate()
                .filter_map(|(i, r)| self.selected.contains(&r.root).then_some(i)),
        );
    }

    pub(super) fn toggle_matches(&mut self, select: bool) {
        for &i in &self.visible {
            let path = &self.repos[i].root;
            if select {
                self.selected.insert(path.clone());
            } else {
                self.selected.remove(path);
            }
        }
    }

    pub(super) fn import_paths(&self) -> Option<Vec<PathBuf>> {
        if self.hidden > 0 || self.selected.is_empty() {
            return None;
        }
        Some(
            self.repos
                .iter()
                .filter(|r| self.selected.contains(&r.root))
                .map(|r| r.root.clone())
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repos(names: &[&str]) -> Vec<DiscoveredNestedRepo> {
        names
            .iter()
            .map(|s| DiscoveredNestedRepo {
                root: PathBuf::from(s),
                name: s.rsplit('/').next().unwrap().into(),
                relative_path: s.to_string(),
            })
            .collect()
    }
    const QUICK: &[&str] = &[
        "modules/billing",
        "services/checkout-api",
        "services/web-console",
    ];
    const DEEP: &[&str] = &[
        "platform/frontend/sdk",
        "modules/billing",
        "services/checkout-api",
        "services/web-console",
    ];

    #[test]
    fn folder_review_has_visible_rows_without_implicit_consent() {
        let list = RepoChoices::unchecked(repos(&["task-a/web", "task-b/web"]));
        assert_eq!(list.visible, [0, 1]);
        assert!(list.selected.is_empty() && list.import_paths().is_none());
    }

    #[test]
    fn suggested_and_manual_quick_scans_select_all_but_deep_starts_empty() {
        let mut manual = RepoChoices::default();
        manual.replace(repos(QUICK), ScanMode::Quick, "");
        for mut list in [RepoChoices::quick(repos(QUICK)), manual] {
            assert_eq!(list.import_paths().unwrap().len(), QUICK.len());
            list.replace(repos(DEEP), ScanMode::Deep, "SDK");
            assert!(list.selected.is_empty());
            list.toggle_matches(true);
            assert_eq!(list.hidden, 0);
            assert_eq!(list.import_paths().unwrap(), [PathBuf::from(DEEP[0])]);
        }
    }

    #[test]
    fn a_filter_does_not_silently_authorize_quick_defaults_outside_the_results() {
        let mut list = RepoChoices::default();
        list.replace(repos(QUICK), ScanMode::Quick, "billing");
        assert_eq!(list.visible, [0]);
        assert_eq!(list.hidden, 2);
        assert!(list.import_paths().is_none());
        list.review();
        assert_eq!(list.visible, [0, 1, 2]);
        assert_eq!(list.import_paths().unwrap().len(), 3);
    }

    #[test]
    fn switching_before_the_first_quick_reply_does_not_skip_the_defaults() {
        let mut list = RepoChoices::default();
        list.replace(repos(DEEP), ScanMode::Deep, "");
        assert!(list.selected.is_empty());
        list.replace(repos(QUICK), ScanMode::Quick, "");
        assert_eq!(list.selected.len(), QUICK.len());
        list.toggle_matches(false);
        list.replace(repos(DEEP), ScanMode::Deep, "");
        list.replace(repos(QUICK), ScanMode::Quick, "");
        assert!(list.selected.is_empty());
    }

    #[test]
    fn hidden_choices_require_review_even_with_no_matches_and_can_be_removed_in_place() {
        let mut list = RepoChoices::default();
        list.replace(repos(DEEP), ScanMode::Deep, "");
        list.refilter("services/");
        list.toggle_matches(true);
        list.refilter("nothing");
        assert!(list.visible.is_empty());
        assert_eq!(list.hidden, 2);
        assert!(list.import_paths().is_none());
        list.refilter("sdk");
        list.toggle_matches(true);
        assert_eq!(list.hidden, 2);
        assert!(list.import_paths().is_none());
        list.review();
        assert_eq!(list.visible, [0, 2, 3]);
        assert_eq!(list.import_paths().unwrap().len(), 3);
        list.selected.remove(&PathBuf::from(DEEP[2]));
        assert_eq!(list.visible, [0, 2, 3]);
        list.refilter("sdk");
        assert_eq!(list.hidden, 1);
        assert_eq!(list.visible, [0]);
        list.toggle_matches(false);
        assert_eq!(list.hidden, 1);
        assert!(list.import_paths().is_none());
        list.review();
        assert_eq!(list.import_paths().unwrap(), [PathBuf::from(DEEP[3])]);
    }

    #[test]
    fn each_mode_restores_its_own_choices_including_shared_paths() {
        let mut list = RepoChoices::quick(repos(QUICK));
        list.refilter("services");
        list.toggle_matches(false);
        list.replace(repos(DEEP), ScanMode::Deep, "sdk");
        list.toggle_matches(true);
        list.refilter("checkout-api");
        list.toggle_matches(true);
        list.replace(repos(QUICK), ScanMode::Quick, "");
        assert_eq!(list.import_paths().unwrap(), [PathBuf::from(QUICK[0])]);
        list.toggle_matches(false);
        list.replace(repos(DEEP), ScanMode::Deep, "");
        assert_eq!(
            list.import_paths().unwrap(),
            [PathBuf::from(DEEP[0]), PathBuf::from(DEEP[2])]
        );
        list.replace(repos(QUICK), ScanMode::Quick, "");
        assert!(list.import_paths().is_none());
    }

    #[test]
    fn refresh_and_return_never_check_new_or_stale_paths() {
        let mut list = RepoChoices::quick(repos(QUICK));
        list.replace(repos(&["new", QUICK[1]]), ScanMode::Quick, "");
        assert_eq!(list.import_paths().unwrap(), [PathBuf::from(QUICK[1])]);
        list.replace(repos(DEEP), ScanMode::Deep, "sdk");
        list.toggle_matches(true);
        list.replace(repos(QUICK), ScanMode::Quick, "");
        assert_eq!(list.import_paths().unwrap(), [PathBuf::from(QUICK[1])]);
        list.replace(repos(&["elsewhere/sdk"]), ScanMode::Deep, "");
        assert!(list.import_paths().is_none());
        list.replace(repos(DEEP), ScanMode::Deep, "");
        assert!(list.import_paths().is_none());
    }
}
