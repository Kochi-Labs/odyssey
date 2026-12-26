//! The Arch and Type 2 image builders share the verified desktop-install stage.
//! Extract into a second private directory before publishing anything.
use super::*;
use std::{
    io::{self, Read, Write},
    os::unix::fs::symlink,
};

fn check_host() -> Result<()> {
    if !cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu"
    )) {
        return Err("This package requires a native x86-64 GNU/Linux builder".into());
    }
    Ok(())
}

fn x86_64_elf(data: &[u8]) -> bool {
    data.starts_with(b"\x7fELF\x02\x01") && data.get(18..20) == Some(b"\x3e\0")
}

fn check_binary(root: &Path) -> Result<()> {
    let mut header = [0; 20];
    fs::File::open(root.join("usr/bin/odyssey"))?.read_exact(&mut header)?;
    if !x86_64_elf(&header) {
        return Err("Expected a native x86-64 Odyssey ELF executable".into());
    }
    Ok(())
}

// Compare the full payload, including file type and executable bits. Always
// inspect symlinks as links, so replacing a packaged file with a link fails.
fn compare(a: &Path, b: &Path) -> Result<()> {
    let source = fs::symlink_metadata(a)?;
    let result = fs::symlink_metadata(b)?;
    let matched = if source.file_type() != result.file_type() {
        false
    } else if source.is_dir() {
        for member in fs::read_dir(a)? {
            let member = member?;
            compare(&member.path(), &b.join(member.file_name()))?;
        }
        fs::read_dir(a)?.count() == fs::read_dir(b)?.count()
    } else if source.is_symlink() {
        fs::read_link(a)? == fs::read_link(b)?
    } else {
        source.is_file()
            && source.permissions().mode() & 0o111 == result.permissions().mode() & 0o111
            && source.len() == result.len()
            && fs::read(a)? == fs::read(b)?
    };
    if !matched {
        return Err(format!("Package payload changed at {}", b.display()).into());
    }
    Ok(())
}

// Arch prohibits hyphens in pkgver. Keep the suffix on the last number so
// vercmp orders 1.0.0rc1 before 1.0.0. Reject ambiguous prerelease formats.
fn arch_version(version: &str) -> Result<String> {
    if version.contains('+') {
        return Err("Arch builds require a version without build metadata".into());
    }
    match version.split_once('-') {
        Some((base, suffix)) => {
            let (tag, number) = suffix
                .split_once('.')
                .ok_or("Expected a numbered prerelease")?;
            if !matches!(tag, "alpha" | "beta" | "rc") || number.parse::<u32>().is_err() {
                return Err("Unsupported Arch prerelease".into());
            }
            Ok(format!("{base}{tag}{number}"))
        }
        None => Ok(version.to_owned()),
    }
}

fn verify_arch(root: &Path, extracted: &Path, version: &str) -> Result<()> {
    for entry in fs::read_dir(extracted)? {
        let entry = entry?;
        match entry.file_name().to_str() {
            Some("usr") if entry.file_type()?.is_dir() => {}
            Some(".BUILDINFO" | ".MTREE" | ".PKGINFO") if entry.file_type()?.is_file() => {}
            _ => return Err("Unexpected Arch package entry".into()),
        }
    }
    let manifest = fs::read_to_string(extracted.join(".PKGINFO"))?;
    for expected in [
        "pkgname = odyssey",
        "arch = x86_64",
        &format!("pkgver = {version}-1"),
    ] {
        if !manifest.lines().any(|line| line == expected) {
            return Err(format!("Missing Arch package metadata {expected}").into());
        }
    }
    compare(&root.join("usr"), &extracted.join("usr"))
}

fn pkgbuild(version: &str, full: bool) -> String {
    let optional = if full { " sqlite vte4" } else { "" };
    format!(
        r#"pkgname=odyssey
pkgver={version}
pkgrel=1
pkgdesc='Native GTK file manager for local folders and network shares'
arch=(x86_64)
url='https://github.com/Kochi-Labs/odyssey'
license=('GPL-3.0-only')
depends=(glibc gcc-libs gtk4 glib2 cairo pango gdk-pixbuf2{optional})
optdepends=('gvfs: desktop Trash and remote locations' 'gvfs-smb: SMB shares')
options=(!strip !debug)
package() {{
    cp -R --preserve=mode,timestamps "$startdir/root/usr" "$pkgdir/"
}}
"#
    )
}

impl Build<'_> {
    pub(super) fn arch(&self) -> Result<()> {
        check_host()?;
        if !fs::read_to_string("/etc/os-release")?
            .lines()
            .any(|s| matches!(s, "ID=arch" | "ID=\"arch\""))
        {
            return Err("Build the Arch package on Arch Linux with makepkg".into());
        }
        let version = arch_version(VERSION)?;
        if let Some((stable, _)) = VERSION.split_once('-')
            && capture(self.command("vercmp").args([&version, stable]))? != "-1"
        {
            return Err("Arch prerelease does not sort before stable".into());
        }
        let root = self.work.join("root");
        self.stage(&root, "arch")?;
        check_binary(&root)?;
        add_license(&root)?;
        fs::write(self.work.join("PKGBUILD"), pkgbuild(&version, self.full))?;
        // No dependency installation, downloads, root access or signing.
        run(self
            .command("makepkg")
            .current_dir(self.work)
            .env("PKGDEST", self.output)
            .env("BUILDDIR", self.work)
            .env("PKGEXT", ".pkg.tar.zst")
            .arg("--nosign"))?;
        let archive = self
            .output
            .join(format!("odyssey-{version}-1-x86_64.pkg.tar.zst"));
        if fs::read_dir(self.output)?.count() != 1 || !archive.symlink_metadata()?.is_file() {
            return Err("Expected a single Arch package".into());
        }
        let extracted = self.work.join("extracted");
        fs::create_dir(&extracted)?;
        run(self
            .command("bsdtar")
            .arg("-xf")
            .arg(&archive)
            .arg("-C")
            .arg(&extracted))?;
        verify_arch(&root, &extracted, &version)
    }

    pub(super) fn appimage(&self) -> Result<()> {
        check_host()?;
        let path = env::var_os("ODYSSEY_APPIMAGE_RUNTIME")
            .ok_or("Set ODYSSEY_APPIMAGE_RUNTIME to a verified standalone Type 2 runtime")?;
        let digest = env::var("ODYSSEY_APPIMAGE_RUNTIME_SHA256")
            .map_err(|_| "Set ODYSSEY_APPIMAGE_RUNTIME_SHA256 to its approved digest")?;
        let file = fs::File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err("Expected a regular AppImage runtime file".into());
        }
        let mut runtime = Vec::new();
        file.take(MAX_RUNTIME + 1).read_to_end(&mut runtime)?;
        check_runtime(&runtime, &digest)?;
        let root = self.work.join("Odyssey.AppDir");
        // Portable launchers intentionally use a relative command. The payload
        // verifier expects bin and share beneath the AppImage usr directory.
        self.stage(&root.join("usr"), "appimage")?;
        check_binary(&root)?;
        add_license(&root)?;
        appdir(&root)?;
        let image = self
            .output
            .join(format!("Odyssey-{VERSION}-x86_64.AppImage"));
        self.squash(&root, &image, &runtime)
    }

    fn squash(&self, root: &Path, image: &Path, runtime: &[u8]) -> Result<()> {
        let payload = self.work.join("odyssey.squashfs");
        run(self.command("mksquashfs").arg(root).arg(&payload).args([
            "-noappend",
            "-all-root",
            "-no-xattrs",
            "-no-progress",
            "-processors",
            "2",
            "-comp",
            "gzip",
        ]))?;
        // Type 2 images contain the unmodified runtime followed by SquashFS.
        let mut out = fs::File::create_new(image)?;
        out.write_all(runtime)?;
        io::copy(&mut fs::File::open(payload)?, &mut out)?;
        out.sync_all()?;
        let extracted = self.work.join("squashfs-root");
        run(self
            .command("unsquashfs")
            .args(["-quiet", "-no-progress", "-processors", "2", "-offset"])
            .arg(runtime.len().to_string())
            .arg("-dest")
            .arg(&extracted)
            .arg(image))?;
        compare(root, &extracted)?;
        out.set_permissions(fs::Permissions::from_mode(0o755))?;
        Ok(())
    }
}

// This is the reviewed ELF prefix alone. A complete AppImage supplied in its
// place would cause the loader to use the previous embedded filesystem.
const MAX_RUNTIME: u64 = 16 * 1024 * 1024;

fn check_runtime(data: &[u8], digest: &str) -> Result<()> {
    if data.len() < 64
        || data.len() as u64 > MAX_RUNTIME
        || !x86_64_elf(data)
        || data.get(8..11) != Some(b"AI\x02")
    {
        return Err("Expected an x86-64 Type 2 AppImage runtime".into());
    }
    // For a standard ELF64 Type 2 runtime, the section header table ends
    // exactly where the runtime expects the SquashFS superblock.
    let table = u64::from_le_bytes(data[40..48].try_into()?);
    let stride = u16::from_le_bytes(data[58..60].try_into()?);
    let sections = u16::from_le_bytes(data[60..62].try_into()?);
    if stride != 64
        || sections == 0
        || table < 64
        || table.checked_add(u64::from(stride) * u64::from(sections)) != Some(data.len() as u64)
    {
        return Err("Expected a standalone runtime ending at its ELF section table".into());
    }
    if glib::compute_checksum_for_data(glib::ChecksumType::Sha256, data).as_deref() != Some(digest)
    {
        return Err("AppImage runtime digest mismatch".into());
    }
    Ok(())
}

fn appdir(root: &Path) -> Result<()> {
    symlink("usr/bin/odyssey", root.join("AppRun"))?;
    let icon = format!("{APP}.svg");
    symlink(
        format!("usr/share/icons/hicolor/scalable/apps/{icon}"),
        root.join(&icon),
    )?;
    symlink(icon, root.join(".DirIcon"))?;
    // Host integration must launch this image, never activate a different
    // installed copy. Leave the verified inner desktop file untouched.
    let name = format!("{APP}.desktop");
    let launcher = fs::read_to_string(root.join("usr/share/applications").join(&name))?;
    fs::write(
        root.join(name),
        launcher.replace("DBusActivatable=true", "DBusActivatable=false"),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_stale_arch_metadata_and_unexpected_scripts() -> Result<()> {
        let source = tempfile::tempdir()?;
        let package = tempfile::tempdir()?;
        for root in [source.path(), package.path()] {
            fs::create_dir(root.join("usr"))?;
            fs::write(root.join("usr/odyssey"), "binary")?;
        }
        let valid = || verify_arch(source.path(), package.path(), "1.0.0");
        let info = package.path().join(".PKGINFO");
        let metadata = "pkgname = odyssey\narch = x86_64\npkgver = 1.0.0-1\n";
        fs::write(&info, metadata.replace("1.0.0", "1.0.0rc1"))?;
        assert!(valid().is_err());
        fs::write(&info, metadata)?;
        valid()?;
        fs::write(package.path().join(".INSTALL"), "")?;
        assert!(valid().is_err());
        Ok(())
    }

    #[test]
    fn distinguishes_stable_arch_versions_and_dependencies() -> Result<()> {
        assert_eq!(arch_version("1.0.0")?, "1.0.0");
        assert_eq!(arch_version("1.0.0-rc.1")?, "1.0.0rc1");
        assert_eq!(arch_version("0.1.0-alpha.2")?, "0.1.0alpha2");
        assert!(arch_version("1.0.0+unreviewed").is_err());
        assert!(arch_version("1.0.0-rc.2.test").is_err());
        let version = arch_version(VERSION)?;
        for full in [false, true] {
            let recipe = pkgbuild(&version, full);
            assert!(recipe.contains(&format!("pkgver={version}\n")));
            assert_eq!(recipe.contains("sqlite vte4"), full);
            assert!(recipe.contains("gtk4"));
            assert!(recipe.contains("!strip"));
            let mut file = tempfile::NamedTempFile::new()?;
            file.write_all(recipe.as_bytes())?;
            run(Command::new("bash").arg("-n").arg(file.path()))?;
        }
        Ok(())
    }

    #[test]
    fn requires_a_matching_type_2_runtime_pin() {
        let mut data = [0; 128];
        data[..6].copy_from_slice(b"\x7fELF\x02\x01");
        data[8..11].copy_from_slice(b"AI\x02");
        data[18] = 62;
        data[40] = 64;
        data[58] = 64;
        data[60] = 1;
        let digest = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &data).unwrap();
        assert!(check_runtime(&data, &digest).is_ok());
        assert!(check_runtime(&data, "").is_err());
        for index in [0, 4, 5, 8, 10, 18, 40, 58, 60] {
            let mut other = data;
            other[index] ^= 1;
            let pin = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &other).unwrap();
            assert!(check_runtime(&other, &pin).is_err());
        }
        let mut image = data.to_vec();
        image.extend_from_slice(b"hsqs");
        let pin = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &image).unwrap();
        assert!(check_runtime(&image, &pin).is_err());
    }

    #[test]
    fn rejects_altered_extractions_and_link_substitution() -> Result<()> {
        let from = tempfile::tempdir()?;
        let to = tempfile::tempdir()?;
        fs::write(from.path().join("odyssey"), b"a")?;
        assert!(compare(from.path(), to.path()).is_err());
        fs::write(to.path().join("odyssey"), b"b")?;
        assert!(compare(from.path(), to.path()).is_err());
        fs::write(to.path().join("odyssey"), b"a")?;
        compare(from.path(), to.path())?;
        symlink("odyssey", to.path().join("other"))?;
        assert!(compare(from.path(), to.path()).is_err());
        fs::write(from.path().join("other"), b"a")?;
        assert!(compare(from.path(), to.path()).is_err());
        Ok(())
    }

    fn prepare(root: &Path) -> Result<()> {
        for (name, bytes) in [
            ("usr/bin/odyssey".to_string(), "fixture"),
            (
                format!("usr/share/applications/{APP}.desktop"),
                include_str!("../../data/io.github.kochi_labs.Odyssey.desktop"),
            ),
            (
                format!("usr/share/icons/hicolor/scalable/apps/{APP}.svg"),
                include_str!("../../data/io.github.kochi_labs.Odyssey.svg"),
            ),
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, bytes)?;
        }
        fs::set_permissions(
            root.join("usr/bin/odyssey"),
            fs::Permissions::from_mode(0o755),
        )?;
        appdir(root)
    }

    #[test]
    fn portable_launcher_keeps_uri_arguments_and_local_activation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        prepare(dir)?;
        assert_eq!(
            fs::read_link(dir.join("AppRun"))?,
            Path::new("usr/bin/odyssey")
        );
        assert!(dir.join(".DirIcon").is_file());
        let name = format!("{APP}.desktop");
        let outer = fs::read_to_string(dir.join(&name))?;
        assert!(outer.contains("Exec=odyssey --desktop %U\n"));
        assert!(outer.contains("DBusActivatable=false\n"));
        let inner = fs::read_to_string(dir.join("usr/share/applications").join(name))?;
        assert!(inner.contains("DBusActivatable=true\n"));
        Ok(())
    }

    #[test]
    #[ignore = "requires squashfs-tools. Uses an inert prefix and never runs an image"]
    fn round_trip_squashfs() -> Result<()> {
        if env::var_os("ODYSSEY_TEST_SQUASHFS").is_none() {
            return Ok(());
        }
        let work = tempfile::tempdir()?;
        let build = Build {
            work: work.path(),
            output: work.path(),
            epoch: 1600000000,
            full: false,
        };
        let root = work.path().join("Odyssey.AppDir");
        prepare(&root)?;
        let image = work.path().join("test");
        let prefix = [0_u8; 4096];
        build.squash(&root, &image, &prefix)?;
        let bytes = fs::read(&image)?;
        assert_eq!(&bytes[..4096], &prefix);
        assert_eq!(&bytes[4096..4100], b"hsqs");
        assert_eq!(image.metadata()?.permissions().mode() & 0o777, 0o755);
        Ok(())
    }
}
