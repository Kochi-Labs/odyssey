//! Bounded, streaming TAR readers shared by browsing, extraction and tests.
use super::Format;
use ruzstd::decoding::{FrameDecoder, StreamingDecoder};
use std::io::{self, Read};

pub(super) fn decode<'a>(format: Format, input: impl Read + 'a) -> io::Result<Box<dyn Read + 'a>> {
    Ok(match format {
        Format::Tar => Box::new(input),
        Format::TarGz => Box::new(flate2::read::MultiGzDecoder::new(input)),
        Format::TarXz => Box::new(lzma_rust2::XzReader::new_mem_limit(input, true, 32768)),
        Format::TarZst => Box::new(Zstd(
            StreamingDecoder::new_with_max_window_size(input, 16 * 1024 * 1024)
                .map_err(io::Error::other)?,
        )),
        Format::Rar | Format::Seven | Format::Zip => return Err(io::ErrorKind::InvalidInput.into()),
    })
}

// StreamingDecoder stops at the first frame and exposes its checksums separately.
// Never silently ignore a second frame or an invalid checksum.
struct Zstd<R: Read>(StreamingDecoder<R, FrameDecoder>);
impl<R: Read> Read for Zstd<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        if n == 0 && !buf.is_empty() {
            let decoder = &self.0.decoder;
            if decoder
                .get_checksum_from_data()
                .is_some_and(|sum| Some(sum) != decoder.get_calculated_checksum())
            {
                return Err(io::Error::other("Zstandard checksum mismatch"));
            }
            if self.0.get_mut().read(&mut [0])? != 0 {
                return Err(io::Error::other(
                    "Additional Zstandard frames or trailing data are unsupported",
                ));
            }
        }
        Ok(n)
    }
}
