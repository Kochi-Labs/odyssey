//! The decoder only sees the selected file. A separate trusted player gets
//! raw samples on stdin, never the media file or a decoder-controlled format.
use super::{playback::FPS, renderer};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use std::{
    fs::File,
    io::{self, ErrorKind, Read, Write},
    os::fd::AsRawFd,
    process::{Child, Command, Stdio},
};

// 24 kHz signed 16-bit mono. Each video tick is exactly 1,600 samples.
// Keep writes atomic on Linux pipes. A full sink must never stall video.
pub(super) const BLOCK: usize = 24_000 * 2 / FPS as usize;
const _: () = assert!(BLOCK <= libc::PIPE_BUF && 24_000_u32.is_multiple_of(FPS));

pub(super) struct Pcm {
    tick: u32,
    bytes: [u8; BLOCK],
    used: usize,
}

impl Pcm {
    pub(super) fn new(tick: u32) -> Self {
        Self {
            tick,
            bytes: [0; BLOCK],
            used: 0,
        }
    }

    // The resampler anchors sample zero at the requested seek position.
    // Missing deadlines drop whole blocks, never replay stale samples.
    pub(super) fn read(
        &mut self,
        input: &mut impl Read,
        tick: u32,
        volume: u8,
    ) -> io::Result<Option<&[u8]>> {
        if tick < self.tick || tick - self.tick > FPS || volume > 100 {
            return Err(ErrorKind::InvalidData.into());
        }
        while self.tick <= tick {
            match input.read(&mut self.bytes[self.used..]) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.used += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(None),
                Err(e) => return Err(e),
            }
            if self.used == BLOCK {
                self.used = 0;
                self.tick += 1;
            }
        }
        for bytes in self.bytes.chunks_exact_mut(2) {
            let sample = i16::from_le_bytes([bytes[0], bytes[1]]);
            let scaled = (i32::from(sample) * i32::from(volume) / 100) as i16;
            bytes.copy_from_slice(&scaled.to_le_bytes());
        }
        Ok(Some(&self.bytes))
    }
}

pub(super) fn sink() -> Command {
    // No inherited PULSE_SERVER, display, filename, or command search path.
    // SAFETY: getuid takes no arguments and has no preconditions.
    let uid = unsafe { libc::getuid() };
    let mut command = Command::new("/usr/bin/pacat");
    command
        .env_clear()
        .current_dir("/")
        .args([
            "--playback",
            "--raw",
            "--format=s16le",
            "--rate=24000",
            "--channels=1",
            "--latency-msec=70",
            "--process-time-msec=10",
            "--client-name=Odyssey",
        ])
        .arg(format!("--server=unix:/run/user/{uid}/pulse/native"));
    command
}

struct OwnedChild(Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Stream {
    decoder: OwnedChild,
    output: OwnedChild,
    pcm: Pcm,
    _slot: renderer::Slot,
}

impl Stream {
    fn start(input: &File, tick: u32, output: &mut Command) -> io::Result<Self> {
        let mut command = renderer::sandbox("/usr/bin/ffmpeg", input, true)?;
        command
            .args([
                "-v",
                "error",
                "-nostdin",
                "-threads",
                "1",
                "-filter_threads",
                "1",
            ])
            .args(renderer::VIDEO_INPUT)
            .args([
                "-ss",
                &format!("{:.6}", f64::from(tick) / f64::from(FPS)),
                "-i",
                "/input",
                "-map",
                "0:a:0",
                "-vn",
                "-sn",
                "-dn",
                "-t",
                "60",
                "-af",
                "aresample=24000:async=1:first_pts=0",
                "-ac",
                "1",
                "-ar",
                "24000",
                "-f",
                "s16le",
                "pipe:1",
            ]);
        Self::spawn(&mut command, output, tick)
    }

    fn spawn(command: &mut Command, output: &mut Command, tick: u32) -> io::Result<Self> {
        let slot = renderer::Slot::acquire()?;
        let decoder = OwnedChild(
            command
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let pipe = decoder.0.stdout.as_ref().ok_or(ErrorKind::BrokenPipe)?;
        fcntl_setfl(pipe, fcntl_getfl(pipe)? | OFlags::NONBLOCK)?;
        let output = OwnedChild(
            output
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let pipe = output.0.stdin.as_ref().ok_or(ErrorKind::BrokenPipe)?;
        fcntl_setfl(pipe, fcntl_getfl(pipe)? | OFlags::NONBLOCK)?;
        // SAFETY: the owned child keeps this pipe open throughout fcntl.
        if unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETPIPE_SZ, BLOCK as libc::c_int) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            decoder,
            output,
            pcm: Pcm::new(tick),
            _slot: slot,
        })
    }

    fn play(&mut self, tick: u32, volume: u8) -> io::Result<bool> {
        if self.output.0.try_wait()?.is_some()
            || self.decoder.0.try_wait()?.is_some_and(|s| !s.success())
        {
            return Err(ErrorKind::BrokenPipe.into());
        }
        let input = self
            .decoder
            .0
            .stdout
            .as_mut()
            .ok_or(ErrorKind::BrokenPipe)?;
        let Some(samples) = self.pcm.read(input, tick, volume)? else {
            return Ok(false);
        };
        let output = self.output.0.stdin.as_mut().ok_or(ErrorKind::BrokenPipe)?;
        output.write_all(samples)?;
        Ok(true)
    }
}

#[derive(Default)]
pub(super) struct Track {
    stream: Option<Stream>,
    attempted: bool,
}

impl Track {
    pub(super) fn prepare(&mut self, input: &File, tick: u32, volume: u8) {
        if volume == 0 {
            *self = Self::default();
            return;
        }
        // Retry unavailable audio only after an explicit unmute or new play.
        if !self.attempted {
            self.attempted = true;
            self.stream = Stream::start(input, tick, &mut sink()).ok();
        }
    }

    pub(super) fn play(&mut self, input: &File, tick: u32, volume: u8) -> bool {
        self.prepare(input, tick, volume);
        let Some(stream) = &mut self.stream else {
            return false;
        };
        match stream.play(tick, volume) {
            Ok(playing) => playing,
            Err(_) => {
                self.stream = None;
                false
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_for_block(stream: &mut Stream, tick: u32) {
        let started = Instant::now();
        while !stream.play(tick, 50).unwrap() {
            assert!(started.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn blocked_sink_falls_back_to_muted_and_reaps_both_children() {
        let input = tempfile::tempfile().unwrap();
        let mut decoder = Command::new("/usr/bin/yes");
        let mut output = Command::new("/usr/bin/sleep");
        output.arg("5");
        let mut stream = Stream::spawn(&mut decoder, &mut output, 0).unwrap();
        let pids = [stream.decoder.0.id(), stream.output.0.id()];
        wait_for_block(&mut stream, 0);
        let mut track = Track {
            stream: Some(stream),
            attempted: true,
        };
        let start = Instant::now();
        while track.stream.is_some() {
            assert!(!track.play(&input, 1, 50));
            assert!(start.elapsed() < Duration::from_secs(1));
            std::thread::sleep(Duration::from_millis(5));
        }
        for pid in pids {
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        }
        assert!(!track.play(&input, 2, 50));
        assert!(track.stream.is_none());
        assert!(!track.play(&input, 3, 0));
        assert!(!track.attempted);
    }

    #[test]
    #[ignore = "requires ODYSSEY_TEST_BWRAP=1, native bubblewrap namespaces and FFmpeg"]
    fn isolated_audio_follows_video_timestamps_and_stops_on_mute() {
        if std::env::var("ODYSSEY_TEST_BWRAP").as_deref() != Ok("1") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tone.avi");
        let raw = root.path().join("capture.pcm");
        assert!(
            Command::new("/usr/bin/ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=size=16x16:rate=15:duration=3",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=3",
                    "-threads",
                    "1",
                    "-c:v",
                    "rawvideo",
                    "-pix_fmt",
                    "bgr24",
                    "-c:a",
                    "pcm_s16le"
                ])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let input = renderer::Source::new(path).unwrap().open().unwrap();
        let mut output = Command::new("/usr/bin/tee");
        output.arg(&raw);
        let mut stream = Stream::start(&input, FPS, &mut output).unwrap();
        let pids = [stream.decoder.0.id(), stream.output.0.id()];
        wait_for_block(&mut stream, FPS);
        let mut track = Track {
            stream: Some(stream),
            attempted: true,
        };
        for offset in 1..FPS {
            std::thread::sleep(Duration::from_secs_f64(1. / f64::from(FPS)));
            assert!(track.play(&input, FPS + offset, 50));
        }
        let end = Instant::now() + Duration::from_secs(1);
        while std::fs::metadata(&raw).unwrap().len() < 48_000 {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!track.play(&input, FPS * 2, 0));
        for pid in pids {
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        }
        let bytes = std::fs::read(raw).unwrap();
        assert_eq!(bytes.len(), 48_000);
        assert!(bytes.iter().any(|byte| *byte != 0));
    }
}
