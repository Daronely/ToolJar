//! Minimal MJPEG AVI writer.
//!
//! AVI with Motion JPEG frames is the only video container that can be
//! written without an external codec library: every frame is a plain JPEG
//! and the container is a simple RIFF structure. Windows Media Player, VLC
//! and most editors open these files.

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

pub struct AviWriter {
    file: File,
    /// Position of the `movi` fourcc, the reference point of the index.
    movi_start: u64,
    index: Vec<(u32, u32)>,
    frames: u32,
    width: u32,
    height: u32,
    fps: u32,
    max_chunk: u32,
}

fn fourcc(value: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*value)
}

impl AviWriter {
    /// Create the file and write every header except the frame counters.
    pub fn new(path: &Path, width: u32, height: u32, fps: u32) -> Result<Self, String> {
        let fps = fps.clamp(1, 120);
        let file = File::create(path).map_err(|e| format!("could not create {}: {e}", path.display()))?;
        let mut writer = Self {
            file,
            movi_start: 0,
            index: Vec::new(),
            frames: 0,
            width,
            height,
            fps,
            max_chunk: 0,
        };
        writer.write_headers().map_err(|e| format!("could not write the video header: {e}"))?;
        Ok(writer)
    }

    fn write_headers(&mut self) -> std::io::Result<()> {
        // RIFF container, size patched at the end.
        self.file.write_all(b"RIFF")?;
        self.file.write_all(&0u32.to_le_bytes())?;
        self.file.write_all(b"AVI ")?;

        // LIST hdrl
        self.file.write_all(b"LIST")?;
        self.file.write_all(&0u32.to_le_bytes())?; // patched later
        self.file.write_all(b"hdrl")?;

        // avih: main AVI header.
        self.file.write_all(b"avih")?;
        self.file.write_all(&56u32.to_le_bytes())?;
        self.file.write_all(&(1_000_000 / self.fps).to_le_bytes())?; // microseconds per frame
        self.file.write_all(&0u32.to_le_bytes())?; // max bytes per second
        self.file.write_all(&0u32.to_le_bytes())?; // padding granularity
        self.file.write_all(&0x10u32.to_le_bytes())?; // AVIF_HASINDEX
        self.file.write_all(&0u32.to_le_bytes())?; // total frames, patched
        self.file.write_all(&0u32.to_le_bytes())?; // initial frames
        self.file.write_all(&1u32.to_le_bytes())?; // streams
        self.file.write_all(&0u32.to_le_bytes())?; // suggested buffer size, patched
        self.file.write_all(&self.width.to_le_bytes())?;
        self.file.write_all(&self.height.to_le_bytes())?;
        for _ in 0..4 {
            self.file.write_all(&0u32.to_le_bytes())?;
        }

        // LIST strl
        self.file.write_all(b"LIST")?;
        self.file.write_all(&0u32.to_le_bytes())?; // patched later
        self.file.write_all(b"strl")?;

        // strh: stream header.
        self.file.write_all(b"strh")?;
        self.file.write_all(&56u32.to_le_bytes())?;
        self.file.write_all(b"vids")?;
        self.file.write_all(b"MJPG")?;
        self.file.write_all(&0u32.to_le_bytes())?; // flags
        self.file.write_all(&0u16.to_le_bytes())?; // priority
        self.file.write_all(&0u16.to_le_bytes())?; // language
        self.file.write_all(&0u32.to_le_bytes())?; // initial frames
        self.file.write_all(&1u32.to_le_bytes())?; // scale
        self.file.write_all(&self.fps.to_le_bytes())?; // rate
        self.file.write_all(&0u32.to_le_bytes())?; // start
        self.file.write_all(&0u32.to_le_bytes())?; // length, patched
        self.file.write_all(&0u32.to_le_bytes())?; // suggested buffer size
        self.file.write_all(&0u32.to_le_bytes())?; // quality
        self.file.write_all(&0u32.to_le_bytes())?; // sample size
        for value in [0i16, 0, self.width as i16, self.height as i16] {
            self.file.write_all(&value.to_le_bytes())?;
        }

        // strf: BITMAPINFOHEADER.
        self.file.write_all(b"strf")?;
        self.file.write_all(&40u32.to_le_bytes())?;
        self.file.write_all(&40u32.to_le_bytes())?; // biSize
        self.file.write_all(&(self.width as i32).to_le_bytes())?;
        self.file.write_all(&(self.height as i32).to_le_bytes())?;
        self.file.write_all(&1u16.to_le_bytes())?; // planes
        self.file.write_all(&24u16.to_le_bytes())?; // bit count
        self.file.write_all(&fourcc(b"MJPG").to_le_bytes())?;
        self.file.write_all(&(self.width * self.height * 3).to_le_bytes())?; // image size
        self.file.write_all(&0u32.to_le_bytes())?; // x ppm
        self.file.write_all(&0u32.to_le_bytes())?; // y ppm
        self.file.write_all(&0u32.to_le_bytes())?; // colours used
        self.file.write_all(&0u32.to_le_bytes())?; // colours important

        // LIST movi
        self.file.write_all(b"LIST")?;
        self.file.write_all(&0u32.to_le_bytes())?; // patched later
        self.movi_start = self.file.stream_position()?;
        self.file.write_all(b"movi")?;
        Ok(())
    }

    /// Append one JPEG frame.
    pub fn write_frame(&mut self, jpeg: &[u8]) -> std::io::Result<()> {
        let position = self.file.stream_position()?;
        self.file.write_all(b"00dc")?;
        self.file.write_all(&(jpeg.len() as u32).to_le_bytes())?;
        self.file.write_all(jpeg)?;
        if jpeg.len() % 2 == 1 {
            self.file.write_all(&[0u8])?;
        }
        self.index.push(((position - self.movi_start) as u32, jpeg.len() as u32));
        self.max_chunk = self.max_chunk.max(jpeg.len() as u32);
        self.frames += 1;
        Ok(())
    }

    /// Write the index and patch every size field.
    pub fn finish(mut self) -> std::io::Result<()> {
        let movi_end = self.file.stream_position()?;

        self.file.write_all(b"idx1")?;
        self.file.write_all(&((self.index.len() * 16) as u32).to_le_bytes())?;
        for (offset, size) in &self.index {
            self.file.write_all(b"00dc")?;
            self.file.write_all(&0x10u32.to_le_bytes())?; // keyframe
            self.file.write_all(&offset.to_le_bytes())?;
            self.file.write_all(&size.to_le_bytes())?;
        }
        let end = self.file.stream_position()?;

        // RIFF size
        self.file.seek(SeekFrom::Start(4))?;
        self.file.write_all(&((end - 8) as u32).to_le_bytes())?;
        // The hdrl and strl lists end where the movi list begins, eight bytes
        // before the `movi` fourcc (LIST header plus size field).
        let movi_list_start = self.movi_start - 8;
        // LIST hdrl size (its data starts at the `hdrl` fourcc)
        self.file.seek(SeekFrom::Start(16))?;
        self.file.write_all(&((movi_list_start - 20) as u32).to_le_bytes())?;
        // LIST strl size (its data starts at the `strl` fourcc)
        self.file.seek(SeekFrom::Start(92))?;
        self.file.write_all(&((movi_list_start - 96) as u32).to_le_bytes())?;
        // LIST movi size
        self.file.seek(SeekFrom::Start(self.movi_start - 4))?;
        self.file.write_all(&((movi_end - self.movi_start) as u32).to_le_bytes())?;
        // total frames and suggested buffer size in avih
        self.file.seek(SeekFrom::Start(32 + 16))?;
        self.file.write_all(&self.frames.to_le_bytes())?;
        self.file.seek(SeekFrom::Start(32 + 28))?;
        self.file.write_all(&self.max_chunk.to_le_bytes())?;
        // stream length
        self.file.seek(SeekFrom::Start(108 + 32))?;
        self.file.write_all(&self.frames.to_le_bytes())?;
        self.file.flush()
    }
}

/// Encode an RGBA image as JPEG bytes.
pub fn encode_jpeg(image: &image::RgbaImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(10, 100));
    encoder
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| format!("could not encode a frame: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_consistent_container() {
        let path = std::env::temp_dir().join("tooljar-avi-test.avi");
        let mut writer = AviWriter::new(&path, 320, 240, 15).expect("create");
        for index in 0..3u8 {
            writer.write_frame(&[0xFF, 0xD8, index, 0xFF, 0xD9]).expect("frame");
        }
        writer.finish().expect("finish");

        let data = std::fs::read(&path).expect("read");
        assert_eq!(&data[0..4], b"RIFF");
        assert_eq!(&data[8..12], b"AVI ");
        let riff_size = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff_size, data.len() - 8);
        // The frame count is patched into avih and strh.
        assert_eq!(u32::from_le_bytes(data[48..52].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(data[140..144].try_into().unwrap()), 3);
        let _ = std::fs::remove_file(&path);
    }
}
