//! Serialized on the existing registry worker, after the preference writer
//! barrier. Never copy an open WAL database as a standalone file.
use super::*;
use crate::i18n::{AppPreferences, AutoFetchInterval};
use rusqlite::backup::{Backup, StepResult};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Waiting,
    Copying,
    Verifying,
    Switching,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct Transfer(Arc<AtomicU8>);

impl Default for Transfer {
    fn default() -> Self {
        Self(Arc::new(AtomicU8::new(Stage::Waiting as u8)))
    }
}

impl Transfer {
    pub fn stage(&self) -> Stage {
        match self.0.load(Ordering::Acquire) {
            0 => Stage::Waiting,
            1 => Stage::Copying,
            2 => Stage::Verifying,
            3 => Stage::Switching,
            _ => Stage::Cancelled,
        }
    }
    pub fn cancel(&self) -> bool {
        self.advance(Stage::Cancelled).is_ok()
    }
    fn check(&self) -> Result<()> {
        if self.stage() == Stage::Cancelled {
            Err(Problem::Cancelled)
        } else {
            Ok(())
        }
    }
    // Cancel and commit compete for a single transition. Past the publication
    // boundary "Cancel" must never mean "the copy may already be active".
    fn advance(&self, next: Stage) -> Result<()> {
        self.0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |s| {
                (s < Stage::Switching as u8).then_some(next as u8)
            })
            .map(|_| ())
            .map_err(|_| Problem::Cancelled)
    }
}

fn verify(db: &Connection) -> Result<()> {
    let ok: String = db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if ok != "ok" || db.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(Problem::Corrupt);
    }
    Ok(())
}

fn snapshot(from: &Connection, to: &Path, tx: &Transfer) -> Result<()> {
    let expected = catalog(from)?;
    let mut dest = Connection::open(to)?;
    {
        let backup = Backup::new(from, &mut dest)?;
        let mut retries = 0;
        loop {
            tx.check()?;
            match backup.step(128)? {
                StepResult::More => {}
                StepResult::Done => break,
                StepResult::Busy | StepResult::Locked if retries < 8 => {
                    retries += 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => return Err(Problem::Busy),
            }
        }
    }
    dest.pragma_update(None, "journal_mode", "DELETE")?;
    if catalog(&dest)? != expected {
        return Err(Problem::Corrupt);
    }
    verify(&dest)?;
    dest.close().map_err(|(_, err)| err)?;
    File::options().write(true).open(to)?.sync_all()?;
    Ok(())
}

fn portable_preferences(old: AppPreferences) -> AppPreferences {
    let mut history_display = old.history_display;
    history_display.online_avatars = false;
    // Explicit allowlist. Newly introduced credentials, programs or URLs
    // must never become portable by accident.
    AppPreferences {
        language: old.language,
        theme: old.theme,
        ui_scale: old.ui_scale,
        code_font_size: old.code_font_size,
        code_font_family: old.code_font_family,
        code_line_height: old.code_line_height,
        code_tab_size: old.code_tab_size,
        editor_soft_wrap: old.editor_soft_wrap,
        editor_show_line_numbers: old.editor_show_line_numbers,
        editor_show_git_markers: old.editor_show_git_markers,
        editor_show_inline_blame: old.editor_show_inline_blame,
        diff_ignore_whitespace: old.diff_ignore_whitespace,
        diff_show_whitespace: old.diff_show_whitespace,
        commit_time_format: old.commit_time_format,
        history_display,
        history_first_parent: old.history_first_parent,
        show_commit_details: old.show_commit_details,
        commit_refs_expanded: old.commit_refs_expanded,
        commit_details_position: old.commit_details_position,
        commit_diff_in_history: old.commit_diff_in_history,
        commit_details_bottom_height: old.commit_details_bottom_height,
        commit_details_right_split: old.commit_details_right_split,
        commit_details_width: old.commit_details_width,
        commit_preview_width: old.commit_preview_width,
        diff_layout: old.diff_layout,
        show_branches_panel: old.show_branches_panel,
        show_branches_drawer: old.show_branches_drawer,
        branches_group_by_dir: old.branches_group_by_dir,
        branches_show_tags: old.branches_show_tags,
        branches_only_favorites: old.branches_only_favorites,
        branches_click_mode: old.branches_click_mode,
        favorite_branches: old.favorite_branches,
        repo_favorites: old.repo_favorites,
        project_files_width: old.project_files_width,
        commit_files_width: old.commit_files_width,
        commit_group_by_dir: old.commit_group_by_dir,
        commit_staging_view: old.commit_staging_view,
        commit_review_before: old.commit_review_before,
        commit_show_conventional: old.commit_show_conventional,
        show_changes_to_parents: old.show_changes_to_parents,
        markdown_view_mode: old.markdown_view_mode,
        markdown_show_toc: old.markdown_show_toc,
        open_tabs: old.open_tabs,
        active_tab: old.active_tab,
        recent_repos: old.recent_repos,
        preview_tab: old.preview_tab,
        window_placement: old.window_placement,
        remember_sidebar_width: old.remember_sidebar_width,
        show_repository_notes: old.show_repository_notes,
        sidebar_width: old.sidebar_width,
        branch_pane_width: old.branch_pane_width,
        branch_pane_height: old.branch_pane_height,
        reduce_motion: old.reduce_motion,
        sidebar_group_order: old.sidebar_group_order,
        prioritize_changed_children: old.prioritize_changed_children,
        group_repo_order: old.group_repo_order,
        nested_repo_order: old.nested_repo_order,
        nested_order_holds: old.nested_order_holds,
        auto_fetch_interval: AutoFetchInterval::Off,
        auto_fetch_on_focus: false,
        auto_fetch_background: false,
        auto_check_updates: false,
        automatic_avatar_default: false,
        ..Default::default()
    }
}

fn copy_settings(src: &Path, dst: &Path, tx: &Transfer) -> Result<()> {
    let src_prefs = src.join(PREFS);
    if !present(&src_prefs)? || fs::metadata(&src_prefs)?.len() > 16 * 1024 * 1024 {
        return Err(Problem::Read);
    }
    fs::read_to_string(&src_prefs).map_err(|_| Problem::Read)?;
    let prefs = portable_preferences(AppPreferences::load(&src_prefs));
    let to = dst.join(PREFS);
    prefs.save(&to).map_err(|_| Problem::Write)?;
    File::options().write(true).open(&to)?.sync_all()?;
    let saved = AppPreferences::load(&to);
    if saved.open_tabs != prefs.open_tabs
        || saved.auto_fetch_interval != AutoFetchInterval::Off
        || saved.history_display.online_avatars
    {
        return Err(Problem::Corrupt);
    }
    let avatars = src.join("avatars");
    let local = avatars.join("local");
    if present(&avatars)? && present(&local)? {
        let new = dst.join("avatars/local");
        fs::create_dir_all(&new)?;
        for item in fs::read_dir(local)? {
            tx.check()?;
            let item = item?;
            let filename = item.file_name();
            if !filename
                .to_str()
                .and_then(|s| s.strip_suffix(".png"))
                .is_some_and(|s| s.len() == 64 && s.as_bytes().iter().all(u8::is_ascii_hexdigit))
            {
                continue;
            }
            let m = fs::symlink_metadata(item.path())?;
            if redirected(&m) || !m.is_file() || m.len() > 16 * 1024 * 1024 {
                return Err(Problem::Read);
            }
            let mut output = File::create_new(new.join(filename))?;
            let len = io::copy(&mut File::open(item.path())?.take(m.len() + 1), &mut output)?;
            if len != m.len() {
                return Err(Problem::Changed);
            }
            output.sync_all()?;
        }
    }
    Ok(())
}

fn identify(root: &Path, renew: bool) -> Result<String> {
    let db = Connection::open_with_flags(root.join(DATABASE), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(Duration::from_millis(300))?;
    db.pragma_update(None, "trusted_schema", false)?;
    if !renew && let Some(id) = identity(&db)? {
        return Ok(id);
    }
    db.execute_batch("BEGIN IMMEDIATE;
        CREATE TABLE IF NOT EXISTS githalo_profile(singleton INTEGER PRIMARY KEY CHECK(singleton=1), identity TEXT NOT NULL);
        INSERT OR REPLACE INTO githalo_profile VALUES(1,lower(hex(randomblob(16))));
        COMMIT;")?;
    let id = identity(&db)?.ok_or(Problem::Invalid)?;
    db.close().map_err(|(_, e)| e)?;
    Ok(id)
}

fn publish_file(src: &Path, dst: &Path) -> Result<()> {
    tempfile::TempPath::try_from_path(src.to_path_buf())?
        .persist_noclobber(dst)
        .map_err(|e| Problem::from(e.error))
}

fn publish_copy(
    connection: &Connection,
    source: &Path,
    target: &Target,
    tx: &Transfer,
) -> Result<String> {
    let root = &target.root;
    tx.advance(Stage::Copying)?;
    let stage = tempfile::Builder::new()
        .prefix(".githalo-copy-")
        .tempdir_in(root)?;
    let tmp = stage.path();
    snapshot(connection, &tmp.join(DATABASE), tx)?;
    copy_settings(source, tmp, tx)?;
    tx.advance(Stage::Verifying)?;
    let id = identify(tmp, true)?;
    let check = summary(tmp)?;
    if check.identity.as_ref() != Some(&id) {
        return Err(Problem::Corrupt);
    }
    tx.advance(Stage::Switching)?;
    if present(&root.join(DATABASE))?
        || present(&root.join(PREFS))?
        || present(&root.join("avatars"))?
    {
        return Err(Problem::Changed);
    }
    if present(&tmp.join("avatars"))? {
        fs::rename(tmp.join("avatars"), root.join("avatars"))?;
    }
    publish_file(&tmp.join(PREFS), &root.join(PREFS))?;
    publish_file(&tmp.join(DATABASE), &root.join(DATABASE))?;
    Ok(id)
}

fn accept_existing(target: &Target, tx: &Transfer) -> Result<String> {
    let root = &target.root;
    let reviewed = target.existing.as_ref().ok_or(Problem::Invalid)?;
    tx.advance(Stage::Verifying)?;
    let db = read_db(root)?;
    verify(&db)?;
    if reviewed.version < crate::registry::SCHEMA_VERSION {
        let temp = tempfile::Builder::new()
            .prefix(".githalo-upgrade-")
            .tempdir_in(root)?;
        let backup = temp.path().join(DATABASE);
        snapshot(&db, &backup, tx)?;
        publish_file(
            &backup,
            &root.join(format!("workspace.v{}.backup.sqlite3", reviewed.version)),
        )?;
    }
    drop(db);
    if summary(root)? != *reviewed {
        return Err(Problem::Changed);
    }
    tx.advance(Stage::Switching)?;
    identify(root, false)
}

fn atomic_write(dir: &Path, name: &str, text: &str) -> Result<()> {
    let mut tmp = tempfile::Builder::new()
        .prefix(".githalo-binding-")
        .tempfile_in(dir)?;
    tmp.write_all(text.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(name)).map_err(|e| e.error)?;
    Ok(())
}

impl Paths {
    fn point_to(&self, target: &Target, identity: String) -> Result<()> {
        if read_db(&target.root).and_then(|db| super::identity(&db))? != Some(identity.clone()) {
            return Err(Problem::Changed);
        }
        let next = Binding {
            location: target.location.clone(),
            identity,
        }
        .encode()?;
        if let Ok(Some(old)) = self.read_binding() {
            atomic_write(&self.program, "GitHalo.data.previous.ini", &old.encode()?)?;
        }
        atomic_write(&self.program, POINTER, &next)
    }

    /// Recovery runs before workspace initialization. Never manufacture a
    /// catalog in a folder the user selected to find their original data.
    pub fn reconnect(&self, target: &Target) -> Result<()> {
        let _program = exclusive(&self.program.join(".githalo-switch"))?;
        if target.existing.is_none()
            || self.inspect(target.location.clone(), None, true)? != *target
        {
            return Err(Problem::Changed);
        }
        let _dest = exclusive(&target.root.join(USE_LOCK))?;
        let id = accept_existing(target, &Transfer::default())?;
        self.point_to(target, id)
    }
}

impl Session {
    pub(super) fn switch(
        &self,
        target: &Target,
        connection: &Connection,
        tx: &Transfer,
        launch: impl FnOnce() -> io::Result<()>,
    ) -> Result<()> {
        let profile = self.profile.as_ref().ok_or(Problem::Managed)?;
        let paths = &profile.paths;
        let _program = exclusive(&paths.program.join(".githalo-switch"))?;
        if paths.read_binding()? != profile.binding
            || profile.inspect(target.location.clone(), false)? != *target
        {
            return Err(Problem::Changed);
        }
        tx.check()?;
        let source = self.db.parent().ok_or(Problem::Unavailable)?;
        let mut lease = self.lease.lock().map_err(|_| Problem::Busy)?;
        // Replace this process's shared handle with an exclusive lease for
        // the transfer only. Another live instance must block the change.
        drop(lease.take());
        let result = (|| {
            let _source = exclusive(&source.join(USE_LOCK))?;
            if !present(&target.root)? {
                fs::create_dir(&target.root)?;
            }
            let _dest = exclusive(&target.root.join(USE_LOCK))?;
            let id = if target.existing.is_some() {
                accept_existing(target, tx)?
            } else {
                publish_copy(connection, source, target, tx)?
            };
            if paths.read_binding()? != profile.binding {
                return Err(Problem::Changed);
            }
            paths.point_to(target, id)?;
            drop(_dest);
            if launch().is_err() {
                match &profile.binding {
                    Some(old) => atomic_write(&paths.program, POINTER, &old.encode()?)?,
                    None => fs::remove_file(paths.program.join(POINTER))?,
                }
                return Err(Problem::Restart);
            }
            Ok(())
        })();
        *lease = shared(source).ok();
        result
    }
}

/// The caller supplies the registry connection on its serialized worker.
/// Only start a new process after the final location record is durable.
pub(crate) fn activate(target: &Target, connection: &Connection, tx: &Transfer) -> Result<()> {
    let exe = std::env::current_exe()?;
    SESSION
        .get()
        .ok_or(Problem::Managed)?
        .switch(target, connection, tx, || {
            std::process::Command::new(exe)
                .arg("--profile-switched")
                .spawn()
                .map(|_| ())
        })
}
