use std::{collections::BTreeMap, fs, io, path::PathBuf};

pub(super) fn power() -> io::Result<BTreeMap<String, String>> {
    let mut paths = vec![
        PathBuf::from("/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference"),
        PathBuf::from("/sys/firmware/acpi/platform_profile"),
    ];
    match fs::read_dir("/sys/class/power_supply") {
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                if entry.file_name().as_encoded_bytes().starts_with(b"BAT") {
                    paths.push(entry.path().join("status"));
                } else if fs::read_to_string(entry.path().join("type"))?.trim() == "Mains" {
                    paths.push(entry.path().join("online"));
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut settings = BTreeMap::new();
    for path in paths {
        if path.try_exists()? {
            settings.insert(
                path.display().to_string(),
                fs::read_to_string(path)?.trim().to_owned(),
            );
        }
    }
    Ok(settings)
}
