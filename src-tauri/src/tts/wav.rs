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

/// 発話単位で口パク用のピークだけを補正する。小さなノイズは増幅しない。
pub fn normalize_lip_sync_amplitudes(peaks: &[u8]) -> Vec<u8> {
    let peak = peaks.iter().copied().max().unwrap_or(0);
    if peak <= 8 {
        return vec![0; peaks.len()];
    }
    if peak >= 166 {
        return peaks.to_vec();
    }
    // min(166 / d, 3.2) を分数で保持し、ちょうど 0.5 の境界も正確に四捨五入する。
    let d = u64::from(peak - 8);
    let (num, den) = if d <= 51 { (16, 5) } else { (166, d) };
    peaks
        .iter()
        .map(|p| {
            let x = u64::from(p.saturating_sub(8));
            ((2 * num * x + den) / (2 * den)).min(255) as u8
        })
        .collect()
}

/// PCM / IEEE Float の各 20ms 区間で、全チャンネルの絶対値のピークを 0..=255 に量子化する。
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
    let is_float = match u16_at(format, 0)? {
        1 => false,
        3 => true,
        _ => return None,
    };
    let channels = u32::from(u16_at(format, 2)?);
    let rate = u32_at(format, 4)?;
    let byte_rate = u32_at(format, 8)?;
    let block = u32::from(u16_at(format, 12)?);
    let bits = u16_at(format, 14)?;
    let supported_bits = if is_float {
        matches!(bits, 32 | 64)
    } else {
        matches!(bits, 8 | 16 | 24 | 32)
    };
    if !supported_bits
        || channels == 0
        || rate == 0
        || block != channels * u32::from(bits / 8)
        || rate.checked_mul(block)? != byte_rate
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
            let quantized = if is_float {
                frame.chunks_exact(width).map(float_magnitude).max()?
            } else {
                let peak = frame.chunks_exact(width).map(pcm_magnitude).max()?;
                ((u64::from(peak) * 255 + full_scale / 2) / full_scale) as u8
            };
            envelope[point] = envelope[point].max(quantized);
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

fn float_magnitude(sample: &[u8]) -> u8 {
    let value = match *sample {
        [a, b, c, d] => f32::from_le_bytes([a, b, c, d]) as f64,
        [a, b, c, d, e, f, g, h] => f64::from_le_bytes([a, b, c, d, e, f, g, h]),
        _ => unreachable!("validated float sample size"),
    };
    if value.is_finite() {
        (value.abs().min(1.0) * 255.0).round() as u8
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lip_sync_gain_respects_noise_floor_cap_and_loud_utterances() {
        use super::normalize_lip_sync_amplitudes as normalize;
        assert!(normalize(&[]).is_empty());
        assert_eq!(normalize(&[0, 0]), [0, 0]);
        assert_eq!(normalize(&[0, 7, 8]), [0, 0, 0]);
        assert_eq!(normalize(&[8, 9]), [0, 3]);
        assert_eq!(normalize(&[0, 8, 36, 62]), [0, 0, 86, 166]);
        assert_eq!(normalize(&[59]), [163]);
        assert_eq!(normalize(&[60]), [166]);
        assert_eq!(normalize(&[62, 80]), [125, 166]);
        assert_eq!(normalize(&[109, 36, 0]), [166, 46, 0]);
        assert_eq!(normalize(&[8, 36, 165]), [0, 30, 166]);
        for peak in [166, 255] {
            let peaks = [0, 8, 36, peak];
            assert_eq!(normalize(&peaks), peaks);
        }
    }

    #[test]
    fn quiet_float32_peaks_stay_raw_until_playback_registration() {
        let wav = synthetic_pcm(3, 50, 1, 32, &[&0.2439_f32.to_le_bytes()]);
        let raw = wav_amplitudes(&wav).unwrap();
        assert_eq!(raw, [62]);
        assert_eq!(normalize_lip_sync_amplitudes(&raw), [166]);
    }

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
        assert_eq!(wav_amplitudes(&float), Some(vec![0]));
        assert_eq!(wav_duration(&float), Some(Duration::from_millis(20)));
        for unsupported in [
            synthetic_pcm(6, 50, 1, 32, &[&[0; 4]]),
            synthetic_pcm(3, 50, 1, 16, &[&[0; 2]]),
        ] {
            assert_eq!(wav_amplitudes(&unsupported), None);
        }
        let unaligned = synthetic_pcm(1, 100, 2, 16, &[&[0; 3]]);
        assert_eq!(wav_amplitudes(&unaligned), None);
        let empty = synthetic_pcm(1, 100, 2, 16, &[&[]]);
        assert_eq!(wav_amplitudes(&empty), None);
    }

    #[test]
    fn float_envelope_quantizes_boundaries_and_non_finite_samples_in_separate_windows() {
        for bits in [32_u16, 64_u16] {
            let values = [
                0.0_f64,
                -0.0,
                0.5,
                -0.5,
                1.0,
                -1.0,
                1.5,
                -1.5,
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
            ];
            let mut data = Vec::new();
            for value in values {
                match bits {
                    32 => data.extend_from_slice(&(value as f32).to_le_bytes()),
                    64 => data.extend_from_slice(&value.to_le_bytes()),
                    _ => unreachable!(),
                }
            }
            let wav = synthetic_pcm(3, 50, 1, bits, &[&data]);
            assert_eq!(
                wav_amplitudes(&wav),
                Some(vec![0, 0, 128, 128, 255, 255, 255, 255, 0, 0, 0]),
                "bits={bits}"
            );
        }
    }

    #[test]
    fn float_envelope_rejects_invalid_bits_alignment_rate_and_partial_frames() {
        let bytes = [0_u8; 8];
        for bits in [8_u16, 16, 24] {
            let wav = synthetic_pcm(3, 50, 1, bits, &[&bytes[..usize::from(bits / 8)]]);
            assert_eq!(wav_amplitudes(&wav), None, "bits={bits}");
        }
        for format in [0_u16, 2, 6, 0xfffe] {
            let wav = synthetic_pcm(format, 50, 1, 32, &[&[0; 4]]);
            assert_eq!(wav_amplitudes(&wav), None, "format={format}");
        }
        let valid = synthetic_pcm(3, 50, 1, 32, &[&[0; 4]]);
        let mut bad_align = valid.clone();
        bad_align[44..46].copy_from_slice(&8_u16.to_le_bytes());
        assert_eq!(wav_amplitudes(&bad_align), None);
        let mut bad_rate = valid.clone();
        bad_rate[40..44].copy_from_slice(&(50_u32 * 4 + 1).to_le_bytes());
        assert_eq!(wav_amplitudes(&bad_rate), None);
        let mut zero_channels = valid.clone();
        zero_channels[34..36].copy_from_slice(&0_u16.to_le_bytes());
        assert_eq!(wav_amplitudes(&zero_channels), None);
        let mut zero_rate = valid.clone();
        zero_rate[36..40].copy_from_slice(&0_u32.to_le_bytes());
        assert_eq!(wav_amplitudes(&zero_rate), None);
        let partial = synthetic_pcm(3, 50, 1, 32, &[&[0; 5]]);
        assert_eq!(wav_amplitudes(&partial), None);
    }
}
