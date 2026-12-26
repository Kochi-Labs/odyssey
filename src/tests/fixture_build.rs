use std::{path::Path, process::Command};

pub fn command(program: &Path, wrapper: Option<&Path>) -> Command {
    if let Some(wrapper) = wrapper {
        let mut command = Command::new(wrapper);
        command.arg(program);
        command
    } else {
        Command::new(program)
    }
}

// Compile only for the tests that need a real executable. The private
// terminal benchmark changes HOME, so use Cargo's sibling compiler when
// available instead of asking a toolchain proxy to read the new profile.
pub fn compiler(program: &Path, wrapper: Option<&Path>) -> Command {
    let compiler = Path::new(env!("CARGO")).with_file_name("rustc");
    let rustc = if compiler.is_file() {
        compiler.as_path()
    } else {
        Path::new("rustc")
    };
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tests/fixture_process.rs");
    let mut command = command(rustc, wrapper);
    command
        .arg("--edition=2024")
        .arg(source)
        .arg("-o")
        .arg(program);
    command
}
