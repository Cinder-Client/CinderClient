//! the built in sounds, made from scratch at runtime as 44.1khz 16 bit mono wav

use std::f32::consts::TAU;

pub(crate) const RATE: u32 = 44_100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Use {
    Alert,
    Short,
    Ring,
}

pub(crate) struct Builtin {
    pub id: &'static str,
    pub label: &'static str,
    pub kind: Use,
    make: fn(&mut Track),
}

pub(crate) const BUILTINS: &[Builtin] = &[
    Builtin {
        id: "chime",
        label: "Chime",
        kind: Use::Alert,
        make: chime,
    },
    Builtin {
        id: "bubble",
        label: "Bubble",
        kind: Use::Alert,
        make: bubble,
    },
    Builtin {
        id: "glass",
        label: "Glass",
        kind: Use::Alert,
        make: glass,
    },
    Builtin {
        id: "pop",
        label: "Pop",
        kind: Use::Alert,
        make: pop,
    },
    Builtin {
        id: "marimba",
        label: "Marimba",
        kind: Use::Alert,
        make: marimba,
    },
    Builtin {
        id: "retro",
        label: "Retro",
        kind: Use::Alert,
        make: retro,
    },
    Builtin {
        id: "soft",
        label: "Soft bell",
        kind: Use::Alert,
        make: soft,
    },
    Builtin {
        id: "droplet",
        label: "Droplet",
        kind: Use::Alert,
        make: droplet,
    },
    Builtin {
        id: "blip-up",
        label: "Blip up",
        kind: Use::Short,
        make: blip_up,
    },
    Builtin {
        id: "blip-down",
        label: "Blip down",
        kind: Use::Short,
        make: blip_down,
    },
    Builtin {
        id: "tick",
        label: "Tick",
        kind: Use::Short,
        make: tick,
    },
    Builtin {
        id: "ring-classic",
        label: "Classic ring",
        kind: Use::Ring,
        make: ring_classic,
    },
    Builtin {
        id: "ring-marimba",
        label: "Marimba ring",
        kind: Use::Ring,
        make: ring_marimba,
    },
    Builtin {
        id: "ring-synth",
        label: "Synth pulse",
        kind: Use::Ring,
        make: ring_synth,
    },
    Builtin {
        id: "ring-harp",
        label: "Harp",
        kind: Use::Ring,
        make: ring_harp,
    },
    Builtin {
        id: "ring-digital",
        label: "Digital",
        kind: Use::Ring,
        make: ring_digital,
    },
];

pub(crate) fn find(id: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.id == id)
}

pub(crate) fn render(b: &Builtin) -> Vec<u8> {
    let mut t = Track::default();
    (b.make)(&mut t);
    wav(&t.finish(), 1, RATE)
}

/// note number to hz, 69 = a4
fn hz(note: i32) -> f32 {
    440.0 * 2f32.powf((note - 69) as f32 / 12.0)
}

/// float samples, mixed in place
#[derive(Default)]
pub(crate) struct Track {
    s: Vec<f32>,
}

impl Track {
    fn at(&mut self, t: f32, len: f32) -> &mut [f32] {
        let a = (t * RATE as f32) as usize;
        let n = (len * RATE as f32) as usize;
        if self.s.len() < a + n {
            self.s.resize(a + n, 0.0);
        }
        &mut self.s[a..a + n]
    }

    /// partials as (ratio, gain, decay per second), attack in seconds
    fn voice(
        &mut self,
        t: f32,
        f: f32,
        len: f32,
        amp: f32,
        attack: f32,
        partials: &[(f32, f32, f32)],
    ) {
        let out = self.at(t, len);
        let n = out.len();
        for (i, o) in out.iter_mut().enumerate() {
            let x = i as f32 / RATE as f32;
            let env_in = (x / attack.max(1e-4)).min(1.0);
            // short fade at the very end so nothing clicks
            let env_out = ((n - i) as f32 / (0.004 * RATE as f32)).min(1.0);
            let mut v = 0.0;
            for &(r, g, d) in partials {
                v += g * (TAU * f * r * x).sin() * (-d * x).exp();
            }
            *o += amp * env_in * env_out * v;
        }
    }

    fn bell(&mut self, t: f32, note: i32, len: f32, amp: f32) {
        self.voice(
            t,
            hz(note),
            len,
            amp,
            0.002,
            &[
                (1.0, 1.0, 4.0),
                (2.0, 0.45, 6.0),
                (3.0, 0.2, 9.0),
                (4.2, 0.1, 13.0),
                (5.4, 0.05, 18.0),
            ],
        );
    }

    fn mallet(&mut self, t: f32, note: i32, amp: f32) {
        self.voice(
            t,
            hz(note),
            0.6,
            amp,
            0.002,
            &[(1.0, 1.0, 9.0), (4.0, 0.3, 25.0), (9.9, 0.08, 45.0)],
        );
    }

    /// pitch moves from f0 to f1 over the sound, sine with a decay
    fn sweep(&mut self, t: f32, f0: f32, f1: f32, len: f32, amp: f32, decay: f32) {
        let out = self.at(t, len);
        let n = out.len() as f32;
        let mut phase = 0.0f32;
        for (i, o) in out.iter_mut().enumerate() {
            let k = i as f32 / n;
            let f = f0 * (f1 / f0).powf(k);
            phase += TAU * f / RATE as f32;
            let x = i as f32 / RATE as f32;
            let env = (x / 0.002).min(1.0) * (-decay * x).exp() * ((n - i as f32) / 120.0).min(1.0);
            *o += amp * env * phase.sin();
        }
    }

    /// band limited-ish square, a few odd harmonics
    fn square(&mut self, t: f32, note: i32, len: f32, amp: f32) {
        self.voice(
            t,
            hz(note),
            len,
            amp,
            0.001,
            &[
                (1.0, 1.0, 6.0),
                (3.0, 0.33, 6.0),
                (5.0, 0.2, 6.0),
                (7.0, 0.14, 6.0),
            ],
        );
    }

    /// karplus strong pluck, fixed seed so it sounds the same every time
    fn pluck(&mut self, t: f32, note: i32, len: f32, amp: f32) {
        let period = (RATE as f32 / hz(note)).round().max(2.0) as usize;
        let mut seed = 0x2545_f491u32 ^ note as u32;
        let mut ring: Vec<f32> = (0..period)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed as f32 / u32::MAX as f32) * 2.0 - 1.0
            })
            .collect();
        let out = self.at(t, len);
        let n = out.len();
        let mut last = 0.0;
        for (i, o) in out.iter_mut().enumerate() {
            let j = i % period;
            let v = ring[j];
            ring[j] = 0.996 * 0.5 * (v + last);
            last = v;
            let edges =
                (i as f32 / (0.003 * RATE as f32)).min(1.0) * ((n - i) as f32 / 200.0).min(1.0);
            *o += amp * v * edges;
        }
    }

    fn silence_until(&mut self, t: f32) {
        let n = (t * RATE as f32) as usize;
        if self.s.len() < n {
            self.s.resize(n, 0.0);
        }
    }

    /// normalised to a comfortable peak
    fn finish(self) -> Vec<i16> {
        let peak = self.s.iter().fold(0f32, |m, v| m.max(v.abs())).max(1e-6);
        let g = 0.7 / peak;
        self.s
            .iter()
            .map(|v| (v * g * i16::MAX as f32).round() as i16)
            .collect()
    }
}

fn chime(t: &mut Track) {
    t.bell(0.0, 84, 0.9, 0.8);
    t.bell(0.12, 91, 1.1, 0.7);
}

fn bubble(t: &mut Track) {
    t.sweep(0.0, 380.0, 1100.0, 0.09, 0.9, 18.0);
    t.sweep(0.1, 520.0, 1500.0, 0.08, 0.7, 20.0);
}

fn glass(t: &mut Track) {
    t.voice(
        0.0,
        hz(93),
        1.2,
        0.8,
        0.001,
        &[
            (1.0, 1.0, 5.0),
            (2.76, 0.5, 8.0),
            (5.4, 0.25, 14.0),
            (8.93, 0.12, 22.0),
        ],
    );
}

fn pop(t: &mut Track) {
    t.sweep(0.0, 900.0, 220.0, 0.07, 1.0, 35.0);
}

fn marimba(t: &mut Track) {
    for (i, n) in [72, 76, 79].into_iter().enumerate() {
        t.mallet(i as f32 * 0.085, n, 0.8);
    }
}

fn retro(t: &mut Track) {
    for (i, n) in [84, 88, 91, 96].into_iter().enumerate() {
        t.square(i as f32 * 0.055, n, 0.07, 0.5);
    }
}

fn soft(t: &mut Track) {
    t.voice(
        0.0,
        hz(79),
        1.3,
        0.8,
        0.03,
        &[(1.0, 1.0, 3.0), (2.0, 0.2, 5.0)],
    );
}

fn droplet(t: &mut Track) {
    t.sweep(0.0, 700.0, 1800.0, 0.12, 0.9, 25.0);
    t.sweep(0.13, 1100.0, 2200.0, 0.06, 0.35, 40.0);
}

fn blip_up(t: &mut Track) {
    t.voice(0.0, hz(76), 0.09, 0.8, 0.002, &[(1.0, 1.0, 12.0)]);
    t.voice(0.08, hz(83), 0.14, 0.8, 0.002, &[(1.0, 1.0, 12.0)]);
}

fn blip_down(t: &mut Track) {
    t.voice(0.0, hz(83), 0.09, 0.8, 0.002, &[(1.0, 1.0, 12.0)]);
    t.voice(0.08, hz(76), 0.14, 0.8, 0.002, &[(1.0, 1.0, 12.0)]);
}

fn tick(t: &mut Track) {
    t.sweep(0.0, 2400.0, 1600.0, 0.03, 1.0, 90.0);
}

fn ring_classic(t: &mut Track) {
    // two tones with a fast warble, two bursts then a pause
    for burst in [0.0, 0.6] {
        let out = t.at(burst, 0.45);
        for (i, o) in out.iter_mut().enumerate() {
            let x = i as f32 / RATE as f32;
            let warble = 0.5 + 0.5 * (TAU * 20.0 * x).sin().signum();
            let edge = (x / 0.01).min(1.0) * ((0.45 - x) / 0.01).clamp(0.0, 1.0);
            *o += 0.5 * edge * warble * ((TAU * 440.0 * x).sin() + (TAU * 480.0 * x).sin());
        }
    }
    t.silence_until(3.0);
}

fn ring_marimba(t: &mut Track) {
    let tune = [
        (0.0, 76),
        (0.18, 79),
        (0.36, 84),
        (0.54, 79),
        (0.72, 83),
        (0.9, 86),
    ];
    for (at, n) in tune {
        t.mallet(at, n, 0.8);
    }
    t.silence_until(2.6);
}

fn ring_synth(t: &mut Track) {
    for i in 0..6 {
        let at = i as f32 * 0.16;
        for n in [69, 73, 76] {
            t.square(at, n + if i >= 3 { 2 } else { 0 }, 0.12, 0.25);
        }
    }
    t.silence_until(2.6);
}

fn ring_harp(t: &mut Track) {
    for (i, n) in [60, 64, 67, 72, 76, 79, 84].into_iter().enumerate() {
        t.pluck(i as f32 * 0.09, n, 1.2, 0.6);
    }
    t.silence_until(3.0);
}

fn ring_digital(t: &mut Track) {
    for group in [0.0, 0.7] {
        for k in 0..3 {
            t.voice(
                group + k as f32 * 0.12,
                1320.0,
                0.08,
                0.6,
                0.002,
                &[(1.0, 1.0, 0.0)],
            );
        }
    }
    t.silence_until(2.6);
}

/// canonical pcm wav
pub(crate) fn wav(samples: &[i16], channels: u16, rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&channels.to_le_bytes());
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
    v.extend_from_slice(&(channels * 2).to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_renders_a_sane_wav() {
        for b in BUILTINS {
            let w = render(b);
            assert!(
                w.starts_with(b"RIFF") && &w[8..16] == b"WAVEfmt ",
                "{}",
                b.id
            );
            let secs = (w.len() - 44) as f32 / 2.0 / RATE as f32;
            let (lo, hi) = match b.kind {
                Use::Short => (0.02, 0.5),
                Use::Alert => (0.05, 2.0),
                Use::Ring => (2.0, 4.0),
            };
            assert!((lo..=hi).contains(&secs), "{} is {secs}s", b.id);
            let samples: Vec<i16> = w[44..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| i16::from_le_bytes(*c))
                .collect();
            let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert!(peak > 10_000 && peak < 30_000, "{} peak {peak}", b.id);
            assert!(
                samples[0].unsigned_abs() < 2000,
                "{} starts with a click",
                b.id
            );
        }
    }

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<_> = BUILTINS.iter().map(|b| b.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), BUILTINS.len());
    }
}
