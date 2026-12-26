// Run with scripts/network-tests.sh. Only the script supplies disposable trust material.
use super::*;
use crate::places::tests::wait_for;
use rustix::fs::inotify;
use std::{
    fs,
    io::Write,
    net::{SocketAddr, TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "requires scripts/network-tests.sh"]
fn authenticated_shares() {
    let Ok(scheme) = std::env::var("ODYSSEY_NETWORK_TEST") else {
        return;
    };
    let home = glib::home_dir();
    assert!(
        home.join("odyssey-network-fixture").is_file(),
        "run scripts/network-tests.sh"
    );
    assert_eq!(home.file_name().unwrap(), std::ffi::OsStr::new(&scheme));
    gtk::init().unwrap();
    let folder = home.join("local");
    fs::create_dir(&folder).unwrap();
    fs::File::create_new(folder.join("local note")).unwrap();
    let local = gio::File::for_path(&folder);
    let directory = Directory::for_folder(&local);
    let location = Location::new(&directory, || {});
    let check_local = || {
        assert!(directory.file().unwrap().equal(&local));
        wait_for(|| directory.is_ready() && directory.n_items() == 1);
        assert_eq!(
            directory.file_at(0).unwrap().basename().unwrap(),
            Path::new("local note")
        );
    };
    check_local();
    if scheme == "missing" {
        location.action().activate(None);
        let entry = location.entry.get().unwrap();
        entry.set_text("sftp://reader@127.0.0.1/");
        entry.emit_activate();
        let error = &location.feedback.get().unwrap().error;
        wait_for(|| location.pending.borrow().is_none());
        check_local();
        assert!(error.text().contains("GVfs backend"));
        entry.set_text("smb://127.0.0.1/share");
        entry.emit_activate();
        wait_for(|| location.pending.borrow().is_none());
        check_local();
        assert!(error.text().contains("GVfs SMB backend"));
    } else if scheme == "writable" {
        let addr = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap();
        let password = format!("odyssey-secret-{}", glib::uuid_string_random());
        let (mut command, _) = fixture("sftp", &home, addr, &password);
        let mut data = fs::File::create_new(home.join("share/interrupted")).unwrap();
        for n in 0..256 {
            data.write_all(&[n as u8; 65536]).unwrap();
        }
        drop(data);
        let server = Server::start(&mut command, addr, "sftp");
        let share = remote_folder(&format!("sftp://reader@{addr}/")).unwrap();
        let (prompt, _) = sign_in(None, Some(&password));
        glib::MainContext::default()
            .block_on(check_folder(share.clone(), move || prompt, SortKey::Name))
            .unwrap();
        crate::network::edit::tests::remote_edits(&share);
        crate::open_with::check_remote_edits(&share);
        crate::network::tests::round_trip(&folder, &share);
        let mut restarted = None;
        crate::network::tests::lost_connection(
            &folder,
            &share,
            move || drop(server),
            || {
                restarted = Some(Server::start(&mut command, addr, "sftp"));
                let context = glib::MainContext::default();
                for _ in 0..10 {
                    let (prompt, _) = sign_in(None, Some(&password));
                    if context
                        .block_on(check_folder(share.clone(), move || prompt, SortKey::Name))
                        .is_ok()
                    {
                        return;
                    }
                    context.block_on(glib::timeout_future(Duration::from_millis(200)));
                }
                panic!("SFTP did not reconnect");
            },
        );
        let mount = share.find_enclosing_mount(gio::Cancellable::NONE).unwrap();
        glib::MainContext::default()
            .block_on(mount.unmount_with_operation_future(
                gio::MountUnmountFlags::NONE,
                gio::MountOperation::NONE,
            ))
            .unwrap();
        // The default rclone VFS cannot append. Exercise a second session
        // with random writes enabled, keeping the original fixture intact.
        drop(restarted);
        command.args([
            "--vfs-cache-mode",
            "writes",
            "--vfs-write-back",
            "0s",
            "--cache-dir",
            "sftp-cache",
        ]);
        let _append = Server::start(&mut command, addr, "sftp");
        let (prompt, _) = sign_in(None, Some(&password));
        glib::MainContext::default()
            .block_on(check_folder(share.clone(), move || prompt, SortKey::Name))
            .unwrap();
        crate::network::tests::resumable_upload(&folder, &share);
        let mount = share.find_enclosing_mount(gio::Cancellable::NONE).unwrap();
        glib::MainContext::default()
            .block_on(mount.unmount_with_operation_future(
                gio::MountUnmountFlags::NONE,
                gio::MountOperation::NONE,
            ))
            .unwrap();
    } else {
        exercise(&scheme, &home, &location, &local, &check_local);
    }
    directory.stop();
    fs::File::create_new(home.join("passed")).unwrap();
}

fn exercise(
    scheme: &str,
    home: &Path,
    location: &Rc<Location>,
    local: &gio::File,
    check_local: &impl Fn(),
) {
    assert!(
        gio::Vfs::default()
            .supported_uri_schemes()
            .iter()
            .any(|value| value == scheme),
        "GVfs {scheme} backend is required"
    );
    let addr = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap();
    let password = format!("odyssey-secret-{}", glib::uuid_string_random());
    let (mut command, fingerprint) = fixture(scheme, home, addr, &password);
    let start = |cmd: &mut Command| Server::start(cmd, addr, scheme);
    let mut server = start(&mut command);
    let directory = &location.directory;
    // Inspect every committed history target, including intermediate visits.
    directory.watch_folder(|dir| {
        assert!(!dir.file().unwrap().uri().contains("odyssey-secret-"));
    });
    location.action().activate(None);
    let entry = location.entry.get().unwrap();
    entry.set_text(&format!("{scheme}://reader:{password}@{addr}/"));
    entry.emit_activate();
    let error = &location.feedback.get().unwrap().error;
    assert!(entry.text().is_empty());
    assert!(location.pending.borrow().is_none() && !error.text().contains(&password));
    check_local();
    let attempt =
        |path: &str, user: &'static str, pin: Option<String>, credential: Option<&str>| {
            let file = remote_folder(&format!("{scheme}://{user}@{addr}/{path}")).unwrap();
            let (prompt, attempts) = sign_in_as(user, pin, credential);
            let result = prompt.clone();
            location.action().activate(None);
            location.request(
                file.clone(),
                check_folder(file, move || prompt, SortKey::Name),
            );
            wait_for(|| location.pending.borrow().is_none());
            assert!(!error.text().contains(&password));
            assert!(!directory.file().unwrap().uri().contains(&password));
            assert!(!directory.status().contains(&password));
            (attempts.get(), result.choice())
        };
    let request = |path: &str, credential: Option<&str>| {
        attempt(path, "reader", fingerprint.clone(), credential).0
    };

    if scheme == "davs" {
        // Deliberately reject the fingerprint. No credential prompt is safe
        // until the certificate is independently accepted on a fresh attempt.
        let (attempts, choice) = attempt("", "reader", Some("MISMATCH".into()), None);
        assert_eq!(choice, 1);
        assert_eq!(attempts, 0);
    } else {
        // The SSH client must refuse a host whose saved key differs.
        let hosts = home.join("known_hosts");
        let original = fs::read(&hosts).unwrap();
        let key = fs::read_to_string(home.join("previous.pub")).unwrap();
        fs::write(&hosts, format!("[127.0.0.1]:{} {key}", addr.port())).unwrap();
        assert_eq!(request("", None), 0);
        fs::write(hosts, original).unwrap();
    }
    check_local();
    assert_eq!(request("", None), 1);
    assert!(!error.is_visible());
    check_local();
    let attempts = request("", Some("incorrect"));
    assert!(attempts > 0 && (attempts > 1 || error.is_visible()));
    check_local();
    // A different identity on this server cannot reuse reader's login.
    let (attempts, _) = attempt("", "other", fingerprint.clone(), Some(&password));
    assert!(attempts > 0);
    check_local();
    let check_listing = |phase: &str| {
        assert!(!error.is_visible(), "{scheme} {phase}: {}", error.text());
        assert!(directory.file().unwrap().has_uri_scheme(scheme));
        wait_for(|| directory.is_ready() && directory.n_items() == 3);
        assert!(
            (0..directory.n_items()).any(|i| directory.file_at(i).unwrap().basename().unwrap()
                == Path::new("Quarter Notes.txt"))
        );
    };
    assert!(request("", Some(&password)) > 0);
    check_listing("initial listing");
    if scheme == "sftp" {
        crate::file_manager::tests::check_remote_launches(&directory.file().unwrap());
    } else {
        let addr = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap();
        let mut command = Command::new("setpriv");
        command
            .args(["--pdeathsig", "KILL"])
            .arg(std::env::var_os("ODYSSEY_NETWORK_FIXTURE").unwrap())
            .arg("serve-dav-download")
            .arg(addr.port().to_string())
            .env_clear()
            .env("ODYSSEY_TEST_RANGE", home.join("last-dav-range"));
        let _server = Server::start(&mut command, addr, "dav");
        let share = remote_folder(&format!("dav://{addr}/")).unwrap();
        glib::MainContext::default()
            .block_on(check_folder(
                share.clone(),
                gio::MountOperation::new,
                SortKey::Name,
            ))
            .unwrap();
        crate::network::tests::dav_download(home, &share);
    }
    directory.open(local);
    request("missing-folder", Some(&password));
    assert!(error.is_visible());
    check_local();

    if scheme == "davs" {
        request("denied", Some(&password));
        assert!(error.text().contains("Forbidden"));
    } else {
        // rclone hides the inaccessible parent's contents from SFTP.
        request("denied/nested", Some(&password));
    }
    assert!(error.is_visible(), "denied folder was accepted");
    check_local();

    // Watch the server read a fresh directory, then interrupt its response.
    if scheme == "sftp" {
        let large = home.join("share/large");
        let reads = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
        inotify::add_watch(&reads, &large, inotify::WatchFlags::ACCESS).unwrap();
        let interrupt = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match rustix::io::read(&reads, &mut [0u8; 4096]) {
                    Ok(n) if n > 0 => break,
                    Err(rustix::io::Errno::AGAIN) => (),
                    result => panic!("inotify could not confirm a listing: {result:?}"),
                }
                assert!(Instant::now() < deadline, "server never began listing");
                std::thread::sleep(Duration::from_millis(1));
            }
            drop(server);
        });
        request("large", Some(&password));
        interrupt.join().unwrap();
    } else {
        request("large", Some(&password));
        assert!(server.0.wait().unwrap().success(), "WebDAV fixture crashed");
    }
    assert!(error.is_visible(), "interrupted listing committed");
    check_local();
    request("", Some(&password));
    assert!(error.is_visible());
    check_local();
    let _restarted = start(&mut command);
    // The old SFTP backend can finish disconnecting after the new prompt.
    // Rehearse Retry only for the two connection diagnostics seen during
    // teardown. Never retry a sign-in, host identity or permission error.
    for n in 1..=10 {
        request("", Some(&password));
        if !error.is_visible() {
            break;
        }
        check_local();
        let message = error.text();
        if scheme != "sftp"
            || n == 10
            || !(message.starts_with("Backend currently unmounting")
                || message.starts_with("Could not open this location."))
        {
            break;
        }
        glib::MainContext::default().block_on(glib::timeout_future(Duration::from_millis(200)));
    }
    check_listing("reconnected listing");
}

fn fixture(
    scheme: &str,
    home: &Path,
    addr: SocketAddr,
    password: &str,
) -> (Command, Option<String>) {
    let mut command = Command::new("setpriv");
    command.args(["--pdeathsig", "KILL"]);
    command.env_clear();
    let fingerprint = match scheme {
        "sftp" => {
            let key = fs::read_to_string(home.join("key.pub")).unwrap();
            let mut hosts = fs::File::create_new(home.join("known_hosts")).unwrap();
            write!(hosts, "[127.0.0.1]:{} {key}", addr.port()).unwrap();
            command.args([
                "rclone",
                "serve",
                "sftp",
                "share",
                "--key",
                "key",
                "--config",
                "/dev/null",
                "--user",
                "reader",
                "--addr",
                &addr.to_string(),
            ]);
            if !home.ends_with("writable") {
                command.arg("--read-only");
            }
            command.env("RCLONE_PASS", password);
            None
        }
        "davs" => {
            command
                .arg(
                    std::env::var_os("ODYSSEY_NETWORK_FIXTURE")
                        .expect("run scripts/network-tests.sh"),
                )
                .arg("serve-davs")
                .arg(addr.port().to_string());
            command.env("ODYSSEY_PASSWORD", password);
            let pin = fs::read_to_string(home.join("fingerprint")).unwrap();
            let pin = pin.trim().replace(':', "");
            assert_eq!(pin.len(), 40);
            Some(pin)
        }
        _ => panic!("invalid scheme"),
    };
    command
        .current_dir(home)
        .env("HOME", home)
        .env("PATH", std::env::var_os("PATH").unwrap())
        .stderr(Stdio::null());
    if scheme == "sftp" {
        let denied = home.join("share/denied");
        assert_eq!(
            fs::read_dir(&denied).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
    (command, fingerprint)
}

impl Server {
    fn start(command: &mut Command, addr: SocketAddr, scheme: &str) -> Self {
        let mut server = Server(command.spawn().expect("setpriv is required"));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = server.0.try_wait().unwrap() {
                panic!("{scheme} fixture exited during startup with {status}");
            }
            if TcpStream::connect(addr).is_ok() {
                break;
            }
            assert!(Instant::now() < deadline, "{scheme} fixture did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        server
    }
}

fn sign_in(
    fingerprint: Option<String>,
    credential: Option<&str>,
) -> (gio::MountOperation, Rc<Cell<u32>>) {
    sign_in_as("reader", fingerprint, credential)
}

fn sign_in_as(
    user: &'static str,
    fingerprint: Option<String>,
    credential: Option<&str>,
) -> (gio::MountOperation, Rc<Cell<u32>>) {
    let prompt = gio::MountOperation::new();
    // GVfs asks whether to trust the self-signed certificate. Match
    // its displayed fingerprint before allowing any password reply.
    let trusted = Rc::new(Cell::new(fingerprint.is_none()));
    if let Some(pin) = fingerprint {
        let trusted = trusted.clone();
        prompt.connect_local("ask-question", false, move |args| {
            let op = args[0].get::<gio::MountOperation>().unwrap();
            // The base GMountOperation schedules a second Unhandled reply
            // unless this fixture takes ownership of the question.
            op.stop_signal_emission_by_name("ask-question");
            let question = args[1].get::<String>().unwrap();
            let valid = question
                .replace([' ', ':'], "")
                .to_ascii_uppercase()
                .contains(&pin);
            trusted.set(valid);
            op.set_choice(if valid { 0 } else { 1 });
            op.reply(gio::MountOperationResult::Handled);
            None
        });
    }
    let attempts = Rc::new(Cell::new(0));
    let count = attempts.clone();
    let credential = credential.map(str::to_owned);
    prompt.connect_ask_password(move |op, _, _, _, _| {
        op.stop_signal_emission_by_name("ask-password");
        count.set(count.get() + 1);
        if let Some(secret) = &credential
            && trusted.get()
            && count.get() == 1
        {
            op.set_username(Some(user));
            op.set_password(Some(secret));
            op.set_password_save(gio::PasswordSave::Never);
            op.reply(gio::MountOperationResult::Handled);
        } else {
            op.reply(gio::MountOperationResult::Aborted);
        }
    });
    (prompt, attempts)
}
