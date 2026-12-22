//! Test-only helpers for the loopback shares and delayed WebDAV benchmarks.
#[path = "network-fixture/dav.rs"]
mod dav;

use std::{
    env,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Resolve the test executable before the shell fixtures replace HOME. Cargo
// owns the target path, hash suffix and profile, even with a custom target dir.
fn executable(messages: &[u8]) -> Result<PathBuf> {
    let mut path = None;
    for message in serde_json::Deserializer::from_slice(messages).into_iter::<serde_json::Value>() {
        let message = message?;
        if message["reason"] == "compiler-artifact"
            && message["target"]["name"] == "odyssey"
            && message["profile"]["test"] == true
            && let Some(file) = message["executable"].as_str()
            && path.replace(PathBuf::from(file)).is_some()
        {
            return Err("multiple Odyssey test executables".into());
        }
    }
    path.ok_or_else(|| "missing Odyssey test executable".into())
}

fn test_binary(release: bool) -> Result<PathBuf> {
    let mut cargo = Command::new(env!("CARGO"));
    cargo.args([
        "test",
        "--locked",
        "--bin",
        "odyssey",
        "--no-run",
        "--message-format=json-render-diagnostics",
    ]);
    if release {
        cargo.arg("--release");
    }
    let build = cargo.stderr(Stdio::inherit()).output()?;
    if !build.status.success() {
        return Err("could not build Odyssey tests".into());
    }
    executable(&build.stdout)
}

// A second AT-SPI launcher can replace the login session's live socket
// if dbus-run-session and its activated services inherit the same runtime.
fn private_session(runtime: &Path) -> Command {
    let mut command = Command::new("dbus-run-session");
    if let (Some(base), Some(display)) = (
        env::var_os("XDG_RUNTIME_DIR"),
        env::var_os("WAYLAND_DISPLAY"),
    ) {
        command.env("WAYLAND_DISPLAY", PathBuf::from(base).join(display));
    }
    command
        .env("XDG_RUNTIME_DIR", runtime)
        .env_remove("AT_SPI_BUS_ADDRESS");
    command
}

fn measure(test: &str) -> Result<()> {
    let binary = test_binary(true)?;
    for count in [1_000, 100_000] {
        dav::measure(count, |port| {
            use std::os::unix::fs::PermissionsExt;
            let runtime = tempfile::Builder::new()
                .prefix("odyssey-dav-")
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir()?;
            let status = private_session(runtime.path())
                .arg("--")
                .arg(&binary)
                .args(["--ignored", "--exact", test, "--nocapture"])
                .env("ODYSSEY_MEASURE_DAV_PORT", port.to_string())
                .env("ODYSSEY_MEASURE_COUNT", count.to_string())
                .status()?;
            if !status.success() {
                return Err(format!("{test} failed at {count} entries ({status})").into());
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn wait_samba(port: u16) -> Result<()> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("Samba failed to start".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["path"] => println!("{}", env::current_exe()?.display()),
        ["test-binary"] => println!("{}", test_binary(false)?.display()),
        ["port"] => println!("{}", TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?.port()),
        ["wait-samba", port] => wait_samba(port.parse()?)?,
        ["serve-davs", port] => dav::authenticated(port.parse()?)?,
        ["serve-dav-download", port] => dav::serve_download(port.parse()?)?,
        ["measure"] => measure("network::tests::delayed_listing")?,
        ["measure", "--search"] => measure("search::walk::delayed_remote")?,
        _ => return Err("usage: network-fixture measure [--search] | path | test-binary | port | wait-samba PORT | serve-davs PORT | serve-dav-download PORT".into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locate_only_the_odyssey_test_artifact() {
        let test = r#"{"reason":"compiler-artifact","target":{"name":"odyssey"},"profile":{"test":true},"executable":"/tmp/custom path/odyssey-hash"}"#;
        let other = r#"{"reason":"compiler-artifact","target":{"name":"odyssey"},"profile":{"test":false},"executable":"/tmp/odyssey"}"#;
        assert_eq!(
            executable(format!("{other}\n{test}").as_bytes()).unwrap(),
            PathBuf::from("/tmp/custom path/odyssey-hash")
        );
        assert!(executable(other.as_bytes()).is_err());
        assert!(executable(format!("{test}\n{test}").as_bytes()).is_err());
    }

    #[test]
    fn gtk_benchmark_does_not_reuse_the_desktop_accessibility_socket() {
        use std::ffi::OsStr;
        let runtime = Path::new("/tmp/private-session");
        let cmd = private_session(runtime);
        let env: std::collections::HashMap<_, _> = cmd.get_envs().collect();
        assert_eq!(
            env.get(OsStr::new("XDG_RUNTIME_DIR")),
            Some(&Some(runtime.as_os_str()))
        );
        assert_eq!(env.get(OsStr::new("AT_SPI_BUS_ADDRESS")), Some(&None));
    }

    #[test]
    fn samba_wait_detects_a_listening_socket() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        wait_samba(listener.local_addr().unwrap().port()).unwrap();
    }
}
