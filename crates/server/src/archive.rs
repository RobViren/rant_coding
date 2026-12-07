//! Optional keeping of landed turn audio as FLAC, at the rate the phone recorded it.

use flacenc::component::BitRepr;
use flacenc::error::{SourceError, SourceErrorReason, Verify};
use flacenc::source::{Fill, Source};
use std::path::{Path, PathBuf};

/// Streams staged PCM16 chunk files to the encoder so an hour long turn is never held as raw samples.
struct Chunks {
    files: std::vec::IntoIter<PathBuf>,
    buf: Vec<u8>,
    rate: u32,
}

impl Source for Chunks {
    fn channels(&self) -> usize {
        1
    }

    fn bits_per_sample(&self) -> usize {
        16
    }

    fn sample_rate(&self) -> usize {
        self.rate as usize
    }

    fn read_samples<F: Fill>(&mut self, block_size: usize, dest: &mut F) -> Result<usize, SourceError> {
        while self.buf.len() < block_size * 2 {
            let Some(f) = self.files.next() else { break };
            self.buf.extend(std::fs::read(&f).map_err(|_| SourceError::by_reason(SourceErrorReason::Open))?);
        }
        let n = (self.buf.len() / 2).min(block_size);
        let take: Vec<u8> = self.buf.drain(..n * 2).collect();
        dest.fill_le_bytes(&take, 2)?;
        Ok(n)
    }
}

/// Writes the chunks, in order, to `<dir>/<project>_<turn>.flac`.
pub fn save(dir: &Path, project: &str, turn: u64, rate: u32, files: Vec<PathBuf>) -> anyhow::Result<PathBuf> {
    let config =
        flacenc::config::Encoder::default().into_verified().map_err(|(_, e)| anyhow::anyhow!("flac config: {e:?}"))?;
    let src = Chunks { files: files.into_iter(), buf: Vec::new(), rate };
    let stream = flacenc::encode_with_fixed_block_size(&config, src, config.block_size)
        .map_err(|e| anyhow::anyhow!("flac encode: {e:?}"))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream.write(&mut sink).map_err(|e| anyhow::anyhow!("flac write: {e:?}"))?;
    std::fs::create_dir_all(dir)?;
    let out = dir.join(format!("{project}_{turn}.flac"));
    crate::config::write_atomic(&out, sink.as_slice())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn writes_flac_across_uneven_chunks() {
        let dir = std::env::temp_dir().join(format!("soapbox-archive-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tone: Vec<u8> =
            (0..48_000i32).flat_map(|i| (((i as f32 * 0.05).sin() * 8000.0) as i16).to_le_bytes()).collect();
        let files: Vec<_> = tone
            .chunks(3_001 * 2)
            .enumerate()
            .map(|(i, c)| {
                let f = dir.join(format!("{i:06}.pcm"));
                std::fs::write(&f, c).unwrap();
                f
            })
            .collect();
        let out = super::save(&dir.join("out"), "demo", 7, 48_000, files).unwrap();
        let flac = std::fs::read(&out).unwrap();
        assert_eq!(&flac[..4], b"fLaC");
        assert!(flac.len() < tone.len());
        if std::env::var_os("KEEP_FLAC").is_some() {
            println!("kept {}", out.display());
        } else {
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}
