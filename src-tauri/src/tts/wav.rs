//! WAV ヘッダからの再生時間と PCM の振幅エンベロープ。

use std::time::Duration;

pub const MAX_AMPLITUDE_POINTS: usize = 1_500;
const WINDOWS_PER_SECOND: u64 = 50;

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

// 未知のチャンクと奇数サイズのパディングを許容する。不正・切り詰めは None。
fn scan_chunks<'a>(
    bytes: &'a [u8],
    mut visit: impl FnMut(&[u8], &'a [u8]) -> Option<()>,
) -> Option<()> {
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let end = usize::try_from(u32_at(bytes, 4)?).ok()?.checked_add(8)?;
    if end < 12 || end > bytes.len() {
        return None;
    }
    let mut offset: usize = 12;
    while offset < end {
        let header_end = offset.checked_add(8)?;
        if header_end > end {
            return None;
        }
        let size = usize::try_from(u32_at(bytes, offset + 4)?).ok()?;
        let chunk_end = header_end.checked_add(size)?;
        offset = chunk_end.checked_add(size & 1)?;
        if offset > end {
            return None;
        }
        visit(
            &bytes[header_end - 8..header_end - 4],
            &bytes[header_end..chunk_end],
        )?;
    }
    Some(())
}

/// RIFF/WAVE の data の長さ / fmt.byte_rate を返す。
pub fn wav_duration(bytes: &[u8]) -> Option<Duration> {
    let mut byte_rate = None;
    let mut data_size = None;
    scan_chunks(bytes, |id, data| {
        match id {
            b"fmt " => {
                let rate = u32_at(data, 8)?;
                if data.len() < 16 || rate == 0 {
                    return None;
                }
                byte_rate = Some(rate);
            }
            b"data" => {
                data_size = Some(data_size.unwrap_or(0_u64).checked_add(data.len() as u64)?);
            }
            _ => {}
        }
        Some(())
    })?;
    let rate = u64::from(byte_rate?);
    let size = data_size?;
    Some(Duration::new(
        size / rate,
        ((size % rate) * 1_000_000_000 / rate) as u32,
    ))
}

/// PCM の各 20ms 区間で、全チャンネルの絶対値のピークを 0..=255 に量子化する。
pub fn wav_amplitudes(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut format = None;
    scan_chunks(bytes, |id, chunk| {
        if id == b"fmt " {
            if format.is_some() {
                return None;
            }
            format = Some(chunk);
        }
        Some(())
    })?;
    let format = format?;
    if u16_at(format, 0)? != 1 {
        return None;
    }
    let channels = u32::from(u16_at(format, 2)?);
    let rate = u32_at(format, 4)?;
    let block = u32::from(u16_at(format, 12)?);
    let bits = u16_at(format, 14)?;
    if !matches!(bits, 8 | 16 | 24 | 32)
        || channels == 0
        || rate == 0
        || block != channels * u32::from(bits / 8)
        || rate.checked_mul(block)? != u32_at(format, 8)?
    {
        return None;
    }

    let mut envelope = Vec::new();
    let mut frames = 0_u64;
    let block = block as usize;
    let width = usize::from(bits / 8);
    let full_scale = 1_u64 << (bits - 1);
    scan_chunks(bytes, |id, chunk| {
        if id != b"data" {
            return Some(());
        }
        if chunk.len() % block != 0 {
            return None;
        }
        for frame in chunk.chunks_exact(block) {
            let point = frames * WINDOWS_PER_SECOND / u64::from(rate);
            if point >= MAX_AMPLITUDE_POINTS as u64 {
                break;
            }
            let point = point as usize;
            if envelope.len() <= point {
                envelope.resize(point + 1, 0);
            }
            let peak = frame.chunks_exact(width).map(pcm_magnitude).max()?;
            let quantized = (u64::from(peak) * 255 + full_scale / 2) / full_scale;
            envelope[point] = envelope[point].max(quantized as u8);
            frames += 1;
        }
        Some(())
    })?;
    (!envelope.is_empty()).then_some(envelope)
}

fn pcm_magnitude(sample: &[u8]) -> u32 {
    match *sample {
        [a] => (i32::from(a) - 128).unsigned_abs(),
        [a, b] => i32::from(i16::from_le_bytes([a, b])).unsigned_abs(),
        [a, b, c] => (i32::from_le_bytes([0, a, b, c]) >> 8).unsigned_abs(),
        [a, b, c, d] => i32::from_le_bytes([a, b, c, d]).unsigned_abs(),
        _ => unreachable!("validated PCM sample size"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(wav: &mut Vec<u8>, id: &[u8; 4], data: &[u8]) {
        wav.extend_from_slice(id);
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(data);
        if data.len() % 2 != 0 {
            wav.push(0);
        }
    }

    fn wav(extra_chunks: bool) -> Vec<u8> {
        let mut wav = b"RIFF\0\0\0\0WAVE".to_vec();
        if extra_chunks {
            chunk(&mut wav, b"JUNK", &[1, 2, 3]);
        }
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        fmt.extend_from_slice(&2_u16.to_le_bytes()); // stereo
        fmt.extend_from_slice(&24_000_u32.to_le_bytes());
        fmt.extend_from_slice(&96_000_u32.to_le_bytes()); // byte rate
        fmt.extend_from_slice(&4_u16.to_le_bytes()); // block align
        fmt.extend_from_slice(&16_u16.to_le_bytes()); // bits/sample
        chunk(&mut wav, b"fmt ", &fmt);
        if extra_chunks {
            chunk(&mut wav, b"LIST", &[0; 6]);
        }
        chunk(&mut wav, b"data", &vec![0; 120_000]);
        if extra_chunks {
            chunk(&mut wav, b"JUNK", &[7]);
        }
        let size = (wav.len() - 8) as u32;
        wav[4..8].copy_from_slice(&size.to_le_bytes());
        wav
    }

    #[test]
    fn wav_duration_from_pcm_header() {
        assert_eq!(wav_duration(&wav(false)), Some(Duration::from_millis(1250)));
    }

    #[test]
    fn wav_duration_skips_extra_chunks() {
        assert_eq!(wav_duration(&wav(true)), Some(Duration::from_millis(1250)));
    }

    #[test]
    fn wav_duration_none_for_garbage() {
        assert_eq!(wav_duration(b"not a wav"), None);
        let valid = wav(false);
        for end in [0, 4, 8, 12, 20, 35, 43, valid.len() - 1] {
            assert_eq!(wav_duration(&valid[..end]), None, "truncated at {end}");
        }
        for (offset, value) in [
            (0, *b"RIFX"),
            (8, *b"AVI "),
            (12, *b"JUNK"),
            (24, 0_u32.to_le_bytes()),
            (28, 0_u32.to_le_bytes()),
            (16, 15_u32.to_le_bytes()),
            (40, u32::MAX.to_le_bytes()),
            (36, *b"JUNK"),
        ] {
            let mut invalid = valid.clone();
            invalid[offset..offset + 4].copy_from_slice(&value);
            // sample rate is not used for duration; byte rate is authoritative.
            if offset == 24 {
                assert_eq!(wav_duration(&invalid), Some(Duration::from_millis(1250)));
            } else {
                assert_eq!(wav_duration(&invalid), None, "invalid field at {offset}");
            }
        }
        let mut missing_pad = wav(true);
        missing_pad.pop();
        let size = (missing_pad.len() - 8) as u32;
        missing_pad[4..8].copy_from_slice(&size.to_le_bytes());
        assert_eq!(wav_duration(&missing_pad), None);
    }
    fn synthetic_pcm(
        format: u16,
        rate: u32,
        channels: u16,
        bits: u16,
        chunks: &[&[u8]],
    ) -> Vec<u8> {
        let mut wav = b"RIFF\0\0\0\0WAVE".to_vec();
        let block = channels * (bits / 8);
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&format.to_le_bytes());
        fmt.extend_from_slice(&channels.to_le_bytes());
        fmt.extend_from_slice(&rate.to_le_bytes());
        fmt.extend_from_slice(&(rate * u32::from(block)).to_le_bytes());
        fmt.extend_from_slice(&block.to_le_bytes());
        fmt.extend_from_slice(&bits.to_le_bytes());
        chunk(&mut wav, b"JUNK", &[1, 2, 3]);
        chunk(&mut wav, b"fmt ", &fmt);
        for data in chunks {
            chunk(&mut wav, b"data", data);
        }
        let size = (wav.len() - 8) as u32;
        wav[4..8].copy_from_slice(&size.to_le_bytes());
        wav
    }

    #[test]
    fn pcm_envelope_uses_twenty_ms_peaks_across_channels_and_chunks() {
        // Two stereo frames per interval at 100 Hz. The final interval is partial.
        let pcm: Vec<_> = [0_i16, 0, 0, 0, 0, -16_384, 0, 1, 0, i16::MIN]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        let wav = synthetic_pcm(1, 100, 2, 16, &[&pcm[..12], &pcm[12..]]);
        assert_eq!(wav_amplitudes(&wav), Some(vec![0, 128, 255]));
        assert_eq!(wav_duration(&wav), Some(Duration::from_millis(50)));

        let wav = synthetic_pcm(1, 51, 1, 8, &[&[128, 192, 0]]);
        assert_eq!(wav_amplitudes(&wav), Some(vec![128, 255]));
        for (bits, silence_then_full) in [
            (24, &[0, 0, 0, 0, 0, 128][..]),
            (32, &[0, 0, 0, 0, 0, 0, 0, 128][..]),
        ] {
            let wav = synthetic_pcm(1, 50, 1, bits, &[silence_then_full]);
            assert_eq!(wav_amplitudes(&wav), Some(vec![0, 255]));
        }
    }

    #[test]
    fn pcm_envelope_limits_length_and_rejects_invalid_or_unsupported_audio() {
        let data = vec![0_u8; MAX_AMPLITUDE_POINTS + 1];
        let wav = synthetic_pcm(1, 50, 1, 8, &[&data]);
        assert_eq!(wav_amplitudes(&wav), Some(vec![255; MAX_AMPLITUDE_POINTS]));
        assert_eq!(wav_amplitudes(&wav[..wav.len() - 1]), None);

        let float = synthetic_pcm(3, 50, 1, 32, &[&[0; 4]]);
        assert_eq!(wav_amplitudes(&float), None);
        assert_eq!(wav_duration(&float), Some(Duration::from_millis(20)));
        let unaligned = synthetic_pcm(1, 100, 2, 16, &[&[0; 3]]);
        assert_eq!(wav_amplitudes(&unaligned), None);
        let empty = synthetic_pcm(1, 100, 2, 16, &[&[]]);
        assert_eq!(wav_amplitudes(&empty), None);
    }
}
