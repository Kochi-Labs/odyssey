//! Failure injection in a child so limits and abrupt exits cannot affect other tests.
use crate::transfer::Batch;
use std::{env, fs, path::Path, process::Command, sync::atomic::AtomicBool};

const CASE: &str = "ODYSSEY_TEST_TRANSFER_FAILURE";
const CHILD: &str = "tests::transfer_failures::interrupt_before_publication";

#[test]
fn interrupt_before_publication() {
    if let Ok(case) = env::var(CASE) {
        assert!(Path::new("odyssey-fixture").is_file());
        if case == "short-write" {
            // SAFETY: valid limit pointer and signal disposition in the isolated child.
            unsafe {
                assert_ne!(libc::signal(libc::SIGXFSZ, libc::SIG_IGN), libc::SIG_ERR);
                let limit = libc::rlimit {
                    rlim_cur: 4096,
                    rlim_max: 4096,
                };
                assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
            }
        }
        let result = Batch::default().transfer_checked(
            &env::current_dir().unwrap().join("file"),
            (Path::new("out"), "file".as_ref()),
            &AtomicBool::new(false),
            &mut |n, total| {
                if case == "exit" && n > 0 && n < total {
                    std::process::exit(73);
                }
            },
            crate::transfer::Request::Copy(None),
        );
        assert_eq!(case, "short-write");
        assert_eq!(result.unwrap_err().raw_os_error(), Some(libc::EFBIG));
        fs::write("checked", []).unwrap();
        return;
    }

    for case in ["exit", "short-write"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let out = path.join("out");
        fs::create_dir(&out).unwrap();
        fs::write(path.join("odyssey-fixture"), []).unwrap();
        fs::write(out.join("unrelated"), b"keep").unwrap();
        let bytes = vec![37u8; 2 * 1024 * 1024];
        fs::write(path.join("file"), &bytes).unwrap();
        let child = Command::new(env::current_exe().unwrap())
            .args(["--exact", CHILD, "--nocapture"])
            .current_dir(path)
            .env(CASE, case)
            .output()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(if case == "exit" { 73 } else { 0 }),
            "{case}: {}",
            String::from_utf8_lossy(&child.stderr)
        );
        assert_eq!(fs::read(out.join("unrelated")).unwrap(), b"keep");
        assert!(fs::read(path.join("file")).unwrap() == bytes);
        assert_eq!(
            fs::symlink_metadata(out.join("file")).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        if case == "short-write" {
            assert!(path.join("checked").is_file());
            assert_eq!(fs::read_dir(out).unwrap().count(), 1);
        }
    }
}

#[test]
fn deep_tree_fits_job_worker_stack() {
    const DEPTH: usize = 250;
    const CHILD: &str = "tests::transfer_failures::deep_tree_fits_job_worker_stack";
    if env::var_os("ODYSSEY_TEST_DEEP_COPY").is_some() {
        assert!(Path::new("odyssey-fixture").is_file());
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let root = env::current_dir().unwrap();
                Batch::default()
                    .transfer_checked(
                        &root.join("tree"),
                        (&root.join("out"), "tree".as_ref()),
                        &AtomicBool::new(false),
                        &mut |_, _| {},
                        crate::transfer::Request::Copy(None),
                    )
                    .unwrap();
            })
            .unwrap()
            .join()
            .unwrap();
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    fs::write(root.join("odyssey-fixture"), []).unwrap();
    fs::create_dir(root.join("out")).unwrap();
    let leaf = Path::new("tree").join("d/".repeat(DEPTH));
    fs::create_dir_all(root.join(&leaf)).unwrap();
    fs::write(root.join(&leaf).join("file"), b"leaf").unwrap();
    let child = Command::new(env::current_exe().unwrap())
        .args(["--exact", CHILD, "--nocapture"])
        .current_dir(root)
        .env("ODYSSEY_TEST_DEEP_COPY", "1")
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        fs::read(root.join("out").join(leaf).join("file")).unwrap(),
        b"leaf"
    );
}
