// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fits a model to recordings, offline: a soundboard's resonances to the sound of a tap on its bridge, and a note's
//! partials, so that what is left of its onset without them can be played over modeled strings.
//!
//! Both are sums of damped sinusoids. They are found one by one, each at the highest peak of what those before it leave,
//! and moved to where they explain the most, the others taken away (least squares; the gains solved for every pitch and
//! decay tried, as in Golub and Pereyra's variable projection). Splitting a sound into sinusoids and a residual is
//! Serra and Smith's spectral modeling synthesis (1990).

use crate::model::{Board, BoardMode, BOARD_MODES};
use std::f64::consts::{LN_10, PI, TAU};

/// The slowest and fastest loss tried, as seconds to fall by 60 dB.
const DECAYS: (f64, f64) = (0.005, 100.0);
const LOWEST_HZ: f64 = 20.0;

/// A sinusoid that dies away, heard in every channel: `exp(-loss * t) * (cos * cos(w * t) + sin * sin(w * t))`.
#[derive(Clone, Debug, PartialEq)]
pub struct Damped {
    pub hz: f64,
    /// Seconds to fall by 60 dB.
    pub decay: f64,
    /// `[cos, sin]` at the first sample, for each channel.
    pub parts: Vec<[f64; 2]>,
}

/// Cosine and sine of a unit sinusoid that falls by `loss` a sample and turns by `angle`.
fn waves(loss: f64, angle: f64) -> impl Iterator<Item = (f64, f64)> {
    let (c, s) = ((-loss).exp() * angle.cos(), (-loss).exp() * angle.sin());
    std::iter::successors(Some((1.0, 0.0)), move |(x, y)| Some((c * x - s * y, s * x + c * y)))
}

/// `m * x = y` for a symmetric 2 by 2 `m`; zero where it has no one answer.
fn solve2(m: [f64; 3], y: [f64; 2]) -> [f64; 2] {
    let det = m[0] * m[2] - m[1] * m[1];
    if det <= 1.0e-14 * m[0] * m[2] {
        return [0.0; 2];
    }
    [(m[2] * y[0] - m[1] * y[1]) / det, (m[0] * y[1] - m[1] * y[0]) / det]
}

fn times(m: [f64; 3], x: [f64; 2]) -> [f64; 2] {
    [m[0] * x[0] + m[1] * x[1], m[1] * x[0] + m[2] * x[1]]
}
fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// What one sinusoid explains of the channels, its gains in each, and how to change its loss and angle for more.
struct Tried {
    energy: f64,
    parts: Vec<[f64; 2]>,
    step: [f64; 2],
}

fn attempt(channels: &[Vec<f64>], loss: f64, angle: f64) -> Tried {
    // Its products with itself and with the channels, plain and weighted with time once and twice.
    let mut own = [[0.0; 3]; 3];
    let mut with = vec![[[0.0; 2]; 2]; channels.len()];
    for (n, (x, y)) in waves(loss, angle).take(channels[0].len()).enumerate() {
        if x * x + y * y < 1.0e-20 {
            break;
        }
        let t = n as f64;
        for (own, weight) in own.iter_mut().zip([1.0, t, t * t]) {
            own[0] += weight * x * x;
            own[1] += weight * x * y;
            own[2] += weight * y * y;
        }
        for (with, channel) in with.iter_mut().zip(channels) {
            for (with, weight) in with.iter_mut().zip([1.0, t]) {
                with[0] += weight * channel[n] * x;
                with[1] += weight * channel[n] * y;
            }
        }
    }
    let (mut energy, mut parts, mut curve, mut slope) = (0.0, Vec::new(), [0.0; 3], [0.0; 2]);
    for [plain, timed] in with {
        let gains = solve2(own[0], plain);
        energy += dot(gains, plain);
        // The changes with loss and angle, as gains of the wave times t, less what other gains could do as well.
        let (by_loss, by_angle) = ([-gains[0], -gains[1]], [gains[1], -gains[0]]);
        let within = times(own[1], gains);
        let left = [timed[0] - within[0], timed[1] - within[1]];
        slope[0] += dot(by_loss, left);
        slope[1] += dot(by_angle, left);
        let (l, a) = (times(own[1], by_loss), times(own[1], by_angle));
        curve[0] += dot(by_loss, times(own[2], by_loss)) - dot(l, solve2(own[0], l));
        curve[1] += dot(by_loss, times(own[2], by_angle)) - dot(l, solve2(own[0], a));
        curve[2] += dot(by_angle, times(own[2], by_angle)) - dot(a, solve2(own[0], a));
        parts.push(gains);
    }
    Tried { energy, parts, step: solve2(curve, slope) }
}

/// Moves a sinusoid to where it explains the most of the channels.
fn settle(channels: &[Vec<f64>], loss: &mut f64, angle: &mut f64, bounds: (f64, f64)) -> Tried {
    let mut now = attempt(channels, *loss, *angle);
    for _ in 0..12 {
        let mut share = 1.0;
        let better = loop {
            let to = ((*loss + share * now.step[0]).clamp(bounds.0, bounds.1), (*angle + share * now.step[1]).clamp(1.0e-6, PI - 1.0e-6));
            let next = attempt(channels, to.0, to.1);
            if next.energy > now.energy {
                break Some((to, next));
            }
            share *= 0.5;
            if share < 0.01 {
                break None;
            }
        };
        let Some((to, next)) = better else { break };
        let done = next.energy - now.energy < 1.0e-12 * next.energy;
        (*loss, *angle, now) = (to.0, to.1, next);
        if done {
            break;
        }
    }
    now
}

/// In place, a power of two long.
fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        for k in 0..len / 2 {
            let (s, c) = (-TAU * k as f64 / len as f64).sin_cos();
            for a in (k..n).step_by(len) {
                let b = a + len / 2;
                let (x, y) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                (re[b], im[b]) = (re[a] - x, im[a] - y);
                (re[a], im[a]) = (re[a] + x, im[a] + y);
            }
        }
        len *= 2;
    }
}

/// The angle at which the channels together are loudest.
fn peak(channels: &[Vec<f64>], lowest: f64) -> f64 {
    let frames = channels[0].len();
    let n = (2 * frames).next_power_of_two();
    let mut power = vec![0.0; n / 2];
    for channel in channels {
        let (mut re, mut im) = (vec![0.0; n], vec![0.0; n]);
        for (i, (re, x)) in re.iter_mut().zip(channel).enumerate() {
            // Faded out, so that what still rings at the end leaves no side lobes.
            *re = x * (0.5 + 0.5 * (PI * i as f64 / frames as f64).cos());
        }
        fft(&mut re, &mut im);
        for (p, (re, im)) in power.iter_mut().zip(re.iter().zip(&im)) {
            *p += re * re + im * im;
        }
    }
    let first = ((lowest / TAU * n as f64).ceil() as usize).clamp(1, n / 2 - 1);
    let loudest = (first..n / 2).max_by(|a, b| power[*a].total_cmp(&power[*b])).unwrap_or(first);
    TAU * loudest as f64 / n as f64
}

fn add(channels: &mut [Vec<f64>], loss: f64, angle: f64, parts: &[[f64; 2]], sign: f64) {
    for (channel, [c, s]) in channels.iter_mut().zip(parts) {
        for (to, (x, y)) in channel.iter_mut().zip(waves(loss, angle)) {
            *to += sign * (c * x + s * y);
        }
    }
}

/// Up to `count` damped sinusoids that make up a sound, the lowest first. Channels are of one length.
///
/// None for no channels, channels of unequal or no length, or samples that are not finite.
pub fn damped(channels: &[&[f32]], rate: f64, count: usize) -> Option<Vec<Damped>> {
    let frames = channels.first()?.len();
    if frames < 16 || channels.iter().any(|c| c.len() != frames || c.iter().any(|x| !x.is_finite())) {
        return None;
    }
    let mut left: Vec<Vec<f64>> = channels.iter().map(|c| c.iter().map(|x| f64::from(*x)).collect()).collect();
    let total: f64 = left.iter().flatten().map(|x| x * x).sum();
    let loss_of = |decay: f64| 3.0 * LN_10 / (decay * rate);
    let bounds = (loss_of(DECAYS.1), loss_of(DECAYS.0));
    let mut found: Vec<(f64, f64, Vec<[f64; 2]>)> = Vec::new();
    let again = |left: &mut [Vec<f64>], mode: &mut (f64, f64, Vec<[f64; 2]>)| {
        add(left, mode.0, mode.1, &mode.2, 1.0);
        mode.2 = settle(left, &mut mode.0, &mut mode.1, bounds).parts;
        add(left, mode.0, mode.1, &mode.2, -1.0);
    };
    for _ in 0..count {
        let mut angle = peak(&left, TAU * LOWEST_HZ / rate);
        let decays = [0.01, 0.03, 0.1, 0.3, 1.0, 3.0, 10.0, 30.0];
        let energy = |loss: &f64| attempt(&left, *loss, angle).energy;
        let mut loss = decays.map(loss_of).into_iter().max_by(|a, b| energy(a).total_cmp(&energy(b)))?;
        let new = settle(&left, &mut loss, &mut angle, bounds);
        if new.energy <= 1.0e-10 * total {
            break;
        }
        add(&mut left, loss, angle, &new.parts, -1.0);
        found.push((loss, angle, new.parts));
        // Its nearest neighbors had some of it.
        found.sort_by(|a, b| (a.1 - angle).abs().total_cmp(&(b.1 - angle).abs()));
        for _ in 0..3 {
            found.iter_mut().take(4).for_each(|mode| again(&mut left, mode));
        }
    }
    for _ in 0..8 {
        found.iter_mut().for_each(|mode| again(&mut left, mode));
    }
    found.sort_by(|a, b| a.1.total_cmp(&b.1));
    Some(found.into_iter().map(|(loss, angle, parts)| Damped { hz: angle * rate / TAU, decay: 3.0 * LN_10 / (loss * rate), parts }).collect())
}

/// Gaussian elimination of a symmetric positive system, `m` row by row.
fn solve(mut m: Vec<Vec<f64>>, mut y: Vec<f64>) -> Vec<f64> {
    let n = y.len();
    for i in 0..n {
        // Two resonances that are all but one share its gain instead of canceling.
        m[i][i] *= 1.0 + 1.0e-9;
        let (done, rest) = m.split_at_mut(i + 1);
        let pivot = &done[i];
        for (k, row) in rest.iter_mut().enumerate() {
            let by = row[i] / pivot[i];
            for (x, p) in row[i..].iter_mut().zip(&pivot[i..]) {
                *x -= by * p;
            }
            y[i + 1 + k] -= by * y[i];
        }
    }
    for i in (0..n).rev() {
        let known: f64 = (i + 1..n).map(|k| m[i][k] * y[k]).sum();
        y[i] = (y[i] - known) / m[i][i];
    }
    y
}

/// A soundboard's resonances from its impulse response in stereo, which begins with the tap: at most `count`, up to
/// [`BOARD_MODES`]. The engine's all start with it, as sines, so they are given the gains that fit best as such; the
/// loudest gain becomes 1, as how hard the tap was is not known. The microphones' weights are the built-in model's.
///
/// None for what [`damped`] refuses, or silence.
pub fn board(left: &[f32], right: &[f32], rate: f64, count: usize) -> Option<Board> {
    let mut found = damped(&[left, right], rate, count.min(BOARD_MODES))?;
    found.retain(|m| (LOWEST_HZ..=16_000.0).contains(&m.hz));
    let loss = |m: &Damped| 3.0 * LN_10 / (m.decay * rate);
    let sines: Vec<Vec<f64>> = found.iter().map(|m| waves(loss(m), TAU * m.hz / rate).take(left.len()).map(|w| w.1).collect()).collect();
    let product = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    let own: Vec<Vec<f64>> = sines.iter().map(|a| sines.iter().map(|b| product(a, b)).collect()).collect();
    let gains = [left, right].map(|channel| {
        let channel: Vec<f64> = channel.iter().map(|x| f64::from(*x)).collect();
        let heard = solve(own.clone(), sines.iter().map(|s| product(s, &channel)).collect());
        // The engine drives a resonance with twice its loss, so that at its own pitch it rises to its gain.
        heard.iter().zip(&found).map(|(g, m)| g / (2.0 * loss(m))).collect::<Vec<f64>>()
    });
    let most = gains.iter().flatten().fold(0.0f64, |m, g| m.max(g.abs()));
    if most <= 0.0 {
        return None;
    }
    let mut modes = [BoardMode { hz: 0.0, decay: 0.1, left: 0.0, right: 0.0 }; BOARD_MODES];
    for (i, m) in found.iter().enumerate() {
        modes[i] =
            BoardMode { hz: m.hz as f32, decay: m.decay.clamp(0.005, 10.0) as f32, left: (gains[0][i] / most) as f32, right: (gains[1][i] / most) as f32 };
    }
    Some(Board { modes, len: found.len(), mics: Board::MICS })
}

/// How [`onset`] takes a note apart, in seconds from the blow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Onset {
    /// Partials to take away, at most.
    pub partials: usize,
    /// When the hammer and the noise of the blow are over and only partials ring: they are measured from here on.
    pub settled: f64,
    /// How long the partials take to come up to what they are then, about the hammer's contact.
    pub rise: f64,
    /// How long the residual is; it fades out over its second half.
    pub length: f64,
}

/// What a recorded note, which begins with the blow, has besides its partials: they are fitted to what follows the
/// onset, followed back to it, and subtracted. This is what an `"onset"` waveform's samples hold.
///
/// None for what [`damped`] refuses, or times that are out of order or outside the note.
pub fn onset(note: &[f32], rate: f64, how: Onset) -> Option<Vec<f32>> {
    let at = |seconds: f64| (seconds * rate) as usize;
    let (settled, length) = (at(how.settled), at(how.length));
    if !(0.0..=how.settled).contains(&how.rise) || length == 0 || length > note.len() {
        return None;
    }
    let partials = damped(&[note.get(settled..)?], rate, how.partials)?;
    let mut out: Vec<f64> = note[..length].iter().map(|x| f64::from(*x)).collect();
    for p in &partials {
        let (loss, angle) = (3.0 * LN_10 / (p.decay * rate), TAU * p.hz / rate);
        let [c, s] = p.parts[0];
        for (n, x) in out.iter_mut().enumerate() {
            let t = n as f64 - settled as f64;
            let risen = if (n as f64) < how.rise * rate { 0.5 - 0.5 * (PI * n as f64 / (how.rise * rate)).cos() } else { 1.0 };
            let (sin, cos) = (angle * t).sin_cos();
            *x -= risen * (-loss * t).exp() * (c * cos + s * sin);
        }
    }
    let half = length / 2;
    for (n, x) in out.iter_mut().enumerate().skip(half) {
        *x *= 0.5 + 0.5 * (PI * (n - half) as f64 / (length - half) as f64).cos();
    }
    Some(out.into_iter().map(|x| x as f32).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn energy(x: impl Iterator<Item = f64>) -> f64 {
        x.map(|x| x * x).sum()
    }
    fn noise(n: usize) -> Vec<f64> {
        let mut seed = 1;
        (0..n)
            .map(|_| {
                seed = crate::engine::next_random(seed);
                f64::from(seed) / f64::from(u32::MAX) * 2.0 - 1.0
            })
            .collect()
    }

    /// What the engine's soundboard sounds for a tap.
    fn tapped(modes: &[BoardMode], frames: usize) -> [Vec<f32>; 2] {
        let mut out = [vec![0.0; frames], vec![0.0; frames]];
        for m in modes {
            let loss = 3.0 * LN_10 / (f64::from(m.decay) * RATE);
            for (n, (_, y)) in waves(loss, TAU * f64::from(m.hz) / RATE).take(frames).enumerate() {
                out[0][n] += (2.0 * loss * y) as f32 * m.left;
                out[1][n] += (2.0 * loss * y) as f32 * m.right;
            }
        }
        out
    }

    #[test]
    fn a_boards_resonances_are_found_in_its_impulse_response() {
        let mode = |hz, decay, left, right| BoardMode { hz, decay, left, right };
        // Out of step between the channels, two close together, and one that is soon gone.
        let real = [
            mode(62.0, 0.6, 0.8, 0.7),
            mode(98.0, 0.45, 1.0, -0.9),
            mode(109.0, 0.4, -0.6, 0.5),
            mode(240.0, 0.3, 0.5, 0.9),
            mode(905.0, 0.12, -0.7, -0.4),
            mode(2400.0, 0.05, 0.6, 0.8),
        ];
        let [mut left, right] = tapped(&real, 24_000);
        // A recording's noise, 60 dB below its peak.
        let floor = left.iter().fold(0.0f32, |m, x| m.max(x.abs())) * 1.0e-3;
        left.iter_mut().zip(noise(24_000)).for_each(|(x, n)| *x += floor * n as f32);
        let fitted = board(&left, &right, RATE, real.len()).unwrap();
        assert_eq!(fitted.len, real.len());
        for (f, r) in fitted.modes.iter().zip(&real) {
            assert!((f.hz / r.hz - 1.0).abs() < 1.0e-3 && (f.decay / r.decay - 1.0).abs() < 0.03, "{f:?} for {r:?}");
            assert!((f.left - r.left).abs() < 0.03 && (f.right - r.right).abs() < 0.03, "{f:?} for {r:?}");
        }
    }

    #[test]
    fn an_onset_loses_its_partials_and_keeps_its_blow() {
        let frames = 48_000;
        let rise = 0.002;
        let mut tone = vec![0.0; frames];
        // Seven partials, the first of two strings that beat.
        for (hz, decay, level) in
            [(220.0, 6.0, 0.2), (220.4, 9.0, 0.1), (440.3, 4.0, 0.15), (661.0, 3.0, 0.1), (883.0, 2.0, 0.06), (1106.0, 1.5, 0.04), (1331.0, 1.0, 0.02)]
        {
            for (n, (x, (_, y))) in tone.iter_mut().zip(waves(3.0 * LN_10 / (decay * RATE), TAU * hz / RATE)).enumerate() {
                let risen = (n as f64 / (rise * RATE)).min(1.0);
                *x += level * y * (0.5 - 0.5 * (PI * risen).cos());
            }
        }
        let blow: Vec<f64> = noise(frames).iter().enumerate().map(|(n, x)| 0.1 * x * (-(n as f64) / (0.004 * RATE)).exp()).collect();
        let note: Vec<f32> = tone.iter().zip(&blow).map(|(t, b)| (t + b) as f32).collect();
        let how = Onset { partials: 10, settled: 0.06, rise, length: 0.1 };
        let rest = onset(&note, RATE, how).unwrap();
        assert_eq!(rest.len(), 4800);
        // What is not the blow, against the partials that were there.
        let first = 2400;
        let left = energy((0..first).map(|n| f64::from(rest[n]) - blow[n]));
        let was = energy(tone[..first].iter().copied());
        assert!(left < 1.0e-3 * was, "{} dB of the partials are left", 10.0 * (left / was).log10());
        assert_eq!(onset(&note, RATE, Onset { length: 2.0, ..how }), None);
        assert_eq!(onset(&note, RATE, Onset { rise: 0.1, ..how }), None);
        assert_eq!(onset(&note, RATE, Onset { length: f64::NAN, ..how }), None);
    }

    #[test]
    fn what_cannot_be_fitted_is_refused() {
        assert!(damped(&[], RATE, 4).is_none());
        assert!(damped(&[&[0.0; 100], &[0.0; 99]], RATE, 4).is_none());
        assert!(damped(&[&[f32::NAN; 100]], RATE, 4).is_none());
        assert_eq!(damped(&[&[0.0; 100]], RATE, 4), Some(Vec::new()));
        assert!(board(&[0.0; 100], &[0.0; 100], RATE, 4).is_none());
    }
}
