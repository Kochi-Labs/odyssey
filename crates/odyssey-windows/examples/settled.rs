//! Measure a normal interactive launch from another process. Use an isolated
//! desktop with EXE, existing disposable folder and known visible count.
use std::{
    env, fs, io,
    mem::size_of,
    os::windows::io::AsRawHandle,
    process::{Child, Command},
    thread::sleep,
    time::Duration,
};
use windows::Win32::{
    Foundation::*,
    System::{ProcessStatus::*, Threading::GetProcessTimes},
    UI::WindowsAndMessaging::*,
};

fn sample(child: &Child) -> io::Result<(u64, usize)> {
    let handle = HANDLE(child.as_raw_handle());
    let [mut create, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    let mut mem = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    unsafe {
        GetProcessTimes(handle, &mut create, &mut exit, &mut kernel, &mut user)?;
        let len = mem.cb;
        K32GetProcessMemoryInfo(handle, &mut mem, len).ok()?;
    }
    let ticks = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
    Ok((ticks(kernel) + ticks(user), mem.WorkingSetSize))
}
fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    assert_eq!(args.len(), 3, "Expected exe, folder and visible item count");
    let count = args[2].to_string_lossy().parse::<usize>().unwrap();
    let marker = env::temp_dir().join(format!("Odyssey-{}-{}.json", std::process::id(), count));
    if marker.try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let mut child = Command::new(&args[0])
        .env("ODYSSEY_METRICS_PATH", &marker)
        .arg(&args[1])
        .spawn()?;
    let result = (|| -> io::Result<()> {
        for _ in 0..1000 {
            if child.try_wait()?.is_some() {
                return Err(io::Error::other("Early exit"));
            }
            if let Ok(json) = fs::read_to_string(&marker)
                && json.trim_end().ends_with('}')
            {
                if !json.contains(&format!("\"count\":{count},"))
                    || !json.contains("\"release\":true")
                {
                    return Err(io::Error::other("Incorrect count or debug executable"));
                }
                let hwnd = unsafe { GetForegroundWindow() };
                let mut pid = 0;
                unsafe {
                    GetWindowThreadProcessId(hwnd, Some(&mut pid));
                }
                if pid != child.id() {
                    sleep(Duration::from_millis(20));
                    continue;
                }
                sleep(Duration::from_secs(1));
                let (cpu, ws) = sample(&child)?;
                sleep(Duration::from_secs(3));
                let (end, end_ws) = sample(&child)?;
                if cpu == 0 || end < cpu || ws == 0 || end_ws == 0 {
                    return Err(io::Error::other("Invalid process counters"));
                }
                unsafe {
                    PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))?;
                }
                for _ in 0..120 {
                    if let Some(status) = child.try_wait()? {
                        if !status.success() {
                            return Err(io::Error::other("Expected normal shutdown"));
                        }
                        println!(
                            r#"{{"count":{count},"settled_ms":1000,"observer_cpu_ms":{},"working_set_mib":{},"idle_ms":3000,"idle_cpu_ms":{},"end_mib":{},"first":{}}}"#,
                            cpu as f64 / 10000.,
                            ws as f64 / 1048576.,
                            (end - cpu) as f64 / 10000.,
                            end_ws as f64 / 1048576.,
                            json.trim()
                        );
                        return Ok(());
                    }
                    sleep(Duration::from_millis(25));
                }
                return Err(io::Error::other("Child window failed to close"));
            }
            sleep(Duration::from_millis(20))
        }
        Err(io::Error::other(
            "Timed out waiting for the app to paint and receive focus",
        ))
    })();
    if child.try_wait()?.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if result.is_ok() {
        fs::remove_file(marker)?
    }
    result
}
