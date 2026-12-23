//! One frozen list of release inputs and expected package/desktop/session combinations.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

const NATIVE: [(&str, &str); 7] = [
    ("fedora-rpm", "KDE"),
    ("fedora-rpm", "GNOME"),
    ("debian-deb", "XFCE"),
    ("ubuntu-deb", "GNOME"),
    ("linuxmint-deb", "CINNAMON"),
    ("arch", "HYPRLAND"),
    ("arch", "SWAY"),
];

fn required() -> impl Iterator<Item = (&'static str, &'static str)> {
    NATIVE.into_iter().chain(
        DESKTOPS
            .into_iter()
            .flat_map(|(name, ..)| [("flatpak", name), ("appimage", name)]),
    )
}

pub(super) fn supported(target: &str) -> bool {
    required().any(|(package, _)| package == target)
}

fn hash(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
        .ok_or_else(|| "Expected a lowercase SHA-256 digest".into())
}

pub(super) struct Matrix(BTreeMap<String, Value>);

impl Matrix {
    pub(super) fn read(path: &Path) -> Result<Self> {
        let bytes = read_regular(path)?;
        let digest = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &bytes)
            .ok_or("SHA-256 unavailable")?;
        let manifest: Value = serde_json::from_slice(&bytes)?;
        let source = hash(&manifest["source"])?;
        let lock = hash(&manifest["lock"])?;
        let mut entries = BTreeMap::new();
        let mut binaries = BTreeMap::new();
        let mut missing: BTreeSet<_> = required().collect();
        for claim in manifest["claims"]
            .as_array()
            .ok_or("Missing claims array")?
        {
            let target = claim["target"].as_str().ok_or("Missing target")?;
            let name = claim["desktop"].as_str().ok_or("Missing desktop")?;
            let session = claim["session"].as_str().ok_or("Missing session")?;
            if !required().any(|pair| pair == (target, name)) || !valid_session(name, session) {
                return Err(format!("Unsupported claim {target}/{name}/{session}").into());
            }
            missing.remove(&(target, name));
            let key = format!("{target}-{name}-{session}");
            let artifact = hash(&claim["artifact"])?;
            let binary = hash(&claim["binary"])?;
            if binaries
                .insert(artifact, binary)
                .is_some_and(|prior| prior != binary)
            {
                return Err(
                    format!("Conflicting executable hashes for artifact {artifact}").into(),
                );
            }
            let record = json!({
                "manifest": digest.as_str(), "source": source, "lock": lock,
                "target":target, "desktop":name, "session":session,
                "artifact":artifact, "binary":binary,
            });
            if entries.insert(key.clone(), record).is_some() {
                return Err(format!("Duplicate claim {key}").into());
            }
        }
        if !missing.is_empty() {
            return Err(format!("Missing release claims: {missing:?}").into());
        }
        Ok(Self(entries))
    }

    pub(super) fn select(&self, key: &str, binary: &str, artifact: &Path) -> Result<&Value> {
        let record = self
            .0
            .get(key)
            .ok_or_else(|| format!("Undeclared claim {key}"))?;
        if record["binary"] != binary || record["artifact"] != digest(artifact)? {
            return Err(format!("Binary or artifact differs from the manifest for {key}").into());
        }
        Ok(record)
    }

    pub(super) fn verify(&self, folder: &Path) -> Result<()> {
        let mut expected = BTreeSet::new();
        let mut payloads = BTreeMap::new();
        for (key, record) in &self.0 {
            let path = folder.join(format!("{key}.json"));
            let report = read_json(&path).map_err(|e| format!("Missing or invalid {key}: {e}"))?;
            let target = record["target"].as_str().unwrap();
            let payload = hash(&report["payload"])
                .map_err(|_| format!("Invalid installed payload digest for {key}"))?;
            if payloads
                .insert(record["artifact"].as_str().unwrap(), payload.to_owned())
                .is_some_and(|prior| prior != payload)
            {
                return Err(
                    format!("Different installed files for the same package at {key}").into(),
                );
            }
            if report["release"] != *record
                || report["session"] != record["session"]
                || report["peer"].as_str().is_none_or(|s| s.trim().is_empty())
                || report["previous"].as_str().is_none_or(|s| s == HANDLER)
                || !valid_host(target, report["host"].as_str().unwrap_or_default())
                || !complete(
                    &report,
                    record["desktop"].as_str().unwrap(),
                    record["binary"].as_str().unwrap(),
                    portable(target),
                )
            {
                return Err(format!("Incomplete or mismatched results for {key}").into());
            }
            expected.insert(path);
        }
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            if !expected.contains(&path) {
                return Err(format!("Unexpected or duplicate report {}", path.display()).into());
            }
        }
        Ok(())
    }
}

pub(super) fn valid_host(target: &str, host: &str) -> bool {
    !host.is_empty() && (portable(target) || target.split('-').next() == Some(host))
}
