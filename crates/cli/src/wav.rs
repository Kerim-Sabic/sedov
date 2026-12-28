//! Just enough of the WAV format.

use std::io::{Error, ErrorKind, Result};
use std::path::Path;

pub fn write(path: &Path, samples: &[f32], rate: u32) -> Result<()> {
    let size = 2 * samples.len() as u32;
    let mut out = Vec::with_capacity(44 + size as usize);
    out.extend(b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1, 0, 1, 0]); // whole numbers, one channel
    out.extend(rate.to_le_bytes());
    out.extend((2 * rate).to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    for s in samples {
        out.extend(((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    std::fs::write(path, out)
}

/// The first channel, and the sample rate.
pub fn read(path: &Path) -> Result<(Vec<f32>, u32)> {
    let data = std::fs::read(path)?;
    let bad = |what: &str| Error::new(ErrorKind::InvalidData, format!("{}: {what}", path.display()));
    if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err(bad("not a WAV file"));
    }
    let number = |b: &[u8]| b.iter().rev().fold(0usize, |n, &x| n << 8 | x as usize);
    let (mut format, mut at) = (None, 12);
    while at + 8 <= data.len() {
        let size = number(&data[at + 4..at + 8]);
        // Recorders that were interrupted leave a wrong size behind.
        let body = &data[at + 8..data.len().min(at + 8 + size)];
        match &data[at..at + 4] {
            b"fmt " if body.len() >= 16 => {
                let mut kind = number(&body[..2]);
                if kind == 0xFFFE && body.len() >= 26 {
                    kind = number(&body[24..26]);
                }
                format = Some((kind, number(&body[2..4]).max(1), number(&body[4..8]) as u32, number(&body[14..16])));
            }
            b"data" => {
                let (kind, channels, rate, bits) = format.ok_or_else(|| bad("no format"))?;
                let one = |b: &[u8]| match (kind, bits) {
                    (1, 16) => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
                    (1, 24) => i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2147483648.0,
                    (1, 32) => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2147483648.0,
                    _ => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                };
                if !matches!((kind, bits), (1, 16 | 24 | 32) | (3, 32)) || rate == 0 {
                    return Err(bad("only uncompressed sound with 16, 24 or 32 bits can be read"));
                }
                return Ok((body.chunks_exact(channels * bits / 8).map(one).collect(), rate));
            }
            _ => {}
        }
        at += 8 + size + size % 2;
    }
    Err(bad("no sound in it"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_can_be_read() {
        let path = std::env::temp_dir().join(format!("sedov-wav-{}.wav", std::process::id()));
        let sound: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.1).sin() * 0.9).collect();
        write(&path, &sound, 44100).unwrap();
        let (back, rate) = read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!((rate, back.len()), (44100, 1000));
        assert!(back.iter().zip(&sound).all(|(a, b)| (a - b).abs() < 1e-3));
    }
}
