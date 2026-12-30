use super::runtime::ReadKey;
use crate::tr;
use crate::tr_format;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
};

use super::{Event, Workspace, daily::Effect};
use crate::{
    cherry_pick::{
        self, CherryPickAbortOutcome, CherryPickOptions, CherryPickOutcome, CherryPickPreview,
        CherryPickStatus,
    },
    worktree::WorktreeTarget,
};

#[derive(Clone, Debug)]
pub enum CherryPickAction {
    ReloadState,
    Prepare {
        target: WorktreeTarget,
        oid: String,
    },
    CancelPreview,
    Execute {
        preview_id: u64,
        options: CherryPickOptions,
    },
    ExecuteBatch {
        target: WorktreeTarget,
        oids_oldest_first: Vec<String>,
        append_source: bool,
    },
    MarkResolved {
        status: Arc<CherryPickStatus>,
        path: PathBuf,
    },
    Continue {
        status: Arc<CherryPickStatus>,
    },
    Abort {
        status: Arc<CherryPickStatus>,
    },
}

#[derive(Default)]
pub struct CherryPickState {
    pub status: Option<Arc<CherryPickStatus>>,
    pub loading: bool,
    pub state_failed: bool,
    pub preparing: bool,
    pub preview: Option<Arc<CherryPickPreview>>,
    pub preview_id: u64,
    pub error: Option<String>,
    state_request: u64,
    preview_request: u64,
}

pub(super) enum CherryPickEvent {
    State(u64, Result<Option<CherryPickStatus>, String>),
    Preview(u64, Result<CherryPickPreview, String>),
}

fn event(e: CherryPickEvent) -> Event {
    Event::CherryPick(Box::new(e))
}

impl Workspace {
    pub(super) fn load_cherry_pick_state(&mut self) {
        let Some(target) = self
            .current_target()
            .filter(|target| !self.writing(target.id))
        else {
            return;
        };
        let request = self.next_id();
        self.cherry_pick.state_request = request;
        self.latest_cherry_pick_state_request
            .store(request, Ordering::Relaxed);
        self.cherry_pick.loading = true;
        let latest = self.latest_cherry_pick_state_request.clone();
        self.runtime.prefetch.read_latest(
            ReadKey::CherryPick,
            latest,
            request,
            move |error| event(CherryPickEvent::State(request, Err(error))),
            move || {
                event(CherryPickEvent::State(
                    request,
                    cherry_pick::read_state(&target),
                ))
            },
        );
    }

    pub(super) fn cancel_cherry_pick_preview(&mut self) {
        self.cherry_pick.preview_request = self.next_id();
        self.cherry_pick.preparing = false;
        self.cherry_pick.preview = None;
        self.cherry_pick.preview_id = 0;
    }

    fn current_cherry_pick_status(&self, status: &Arc<CherryPickStatus>) -> bool {
        self.current_target().as_ref() == Some(status.worktree())
            && self
                .cherry_pick
                .status
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, status))
    }

    pub(super) fn dispatch_cherry_pick(&mut self, action: CherryPickAction) {
        match action {
            CherryPickAction::ReloadState => self.load_cherry_pick_state(),
            CherryPickAction::CancelPreview => self.cancel_cherry_pick_preview(),
            CherryPickAction::Prepare { target, oid } => {
                if self.current_target().as_ref() != Some(&target) {
                    self.daily_error(tr!(WORKSPACE_CHERRY_PICK_TARGET_CHANGED));
                    return;
                }
                if self.writing(target.id) {
                    self.daily_error(tr!(COMMON_GIT_OPERATION_STILL_RUNNING_WORKTREE));
                    return;
                }
                self.cancel_cherry_pick_preview();
                self.cherry_pick.preparing = true;
                self.cherry_pick.error = None;
                let request = self.cherry_pick.preview_request;
                self.runtime.detail.read_guarded(
                    super::runtime::LOCAL_LIMIT,
                    move |err| event(CherryPickEvent::Preview(request, Err(err))),
                    move || {
                        event(CherryPickEvent::Preview(
                            request,
                            cherry_pick::preview(&target, &oid),
                        ))
                    },
                );
            }
            CherryPickAction::Execute {
                preview_id,
                options,
            } => {
                let Some(preview) = self
                    .cherry_pick
                    .preview
                    .as_ref()
                    .filter(|_| self.cherry_pick.preview_id == preview_id)
                    .cloned()
                else {
                    self.daily_error(tr!(
                        WORKSPACE_CHERRY_PICK_PREVIEW_EXPIRED_SELECT_COMMIT_AGAIN
                    ));
                    return;
                };
                if self.current_target().as_ref() != Some(preview.worktree()) {
                    self.daily_error(tr!(
                        WORKSPACE_CHERRY_PICK_WORKTREE_CHANGED_REVIEW_CHERRY_PICK_TARGET_AGAIN
                    ));
                    return;
                }
                let target = preview.worktree().clone();
                self.cancel_cherry_pick_preview();
                self.write(target, move || {
                    let message = match cherry_pick::execute(&preview, &options)? {
                        CherryPickOutcome::Applied { new_head_oid } => {
                            tr_format!(
                                WorkspaceCherryPickCherryPicked,
                                commit = short_oid(&preview.commit().oid),
                                commit_other = short_oid(&new_head_oid)
                            )
                        }
                        CherryPickOutcome::Stopped { status, .. } => {
                            if !status.conflicts().is_empty() {
                                let names: Vec<_> = status
                                    .conflicts()
                                    .iter()
                                    .map(|p| p.display().to_string())
                                    .collect();
                                tr_format!(
                                    WorkspaceCherryPickConflicts,
                                    count = names.len(),
                                    files = names.join(tr!(LIST_SEPARATOR))
                                )
                            } else if status.is_empty_commit() {
                                tr_format!(
                                    WorkspaceCherryPickCherryPickingProducedNoChangesEmptyCommit,
                                    commit = short_oid(status.cherry_pick_head())
                                )
                            } else {
                                tr_format!(
                                    WorkspaceCherryPickPausedCheckStatusContinueOrAbort,
                                    commit = short_oid(status.cherry_pick_head())
                                )
                            }
                        }
                    };
                    Ok(Effect::Changed(message))
                });
            }
            CherryPickAction::ExecuteBatch {
                target,
                oids_oldest_first,
                append_source,
            } => {
                if self.current_target().as_ref() != Some(&target) {
                    self.daily_error(tr!(
                        WORKSPACE_CHERRY_PICK_WORKTREE_CHANGED_REVIEW_CHERRY_PICK_TARGET_AGAIN
                    ));
                    return;
                }
                if self.writing(target.id) {
                    self.daily_error(tr!(COMMON_GIT_OPERATION_STILL_RUNNING_WORKTREE));
                    return;
                }
                self.cancel_cherry_pick_preview();
                let count = oids_oldest_first.len();
                let target_clone = target.clone();
                self.write(target, move || {
                    let message = match cherry_pick::execute_batch(
                        &target_clone,
                        &oids_oldest_first,
                        append_source,
                    )? {
                        CherryPickOutcome::Applied { new_head_oid } => tr_format!(
                            WorkspaceCherryPickCherryPickedCommitsHeadNow,
                            count,
                            commit = short_oid(&new_head_oid)
                        ),
                        CherryPickOutcome::Stopped { status, .. } => {
                            if !status.conflicts().is_empty() {
                                let names: Vec<_> = status
                                    .conflicts()
                                    .iter()
                                    .map(|p| p.display().to_string())
                                    .collect();
                                tr_format!(
                                    WorkspaceCherryPickStopped,
                                    commit = short_oid(status.cherry_pick_head()),
                                    count = names.len(),
                                    files = names.join(tr!(LIST_SEPARATOR))
                                )
                            } else if status.is_empty_commit() {
                                tr_format!(
                                    WorkspaceCherryPickProducedNoChangesEmptyCommit,
                                    commit = short_oid(status.cherry_pick_head())
                                )
                            } else {
                                tr_format!(
                                    WorkspaceCherryPickSequencePausedCheckStatusContinue,
                                    commit = short_oid(status.cherry_pick_head())
                                )
                            }
                        }
                    };
                    Ok(Effect::Changed(message))
                });
            }
            CherryPickAction::MarkResolved { status, path } => {
                if self.cherry_pick.loading || !self.current_cherry_pick_status(&status) {
                    self.daily_error(tr!(WORKSPACE_CHERRY_PICK_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                let label = path.display().to_string();
                self.write(target, move || {
                    cherry_pick::mark_resolved(&status, &path)?;
                    Ok(Effect::IndexChanged(tr_format!(
                        CommonMarkedResolved,
                        label
                    )))
                });
            }
            CherryPickAction::Continue { status } => {
                if self.cherry_pick.loading || !self.current_cherry_pick_status(&status) {
                    self.daily_error(tr!(WORKSPACE_CHERRY_PICK_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                self.write(target, move || {
                    let message = match cherry_pick::continue_pick(&status)? {
                        CherryPickOutcome::Applied { new_head_oid } => {
                            tr_format!(
                                WorkspaceCherryPickCompletedAfterContinuingNewCommit,
                                commit = short_oid(&new_head_oid)
                            )
                        }
                        CherryPickOutcome::Stopped { status: next, .. } => {
                            if !next.conflicts().is_empty() {
                                let names: Vec<_> = next
                                    .conflicts()
                                    .iter()
                                    .map(|p| p.display().to_string())
                                    .collect();
                                tr_format!(
                                    WorkspaceCherryPickConflictsNextCherryPick,
                                    count = names.len(),
                                    files = names.join(tr!(LIST_SEPARATOR))
                                )
                            } else {
                                tr_format!(
                                    WorkspaceCherryPickStillPaused,
                                    commit = short_oid(next.cherry_pick_head())
                                )
                            }
                        }
                    };
                    Ok(Effect::Changed(message))
                });
            }
            CherryPickAction::Abort { status } => {
                if self.cherry_pick.loading || !self.current_cherry_pick_status(&status) {
                    self.daily_error(tr!(WORKSPACE_CHERRY_PICK_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                self.write(target, move || {
                    let CherryPickAbortOutcome::Aborted { head_oid } =
                        cherry_pick::abort_pick(&status)?;
                    Ok(Effect::Changed(tr_format!(
                        WorkspaceCherryPickAbortedCherryPickRestored,
                        commit = short_oid(&head_oid)
                    )))
                });
            }
        }
    }

    pub(super) fn apply_cherry_pick(&mut self, event: CherryPickEvent) {
        match event {
            CherryPickEvent::State(serial, result) if serial == self.cherry_pick.state_request => {
                self.cherry_pick.loading = false;
                self.cherry_pick.state_failed = result.is_err();
                self.browse.indicators.current.cherry_blocked = !matches!(result, Ok(None));
                match result {
                    Ok(Some(status)) => {
                        if self.cherry_pick.status.as_deref() != Some(&status) {
                            self.cherry_pick.status = Some(Arc::new(status));
                        }
                    }
                    Ok(None) => {
                        self.cherry_pick.status = None;
                    }
                    Err(err) => {
                        self.cherry_pick.status = None;
                        self.cherry_pick.error = Some(err);
                    }
                }
            }
            CherryPickEvent::Preview(serial, result)
                if serial == self.cherry_pick.preview_request =>
            {
                self.cherry_pick.preparing = false;
                match result {
                    Ok(preview) => {
                        self.cherry_pick.preview = Some(Arc::new(preview));
                        self.cherry_pick.preview_id = serial;
                        self.cherry_pick.error = None;
                    }
                    Err(err) => {
                        self.cherry_pick.preview = None;
                        self.cherry_pick.preview_id = 0;
                        self.cherry_pick.error = Some(err.clone());
                        self.daily_error(err);
                    }
                }
            }
            _ => {}
        }
    }
}

fn short_oid(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}
