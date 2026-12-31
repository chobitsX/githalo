//! Keep the process-global locale in its own test binary so this test cannot
//! race with the rest of the suite, including tests that run Git workers.
use githalo::history_ops::{self, ResetMode};
use githalo::i18n::{GROUP_NAME, LanguagePreference, Locale, apply_preference, current_locale};
use githalo::merge_ops::MergeMode;
use githalo::registry::Registry;
use githalo::workspace::{GroupView, RepoRow, Workspace};
use githalo::worktree::{SyncStatus, WorktreeId, WorktreeTarget};
use githalo::{cherry_pick, diff_apply, git, rebase_ops, tr_format};

#[test]
fn switch_languages_for_commit_previews_groups_and_access_errors() {
    assert_eq!(current_locale(), Locale::EnUs);
    assert_eq!(GROUP_NAME.get(), "Group name");
    for unsupported in ["", "unknown", "qaa-ZZ", "C", "POSIX"] {
        assert_eq!(
            LanguagePreference::from_key(unsupported),
            LanguagePreference::EnUs
        );
    }
    assert_eq!(
        LanguagePreference::from_key("system"),
        LanguagePreference::System
    );
    assert_eq!(tr_format!(DiffCount, diff_count = 1), "1 difference");
    assert_eq!(tr_format!(DiffCount, diff_count = 0), "0 differences");
    assert_eq!(
        tr_format!(in Locale::ZhCn, DiffCount, diff_count = 2),
        "2 处差异"
    );
    let dir = tempfile::tempdir().unwrap();
    let mut registry = Registry::open(&dir.path().join("workspace.sqlite3")).unwrap();
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: dir.path().join("中文路径"),
        path_revision: 1,
    };
    let (mut workspace, _updates) = Workspace::new(dir.path().join("test.sqlite3"));
    for id in [None, Some(registry.create_group("未分组").unwrap())] {
        workspace.groups.push(GroupView {
            id,
            name: "未分组".into(),
            expanded: true,
            members: vec![target.id],
        });
    }
    workspace.repos.push(RepoRow::test_with_status(
        target.clone(),
        SyncStatus::DetachedHead {
            head_oid: "ab".repeat(20),
        },
    ));
    let diff = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n";
    let preview = format!("{diff}\n… Large diff. Showing only the first 512 KiB …");

    for language in [
        LanguagePreference::EnUs,
        LanguagePreference::ZhCn,
        LanguagePreference::EnUs,
    ] {
        apply_preference(language);
        let english = language == LanguagePreference::EnUs;
        workspace.message = Some("Old message".into());
        workspace.daily.error = Some("pre-commit: 代码检查".into());
        workspace.on_language_changed();
        assert!(workspace.message.is_none());
        assert_eq!(
            workspace.daily.error.as_deref(),
            Some("pre-commit: 代码检查")
        );
        assert_eq!(
            workspace.groups[0].name,
            if english { "Ungrouped" } else { "未分组" }
        );
        assert_eq!(workspace.groups[1].name, "未分组");
        assert_eq!(
            workspace.repos[0].issue.as_deref(),
            Some(if english {
                "Detached HEAD"
            } else {
                "分离 HEAD"
            })
        );
        let access = git::discover(&target.root).unwrap_err();
        assert!(
            access.starts_with(if english {
                "Unable to access "
            } else {
                "无法访问 "
            }),
            "{access}"
        );
        assert!(access.contains("中文路径"));
        assert_eq!(
            GROUP_NAME.get(),
            if english {
                "Group name"
            } else {
                "分组名称"
            }
        );
        assert!(std::ptr::eq(
            GROUP_NAME.get(),
            GROUP_NAME.in_locale(current_locale())
        ));
        assert_eq!(
            registry.create_group("  ").unwrap_err().to_string(),
            if english {
                "Enter a group name"
            } else {
                "请输入分组名称"
            }
        );
        for label in [
            ResetMode::Soft.label(),
            ResetMode::Mixed.label(),
            ResetMode::Hard.label(),
            ResetMode::Keep.label(),
            MergeMode::Default.label(),
            MergeMode::NoFastForward.label(),
            MergeMode::NoCommit.label(),
            MergeMode::Squash.label(),
            cherry_pick::preview(&target, "bad").unwrap_err().as_str(),
            history_ops::preview_reset(&target, "bad")
                .unwrap_err()
                .as_str(),
            history_ops::preview_revert(&target, "bad")
                .unwrap_err()
                .as_str(),
            rebase_ops::preview_interactive(&target, "bad")
                .unwrap_err()
                .as_str(),
        ] {
            assert_eq!(label.is_ascii(), english, "{label}");
        }
        assert!(!diff_apply::is_diff_applicable(&preview));
        assert!(
            diff_apply::apply_diff_block_to_bytes(b"new\n", preview.as_bytes(), 0, false).is_err()
        );
        let mut evaluations = 0;
        let message = tr_format!(
            OperationCreatedTag,
            commit = {
                evaluations += 1;
                "abcd"
            },
            name = "版本一"
        );
        assert_eq!(evaluations, 1);
        assert_eq!(
            message,
            if english {
                "Created tag 版本一 at abcd"
            } else {
                "已在 abcd 创建标签 版本一"
            }
        );
    }
}
