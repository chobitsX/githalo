use super::*;
use std::{fs, process::Command};
const BASE: &str = "e6283f19a602c1e6053d789c8b42f4b2a4cbeb45";
const TIP: &str = "f79784940c06decd657c97c15fc2a9c07f385087";
fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        Command::new("git")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", dir.path().join("gitconfig"))
            .args([
                "-c",
                "protocol.file.allow=always",
                "clone",
                "--no-checkout",
                "-q",
                "-b",
                "base"
            ])
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/git/fixtures/sync.bundle"))
            .arg(dir.path())
            .status()
            .unwrap()
            .success()
    );
    dir
}
fn request(format: Format) -> Request {
    Request {
        oid: TIP.into(),
        format,
        folder: true,
        subset: None,
    }
}

#[test]
fn snapshot_uses_pinned_tree_and_ignores_dirty_files_and_export_ignore() {
    let dir = fixture();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/main.rs"), "dirty").unwrap();
    fs::write(
        root.join(".git/info/attributes"),
        "Cargo.toml export-ignore\nsrc/main.rs filter=sample\n",
    )
    .unwrap();
    assert!(
        Command::new("git")
            .current_dir(root)
            .args(["config", "filter.sample.smudge", "false"])
            .status()
            .unwrap()
            .success()
    );
    let p = Progress::default();
    let m = manifest(root, TIP, Scope::Snapshot, &p.cancel).unwrap();
    assert!(
        m.files[m.selectable..]
            .iter()
            .any(|e| e.path == "Cargo.toml")
    );
    let path = root.join("快照.zip");
    let r = request(Format::Zip).write(root, &path, false, &p).unwrap();
    assert_eq!(r.files, m.selectable);
    let mut z = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    assert_eq!(z.comment(), TIP.as_bytes());
    let mut buf = vec![];
    z.by_name("快照/src/main.rs")
        .unwrap()
        .read_to_end(&mut buf)
        .unwrap();
    // Git archives honor attributes and core.autocrlf, unlike a raw blob read.
    // Compare the exact bytes Git archives on this platform, including CRLF.
    let reference = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "filter.sample.smudge=",
            "archive",
            "--format=tar",
            TIP,
            "--",
            "src/main.rs",
        ])
        .output()
        .unwrap();
    assert!(reference.status.success());
    let mut tar = tar::Archive::new(reference.stdout.as_slice());
    let mut expected = Vec::new();
    tar.entries()
        .unwrap()
        .map(Result::unwrap)
        .find(|e| e.path_bytes().as_ref() == b"src/main.rs")
        .unwrap()
        .read_to_end(&mut expected)
        .unwrap();
    assert!(!expected.is_empty());
    assert_eq!(buf, expected);
    assert!(z.by_name("快照/Cargo.toml").is_err());
    assert_eq!(fs::read(root.join("src/main.rs")).unwrap(), b"dirty");
}
#[test]
fn tar_selects_exact_target_and_only_the_chosen_file() {
    let dir = fixture();
    let root = dir.path();
    let p = Progress::default();
    let m = manifest(root, TIP, Scope::Between(BASE), &p.cancel).unwrap();
    assert_eq!(m.base.as_deref(), Some(BASE));
    let commit = manifest(root, TIP, Scope::Commit, &p.cancel).unwrap();
    assert_eq!(m.selectable, commit.selectable);
    let marks = m.files[..m.selectable]
        .iter()
        .map(|f| f.path == "src/main.rs")
        .collect();
    let req = Request {
        folder: false,
        subset: Some((Arc::new(m), Arc::new(marks))),
        ..request(Format::TarGz)
    };
    let path = root.join("changes.tar.gz");
    assert_eq!(req.write(root, &path, false, &p).unwrap().files, 1);
    let mut a = tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(path).unwrap()));
    let mut entries = a.entries().unwrap();
    let entry = entries.next().unwrap().unwrap();
    assert_eq!(entry.path_bytes().as_ref(), b"src/main.rs");
    assert!(entries.next().is_none());
}
#[test]
fn cancellation_failures_and_collisions_leave_no_partial_files() {
    let dir = fixture();
    let root = dir.path();
    let p = Progress::default();
    let path = root.join("save.zip");
    fs::write(&path, b"original").unwrap();
    let req = request(Format::Zip);
    assert!(req.write(root, &path, false, &p).is_err());
    let missing = Request {
        oid: "a".repeat(40),
        ..request(Format::Zip)
    };
    assert!(missing.write(root, &path, true, &p).is_err());
    p.cancel.store(true, Ordering::Release);
    assert!(req.write(root, &path, true, &p).is_err());
    assert_eq!(fs::read(path).unwrap(), b"original");
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    for name in [
        "", "../x", "a/b", "NUL", "foo.", ".git", "a.zip", "\\server",
    ] {
        assert!(!valid_name(name))
    }
}

#[test]
fn attrs_on_directories_and_direction_are_respected() {
    let dir = fixture();
    let root = dir.path();
    let stop = AtomicBool::new(false);
    let forward = manifest(root, TIP, Scope::Between(BASE), &stop).unwrap();
    let reverse = manifest(root, BASE, Scope::Between(TIP), &stop).unwrap();
    assert_eq!(forward.added, reverse.deleted);
    assert_eq!(forward.deleted, reverse.added);
    fs::write(root.join(".git/info/attributes"), "src export-ignore\n").unwrap();
    let filtered = manifest(root, TIP, Scope::Between(BASE), &stop).unwrap();
    assert!(
        filtered.files[filtered.selectable..]
            .iter()
            .any(|f| f.path == "src/main.rs")
    );
    let fixed = manifest(root, TIP, Scope::Snapshot, &stop).unwrap();
    let path = root.join("public.zip");
    let report = request(Format::Zip)
        .write(root, &path, false, &Progress::default())
        .unwrap();
    assert_eq!(report.files, fixed.selectable);
    assert!(
        zip::ZipArchive::new(fs::File::open(path).unwrap())
            .unwrap()
            .file_names()
            .all(|p| !p.unwrap().starts_with("public/src/"))
    );
}

#[test]
fn empty_and_mismatched_selections_cannot_be_published() {
    let dir = fixture();
    let root = dir.path();
    let progress = Progress::default();
    let m = manifest(root, TIP, Scope::Between(TIP), &progress.cancel).unwrap();
    assert_eq!(m.selectable, 0);
    let path = root.join("empty.zip");
    let mut req = Request {
        subset: Some((Arc::new(m), Arc::new(vec![]))),
        ..request(Format::Zip)
    };
    assert!(req.write(root, &path, false, &progress).is_err());
    req.oid = BASE.into();
    assert!(req.write(root, &path, false, &progress).is_err());
    assert!(!path.exists());
}
