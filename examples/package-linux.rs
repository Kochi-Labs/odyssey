//! Build locally on the distribution and architecture intended for release.
use gtk::glib;
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const APP: &str = "io.github.kochi_labs.Odyssey";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const USAGE: &str = "Usage: package-linux deb|rpm|flatpak [output-directory]";

fn run(command: &mut Command) -> Result<()> {
    let status = command.status()?;
    if !status.success() {
        return Err(format!("{command:?} failed ({status})").into());
    }
    Ok(())
}

fn capture(command: &mut Command) -> Result<String> {
    let out = command.stderr(Stdio::inherit()).output()?;
    if !out.status.success() {
        return Err(format!("{command:?} failed ({})", out.status).into());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

// Compare numeric version components so 2.9 never sorts after 2.38.
fn glibc_floor(versions: &str) -> Result<&str> {
    versions
        .split_whitespace()
        .filter_map(|word| word.strip_prefix("GLIBC_"))
        .filter_map(|v| {
            let parts = v
                .split('.')
                .map(str::parse::<u32>)
                .collect::<std::result::Result<Vec<_>, _>>()
                .ok()?;
            (parts.len() >= 2).then_some((parts, v))
        })
        .max()
        .map(|(_, v)| v)
        .ok_or_else(|| "No glibc version found in the release binary".into())
}

struct Build<'a> {
    work: &'a Path,
    output: &'a Path,
    epoch: i64,
}

impl Build<'_> {
    fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("SOURCE_DATE_EPOCH", self.epoch.to_string());
        cmd
    }

    fn stage(&self, dest: &Path, flatpak: bool) -> Result<()> {
        // Ask Cargo for the actual path, including any configured target directory.
        let artifacts = capture(self.command(env!("CARGO")).args([
            "build",
            "--release",
            "--locked",
            "--bin",
            "odyssey",
            "--message-format=json-render-diagnostics",
        ]))?;
        let binary = artifacts
            .lines()
            .rev()
            .find_map(|line| {
                let item = serde_json::from_str::<serde_json::Value>(line).ok()?;
                if item["reason"] == "compiler-artifact" && item["target"]["name"] == "odyssey" {
                    item["executable"].as_str().map(PathBuf::from)
                } else {
                    None
                }
            })
            .ok_or("Cargo did not report an Odyssey executable")?;
        let mut installer = self.command(env!("CARGO"));
        installer
            .args([
                "run",
                "--locked",
                "--example",
                "desktop-install",
                "--",
                "stage",
                "--binary",
            ])
            .arg(binary)
            .arg("--destdir")
            .arg(dest);
        if flatpak {
            installer.arg("--flatpak");
        }
        run(&mut installer)
    }

    fn flatpak(&self) -> Result<()> {
        let arch = capture(self.command("flatpak").arg("--default-arch"))?;
        let runtime = format!("org.gnome.Platform/{arch}/50");
        run(self
            .command("flatpak")
            .args(["info", &runtime])
            .stdout(Stdio::null()))?;
        let app = self.work.join("app");
        let repo = self.work.join("repo");
        self.stage(&app.join("files"), true)?;
        fs::write(
            app.join("metadata"),
            format!("[Application]\nname={APP}\nruntime={runtime}\nsdk=org.gnome.Sdk/{arch}/50\n"),
        )?;
        run(self
            .command("flatpak")
            .args(["build", "--runtime", "--unshare=network"])
            .arg(&app)
            .args(["/app/bin/odyssey", "--version"]))?;
        // Home and GVfs only. Keep unrestricted host and session bus access disabled.
        run(self
            .command("flatpak")
            .args([
                "build-finish",
                "--command=odyssey",
                "--share=ipc",
                "--socket=wayland",
                "--socket=fallback-x11",
                "--device=dri",
                "--filesystem=home",
                "--filesystem=xdg-run/gvfsd",
                "--talk-name=org.gtk.vfs.*",
            ])
            .arg(&app))?;
        let timestamp = glib::DateTime::from_unix_utc(self.epoch)?.format("%Y-%m-%dT%H:%M:%SZ")?;
        run(self
            .command("flatpak")
            .arg("build-export")
            .arg(format!("--timestamp={timestamp}"))
            .arg(&repo)
            .arg(app)
            .arg("stable"))?;
        run(self
            .command("flatpak")
            .arg("build-bundle")
            .arg(repo)
            .arg(
                self.output
                    .join(format!("odyssey-{VERSION}-{arch}.flatpak")),
            )
            .args([APP, "stable"]))
    }

    fn rpm(&self, root: &Path) -> Result<()> {
        let mut rpm = self.command("rpmbuild");
        rpm.arg("-bb");
        for (name, path) in [
            ("_tmppath", self.work),
            ("_topdir", &self.work.join("rpm")),
            ("_rpmdir", self.output),
            ("odyssey_stage", root),
        ] {
            let value = path.to_str().ok_or("RPM requires UTF-8 paths")?;
            if value.contains(['%', '\n', '\r']) {
                return Err("Unsupported character in RPM macro path".into());
            }
            rpm.arg("--define").arg(format!("{name} {value}"));
        }
        run(rpm
            .arg("--define")
            .arg(format!("odyssey_version {VERSION}"))
            .arg("packaging/odyssey.spec"))
    }

    fn deb_dependencies(&self, root: &Path) -> Result<String> {
        // Use Debian's symbol-level dependencies on its native distribution.
        if fs::metadata("/var/lib/dpkg/status").is_ok_and(|m| m.len() > 0) {
            fs::create_dir(self.work.join("debian"))?;
            fs::write(
                self.work.join("debian/control"),
                "Source: odyssey\nSection: utils\n",
            )?;
            let deps = capture(
                self.command("dpkg-shlibdeps")
                    .current_dir(self.work)
                    .args(["-O", "root/usr/bin/odyssey"]),
            )?;
            let deps = deps
                .strip_prefix("shlibs:Depends=")
                .filter(|s| !s.is_empty())
                .ok_or("Missing Debian dependency list")?;
            return Ok(deps.to_owned());
        }
        // Cross-distro preview only. Enforce the actual glibc floor.
        let versions = capture(
            self.command("readelf")
                .arg("--version-info")
                .arg(root.join("usr/bin/odyssey")),
        )?;
        let floor = glibc_floor(&versions)?;
        Ok(format!(
            "libgtk-4-1, libglib2.0-0t64 | libglib2.0-0, libc6 (>= {floor}), libgcc-s1"
        ))
    }

    fn deb(&self, root: &Path) -> Result<()> {
        let arch = capture(self.command("dpkg").arg("--print-architecture"))?;
        let deps = self.deb_dependencies(root)?;
        let maintainer = env::var("DEB_MAINTAINER")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Kochi Labs".into());
        if maintainer.contains(['\n', '\r']) {
            return Err("DEB_MAINTAINER must fit on one line".into());
        }
        fs::create_dir(root.join("DEBIAN"))?;
        fs::write(
            root.join("DEBIAN/control"),
            format!(
                "Package: odyssey
Version: {VERSION}-1
Architecture: {arch}
Section: utils
Priority: optional
Maintainer: {maintainer}
Depends: {deps}
Recommends: gvfs, gvfs-backends
Description: Native GTK file manager for local folders and network shares
"
            ),
        )?;
        run(self
            .command("dpkg-deb")
            .args(["--root-owner-group", "--build"])
            .arg(root)
            .arg(self.output.join(format!("odyssey_{VERSION}-1_{arch}.deb"))))
    }
}

fn package(format: &str, output: PathBuf) -> Result<()> {
    fs::create_dir_all(&output)?;
    let output = output.canonicalize()?;
    let work = tempfile::tempdir()?;
    let epoch = match env::var("SOURCE_DATE_EPOCH") {
        Ok(text) if !text.is_empty() => text.parse()?,
        _ => capture(
            Command::new("git")
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .args(["log", "-1", "--format=%ct"]),
        )?
        .parse()?,
    };
    let build = Build {
        work: &work.path().canonicalize()?,
        output: &output,
        epoch,
    };
    if format == "flatpak" {
        return build.flatpak();
    }
    let root = build.work.join("root");
    build.stage(&root, false)?;
    let docs = root.join("usr/share/doc/odyssey");
    fs::create_dir_all(&docs)?;
    let license = docs.join("copyright");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("LICENSE"),
        &license,
    )?;
    fs::set_permissions(license, fs::Permissions::from_mode(0o644))?;
    if format == "rpm" {
        build.rpm(&root)
    } else {
        build.deb(&root)
    }
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let format = args.next();
    let output = args
        .next()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/packages"));
    let Some(format @ ("rpm" | "deb" | "flatpak")) = format
        .as_deref()
        .and_then(|v| v.to_str())
        .filter(|_| args.next().is_none())
    else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match package(format, output) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_highest_numeric_glibc_version() {
        let info =
            "Name: GLIBC_2.9 Flags: none\nName: GLIBC_2.38\nName: GLIBC_2.2.5\nGLIBC_PRIVATE";
        assert_eq!(glibc_floor(info).unwrap(), "2.38");
        assert!(glibc_floor("GLIBC_PRIVATE GLIBC_2.bad").is_err());
    }
}
