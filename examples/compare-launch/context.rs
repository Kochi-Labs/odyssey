//! Freeze run settings and input identities for the controlled launch series.
use super::*;
use std::{io::Read, path::Path};

pub(super) fn digest(path: impl AsRef<Path>) -> Result<glib::GString> {
    let mut file = fs::File::open(path)?;
    let mut hash = glib::Checksum::new(glib::ChecksumType::Sha256).ok_or("SHA256 unavailable")?;
    let mut buffer = [0; 64 * 1024];
    let mut empty = true;
    loop {
        match file.read(&mut buffer) {
            Ok(0) if empty => return Err("empty launch input".into()),
            Ok(0) => break,
            Ok(n) => {
                empty = false;
                hash.update(&buffer[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(hash.string().ok_or("SHA256 unavailable")?.into())
}

pub(super) fn write(args: &[OsString], harness: &Path) -> Result<ExitCode> {
    let [
        output,
        base_source,
        base_binary,
        new_source,
        new_binary,
        settings @ ..,
    ] = args
    else {
        return Err(HELP.into());
    };
    let mut context = json!({});
    let mut args = settings.iter();
    while let Some(option) = args.next() {
        let key = option
            .to_str()
            .and_then(|o| o.strip_prefix("--"))
            .ok_or(HELP)?
            .replace('-', "_");
        if !assessment::CONDITIONS.contains(&key.as_str()) || context.get(&key).is_some() {
            return Err(format!("unexpected or duplicate setting {option:?}").into());
        }
        let value = args.next().and_then(|v| v.to_str()).ok_or(HELP)?.trim();
        context[key] = json!(value);
    }
    context["kernel"] = json!(fs::read_to_string("/proc/sys/kernel/osrelease")?.trim());
    context["architecture"] = json!(env::consts::ARCH);
    let smoke = harness.with_file_name("smoke-linux");
    for (key, path) in [
        ("baseline_source", Path::new(base_source)),
        ("baseline_binary", Path::new(base_binary)),
        ("candidate_source", Path::new(new_source)),
        ("candidate_binary", Path::new(new_binary)),
        ("smoke_sha256", &smoke),
        ("harness_sha256", harness),
    ] {
        context[key] = json!(digest(path)?.as_str());
    }
    assessment::check_context(
        &context,
        [
            context["baseline_binary"].as_str().ok_or(HELP)?,
            context["candidate_binary"].as_str().ok_or(HELP)?,
        ],
    )?;
    let mut file = fs::File::create_new(output)?;
    serde_json::to_writer_pretty(&mut file, &context)?;
    writeln!(file)?;
    Ok(ExitCode::SUCCESS)
}

#[test]
fn frozen_settings_round_trip_and_never_replace_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let harness = dir.path().join("compare-launch");
    let smoke = dir.path().join("smoke-linux");
    let out = dir.path().join("launch.json");
    fs::write(&harness, b"abc").unwrap();
    fs::write(&smoke, vec![0x74; 65537]).unwrap();
    let mut args = [&out, &smoke, &harness, &harness, &smoke]
        .map(|p| p.as_os_str().to_owned())
        .to_vec();
    for key in assessment::CONDITIONS {
        args.push(format!("--{}", key.replace('_', "-")).into());
        args.push(" test ".into());
    }
    assert!(write(&args[..args.len() - 2], &harness).is_err());
    assert!(!out.exists());
    assert_eq!(write(&args, &harness).unwrap(), ExitCode::SUCCESS);
    let contents = fs::read(&out).unwrap();
    let value: Value = serde_json::from_slice(&contents).unwrap();
    let expected =
        glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &fs::read(&smoke).unwrap())
            .unwrap();
    assessment::check_context(
        &value,
        [
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            expected.as_str(),
        ],
    )
    .unwrap();
    assert_eq!(value["thermal_policy"], "test");
    assert_eq!(value["harness_sha256"], value["baseline_binary"]);
    assert_eq!(value["smoke_sha256"], value["candidate_binary"]);
    assert!(write(&args, &harness).is_err());
    assert_eq!(fs::read(out).unwrap(), contents);
    fs::write(&smoke, []).unwrap();
    assert!(digest(&smoke).is_err());
}
