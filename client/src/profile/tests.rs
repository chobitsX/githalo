use super::*;
use crate::{i18n::AppPreferences, registry::Registry};

fn setup() -> (tempfile::TempDir, Paths, Session, Registry) {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let paths = Paths {
        program: base.join("GitHalo"),
        system: base.join("system"),
    };
    fs::create_dir(&paths.program).unwrap();
    fs::write(paths.program.join(ZIP), b"GitHalo ZIP v1").unwrap();
    let session = testing_session(&paths);
    let db = Registry::open(&session.db).unwrap();
    db.connection.execute_batch("PRAGMA wal_autocheckpoint=0; INSERT INTO groups(name) VALUES('sample'); INSERT INTO worktrees(root) VALUES(x'616263'); INSERT INTO group_members VALUES(1,1); INSERT INTO repository_notes VALUES(1,'note');").unwrap();
    let prefs = AppPreferences {
        open_tabs: vec![1],
        active_tab: Some(1),
        git_path: "custom".into(),
        proxy_url: "http://user:secret@localhost".into(),
        ..Default::default()
    };
    prefs.save(&paths.system.join(PREFS)).unwrap();
    (tmp, paths, session, db)
}

fn testing_session(paths: &Paths) -> Session {
    discover_with(paths.clone(), None).unwrap()
}

#[test]
fn copy_verifies_wal_settings_and_original_without_moving_repositories() {
    let (_tmp, paths, session, db) = setup();
    let local = paths.system.join("avatars/local");
    fs::create_dir_all(&local).unwrap();
    let name = format!("{}.png", "a".repeat(64));
    fs::write(local.join(&name), [1, 2, 3]).unwrap();
    fs::create_dir(paths.system.join("avatars/cache")).unwrap();
    let target = session
        .profile
        .as_ref()
        .unwrap()
        .inspect(Location::Beside, false)
        .unwrap();
    session
        .switch(&target, &db.connection, &Transfer::default(), || Ok(()))
        .unwrap();
    assert_eq!(
        db.connection
            .query_row("select count(*) from worktrees", [], |r| r.get::<_, i32>(0))
            .unwrap(),
        1
    );
    let opened = testing_session(&paths);
    assert_eq!(opened.db, target.root.join(DATABASE));
    let copied = read_db(&target.root).unwrap();
    assert_eq!(catalog(&copied).unwrap(), (1, 1, 3));
    assert_eq!(
        copied
            .query_row("SELECT note FROM repository_notes", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "note"
    );
    let new = AppPreferences::load(&target.root.join(PREFS));
    assert_eq!(new.open_tabs, [1]);
    assert!(new.proxy_url.is_empty() && new.git_path.is_empty());
    assert!(!new.history_display.online_avatars && !new.auto_check_updates);
    assert!(
        AppPreferences::load(&paths.system.join(PREFS))
            .proxy_url
            .contains("secret")
    );
    assert!(target.root.join("avatars/local").join(name).exists());
    assert!(!target.root.join("avatars/cache").exists());
    assert!(matches!(
        paths.read_binding().unwrap().unwrap().location,
        Location::Beside
    ));
}

#[test]
fn source_and_target_locks_cancel_and_launch_failure_leave_the_original_active() {
    let (_tmp, paths, session, db) = setup();
    let target = session
        .profile
        .as_ref()
        .unwrap()
        .inspect(Location::Beside, false)
        .unwrap();
    let other = testing_session(&paths);
    let run =
        |tx: &Transfer| session.switch(&target, &db.connection, tx, || panic!("must not launch"));
    assert_eq!(run(&Transfer::default()), Err(Problem::Busy));
    drop(other);
    let tx = Transfer::default();
    assert!(tx.cancel());
    assert_eq!(run(&tx), Err(Problem::Cancelled));
    assert!(paths.read_binding().unwrap().is_none());
    assert!(!target.root.exists());
    assert_eq!(
        session.switch(&target, &db.connection, &Transfer::default(), || Err(
            io::ErrorKind::NotFound.into()
        )),
        Err(Problem::Restart)
    );
    assert!(paths.read_binding().unwrap().is_none());
    assert_eq!(testing_session(&paths).db, session.db);
    assert_eq!(summary(&target.root).unwrap().repositories, 1);
}

#[test]
fn missing_disks_never_create_catalogs_and_relocation_requires_matching_data() {
    let (_tmp, paths, session, db) = setup();
    let new = paths.system.with_file_name("数据 文件夹");
    let target = session
        .profile
        .as_ref()
        .unwrap()
        .inspect(Location::Custom(new.clone()), false)
        .unwrap();
    session
        .switch(&target, &db.connection, &Transfer::default(), || Ok(()))
        .unwrap();
    let moved = new.with_file_name("moved");
    fs::rename(&new, &moved).unwrap();
    assert!(discover_with(paths.clone(), None).is_err());
    assert!(!new.exists());
    let existing = paths
        .inspect(Location::Custom(moved.clone()), None, true)
        .unwrap();
    paths.reconnect(&existing).unwrap();
    assert_eq!(testing_session(&paths).db, moved.join(DATABASE));
    let bad = Binding {
        identity: "f".repeat(32),
        location: Location::Custom(moved),
    };
    fs::write(paths.program.join(POINTER), bad.encode().unwrap()).unwrap();
    assert!(matches!(discover_with(paths,None),Err(e) if e.problem==Problem::Changed));
}

#[test]
fn refuse_nonempty_or_changed_destinations_and_unknown_schema() {
    let (_tmp, paths, session, db) = setup();
    let p = session.profile.as_ref().unwrap();
    assert_eq!(
        p.inspect(Location::Custom(paths.system.join("other")), false),
        Err(Problem::Overlap)
    );
    let target = p.inspect(Location::Beside, false).unwrap();
    fs::create_dir(&target.root).unwrap();
    fs::write(target.root.join("personal.txt"), b"keep").unwrap();
    assert_eq!(
        session.switch(&target, &db.connection, &Transfer::default(), || Ok(())),
        Err(Problem::NonEmpty)
    );
    assert_eq!(fs::read(target.root.join("personal.txt")).unwrap(), b"keep");
    let newer = Registry::open(&target.root.join(DATABASE)).unwrap();
    newer
        .connection
        .pragma_update(None, "user_version", 999)
        .unwrap();
    assert_eq!(p.inspect(Location::Beside, true), Err(Problem::Newer));
    assert!(paths.read_binding().unwrap().is_none());
}

#[test]
fn installer_and_explicit_environment_ignore_a_zip_location() {
    let (_tmp, paths, _, _) = setup();
    fs::write(paths.program.join(POINTER), b"broken").unwrap();
    assert!(discover_with(paths.clone(), None).is_err());
    let override_path = paths.system.join("alternate");
    let s = discover_with(paths.clone(), Some(("GITHALO_DB", override_path.clone()))).unwrap();
    assert_eq!(s.db, override_path);
    assert_eq!(
        s.profile.unwrap().inspect(Location::Beside, false),
        Err(Problem::Managed)
    );
    fs::remove_file(paths.program.join(ZIP)).unwrap();
    assert!(testing_session(&paths).profile.is_none());
}

#[test]
fn a_folder_move_keeps_the_relative_binding_and_reopening_the_same_database_is_rejected() {
    let (_tmp, mut paths, session, db) = setup();
    let profile = session.profile.as_ref().unwrap();
    assert_eq!(
        profile.inspect(Location::Custom(paths.system.clone()), false),
        Err(Problem::Same)
    );
    let explicit = Location::Custom(paths.root(&Location::Beside));
    let target = profile.inspect(explicit, false).unwrap();
    assert_eq!(target.location, Location::Beside);
    session
        .switch(&target, &db.connection, &Transfer::default(), || Ok(()))
        .unwrap();
    drop(session);
    let moved = paths.program.with_file_name("GitHalo vNext");
    fs::rename(&paths.program, &moved).unwrap();
    paths.program = moved;
    let opened = testing_session(&paths);
    assert_eq!(opened.db, paths.root(&Location::Beside).join(DATABASE));
    assert_eq!(opened.preferences().open_tabs, vec![1]);
}

#[test]
fn switch_requires_an_unchanged_review_and_exclusive_target_lock() {
    let (_tmp, paths, session, db) = setup();
    let folder = paths.root(&Location::Beside);
    fs::create_dir(&folder).unwrap();
    let other = Registry::open(&folder.join(DATABASE)).unwrap();
    let p = session.profile.as_ref().unwrap();
    let preview = p.inspect(Location::Beside, true).unwrap();
    other
        .connection
        .execute("INSERT INTO groups(name) VALUES('new')", [])
        .unwrap();
    assert_eq!(
        session.switch(&preview, &db.connection, &Transfer::default(), || Ok(())),
        Err(Problem::Changed)
    );
    drop(other);
    let updated = p.inspect(Location::Beside, true).unwrap();
    let busy = shared(&folder).unwrap();
    assert_eq!(
        session.switch(&updated, &db.connection, &Transfer::default(), || Ok(())),
        Err(Problem::Busy)
    );
    assert!(!paths.program.join(POINTER).exists());
    drop(busy);
    session
        .switch(&updated, &db.connection, &Transfer::default(), || Ok(()))
        .unwrap();
    let linked = testing_session(&paths);
    assert_eq!(linked.db, folder.join(DATABASE));
    assert_eq!(summary(&folder).unwrap().repositories, 0);
    assert_eq!(summary(&paths.system).unwrap().repositories, 1);
}

#[test]
fn malformed_pointer_and_invalid_recovery_never_create_an_empty_workspace() {
    let (_tmp, paths, _session, _db) = setup();
    let file = paths.program.join(POINTER);
    for text in [
        "",
        "version=2",
        "version=1\nprofile=00000000000000000000000000000000\nlocation=../escape\n",
    ] {
        fs::write(&file, text).unwrap();
        assert!(matches!(discover_with(paths.clone(),None),Err(e) if e.problem==Problem::Invalid));
    }
    let target = paths.root(&Location::Beside);
    assert_eq!(
        paths.inspect(Location::Beside, None, true),
        Err(Problem::Invalid)
    );
    assert!(!target.exists());
    assert!(Binding::decode(&"x".repeat(40000)).is_err());
}

#[test]
fn failed_snapshot_does_not_publish_and_cancel_is_disabled_after_commit() {
    let (_tmp, paths, session, db) = setup();
    let destination = session
        .profile
        .as_ref()
        .unwrap()
        .inspect(Location::Beside, false)
        .unwrap();
    fs::write(paths.system.join(PREFS), [255u8]).unwrap();
    assert_eq!(
        session.switch(
            &destination,
            &db.connection,
            &Transfer::default(),
            || Ok(())
        ),
        Err(Problem::Read)
    );
    assert!(!destination.root.join(DATABASE).exists());
    assert!(!paths.program.join(POINTER).exists());
    assert_eq!(fs::read(paths.system.join(PREFS)).unwrap(), vec![255]);
    AppPreferences::default()
        .save(&paths.system.join(PREFS))
        .unwrap();
    let tx = Transfer::default();
    session
        .switch(&destination, &db.connection, &tx, || Ok(()))
        .unwrap();
    assert!(!tx.cancel());
    assert_eq!(tx.stage(), Stage::Switching);
}

#[cfg(unix)]
#[test]
fn redirecting_a_target_or_avatar_cannot_copy_an_unrelated_file() {
    use std::os::unix::fs::symlink;
    let (_tmp, paths, session, db) = setup();
    let link = paths.program.join("unrelated");
    symlink(&paths.system, &link).unwrap();
    let p = session.profile.as_ref().unwrap();
    assert_eq!(
        p.inspect(Location::Custom(link), false),
        Err(Problem::Overlap)
    );
    let target = p.inspect(Location::Beside, false).unwrap();
    let local = paths.system.join("avatars/local");
    fs::create_dir_all(&local).unwrap();
    symlink(
        paths.system.join(PREFS),
        local.join(format!("{}.png", "e".repeat(64))),
    )
    .unwrap();
    assert_eq!(
        session.switch(&target, &db.connection, &Transfer::default(), || Ok(())),
        Err(Problem::Read)
    );
    assert!(!target.root.join("avatars").exists());
}

#[cfg(windows)]
#[test]
fn reject_unc_and_identify_verbatim_drive_without_network_access() {
    assert_eq!(
        check_local(Path::new(r"\\server\share\GitHalo")),
        Err(Problem::Network)
    );
    assert_eq!(
        check_local(Path::new(r"\\wsl.localhost\Ubuntu\data")),
        Err(Problem::Network)
    );
    assert_eq!(drive_letter(Path::new(r"\\?\C:\Apps\GitHalo")), Some(b'C'));
}

#[cfg(unix)]
#[test]
fn a_duplicated_descriptor_does_not_keep_an_old_profile_lease_alive() {
    let (_tmp, paths, session, db) = setup();
    // A subprocess can briefly hold the same open file description while
    // another thread is spawning Git. Model that without timing a real fork.
    let _duplicate = session
        .lease
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .0
        .try_clone()
        .unwrap();
    let target = session
        .profile
        .as_ref()
        .unwrap()
        .inspect(Location::Beside, false)
        .unwrap();
    session
        .switch(&target, &db.connection, &Transfer::default(), || Ok(()))
        .unwrap();
    assert_eq!(testing_session(&paths).db, target.root.join(DATABASE));
}
