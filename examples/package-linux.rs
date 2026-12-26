//! Build locally on the distribution and architecture intended for release.
#[path = "package-linux/extra.rs"]
mod extra;
use gtk::glib;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const APP: &str = "io.github.kochi_labs.Odyssey";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const USAGE: &str = "Usage: package-linux deb|rpm|flatpak|arch|appimage [output-directory]";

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

// Both RPM and Debian order a tilde before the corresponding stable release.
// Cargo validates SemVer and forbids tildes. RPM also forbids embedded hyphens.
fn native_version(version: &str) -> String {
    version.replace('-', "~")
}

fn flatpak_branch(version: &str) -> &'static str {
    if version.split('+').next().unwrap().contains('-') {
        "beta"
    } else {
        "stable"
    }
}

// Builders may truncate their output. Give them a private directory and
// publish completed files without replacing another build, even concurrently.
fn publish(staged: &Path, output: &Path) -> Result<()> {
    let entries = fs::read_dir(staged)?.collect::<std::io::Result<Vec<_>>>()?;
    if entries.is_empty() {
        return Err("No package produced".into());
    }
    for item in entries {
        let dest = output.join(item.file_name());
        if item.file_type()?.is_dir() {
            // rpmbuild creates a subdirectory per architecture.
            if !dest.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                fs::create_dir(&dest)?;
            }
            publish(&item.path(), &dest)?;
        } else if item.file_type()?.is_file() {
            renameat_with(CWD, item.path(), CWD, &dest, RenameFlags::NOREPLACE)
                .map_err(|e| format!("Cannot create {}: {e}", dest.display()))?;
            println!("Created {}", dest.display());
        } else {
            return Err("Unexpected package output".into());
        }
    }
    Ok(())
}

struct Build<'a> {
    work: &'a Path,
    output: &'a Path,
    epoch: i64,
    full: bool,
}

impl Build<'_> {
    fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("SOURCE_DATE_EPOCH", self.epoch.to_string());
        cmd
    }

    fn stage(&self, dest: &Path, target: &str) -> Result<()> {
        // Ask Cargo for the actual path, including any configured target directory.
        let mut build = self.command(env!("CARGO"));
        // Panic locations survive symbol stripping, including registry paths.
        // Apply remapping to the packaged binary and its dependencies only.
        let home = env::var("HOME")?;
        let mut flags = env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_else(|_| {
            env::var("RUSTFLAGS")
                .unwrap_or_default()
                .split_ascii_whitespace()
                .collect::<Vec<_>>()
                .join("\x1f")
        });
        for (from, to) in [
            (home.clone(), "/build"),
            (
                env::var("CARGO_HOME").unwrap_or_else(|_| format!("{home}/.cargo")),
                "/cargo",
            ),
            (env!("CARGO_MANIFEST_DIR").to_owned(), "/src/odyssey"),
        ] {
            if from.is_empty() || from.contains(['=', '\x1f']) {
                return Err("Unsupported build path for source remapping".into());
            }
            if !flags.is_empty() {
                flags.push('\x1f');
            }
            flags.push_str(&format!("--remap-path-prefix={from}={to}"));
        }
        build.env("CARGO_ENCODED_RUSTFLAGS", flags);
        build.args([
            "build",
            "--release",
            "--locked",
            "--bin",
            "odyssey",
            "--message-format=json-render-diagnostics",
        ]);
        if self.full {
            build.args(["--features", "content-index,terminal-panel"]);
        }
        let artifacts = capture(&mut build)?;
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
        let installed = if matches!(target, "flatpak" | "appimage") {
            installer.arg("--flatpak");
            dest.join("bin/odyssey")
        } else {
            dest.join("usr/bin/odyssey")
        };
        run(&mut installer)?;
        // On Arch a short-lived GIO launcher can exit before its initial
        // Open reaches the newly activated service. Exec forwards the same
        // URIs through Odyssey's normal single-instance desktop entry.
        if target == "arch" {
            let launcher = dest.join(format!("usr/share/applications/{APP}.desktop"));
            let text = fs::read_to_string(&launcher)?;
            fs::write(
                launcher,
                text.replace("DBusActivatable=true", "DBusActivatable=false"),
            )?;
        }
        run(self
            .command(env!("CARGO"))
            .args([
                "run",
                "--locked",
                "--example",
                "desktop-release",
                "--",
                "verify-payload",
                target,
            ])
            .arg(installed))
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
        self.stage(&app.join("files"), "flatpak")?;
        let branch = flatpak_branch(VERSION);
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
            .arg(branch))?;
        run(self
            .command("flatpak")
            .arg("build-bundle")
            .arg(repo)
            .arg(
                self.output
                    .join(format!("odyssey-{VERSION}-{arch}.flatpak")),
            )
            .args([APP, branch]))
    }

    fn rpm(&self, root: &Path) -> Result<()> {
        let mut rpm = self.command("rpmbuild");
        rpm.args(["-bb", "--define", "_buildhost odyssey-builder"]);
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
            .arg(format!("odyssey_full {}", u8::from(self.full)))
            .arg("--define")
            .arg(format!("odyssey_version {}", native_version(VERSION)))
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
        let sqlite = if self.full { ", libsqlite3-0" } else { "" };
        Ok(format!(
            "libgtk-4-1, libglib2.0-0t64 | libglib2.0-0, libc6 (>= {floor}), libgcc-s1{sqlite}"
        ))
    }

    fn deb(&self, root: &Path) -> Result<()> {
        let arch = capture(self.command("dpkg").arg("--print-architecture"))?;
        let version = native_version(VERSION);
        let mut deps = self.deb_dependencies(root)?;
        if self.full {
            // VTE is loaded on demand, so dpkg-shlibdeps cannot infer it.
            deps.push_str(", libvte-2.91-gtk4-0");
        }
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
Version: {version}-1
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
            .arg(self.output.join(format!("odyssey_{version}-1_{arch}.deb"))))
    }
}

fn package(format: &str, output: PathBuf, full: bool) -> Result<()> {
    fs::create_dir_all(&output)?;
    let output = output.canonicalize()?;
    let work = tempfile::tempdir()?;
    // Keep staged files on the output filesystem for atomic renames.
    let staged = tempfile::tempdir_in(&output)?;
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
        output: staged.path(),
        epoch,
        full,
    };
    match format {
        "flatpak" => build.flatpak()?,
        "arch" => build.arch()?,
        "appimage" => build.appimage()?,
        _ => build_native(&build, format)?,
    }
    publish(staged.path(), &output)
}

fn build_native(build: &Build<'_>, format: &str) -> Result<()> {
    let root = build.work.join("root");
    build.stage(
        &root,
        if format == "rpm" {
            "fedora-rpm"
        } else {
            "debian-deb"
        },
    )?;
    add_license(&root)?;
    if format == "rpm" {
        build.rpm(&root)
    } else {
        build.deb(&root)
    }
}

fn add_license(root: &Path) -> Result<()> {
    let docs = root.join("usr/share/doc/odyssey");
    fs::create_dir_all(&docs)?;
    let license = docs.join("copyright");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("LICENSE"),
        &license,
    )?;
    fs::set_permissions(license, fs::Permissions::from_mode(0o644))?;
    Ok(())
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let format = args.next();
    let output = args
        .next()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/packages"));
    let Some(format @ ("rpm" | "deb" | "flatpak" | "arch" | "appimage")) = format
        .as_deref()
        .and_then(|v| v.to_str())
        .filter(|_| args.next().is_none())
    else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let full = match env::var("ODYSSEY_PACKAGE_PROFILE").as_deref() {
        Ok("default" | "") | Err(env::VarError::NotPresent) => false,
        Ok("full") if matches!(format, "flatpak" | "appimage") => {
            eprintln!("The full native profile needs a separately qualified {format} runtime.");
            return ExitCode::from(2);
        }
        Ok("full") => true,
        _ => {
            eprintln!("ODYSSEY_PACKAGE_PROFILE must be default or full");
            return ExitCode::from(2);
        }
    };
    match package(format, output, full) {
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
    fn separates_preview_and_stable_releases() {
        assert_eq!(native_version("0.1.0-alpha.1"), "0.1.0~alpha.1");
        assert_eq!(native_version("0.1.0"), "0.1.0");
        assert_eq!(flatpak_branch("0.1.0-alpha.1"), "beta");
        assert_eq!(flatpak_branch("0.1.0"), "stable");
    }

    #[test]
    fn packages_never_overwrite_existing_outputs() -> Result<()> {
        for name in [
            "odyssey.deb",
            "x86_64/odyssey.rpm",
            "odyssey.flatpak",
            "odyssey.pkg.tar.zst",
            "odyssey.AppImage",
        ] {
            let output = tempfile::tempdir()?;
            let staged = tempfile::tempdir_in(output.path())?;
            let source = staged.path().join(name);
            fs::create_dir_all(source.parent().unwrap())?;
            fs::write(&source, b"first build")?;
            publish(staged.path(), output.path())?;
            fs::write(&source, b"second build")?;
            assert!(publish(staged.path(), output.path()).is_err());
            assert_eq!(fs::read(output.path().join(name))?, b"first build");
        }
        Ok(())
    }

    #[test]
    fn uses_highest_numeric_glibc_version() {
        let info =
            "Name: GLIBC_2.9 Flags: none\nName: GLIBC_2.38\nName: GLIBC_2.2.5\nGLIBC_PRIVATE";
        assert_eq!(glibc_floor(info).unwrap(), "2.38");
        assert!(glibc_floor("GLIBC_PRIVATE GLIBC_2.bad").is_err());
    }
}
