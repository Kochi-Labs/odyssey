//! Isolated, opt-in first paint diagnostic. No dependencies or network.
//! cargo run --release --example first_paint -- path/to/odyssey.exe 1000 3
use std::{env, fs, io, path::PathBuf, process::Command};

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 3 {
        return Err(io::Error::other("Expected executable, count, rounds"));
    }
    let number = |i: usize| args[i].to_string_lossy().parse::<usize>().unwrap_or(0);
    let (count, rounds) = (number(1), number(2));
    if !matches!(count, 1000 | 100_000 | 1_000_000) || !(1..=20).contains(&rounds) {
        return Err(io::Error::other(
            "Use 1000, 100000 or 1000000 and 1–20 rounds",
        ));
    }
    let root = env::temp_dir().join(format!("Odyssey Ω {} {count}", std::process::id()));
    fs::create_dir(&root)?;
    let folder = root.join("Files");
    fs::create_dir(&folder)?;
    let file = |i| folder.join(format!("file-{i:07}.txt"));
    for i in 0..count {
        fs::File::create_new(file(i))?;
    }
    let result = (|| {
        for i in 0..rounds {
            let report = root.join(format!("{i}.json"));
            let ok = Command::new(PathBuf::from(&args[0]))
                .env("ODYSSEY_METRICS_PATH", &report)
                .arg("--smoke-test")
                .arg(&folder)
                .status()?;
            if !ok.success() {
                return Err(io::Error::other("Smoke test failed"));
            }
            let json = fs::read_to_string(&report)?;
            if !json.contains(&format!("\"count\":{count},")) || !json.contains("\"release\":true")
            {
                return Err(io::Error::other(
                    "Count mismatch or non-release measurement",
                ));
            }
            print!("{json}");
            fs::remove_file(report)?;
        }
        Ok(())
    })();
    for i in 0..count {
        fs::remove_file(file(i))?;
    }
    fs::remove_dir(folder)?;
    fs::remove_dir(root)?;
    result
}
