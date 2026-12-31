//! A read-only index snapshot and the exact disk version to edit.
//! Neither preparation nor saving updates the index.
use super::*;
use crate::project_files::{self, EditorFile, MAX_PREVIEW_BYTES, document::PreparedDocument};

pub struct WorkingEditSource {
    pub(crate) shown: std::sync::Arc<ChangeDiff>,
    pub(crate) file: EditorFile,
    pub(crate) index: PreparedDocument,
}

impl ChangeDiff {
    pub fn can_edit_worktree(&self) -> bool {
        self.side == DiffSide::Unstaged
            && self.text.info.old.is_editable()
            && self.text.info.new.is_editable()
            && !self.text.info.mixed
            && !self.text.info.invalid
            && !self.text.info.limited
            && matches!(
                self.file.kind,
                ChangeKind::Modified | ChangeKind::Added | ChangeKind::Untracked
            )
            && !self
                .file
                .path
                .as_os_str()
                .as_encoded_bytes()
                .ends_with(b"/")
            && !crate::image_diff::supported(&self.file.path)
            && !crate::spreadsheet::supported(&self.file.path)
    }

    pub(crate) fn verify_edit_target(&self) -> Result<(), String> {
        self.edit_repo()?.check_head(&self.head)
    }

    fn edit_repo(&self) -> Result<Repo<'_>, String> {
        let root = &self.worktree.root;
        let path = &self.file.path;
        if !self.can_edit_worktree() || !is_worktree_path(path) {
            return Err(tr!(WORKING_EDIT_UNSUPPORTED).into());
        }
        let resolved = project_files::resolve_existing(root, path)?;
        if resolved != root.join(path)
            || !fs::symlink_metadata(resolved).map_err(io_error)?.is_file()
        {
            return Err(tr!(WORKING_EDIT_UNSUPPORTED).into());
        }
        let repo = Repo::open(&self.worktree)?;
        repo.verify_identity(&self.identity)?;
        Ok(repo)
    }
}

fn check_text(text: &str) -> Result<(), String> {
    if text.len() > MAX_PREVIEW_BYTES
        || text
            .split('\n')
            .take(50_001)
            .enumerate()
            .any(|(i, s)| i >= 50_000 || s.len() > 8192)
    {
        return Err(tr!(WORKING_EDIT_LIMIT).into());
    }
    if text.contains('\0') || text.starts_with('\u{feff}') {
        return Err(tr!(WORKING_EDIT_UNSUPPORTED).into());
    }
    // The shared editor represents either CRLF or LF for the entire file.
    if text.contains('\r')
        && text.split_inclusive('\n').any(|line| {
            line.strip_suffix("\r\n")
                .map_or_else(|| line.contains(['\r', '\n']), |body| body.contains('\r'))
        })
    {
        return Err(tr!(WORKING_EDIT_UNSUPPORTED).into());
    }
    Ok(())
}

impl WorkingEditSource {
    pub fn texts(&self) -> (&str, &str) {
        (
            &self.index.text,
            &self
                .file
                .prepared
                .as_ref()
                .expect("verified text document")
                .text,
        )
    }
    /// Run only on a file worker. Reuse the staging checks for identity,
    /// HEAD and path, including a preview invalidated by external Git.
    pub fn prepare(shown: std::sync::Arc<ChangeDiff>) -> Result<Self, String> {
        let repo = shown.edit_repo()?;
        let root = &shown.worktree.root;
        let path = &shown.file.path;
        let snapshot = repo.changes_for_file(None, &shown.file)?;
        repo.confirm_diff(&shown.worktree, None, &snapshot, &shown)?;
        let bytes = if matches!(shown.file.kind, ChangeKind::Untracked | ChangeKind::Added) {
            Vec::new()
        } else {
            let spec = crate::history::git_path_spec_arg(":0", path)?;
            crate::history::read_blob_bounded(root, &spec, MAX_PREVIEW_BYTES + 1)?
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| tr!(WORKING_EDIT_UNSUPPORTED))?;
        check_text(text)?;
        let index = PreparedDocument::new(path, text);
        let file = project_files::read_for_editor(
            root,
            path,
            #[cfg(windows)]
            &[],
            None,
        )?;
        match &file.content {
            project_files::ProjectFileContent::Text {
                truncated: true, ..
            } => return Err(tr!(WORKING_EDIT_LIMIT).into()),
            project_files::ProjectFileContent::Text { content, .. }
                if file.version.is_some() && file.path == *path =>
            {
                check_text(content)?
            }
            _ => return Err(tr!(WORKING_EDIT_UNSUPPORTED).into()),
        }
        Ok(Self { shown, file, index })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_rejects_lossy_or_pathological_text() {
        for text in ["你好\n", "a\r\nb\r\n", "a\r\nb", ""] {
            assert!(check_text(text).is_ok());
        }
        for text in ["a\r\nb\n", "\n\r", "a\rb", "a\0b", "\u{feff}hi"] {
            assert!(check_text(text).is_err());
        }
        assert!(check_text(&"x".repeat(8193)).is_err());
        assert!(check_text(&"a\n".repeat(50_000)).is_err());
    }
}
