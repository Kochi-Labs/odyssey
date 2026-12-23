//! Only explicitly enabled pairs have a durable record. The headless worker
//! owns one advisory lock, scans serially and exits when the last pair is off.
use super::{automatic, key, state_dir, valid_pair};
use crate::i18n::tr;
use gtk::{gio, glib, prelude::*};
use rustix::fs::inotify;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const LIMIT: u64 = 32 * 1024;
type Uris = [String; 2];

struct Pair {
    uris: Uris,
    generation: String,
}

fn directory() -> io::Result<PathBuf> {
    let path = state_dir()?.join("enabled");
    match fs::DirBuilder::new().mode(0o700).create(&path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let meta = path.symlink_metadata()?;
    // SAFETY: geteuid takes no arguments.
    if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() } {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(path)
}

fn read(path: &Path) -> io::Result<String> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?;
    let m = file.metadata()?;
    if !m.is_file()
        || m.nlink() != 1
        || m.mode() & 0o077 != 0
        || m.uid() != unsafe { libc::geteuid() }
        || m.len() > LIMIT
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text)?;
    if text.len() as u64 != m.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

fn write(dir: &Path, name: &str, value: &str) -> io::Result<()> {
    if value.len() as u64 > LIMIT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(value.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(name)).map_err(|e| e.error)?;
    File::open(dir)?.sync_all()
}

fn load(dir: &Path, id: &str) -> Option<Pair> {
    let text = read(&dir.join(id)).ok()?;
    let mut lines = text.split('\n');
    let generation = lines.next()?.to_string();
    let uris = [lines.next()?.into(), lines.next()?.into()];
    if lines.next().is_some()
        || generation.len() != 36
        || generation.contains('\0')
        || !glib::uuid_string_is_valid(&generation)
        || !valid_pair(&uris)
        || key(&uris) != id
    {
        return None;
    }
    Some(Pair { uris, generation })
}

fn pairs(dir: &Path) -> io::Result<Vec<(String, Pair)>> {
    let mut entries = Vec::new();
    for item in fs::read_dir(dir)? {
        let name = item?.file_name();
        if let Some(id) = name.to_str()
            && id.len() == 64
            && id.bytes().all(|b| b.is_ascii_hexdigit())
            && let Some(pair) = load(dir, id)
        {
            entries.push((id.to_string(), pair));
        }
    }
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn status_name(id: &str) -> String {
    format!("{id}.status")
}

fn set(dir: &Path, uris: &Uris, enable: bool) -> io::Result<()> {
    let id = key(uris);
    if enable {
        if !valid_pair(uris) || uris.iter().any(|s| s.chars().any(char::is_control)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let value = format!("{}\n{}\n{}", glib::uuid_string_random(), uris[0], uris[1]);
        write(dir, &id, &value)
    } else {
        if let Err(e) = fs::remove_file(dir.join(id.as_str()))
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
        let _ = fs::remove_file(dir.join(status_name(&id)));
        File::open(dir)?.sync_all()
    }
}

pub(crate) fn enabled(uris: &Uris) -> bool {
    directory().is_ok_and(|dir| load(&dir, &key(uris)).is_some())
}

pub(crate) fn configure(uris: &Uris, enable: bool) -> io::Result<()> {
    let dir = directory()?;
    set(&dir, uris, enable)?;
    if enable && let Err(error) = start(&dir) {
        set(&dir, uris, false)?;
        return Err(error);
    }
    Ok(())
}

pub(crate) fn list() -> io::Result<Vec<(Uris, String)>> {
    let dir = directory()?;
    let entries = pairs(&dir)?;
    Ok(entries
        .into_iter()
        .map(|(id, pair)| {
            let value = read(&dir.join(status_name(&id))).unwrap_or_default();
            let state = value.strip_prefix(&pair.generation).unwrap_or_default();
            let label = match state {
                " ok" => tr("Up to date"),
                " retry" => tr("Check connection or review conflicts. Retrying automatically."),
                _ => tr("Waiting for first check"),
            };
            (pair.uris, label.to_string())
        })
        .collect())
}

fn lock(dir: &Path) -> io::Result<Option<File>> {
    let file = File::open(dir)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

fn start(dir: &Path) -> io::Result<()> {
    let Some(guard) = lock(dir)? else {
        return Ok(());
    };
    drop(guard);
    let flags = gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE;
    let launcher = gio::SubprocessLauncher::new(flags);
    launcher.set_cwd("/");
    launcher
        .spawn(&[
            std::env::current_exe()?.as_os_str(),
            "--sync-service".as_ref(),
        ])
        .map_err(io::Error::other)?;
    Ok(())
}

// Keep the enabled-pair lookup off the first-frame path. A normal launch
// with no configured pairs neither creates state nor spawns a process.
pub(crate) fn resume() {
    static START: std::sync::Once = std::sync::Once::new();
    if cfg!(test) {
        return;
    }
    START.call_once(|| {
        glib::timeout_add_once(Duration::from_secs(2), || {
            drop(gio::spawn_blocking(|| {
                if super::state_root().join("odyssey/sync/enabled").is_dir()
                    && let Ok(dir) = directory()
                    && pairs(&dir).is_ok_and(|v| !v.is_empty())
                {
                    let _ = start(&dir);
                }
            }));
        });
    });
}

fn battery() -> bool {
    fs::read_dir("/sys/class/power_supply")
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            fs::read_to_string(e.path().join("status")).is_ok_and(|s| s.trim() == "Discharging")
        })
}

// Fast after changes, slower after repeated idle or unsuccessful scans.
fn delay(previous: u64, result: &io::Result<usize>) -> u64 {
    match result {
        Ok(0) => (previous * 2).clamp(30, 300),
        Ok(_) => 15,
        Err(_) => (previous * 2).clamp(60, 900),
    }
}

fn current(dir: &Path, id: &str, pair: &Pair) -> bool {
    load(dir, id).is_some_and(|p| p.generation == pair.generation)
}

fn check(
    dir: &Path,
    id: &str,
    pair: &Pair,
    sync: impl FnOnce(Uris, &gio::Cancellable) -> io::Result<usize>,
) -> io::Result<usize> {
    let cancel = gio::Cancellable::new();
    std::thread::scope(|scope| {
        let (done, wait) = std::sync::mpsc::channel::<()>();
        // Check opt-in even during a long copy. A re-enabled pair has a
        // different generation and cannot authorize the previous worker.
        let monitor = cancel.clone();
        scope.spawn(move || {
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                wait.recv_timeout(Duration::from_millis(500))
            {
                if !current(dir, id, pair) {
                    monitor.cancel();
                    break;
                }
            }
        });
        let result = sync(pair.uris.clone(), &cancel);
        drop(done);
        result
    })
}

fn watch(dir: &Path) -> Option<std::os::fd::OwnedFd> {
    use inotify::WatchFlags as Flags;
    let fd = inotify::init(inotify::CreateFlags::CLOEXEC).ok()?;
    inotify::add_watch(
        &fd,
        dir,
        Flags::MOVED_TO | Flags::DELETE | Flags::MOVE_SELF | Flags::DELETE_SELF,
    )
    .ok()?;
    Some(fd)
}

fn wait(fd: Option<std::os::fd::OwnedFd>, delay: Duration) {
    let Some(fd) = fd else {
        std::thread::sleep(delay.min(Duration::from_secs(5)));
        return;
    };
    let mut poll = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one initialized pollfd remains exclusively borrowed, and its
    // descriptor stays open for the entire bounded wait.
    unsafe { libc::poll(&mut poll, 1, delay.as_millis().min(i32::MAX as u128) as i32) };
}

pub(crate) fn run() -> io::Result<()> {
    let dir = directory()?;
    let Some(mut guard) = lock(&dir)? else {
        return Ok(());
    };
    let mut timers = HashMap::<String, (Instant, u64)>::new();
    loop {
        let changes = watch(&dir);
        let entries = pairs(&dir)?;
        if entries.is_empty() {
            // A concurrent enable may have observed our lock. Check once more
            // after releasing it so that an enabled pair always has a worker.
            drop(guard);
            if pairs(&dir)?.is_empty() {
                return Ok(());
            }
            let Some(new) = lock(&dir)? else {
                return Ok(());
            };
            guard = new;
            continue;
        }
        timers.retain(|generation, _| entries.iter().any(|(_, p)| p.generation == *generation));
        let mut deadline = Instant::now() + Duration::from_secs(1800);
        for (id, pair) in entries {
            let (next, interval) = timers
                .entry(pair.generation.clone())
                .or_insert((Instant::now(), 0));
            if *next <= Instant::now() && current(&dir, &id, &pair) {
                let result = check(&dir, &id, &pair, automatic);
                *interval = delay(*interval, &result);
                *next =
                    Instant::now() + Duration::from_secs(*interval * if battery() { 2 } else { 1 });
                // Never persist backend errors, which may contain credentials.
                let state = if result.is_ok() { "ok" } else { "retry" };
                let status = format!("{} {state}", pair.generation);
                let name = status_name(&id);
                if current(&dir, &id, &pair)
                    && read(&dir.join(&name)).ok().as_ref() != Some(&status)
                {
                    let _ = write(&dir, &name, &status);
                }
            }
            deadline = deadline.min(*next);
        }
        wait(changes, deadline.saturating_duration_since(Instant::now()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn offline() -> Uris {
        [
            "file:///removed-drive/one".into(),
            "file:///removed-drive/two".into(),
        ]
    }

    #[test]
    fn one_worker_per_state_directory() {
        let dir = tempfile::tempdir().unwrap();
        let guard = lock(dir.path()).unwrap().unwrap();
        assert!(lock(dir.path()).unwrap().is_none());
        drop(guard);
        assert!(lock(dir.path()).unwrap().is_some());
    }

    #[test]
    fn durable_opt_in_and_offline_disable_work_in_either_order() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut pair = offline();
        let id = key(&pair);
        assert!(pairs(dir).unwrap().is_empty());
        set(dir, &pair, true).unwrap();
        assert_eq!(dir.join(&id).metadata().unwrap().mode() & 0o777, 0o600);
        let first = load(dir, &id).unwrap();
        assert_eq!(first.uris, pair);
        pair.reverse();
        set(dir, &pair, true).unwrap();
        assert_eq!(pairs(dir).unwrap().len(), 1);
        assert!(!current(dir, &id, &first));
        write(dir, &status_name(&id), "old status").unwrap();
        pair.reverse();
        set(dir, &pair, false).unwrap();
        assert!(pairs(dir).unwrap().is_empty());
        assert!(!dir.join(status_name(&id)).exists());
    }

    #[test]
    fn malformed_public_linked_and_secret_records_cannot_enable_a_pair() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let pair = offline();
        let id = key(&pair);
        let path = dir.join(&id);
        let mut secret = pair.clone();
        secret[1] = "sftp://alice:secret@example.org/private".into();
        assert!(set(dir, &secret, true).is_err());
        assert_eq!(dir.read_dir().unwrap().count(), 0);
        set(dir, &pair, true).unwrap();
        let original = read(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(pairs(dir).unwrap().is_empty());
        write(dir, &id, &original.replace("/two", "/other")).unwrap();
        assert!(pairs(dir).unwrap().is_empty());
        write(dir, &id, &format!("{original}\nextra")).unwrap();
        assert!(pairs(dir).unwrap().is_empty());
        fs::remove_file(&path).unwrap();
        write(dir, "target", &original).unwrap();
        symlink("target", path).unwrap();
        assert!(pairs(dir).unwrap().is_empty());
    }

    #[test]
    fn disable_signals_an_in_flight_transfer() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let pair = offline();
        let id = key(&pair);
        set(dir, &pair, true).unwrap();
        let current = load(dir, &id).unwrap();
        let result = check(dir, &id, &current, |uri, cancel| {
            set(dir, &uri, false)?;
            let deadline = Instant::now() + Duration::from_secs(5);
            while !cancel.is_cancelled() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(cancel.is_cancelled());
            Err(io::ErrorKind::Interrupted.into())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn idle_and_offline_backoff_reset_after_activity() {
        let offline = Err(io::Error::other("offline"));
        assert_eq!(delay(0, &Ok(0)), 30);
        assert_eq!(delay(30, &Ok(0)), 60);
        assert_eq!(delay(300, &Ok(0)), 300);
        assert_eq!(delay(0, &offline), 60);
        assert_eq!(delay(900, &offline), 900);
        assert_eq!(delay(900, &Ok(4)), 15);
    }

    #[test]
    fn headless_worker_copies_only_enabled_pairs_and_exits_after_disable() {
        const TEST: &str = "sync::service::tests::headless_worker_copies_only_enabled_pairs_and_exits_after_disable";
        const CHILD: &str = "ODYSSEY_TEST_SYNC_SERVICE";
        if std::env::var_os(CHILD).is_none() {
            let fixture = tempfile::tempdir().unwrap();
            let root = fixture.path();
            fs::write(root.join("fixture"), []).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST, "--nocapture"])
                .current_dir(root)
                .env(CHILD, "1")
                .env("XDG_STATE_HOME", root.join("state"))
                .env("HOME", root)
                .env("GIO_USE_VFS", "local")
                .status()
                .unwrap();
            assert!(status.success() && root.join("complete").is_file());
            return;
        }
        let root = std::env::current_dir().unwrap();
        assert!(root.join("fixture").is_file());
        assert_eq!(super::super::state_root(), root.join("state"));
        let cancel = gio::Cancellable::new();
        let setup = |name: &str| {
            let folders = ["from", "to"].map(|side| root.join(name).join(side));
            for path in &folders {
                fs::create_dir_all(path).unwrap();
            }
            let uris = folders
                .each_ref()
                .map(|p| gio::File::for_path(p).uri().to_string());
            super::super::Plan::scan(uris.clone(), super::super::Mode::Safe, &cancel)
                .unwrap()
                .apply(&cancel)
                .unwrap();
            fs::write(folders[0].join("sentinel"), b"local changes").unwrap();
            uris
        };
        let pair = setup("enabled");
        let other = setup("disabled");
        set(&directory().unwrap(), &pair, true).unwrap();
        assert!(enabled(&pair) && !enabled(&other));
        let service = std::thread::spawn(run);
        let wait_until = |ready: &dyn Fn() -> bool| {
            let limit = Instant::now() + Duration::from_secs(10);
            while !ready() {
                assert!(Instant::now() < limit, "Headless service timed out");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait_until(&|| {
            list()
                .unwrap()
                .iter()
                .any(|(_, s)| s == tr("Up to date").as_str())
        });
        assert_eq!(
            fs::read(root.join("enabled/to/sentinel")).unwrap(),
            b"local changes"
        );
        assert!(!root.join("disabled/to/sentinel").exists());
        configure(&pair, false).unwrap();
        wait_until(&|| service.is_finished());
        service.join().unwrap().unwrap();
        assert!(list().unwrap().is_empty());
        fs::write(root.join("complete"), []).unwrap();
    }
}
