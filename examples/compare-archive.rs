//! Build identical workloads for Odyssey and other archive browsers.
//! cargo run --release --locked --example compare-archive -- NEW_DIRECTORY
//! Append --run CANDIDATE_TEST_BINARY [BASELINE_TEST_BINARY] to run the
//! archive index probe in fresh processes. Its timings exclude GTK and launch.
use flate2::{Compression, GzBuilder};
use serde_json::json;
use std::{
    env,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const PROBE: &str = "archive::browse::tests::zip_index_benchmark";
const USAGE: &str =
    "compare-archive NEW_DIRECTORY [--run CANDIDATE_TEST_BINARY [BASELINE_TEST_BINARY]]";

// 7919 is coprime to all fixture counts. Shuffle without a PRNG dependency,
// a full path table, or a directory of source files.
fn members(
    count: usize,
    mixed: bool,
    mut emit: impl FnMut(&str, &[u8]) -> Result<()>,
) -> Result<()> {
    let mut noise = [0u8; 1024];
    let mut seed = 0x84ac_491fu32;
    let long = "segment-".repeat(12);
    for pos in 0..count {
        let id = (pos * 7919) % count;
        if !mixed {
            emit(&format!("{id:06}.txt"), &[])?;
            continue;
        }
        let group = id % 31;
        match id % 4 {
            0 => emit(&format!("empty/{group:02}/{id:06}.txt"), &[])?,
            1 => emit(&format!("notes/{group:02}/π-{id:06}.txt"), b"sample text\n")?,
            2 => emit(
                &format!("deep/{group:02}/docs/{long}{id:06}.txt"),
                &[b'A'; 512],
            )?,
            _ => {
                for bytes in noise.chunks_exact_mut(4) {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    bytes.copy_from_slice(&seed.to_le_bytes());
                }
                emit(&format!("media/{group:02}/{id:06}.bin"), &noise)?;
            }
        }
    }
    Ok(())
}

fn tar_stream<W: Write>(out: W, count: usize, mixed: bool) -> Result<W> {
    let mut tar = tar::Builder::new(out);
    members(count, mixed, |name, bytes| {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(0);
        header.set_entry_type(tar::EntryType::Regular);
        tar.append_data(&mut header, name, bytes)?;
        Ok(())
    })?;
    Ok(tar.into_inner()?)
}

fn generate(path: &Path, format: &str, count: usize, mixed: bool) -> Result<()> {
    let output = BufWriter::with_capacity(128 * 1024, File::create_new(path)?);
    let mut output = match format {
        "zip" => {
            let mut zip = ZipWriter::new(output);
            let options = SimpleFileOptions::default()
                .last_modified_time(zip::DateTime::default())
                .compression_method(CompressionMethod::Stored);
            members(count, mixed, |name, bytes| {
                zip.start_file(name, options)?;
                zip.write_all(bytes)?;
                Ok(())
            })?;
            zip.finish()?
        }
        "tar" => tar_stream(output, count, mixed)?,
        "tar.gz" => {
            let gzip = GzBuilder::new().mtime(0).write(output, Compression::fast());
            tar_stream(gzip, count, mixed)?.finish()?
        }
        _ => return Err("unknown archive format".into()),
    };
    output.flush()?;
    Ok(())
}

fn crc32(path: &Path) -> io::Result<String> {
    let mut input = BufReader::with_capacity(128 * 1024, File::open(path)?);
    let mut hash = crc32fast::Hasher::new();
    let mut buffer = [0u8; 32 * 1024];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(format!("{:08x}", hash.finalize()))
}

fn measure(path: &Path, binary: &Path, arm: &str, pair: usize) -> Result<()> {
    let output = Command::new(binary)
        .args(["--ignored", "--exact", PROBE, "--nocapture"])
        .env("ODYSSEY_ARCHIVE_BENCH", "1")
        .env("ODYSSEY_BENCH_ZIP", path)
        .output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() || !String::from_utf8_lossy(&output.stdout).contains("1 passed") {
        return Err(format!("{} did not pass {PROBE}: {stderr}", binary.display()).into());
    }
    let sample = stderr
        .lines()
        .find(|line| line.contains("complete="))
        .ok_or("the requested binary did not report archive measurements")?;
    println!(
        "{}",
        json!({
            "kind":"warm_index_probe", "archive":path, "binary":binary, "arm":arm,
            "pair":pair, "sample":sample
        })
    );
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let (root, candidates) = match args.as_slice() {
        [dir] if dir == "--help" => {
            println!("{USAGE}");
            return Ok(());
        }
        [dir] => (dir, &[][..]),
        [dir, flag, bins @ ..] if flag == "--run" && (1..=2).contains(&bins.len()) => (dir, bins),
        _ => return Err(USAGE.into()),
    };
    let root = PathBuf::from(root);
    if root.to_str().is_none()
        || candidates
            .iter()
            .any(|p| p.to_str().is_none() || !Path::new(p).is_file())
    {
        return Err(USAGE.into());
    }
    fs::create_dir(&root)?;
    let mut probes = Vec::new();
    for count in [1_000, 10_000, 100_000] {
        for mixed in [false, true] {
            let shape = if mixed { "mixed" } else { "flat" };
            for format in ["zip", "tar", "tar.gz"] {
                let path = root.join(format!("{shape}-{count}.{format}"));
                generate(&path, format, count, mixed)?;
                println!(
                    "{}",
                    json!({
                        "kind":"fixture", "archive":path, "shape":shape, "files":count,
                        "format":format, "bytes":path.metadata()?.len(), "crc32":crc32(&path)?
                    })
                );
                // The existing probe asserts exactly 100k root entries and
                // one match for 099999.TXT. Only flat fixtures qualify.
                if !mixed && count == 100_000 {
                    probes.push(path);
                }
            }
        }
    }
    for path in probes {
        match candidates {
            [candidate] => measure(&path, Path::new(candidate), "candidate", 1)?,
            [candidate, baseline] => {
                let mut order = [("baseline", baseline), ("candidate", candidate)];
                for pair in 1..=10 {
                    for (arm, binary) in order {
                        measure(&path, Path::new(binary), arm, pair)?;
                    }
                    order.reverse();
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reproducible_and_never_overwrites() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        for format in ["zip", "tar", "tar.gz"] {
            let a = tmp.path().join(format!("a.{format}"));
            let b = tmp.path().join(format!("b.{format}"));
            generate(&a, format, 100, true)?;
            generate(&b, format, 100, true)?;
            assert!(generate(&a, format, 100, false).is_err());
            assert_eq!(fs::read(a)?, fs::read(b)?);
        }
        Ok(())
    }

    #[test]
    fn flat_names_fit_the_listing_probe() -> Result<()> {
        let mut names = std::collections::HashSet::new();
        members(100_000, false, |name, bytes| {
            assert!(bytes.is_empty());
            assert!(names.insert(name.to_owned()));
            Ok(())
        })?;
        assert!(names.contains("099999.txt"));
        Ok(())
    }
}
