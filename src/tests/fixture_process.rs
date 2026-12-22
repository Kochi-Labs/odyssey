//! Standalone test process. Only the standard library and system C runtime
//! are available inside the preview sandbox.
use std::{
    env,
    fs::{self, File},
    io::Write,
    net::TcpStream,
    os::unix::ffi::OsStrExt,
    path::Path,
    process::{self, Command},
    thread,
    time::{Duration, Instant},
};

fn main() {
    let mut args = env::args_os();
    let program = args.next().unwrap();
    match Path::new(&program).file_name().unwrap().as_bytes() {
        b"recorder" => {
            let mut capture = File::create_new(args.next().unwrap()).unwrap();
            for arg in args {
                let bytes = arg.as_bytes();
                capture
                    .write_all(&(bytes.len() as u32).to_le_bytes())
                    .unwrap();
                capture.write_all(bytes).unwrap();
            }
            process::exit(7);
        }
        b"producer" => {
            let start = Instant::now();
            let mut lines = 0_u64;
            let mut out = std::io::stdout().lock();
            while !Path::new("stop").exists() && start.elapsed() < Duration::from_secs(90) {
                writeln!(out, "Odyssey terminal output {lines}").unwrap();
                out.flush().unwrap();
                lines += 1;
                thread::sleep(Duration::from_millis(10 * lines).saturating_sub(start.elapsed()));
            }
            write!(File::create_new("lines").unwrap(), "{lines}").unwrap();
        }
        b"probe" => {
            unsafe extern "C" {
                fn getppid() -> i32;
                fn setsid() -> i32;
            }
            let sentinel = args.next().unwrap();
            if sentinel == "lock" {
                // SAFETY: setsid takes no arguments and affects this process only.
                assert!(unsafe { setsid() } > 0);
                let input = File::open("/input").unwrap();
                input.lock().unwrap();
                thread::sleep(Duration::from_secs(5));
                return;
            }
            assert!(process::id() > 1);
            // SAFETY: getppid takes no arguments and returns the parent PID.
            assert_eq!(unsafe { getppid() }, 1);
            for key in [
                "HOME",
                "DBUS_SESSION_BUS_ADDRESS",
                "DISPLAY",
                "WAYLAND_DISPLAY",
            ] {
                assert!(env::var_os(key).is_none());
            }
            assert!(!Path::new(&sentinel).exists());
            assert!(!Path::new("/etc/passwd").exists());
            let port = args
                .next()
                .unwrap()
                .to_str()
                .unwrap()
                .parse::<u16>()
                .unwrap();
            assert!(TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).is_err());
            assert_eq!(fs::read("/input").unwrap(), b"selected");
            // The descendant is in a different session so killing the
            // immediate child's process group alone cannot free its lock.
            assert!(
                Command::new("/probe")
                    .arg("lock")
                    .status()
                    .unwrap()
                    .success()
            );
        }
        _ => panic!("unknown fixture"),
    }
}
