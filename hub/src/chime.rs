//! A short two-note chime played by the hub itself, so it is heard even with
//! Windows system sounds turned off.
use std::sync::LazyLock;

use windows::{
    core::PCWSTR,
    Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT},
};

const RATE: u32 = 22_050;

/// The chime as a mono 16-bit WAV file.
static WAV: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let mut samples = Vec::new();
    for (hz, seconds) in [(880.0_f32, 0.14_f32), (1174.7, 0.30)] {
        let count = (RATE as f32 * seconds) as usize;
        for n in 0..count {
            let t = n as f32 / RATE as f32;
            // Short fade in and a decay to silence, so there are no clicks.
            let level = (t / 0.008).min(1.0) * (1.0 - n as f32 / count as f32).powi(2);
            let value = (t * hz * std::f32::consts::TAU).sin() * level * 0.6;
            samples.extend_from_slice(&((value * f32::from(i16::MAX)) as i16).to_le_bytes());
        }
    }
    let size = samples.len() as u32;
    let mut wav = Vec::with_capacity(44 + samples.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    for field in [16u32.to_le_bytes(), [1, 0, 1, 0], RATE.to_le_bytes(), (RATE * 2).to_le_bytes(), [2, 0, 16, 0]] {
        wav.extend_from_slice(&field);
    }
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&size.to_le_bytes());
    wav.extend_from_slice(&samples);
    wav
});

pub fn play() -> bool {
    // With SND_MEMORY the "name" is the WAV itself, which lives as long as the program.
    let wav = PCWSTR(WAV.as_ptr().cast());
    unsafe { PlaySoundW(wav, None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT) }.as_bool()
}

#[cfg(test)]
mod tests {
    #[test]
    fn wav_header_matches_its_data() {
        let wav = &*super::WAV;
        let data = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!((&wav[..4], &wav[36..40], data + 44), (&b"RIFF"[..], &b"data"[..], wav.len()));
        assert!(super::play(), "Windows refused the sound");
        std::thread::sleep(std::time::Duration::from_millis(600));
    }
}
