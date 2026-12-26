use std::{env, path::PathBuf, process::Command};

fn main() {
    for resource in ["odyssey.rc", "odyssey.manifest", "odyssey.ico"] {
        println!("cargo:rerun-if-changed={resource}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let dest = out.join(if msvc { "odyssey.res" } else { "odyssey.o" });
    let result = if msvc {
        Command::new("rc.exe")
            .args(["/nologo", "/fo"])
            .arg(&dest)
            .arg("odyssey.rc")
            .status()
    } else {
        Command::new("x86_64-w64-mingw32-windres")
            .args(["-i", "odyssey.rc", "-O", "coff", "-o"])
            .arg(&dest)
            .status()
    };
    match result {
        Ok(status) if status.success() => {
            if msvc {
                println!("cargo:rustc-link-arg-bin=odyssey=/MANIFEST:NO");
            }
            println!("cargo:rustc-link-arg-bin=odyssey={}", dest.display());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!(
                "cargo:warning=Windows resource compiler missing, using default icon and manifest"
            );
        }
        _ => panic!("Windows resource compilation failed"),
    }
}
