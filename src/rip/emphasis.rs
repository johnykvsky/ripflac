//! Undoes the pre-emphasis of some early CDs: their treble is boosted, and a player
//! has to turn it down again.

use std::f64::consts::PI;

/// A high shelf that follows the 50/15 µs curve closely at 44.1 kHz. The three numbers
/// are those of SoX.
const FREQUENCY: f64 = 5283.0;
const SLOPE: f64 = 0.4845;
const GAIN_DB: f64 = -9.477;

fn coefficients() -> ([f64; 3], [f64; 2]) {
    let a = 10f64.powf(GAIN_DB / 40.0);
    let w = 2.0 * PI * FREQUENCY / 44_100.0;
    let alpha = w.sin() / 2.0 * ((a + 1.0 / a) * (1.0 / SLOPE - 1.0) + 2.0).sqrt();
    let (cos, root) = (w.cos(), 2.0 * a.sqrt() * alpha);
    let a0 = (a + 1.0) - (a - 1.0) * cos + root;
    (
        [
            a * ((a + 1.0) + (a - 1.0) * cos + root) / a0,
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos) / a0,
            a * ((a + 1.0) + (a - 1.0) * cos - root) / a0,
        ],
        [
            2.0 * ((a - 1.0) - (a + 1.0) * cos) / a0,
            ((a + 1.0) - (a - 1.0) * cos - root) / a0,
        ],
    )
}

/// Takes 16-bit stereo and returns 24-bit stereo, so that nothing gets lost by rounding.
pub fn remove(audio: &[u8]) -> Vec<u8> {
    let (b, a) = coefficients();
    let mut state = [[0.0f64; 2]; 2];
    let mut out = Vec::with_capacity(audio.len() / 2 * 3);
    for (i, bytes) in audio.as_chunks::<2>().0.iter().enumerate() {
        let x = f64::from(i16::from_le_bytes([bytes[0], bytes[1]])) * 256.0;
        let z = &mut state[i % 2];
        if i < 2 {
            // As if the first sample had been there forever: no click where a track
            // starts in the middle of the music.
            *z = [x * (1.0 - b[0]), x * (b[2] - a[1])];
        }
        let y = b[0] * x + z[0];
        z[0] = b[1] * x - a[0] * y + z[1];
        z[1] = b[2] * x - a[1] * y;
        let sample = y.round().clamp(-8_388_608.0, 8_388_607.0) as i32;
        out.extend_from_slice(&sample.to_le_bytes()[..3]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_standard_curve() {
        let (b, a) = coefficients();
        for frequency in [20.0, 1000.0, 3000.0, 5000.0, 10_000.0, 16_000.0, 20_000.0] {
            let w = 2.0 * PI * frequency / 44_100.0;
            let power = |c: [f64; 3]| {
                let re = c[0] + c[1] * w.cos() + c[2] * (2.0 * w).cos();
                let im = c[1] * w.sin() + c[2] * (2.0 * w).sin();
                re * re + im * im
            };
            let ours = 10.0 * (power(b) / power([1.0, a[0], a[1]])).log10();
            let t = |us: f64| 1.0 + (2.0 * PI * frequency * us * 1e-6).powi(2);
            let standard = 10.0 * (t(15.0) / t(50.0)).log10();
            assert!(
                (ours - standard).abs() < 0.1,
                "{frequency}: {ours} {standard}"
            );
        }
    }

    #[test]
    fn keeps_the_level_of_low_sounds() {
        let audio: Vec<u8> = [1000i16, -2000]
            .repeat(5000)
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let out = remove(&audio);
        assert_eq!(out.len(), audio.len() / 2 * 3);
        assert_eq!(out[..6], out[out.len() - 6..], "settled from the start");
        let last = &out[out.len() - 6..];
        let sample = |b: &[u8]| i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8;
        assert!((sample(&last[..3]) - 256_000).abs() < 300);
        assert!((sample(&last[3..]) + 512_000).abs() < 600);
    }
}
