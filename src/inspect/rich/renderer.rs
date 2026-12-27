//! One request owns one pipe. No filename, environment or desktop connection
//! passes to the decoder. A failed namespace or limit setup aborts the request.
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, fcntl_getfl, fcntl_setfl, openat2};
use std::{
    fs::{self, File, Metadata},
    io::{self, ErrorKind, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicU8, Ordering},
    time::{Duration, Instant},
};

use super::super::preview::verify_local;

const FRAME_LIMIT: usize = 16 * 1024 * 1024;
pub(super) const VIDEO_INPUT: &[&str] = &[
    "-protocol_whitelist",
    "file",
    "-format_whitelist",
    "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpeg,mpegts,ogg,flv,asf",
];

#[derive(Clone, Copy)]
pub(super) enum Request {
    Page(u32),
    Poster(u32),
}

pub(super) struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub(super) struct Rendered {
    pub frame: Frame,
    pub total: Option<u32>,
}

#[derive(Debug)]
pub(super) enum RenderError {
    Stale,
    Unavailable,
}

impl From<io::Error> for RenderError {
    fn from(_: io::Error) -> Self {
        Self::Unavailable
    }
}

pub(super) struct Source {
    path: PathBuf,
    pub(super) revision: Metadata,
}

impl Source {
    pub(super) fn new(path: PathBuf) -> io::Result<Self> {
        let revision = fs::symlink_metadata(&path)?;
        if !revision.is_file() {
            return Err(ErrorKind::InvalidInput.into());
        }
        Ok(Self { path, revision })
    }

    pub(super) fn open(&self) -> io::Result<File> {
        let file = File::from(openat2(
            CWD,
            &self.path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?);
        verify_local(&self.path, &file, &self.revision)?;
        Ok(file)
    }

    pub(super) fn verify(&self, input: &File) -> Result<(), RenderError> {
        verify_local(&self.path, input, &self.revision).map_err(|_| RenderError::Stale)
    }

    pub(super) fn thumbnail(
        &self,
        kind: super::Kind,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Frame> {
        let _slot = Slot::acquire()?;
        let deadline = Instant::now() + Duration::from_secs(5);
        check(deadline, cancelled)?;
        let input = self.open()?;
        let result = match kind {
            super::Kind::Video => {
                let first = render_frame(&input, Request::Poster(0), true, deadline, cancelled)?;
                // Seek once only if the opening is essentially black. A short
                // video may have no second frame at this timestamp.
                if blank(&first)
                    && deadline.saturating_duration_since(Instant::now())
                        > Duration::from_millis(200)
                {
                    let retry = render_frame(
                        &input,
                        Request::Poster(1),
                        true,
                        deadline - Duration::from_millis(100),
                        cancelled,
                    );
                    if let Ok(frame) = retry
                        && !blank(&frame)
                    {
                        Ok(frame)
                    } else {
                        Ok(first)
                    }
                } else {
                    Ok(first)
                }
            }
            super::Kind::Pdf => render_frame(&input, Request::Page(1), true, deadline, cancelled),
            super::Kind::Word(input_name) => {
                if self.revision.len() > 32 << 20 {
                    return Err(ErrorKind::FileTooLarge.into());
                }
                word_page(&input, input_name, deadline, cancelled)
            }
        };
        verify_local(&self.path, &input, &self.revision)?;
        check(deadline, cancelled)?;
        result
    }

    pub(super) fn render(
        &self,
        request: Request,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Rendered, RenderError> {
        let _slot = Slot::acquire()?;
        let deadline = Instant::now() + Duration::from_secs(5);
        check(deadline, cancelled)?;
        let input = self.open().map_err(|_| RenderError::Stale)?;
        let frame = render_frame(&input, request, false, deadline, cancelled);
        self.finish(&input, frame, deadline, cancelled, |probe_deadline| {
            probe(&input, request, probe_deadline, cancelled)
        })
    }

    pub(super) fn finish(
        &self,
        input: &File,
        frame: io::Result<Frame>,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
        metadata: impl FnOnce(Instant) -> io::Result<u32>,
    ) -> Result<Rendered, RenderError> {
        // The first-frame deadline applies before optional metadata. Leave
        // time for cleanup and never let a slow probe invalidate a good frame.
        let rendered = frame.and_then(|frame| {
            check(deadline, cancelled)?;
            let now = Instant::now();
            let budget = deadline
                .saturating_duration_since(now)
                .saturating_sub(Duration::from_millis(75))
                .min(Duration::from_millis(350));
            let total = if budget.is_zero() {
                None
            } else {
                metadata(now + budget).ok()
            };
            Ok(Rendered { frame, total })
        });
        // Recheck on decoder failure too. A cached image can be kept only
        // while the selected path and open file still match the revision.
        self.verify(input)?;
        if cancelled() {
            return Err(RenderError::Unavailable);
        }
        rendered.map_err(Into::into)
    }
}

fn blank(frame: &Frame) -> bool {
    let visible = frame
        .pixels
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|pixel| pixel.iter().any(|&v| v > 24))
        .count();
    visible * 100 < (frame.width * frame.height) as usize
}

fn render_frame(
    input: &File,
    request: Request,
    small: bool,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<Frame> {
    let mut command = match request {
        Request::Page(0) => return Err(ErrorKind::InvalidInput.into()),
        Request::Page(number) => {
            let page = number.to_string();
            let mut cmd = sandbox("/usr/bin/pdftocairo", input, false)?;
            cmd.args([
                "-png",
                "-singlefile",
                "-f",
                &page,
                "-l",
                &page,
                "-scale-to",
                if small { "128" } else { "1600" },
                "/input",
                "-",
            ]);
            cmd
        }
        Request::Poster(seconds) => {
            let mut cmd = sandbox("/usr/bin/ffmpeg", input, true)?;
            cmd.args([
                "-v",
                "error",
                "-nostdin",
                "-threads",
                "1",
                "-filter_threads",
                "1",
            ])
            .args(VIDEO_INPUT);
            if seconds > 0 {
                cmd.args(["-ss", &seconds.to_string()]);
            }
            cmd.args([
                "-i",
                "/input",
                "-map",
                "0:V:0",
                "-an",
                "-sn",
                "-dn",
                "-frames:v",
                "1",
                "-vf",
                if small {
                    "scale=128:128:force_original_aspect_ratio=decrease"
                } else {
                    "scale=1280:720:force_original_aspect_ratio=decrease"
                },
                "-threads",
                "1",
                "-pix_fmt",
                "rgb24",
                "-c:v",
                "png",
                "-f",
                "image2pipe",
                "pipe:1",
            ]);
            cmd
        }
    };
    let limit = if small { 128 * 1024 } else { FRAME_LIMIT };
    let bytes = capture(&mut command, limit, deadline, cancelled)?;
    decode_bounded(&bytes, if small { 128 } else { 4096 }, deadline, cancelled)
}

pub(super) fn probe(
    input: &File,
    request: Request,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<u32> {
    let mut command = match request {
        Request::Page(_) => {
            let mut cmd = sandbox("/usr/bin/pdfinfo", input, false)?;
            cmd.arg("/input");
            cmd
        }
        Request::Poster(_) => {
            let mut cmd = sandbox("/usr/bin/ffprobe", input, true)?;
            cmd.args(["-v", "error"]).args(VIDEO_INPUT).args([
                "-show_entries",
                "format=duration",
                "-of",
                "default=nokey=1:noprint_wrappers=1",
                "/input",
            ]);
            cmd
        }
    };
    let bytes = capture(&mut command, 64 * 1024, deadline, cancelled)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| ErrorKind::InvalidData)?;
    let total = match request {
        Request::Page(_) => text
            .lines()
            .rev()
            .find_map(|s| s.strip_prefix("Pages:"))
            .and_then(|n| n.trim().parse::<u32>().ok()),
        Request::Poster(_) => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n > 0.)
            .map(|n| n.ceil() as u32),
    };
    total
        .filter(|n| (1..=1_000_000).contains(n))
        .ok_or_else(|| ErrorKind::InvalidData.into())
}

static ACTIVE: AtomicU8 = AtomicU8::new(0);
pub(super) struct Slot;
impl Slot {
    pub(super) fn acquire() -> io::Result<Self> {
        ACTIVE
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < 2).then_some(n + 1)
            })
            .map(|_| Self)
            .map_err(|_| ErrorKind::WouldBlock.into())
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) fn sandbox(tool: &'static str, file: &File, video: bool) -> io::Result<Command> {
    isolated((tool.as_ref(), tool), file, video, None)
}

#[cfg(test)]
pub(super) fn sandbox_probe(helper: &std::path::Path, file: &File) -> io::Result<Command> {
    // Mount the fixture outside /tmp, which is replaced by a private tmpfs.
    isolated((helper, "/probe"), file, true, None)
}

// Writer needs a disposable profile. Only its first page leaves the namespace,
// via a private temporary directory. Never use the desktop office profile.
fn word_page(
    file: &File,
    input_name: &str,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<Frame> {
    let tool = [
        "/usr/lib64/libreoffice/program/oosplash",
        "/usr/lib/libreoffice/program/oosplash",
    ]
    .into_iter()
    .find(|path| std::path::Path::new(path).is_file())
    .ok_or(ErrorKind::Unsupported)?;
    use std::os::unix::fs::PermissionsExt;
    let output = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let mut command = isolated(
        (tool.as_ref(), tool),
        file,
        false,
        Some((input_name, output.path())),
    )?;
    command.args([
        "-env:UserInstallation=file:///tmp/profile",
        "--headless",
        "--norestore",
        "--nodefault",
        "--nolockcheck",
        "--nologo",
        "--convert-to",
        match input_name {
            "/input.pptx" => {
                r#"pdf:impress_pdf_Export:{"PageRange":{"type":"string","value":"1"}}"#
            }
            "/input.xlsx" => r#"pdf:calc_pdf_Export:{"PageRange":{"type":"string","value":"1"}}"#,
            _ => r#"pdf:writer_pdf_Export:{"PageRange":{"type":"string","value":"1"}}"#,
        },
        "--outdir",
        "/out",
        input_name,
    ]);
    let stage = |name: &str, err: io::Error| {
        io::Error::new(err.kind(), format!("Office preview {name} failed ({err})"))
    };
    capture(&mut command, 8192, deadline, cancelled).map_err(|err| stage("conversion", err))?;
    let pdf = converted_pdf(output.path().join("input.pdf"))
        .map_err(|err| stage("PDF validation", err))?;
    render_frame(&pdf, Request::Page(1), true, deadline, cancelled)
        .map_err(|err| stage("PDF rendering", err))
}

// Inspect fixed-size markers only. Leave all PDF parsing to the sandbox.
pub(super) fn converted_pdf(path: PathBuf) -> io::Result<File> {
    use std::os::unix::fs::FileExt;
    let pdf = Source::new(path)?.open()?;
    let len = pdf.metadata()?.len();
    let mut header = [0; 5];
    let mut tail = [0; 32];
    if !(10..=(8 << 20)).contains(&len) {
        return Err(io::Error::new(ErrorKind::InvalidData, "invalid PDF size"));
    }
    pdf.read_exact_at(&mut header, 0)?;
    let n = len.min(tail.len() as u64) as usize;
    pdf.read_exact_at(&mut tail[..n], len - n as u64)?;
    if &header != b"%PDF-" || !tail[..n].trim_ascii_end().ends_with(b"%%EOF") {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "invalid PDF markers",
        ));
    }
    Ok(pdf)
}

fn isolated(
    (executable, tool): (&std::path::Path, &'static str),
    file: &File,
    video: bool,
    word: Option<(&str, &std::path::Path)>,
) -> io::Result<Command> {
    let mut cmd = Command::new("/usr/bin/bwrap");
    cmd.env_clear()
        .current_dir("/")
        .stdin(file.try_clone()?)
        .args([
            "--unshare-all",
            "--unshare-user",
            "--disable-userns",
            "--new-session",
            "--die-with-parent",
            "--clearenv",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/usr/lib",
            "/usr/lib",
            "--symlink",
            "usr/lib",
            "/lib",
            "--ro-bind-try",
            "/usr/lib64",
            "/usr/lib64",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--ro-bind-try",
            "/etc/ld.so.cache",
            "/etc/ld.so.cache",
        ]);
    if video || word.is_some() {
        // Extra glibc arenas reserve virtual memory per thread. Under
        // RLIMIT_AS this can prevent FFmpeg from starting a worker or
        // allocating its first RGB frame, even with single-thread codecs.
        cmd.args(["--setenv", "MALLOC_ARENA_MAX", "1"]);
    }
    if let Some((name, out)) = word {
        cmd.args(["--ro-bind-fd", "0", name, "--bind"])
            .arg(out)
            .arg("/out")
            .args([
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--setenv",
                "LD_LIBRARY_PATH",
                tool.trim_end_matches("/oosplash"),
                "--setenv",
                "HOME",
                "/tmp",
                "--setenv",
                "SAL_USE_VCLPLUGIN",
                "svp",
                "--setenv",
                "MAX_CONCURRENCY",
                "1",
                "--setenv",
                "OMP_NUM_THREADS",
                "1",
                "--setenv",
                "LANG",
                "C.UTF-8",
            ]);
    } else {
        cmd.arg("--ro-bind")
            .arg(executable)
            .args([tool, "--ro-bind-fd", "0", "/input"]);
    }
    // --ro-bind-fd consumes stdin. Rust's startup code repairs closed
    // standard descriptors via /dev/null before it enters the test probe.
    // Expose just that device, exclusively for this synthetic executable.
    #[cfg(test)]
    if tool == "/probe" {
        cmd.args(["--dev-bind", "/dev/null", "/dev/null"]);
    }
    if !video {
        for path in [
            "/etc/fonts",
            "/usr/share/fonts",
            "/usr/share/fontconfig",
            "/var/cache/fontconfig",
            "/usr/share/poppler",
        ] {
            cmd.args(["--ro-bind-try", path, path]);
        }
    }
    cmd.args([
        "--size",
        if word.is_some() {
            "33554432"
        } else {
            "8388608"
        },
        "--tmpfs",
        "/tmp",
        "--chdir",
        "/tmp",
        "--remount-ro",
        "/",
        "--",
        tool,
    ]);
    // FFmpeg and Writer's linked libraries can exceed 256 MiB of virtual mappings.
    // Keep the data limit independent from the address-space ceiling.
    let address_space = if video || word.is_some() {
        512 << 20
    } else {
        256 << 20
    };
    // SAFETY: only fixed scalar values and system calls in the forked child.
    // Mark unrelated FDs close-on-exec, preserving Rust's exec error pipe.
    unsafe {
        cmd.pre_exec(move || {
            libc::nice(5);
            if libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            for (resource, limit) in [
                (libc::RLIMIT_AS, address_space),
                (libc::RLIMIT_DATA, 256 << 20),
                (libc::RLIMIT_CPU, 5),
                (libc::RLIMIT_CORE, 0),
                (libc::RLIMIT_FSIZE, 8 << 20),
                (libc::RLIMIT_NOFILE, 64),
            ] {
                let bound = libc::rlimit {
                    rlim_cur: limit,
                    rlim_max: limit,
                };
                if libc::setrlimit(resource, &bound) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    Ok(cmd)
}

fn check(deadline: Instant, cancelled: &dyn Fn() -> bool) -> io::Result<()> {
    if cancelled() {
        Err(ErrorKind::Interrupted.into())
    } else if Instant::now() >= deadline {
        Err(ErrorKind::TimedOut.into())
    } else {
        Ok(())
    }
}

pub(super) fn capture(
    command: &mut Command,
    max: usize,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pump(command, &|| deadline, cancelled, |chunk| {
        append_output(&mut bytes, chunk, max)
    })?;
    Ok(bytes)
}

// Short pipe reads can leave a non-power-of-two capacity. Don't allow a
// final doubling to reserve nearly twice the helper's entire output budget.
pub(super) fn append_output(bytes: &mut Vec<u8>, chunk: &[u8], max: usize) -> io::Result<()> {
    if chunk.len() > max.saturating_sub(bytes.len()) {
        return Err(ErrorKind::InvalidData.into());
    }
    if bytes.len() + chunk.len() > bytes.capacity() && (bytes.capacity() > max / 2 || max < 8) {
        bytes.reserve_exact(max - bytes.len());
    }
    bytes.extend_from_slice(chunk);
    Ok(())
}

pub(super) fn pump(
    command: &mut Command,
    deadline: &dyn Fn() -> Instant,
    cancelled: &dyn Fn() -> bool,
    mut consume: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    check(deadline(), cancelled)?;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = (|| {
        let mut stdout = child.stdout.take().ok_or(ErrorKind::BrokenPipe)?;
        fcntl_setfl(&stdout, fcntl_getfl(&stdout)? | OFlags::NONBLOCK)?;
        let mut buf = [0; 32768];
        loop {
            check(deadline(), cancelled)?;
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => consume(&buf[..n])?,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    let mut fd = libc::pollfd {
                        fd: stdout.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: stdout stays open and fd references one live pollfd.
                    if unsafe { libc::poll(&mut fd, 1, 15) } < 0 {
                        let error = io::Error::last_os_error();
                        if error.kind() != ErrorKind::Interrupted {
                            return Err(error);
                        }
                    }
                }
                Err(e) => return Err(e),
            }
        }
        loop {
            check(deadline(), cancelled)?;
            if let Some(status) = child.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        ErrorKind::InvalidData,
                        format!("preview helper {status}"),
                    ))
                };
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    })();
    if result.is_err() {
        // bwrap keeps its own PID 1 supervisor. Killing the outer bwrap
        // terminates the supervisor and with it the entire PID namespace.
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

pub(super) fn valid_size(width: u32, height: u32) -> bool {
    (1..=4096).contains(&width)
        && (1..=4096).contains(&height)
        && u64::from(width) * u64::from(height) * 4 <= FRAME_LIMIT as u64
}

#[cfg(test)]
pub(super) fn decode(bytes: &[u8]) -> io::Result<Frame> {
    decode_bounded(
        bytes,
        4096,
        Instant::now() + Duration::from_secs(5),
        &|| false,
    )
}

pub(super) fn decode_bounded(
    bytes: &[u8],
    max_side: u32,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<Frame> {
    check(deadline, cancelled)?;
    let mut input = io::Cursor::new(bytes);
    let mut options = png::DecodeOptions::default();
    options.set_ignore_adler32(false);
    options.set_skip_ancillary_crc_failures(false);
    options.set_ignore_iccp_chunk(true);
    options.set_ignore_text_chunk(true);
    let mut decoder = png::Decoder::new_with_options(&mut input, options);
    decoder.set_limits(png::Limits { bytes: FRAME_LIMIT });
    let header = decoder.read_header_info()?;
    let (width, height) = (header.width, header.height);
    if width.max(height) > max_side
        || !valid_size(width, height)
        || header.interlaced
        || header.bit_depth != png::BitDepth::Eight
        || header.color_type != png::ColorType::Rgb
    {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut reader = decoder.read_info()?;
    if reader.info().animation_control.is_some() {
        return Err(ErrorKind::InvalidData.into());
    }
    // The helper has exited, but inflating a poster or large PDF page can
    // still occupy one of the two renderer slots after selection changes.
    let stride = width as usize * 3;
    let mut pixels = vec![0; stride * height as usize];
    for (y, row) in pixels.chunks_exact_mut(stride).enumerate() {
        if y.is_multiple_of(32) {
            check(deadline, cancelled)?;
        }
        reader.read_row(row)?.ok_or(ErrorKind::UnexpectedEof)?;
    }
    // Exhaust the image stream, including its final checksum, before IEND.
    if reader.read_row(&mut pixels[..stride])?.is_some() {
        return Err(ErrorKind::InvalidData.into());
    }
    reader.finish()?;
    drop(reader);
    check(deadline, cancelled)?;
    if input.position() != bytes.len() as u64 {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(Frame {
        width,
        height,
        pixels,
    })
}
