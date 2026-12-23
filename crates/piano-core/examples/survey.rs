// SPDX-License-Identifier: AGPL-3.0-or-later
//! Prints how the built-in piano measures across keys and velocities: peak and RMS (dBFS), spectral centroid at the
//! attack (Hz) and three times the time to fall by 20 dB (s). For setting a model's values.
//! With a file name, writes a short phrase to it as a 48 kHz float WAV to listen to.
use oscairn_piano_core::{prepare, Engine, Model, Params};

const RATE: f64 = 48_000.0;

fn main() {
    if let Some(path) = std::env::args().nth(1) {
        std::fs::write(&path, phrase()).expect("cannot write the file");
        return;
    }
    let p = Params::default();
    println!("key vel   peak    rms  centroid  t20*3");
    for key in (0..88).step_by(6).chain([87]) {
        for velocity in [10, 45, 80, 105, 127] {
            let mut e = Engine::new(prepare(&Model::oscairn(), RATE));
            e.strike(key, velocity as f32 / 127.0, &p);
            let (mut l, mut r) = (vec![0.0f32; 48_000 * 8], vec![0.0f32; 48_000 * 8]);
            e.render(&p, &mut l, &mut r, |_, _| {});
            let x: Vec<f64> = l.iter().zip(&r).map(|(a, b)| f64::from(a + b) / 2.0).collect();
            let peak = l.iter().chain(&r).fold(0.0f32, |m, x| m.max(x.abs()));
            let rms = |x: &[f64]| (x.iter().map(|x| x * x).sum::<f64>() / x.len() as f64).sqrt();
            // The centroid from the energy of the signal and of its difference.
            let d: Vec<f64> = x[..9600].windows(2).map(|w| w[1] - w[0]).collect();
            let centroid = (rms(&d) / rms(&x[..9600]) / 2.0).asin() * RATE / std::f64::consts::PI;
            let window = 2400;
            let start = rms(&x[window..2 * window]);
            let t20 = x.chunks(window).skip(1).position(|w| rms(w) < start * 0.1).map_or(f64::NAN, |i| i as f64 * 0.05);
            println!("{:3} {velocity:3} {:6.1} {:6.1} {centroid:9.0} {:6.1}", key + 21, 20.0 * peak.log10(), 20.0 * rms(&x[..24_000]).log10(), 3.0 * t20);
        }
    }
}

fn phrase() -> Vec<u8> {
    let p = Params::default();
    let mut e = Engine::new(prepare(&Model::oscairn(), RATE));
    let mut out = Vec::new();
    let mut play = |e: &mut Engine, seconds: f64| {
        let n = (seconds * RATE) as usize;
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        e.render(&p, &mut l, &mut r, |_, _| {});
        out.extend(l.iter().zip(&r).flat_map(|(a, b)| [a.to_le_bytes(), b.to_le_bytes()].concat()));
    };
    for (velocity, pedal) in [(0.35, 0.0), (0.65, 1.0), (0.95, 1.0)] {
        e.set_sustain(pedal, &p);
        for key in [15, 27, 34, 39, 43, 46, 51, 55, 63, 75] {
            e.strike(key, velocity, &p);
            play(&mut e, 0.22);
            e.release(key, &p);
        }
        for key in [15, 39, 43, 46, 51] {
            e.strike(key, velocity, &p);
        }
        play(&mut e, 2.5);
        e.release_all(&p);
        e.set_sustain(0.0, &p);
        play(&mut e, 0.8);
    }
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + out.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x03\0\x02\0");
    wav.extend(48_000u32.to_le_bytes());
    wav.extend((48_000u32 * 8).to_le_bytes());
    wav.extend(b"\x08\0\x20\0data");
    wav.extend((out.len() as u32).to_le_bytes());
    wav.extend(out);
    wav
}
