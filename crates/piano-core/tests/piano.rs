// SPDX-License-Identifier: AGPL-3.0-or-later
//! The instrument as a player hears it.
use oscairn_piano_core::{prepare, Engine, Model, Params, KEYS};
use std::f64::consts::TAU;

const RATE: f64 = 48_000.0;
const C3: usize = 27;
const C4: usize = 39;
const E4: usize = 43;

struct Rig {
    e: Engine,
    p: Params,
    ended: Vec<usize>,
}

impl Rig {
    fn new() -> Rig {
        Rig::with(Params::default())
    }
    fn with(p: Params) -> Rig {
        Rig { e: Engine::new(prepare(&Model::oscairn(), RATE)), p, ended: Vec::new() }
    }
    /// The parameters of a piano whose only sound is its strings': no board, no noise.
    fn strings_only() -> Params {
        Params { board_db: -60.0, damper_noise_db: -60.0, pedal_noise_db: -60.0, ..Params::default() }
    }
    fn strike(&mut self, key: usize, velocity: f32) -> &mut Rig {
        self.e.strike(key, velocity, &self.p);
        self
    }
    fn release(&mut self, key: usize) -> &mut Rig {
        self.e.release(key, &self.p);
        self
    }
    fn sustain(&mut self, position: f32) -> &mut Rig {
        self.e.set_sustain(position, &self.p);
        self
    }
    fn stereo(&mut self, seconds: f64) -> (Vec<f32>, Vec<f32>) {
        let n = (seconds * RATE) as usize;
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        for (l, r) in l.chunks_mut(128).zip(r.chunks_mut(128)) {
            self.e.render(&self.p, l, r, |key, at| {
                assert!(at <= 128);
                self.ended.push(key);
            });
        }
        (l, r)
    }
    fn mono(&mut self, seconds: f64) -> Vec<f32> {
        let (l, r) = self.stereo(seconds);
        l.iter().zip(&r).map(|(l, r)| 0.5 * (l + r)).collect()
    }
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>() / x.len() as f64).sqrt()
}
fn db(x: f64) -> f64 {
    20.0 * x.log10()
}
fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, x| m.max(x.abs()))
}
fn hz(key: usize) -> f64 {
    440.0 * 2f64.powf((key as f64 - 48.0) / 12.0)
}
/// The amplitude at a frequency.
fn tone(x: &[f32], hz: f64) -> f64 {
    let (mut c, mut s) = (0.0, 0.0);
    for (i, x) in x.iter().enumerate() {
        let at = TAU * hz * i as f64 / RATE;
        c += f64::from(*x) * at.cos();
        s += f64::from(*x) * at.sin();
    }
    2.0 * c.hypot(s) / x.len() as f64
}

#[test]
fn every_key_sounds_at_every_velocity_and_stays_in_range() {
    let mut e = Rig::new();
    for key in 0..KEYS {
        let mut before = 0.0;
        for velocity in [0.0, 0.01, 0.25, 0.5, 0.75, 1.0] {
            e.e.reset();
            let (l, r) = e.strike(key, velocity).stereo(0.3);
            assert!(l.iter().chain(&r).all(|x| x.is_finite()), "key {key} at {velocity}");
            let loud = rms(&l) + rms(&r);
            assert!(loud > 1.0e-5, "key {key} at {velocity} is silent: {loud}");
            assert!(peak(&l).max(peak(&r)) < 0.7, "key {key} at {velocity} is too loud: {}", peak(&l).max(peak(&r)));
            assert!(loud > before || velocity == 0.0, "key {key} is no louder at {velocity}");
            before = loud;
        }
    }
}

#[test]
fn pitch_is_right_across_the_keyboard() {
    let mut e = Rig::with(Params { stretch: 0.0, detune: 0.0, ..Rig::strings_only() });
    for key in (12..KEYS).step_by(5) {
        e.e.reset();
        e.strike(key, 0.5).stereo(0.05);
        let x = e.mono(0.5);
        let at = |cents: f64| tone(&x, hz(key) * 2f64.powf(cents / 1200.0));
        let best = (-60..=60).map(f64::from).max_by(|a, b| at(*a).total_cmp(&at(*b))).unwrap();
        assert!(best.abs() <= 3.0, "key {key} is {best} cents off");
    }
}

#[test]
fn a_harder_blow_is_louder_and_brighter_without_steps() {
    let mut e = Rig::with(Rig::strings_only());
    for key in [15, C4, 63] {
        let (mut loud, mut bright) = (0.0, 0.0);
        for velocity in 1..=127 {
            e.e.reset();
            let x = e.strike(key, velocity as f32 / 127.0).mono(0.1);
            let difference: Vec<f32> = x.windows(2).map(|w| w[1] - w[0]).collect();
            let (now, shine) = (rms(&x), rms(&difference) / rms(&x));
            if velocity > 1 {
                assert!(now > loud && db(now / loud) < 1.0, "key {key} velocity {velocity}: {} dB", db(now / loud));
                assert!(shine > bright * 0.98 && shine < bright * 1.1, "key {key} velocity {velocity}: {bright} to {shine}");
            }
            (loud, bright) = (now, shine);
        }
        let soft = {
            e.e.reset();
            let x = e.strike(key, 0.1).mono(0.1);
            rms(&x.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>()) / rms(&x)
        };
        assert!(bright > soft * 1.08, "key {key}: {soft} to {bright}");
    }
}

#[test]
fn a_released_key_stops_and_the_sustain_pedal_keeps_it() {
    let after = |pedal: f32| {
        let mut e = Rig::with(Rig::strings_only());
        e.sustain(pedal).strike(C4, 0.7).stereo(0.3);
        e.release(C4).stereo(0.5);
        rms(&e.mono(0.2))
    };
    assert!(db(after(1.0) / after(0.0)) > 40.0);
    // Half-pedaling: the further down, the longer it rings.
    let levels: Vec<f64> = [0.3, 0.45, 0.55, 0.65, 0.8].map(after).to_vec();
    assert!(levels.windows(2).all(|w| w[1] > w[0]), "{levels:?}");
}

#[test]
fn the_pedal_catches_a_note_that_is_dying() {
    let level = |caught: bool| {
        let mut e = Rig::with(Rig::strings_only());
        e.strike(C3, 0.8).stereo(0.3);
        e.release(C3).stereo(0.06);
        e.sustain(if caught { 1.0 } else { 0.0 }).stereo(0.4);
        rms(&e.mono(0.2))
    };
    assert!(db(level(true) / level(false)) > 20.0);
}

#[test]
fn sostenuto_keeps_only_the_keys_held_as_it_goes_down() {
    let mut e = Rig::new();
    e.strike(C3, 0.6).stereo(0.05);
    e.e.set_sostenuto(true);
    e.strike(E4, 0.6).stereo(0.05);
    e.release(C3).release(E4).stereo(3.0);
    assert_eq!(e.ended, [E4]);
    e.e.set_sostenuto(false);
    e.stereo(3.0);
    assert_eq!(e.ended, [E4, C3]);
}

#[test]
fn the_soft_pedal_is_softer_and_darker() {
    let mut e = Rig::with(Rig::strings_only());
    let mut play = |pedal: f32| {
        e.e.reset();
        e.e.set_soft(pedal);
        let x = e.strike(C4, 0.7).mono(0.3);
        (rms(&x), rms(&x.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>()) / rms(&x))
    };
    let (open, shifted) = (play(0.0), play(1.0));
    assert!(shifted.0 < open.0 * 0.9 && shifted.1 < open.1 * 0.97, "{open:?} {shifted:?}");
}

/// What playing C4 adds beyond the two notes played alone: the instrument is linear once the hammers have left, so
/// only one note's strings answering the other's can make a difference.
fn answered(hold: bool, p: Params) -> Vec<f32> {
    let play = |low: bool, high: bool| {
        let mut e = Rig::with(p);
        if low {
            e.strike(C3, 0.1);
        }
        e.stereo(0.5);
        if low && !hold {
            e.release(C3);
        }
        e.stereo(1.0);
        if high {
            e.strike(C4, 0.9);
        }
        e.stereo(0.4);
        e.release(C4).stereo(0.5);
        e.mono(0.5)
    };
    let (both, low, high) = (play(true, true), play(true, false), play(false, true));
    both.iter().zip(low.iter().zip(&high)).map(|(b, (l, h))| b - l - h).collect()
}

#[test]
fn a_held_string_answers_another_note() {
    let p = Rig::strings_only();
    let held = answered(true, p);
    assert!(rms(&held) > 1.0e-5, "{}", rms(&held));
    // It answers at the partial they share, C3's second, not between its partials.
    assert!(tone(&held, hz(C4)) > 20.0 * tone(&held, hz(C4) * 1.2));
    assert!(rms(&answered(false, p)) < 0.02 * rms(&held), "a damped string answered");
    assert!(rms(&answered(true, Params { resonance_db: -60.0, ..p })) < 1.0e-3 * rms(&held));
}

#[test]
fn the_open_strings_sound_the_same_in_blocks_of_any_length() {
    let play = |block: usize| {
        let mut rig = Rig::with(Rig::strings_only());
        rig.sustain(1.0).strike(C3, 0.7).strike(E4, 0.5);
        // The hammers' contact ends with a block, so let them go first.
        rig.mono(0.1);
        let n = (0.4 * RATE) as usize;
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        for (l, r) in l.chunks_mut(block).zip(r.chunks_mut(block)) {
            rig.e.render(&rig.p, l, r, |_, _| {});
        }
        l
    };
    let (even, odd) = (play(64), play(37));
    let most = even.iter().zip(&odd).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
    assert!(most < 1.0e-3 * peak(&even), "{most} against {}", peak(&even));
}

#[test]
fn the_pedal_opens_every_string() {
    let ring = |p: Params| {
        let mut e = Rig::with(p);
        e.sustain(1.0).strike(C4, 0.9).stereo(1.0);
        // The strings of keys never struck: what a fade of the only voice leaves.
        e.e.choke(C4);
        e.stereo(0.1);
        assert_eq!(e.ended, [C4]);
        let x = e.mono(0.5);
        (rms(&x), tone(&x, hz(C3) * 2.0))
    };
    let p = Rig::strings_only();
    let (all, shared) = ring(p);
    assert!(all > 1.0e-4 && shared > 1.0e-5, "{all} {shared}");
    assert!(ring(Params { pedal_resonance_db: 6.0, ..p }).0 > 1.8 * all);
    assert_eq!(ring(Params { resonance_db: -60.0, ..p }).0, 0.0);
}

#[test]
fn a_damper_and_the_pedal_can_be_heard() {
    let noise = |p: Params, pedal: bool| {
        let mut e = Rig::with(p);
        if pedal {
            e.sustain(1.0);
        } else {
            e.strike(C4, 0.0).stereo(6.0);
            e.release(C4);
        }
        rms(&e.mono(0.1))
    };
    let p = Params::default();
    assert!(noise(p, true) > 1.0e-5);
    assert_eq!(noise(Params { pedal_noise_db: -60.0, ..p }, true), 0.0);
    assert!(noise(p, false) > 1.5 * noise(Params { damper_noise_db: -60.0, ..p }, false));
}

/// What the soundboard alone gives, in stereo: the piano with it less the piano without.
fn board_alone(p: Params, key: usize) -> (Vec<f32>, Vec<f32>) {
    let play = |p: Params| Rig::with(p).strike(key, 0.8).stereo(0.6);
    let (with, without) = (play(p), play(Params { board_db: -60.0, ..p }));
    let less = |a: Vec<f32>, b: Vec<f32>| a.iter().zip(&b).map(|(a, b)| a - b).collect();
    (less(with.0, without.0), less(with.1, without.1))
}

#[test]
fn the_lid_takes_the_top_off_the_board_and_fills_its_bottom() {
    let p = Params::default();
    let board = |lid: f32| board_alone(Params { lid, ..p }, 15).0;
    let (closed, half, open) = (board(0.0), board(0.5), board(1.0));
    let change = |x: &[f32], n: usize| {
        let near = hz(15) * n as f64;
        db(tone(x, near) / tone(&open, near))
    };
    // Below the shelf's reach, the weights alone: C2's fundamental, and its partials near 1 kHz.
    assert!(change(&closed, 1) > 0.5 && change(&closed, 15) < -2.0, "{} {}", change(&closed, 1), change(&closed, 15));
    assert!((change(&closed, 1)..0.0).is_empty() && change(&half, 1) > 0.2 && change(&half, 1) < change(&closed, 1));

    // The shelf, on the strings' own sound.
    let shine = |lid: f32| {
        let x = Rig::with(Params { lid, ..Rig::strings_only() }).strike(87, 0.9).mono(0.1);
        rms(&x)
    };
    let (closed, half, open) = (db(shine(0.0) / shine(1.0)), db(shine(0.5) / shine(1.0)), 0.0);
    assert!(closed < half - 1.5 && half < open - 1.5 && closed > -9.0, "{closed} {half}");
}

#[test]
fn the_microphones_change_balance_width_and_tail() {
    let play = |mic: usize| {
        // Without resonance, whose ring would hide the board's.
        let p = Params { mic, resonance_db: -60.0, ..Params::default() };
        let mut e = Rig::with(p);
        let (l, r) = e.strike(63, 0.9).stereo(0.3);
        let side: Vec<f32> = l.iter().zip(&r).map(|(l, r)| l - r).collect();
        let mid: Vec<f32> = l.iter().zip(&r).map(|(l, r)| l + r).collect();
        let bright = Rig::with(Params { mic, ..Rig::strings_only() }).strike(87, 0.9).mono(0.1);
        // The board after the note's end: how much is left 80 ms later.
        e.e.choke(63);
        e.stereo(0.01);
        let (first, _) = e.stereo(0.02);
        e.stereo(0.06);
        let (later, _) = e.stereo(0.02);
        (rms(&side) / rms(&mid), rms(&bright), rms(&later) / rms(&first))
    };
    let [player, close, stage, room] = [0, 1, 2, 3].map(play);
    assert!(close.0 > player.0 && player.0 > stage.0 && stage.0 > room.0, "width");
    assert!(close.1 > player.1 && player.1 > stage.1 && stage.1 > room.1, "brightness");
    assert!(room.2 > stage.2 && stage.2 > player.2 && player.2 > close.2, "tail");
}

#[test]
fn lid_and_microphones_leave_the_strings_alone() {
    // C3's fundamental lies under the shelf: its pitch and decay are the same wherever it is heard from.
    let play = |lid: f32, mic: usize| {
        let mut e = Rig::with(Params { lid, mic, ..Rig::strings_only() });
        e.strike(C3, 0.6).stereo(0.2);
        let (early, late) = (e.mono(0.5), e.mono(0.5));
        (tone(&late, hz(C3)) / tone(&early, hz(C3)), tone(&early, hz(C3) * 1.003) / tone(&early, hz(C3)))
    };
    let plain = play(1.0, 0);
    for (lid, mic) in [(0.0, 0), (1.0, 1), (0.5, 2), (0.0, 3)] {
        let now = play(lid, mic);
        assert!((now.0 / plain.0 - 1.0).abs() < 1.0e-3 && (now.1 / plain.1 - 1.0).abs() < 1.0e-3, "{now:?} {plain:?}");
    }
}

#[test]
fn it_falls_silent_exactly_and_says_so() {
    let mut e = Rig::new();
    assert!(e.e.is_silent());
    for key in [0, C3, C4, E4, 87] {
        e.strike(key, 1.0);
    }
    assert!(!e.e.is_silent());
    e.stereo(0.5);
    for key in [0, C3, C4, E4, 87] {
        e.release(key);
    }
    e.stereo(8.0);
    assert!(e.e.is_silent());
    assert_eq!(e.ended.len(), 5);
    let (l, r) = e.stereo(0.1);
    assert!(l.iter().chain(&r).all(|x| *x == 0.0));
}

#[test]
fn an_early_end_and_a_repeat_do_not_click() {
    // The largest step between samples against the note's own.
    let step = |x: &[f32]| x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    let mut e = Rig::new();
    e.strike(C3, 0.9).stereo(0.2);
    let ringing = step(&e.mono(0.1));
    e.e.choke(C3);
    let x = e.mono(0.05);
    assert_eq!(e.ended, [C3]);
    assert!(step(&x) < 1.2 * ringing, "{} {ringing}", step(&x));
    // Struck again in the middle of the fade, and again while it sounds.
    e.strike(C3, 0.9).stereo(0.2);
    e.e.choke(C3);
    e.stereo(0.001);
    let before = e.mono(0.0005);
    let after = e.strike(C3, 0.01).mono(0.002);
    assert!((after[0] - before[before.len() - 1]).abs() < 1.5 * ringing);
    assert!(step(&after) < 1.5 * ringing);
    e.stereo(0.5);
    assert_eq!(e.ended, [C3], "the repeated note went on");
}

#[test]
fn the_voice_limit_gives_up_the_least_heard() {
    let mut e = Rig::with(Params { polyphony: 8, ..Params::default() });
    e.sustain(1.0);
    for i in 0..8 {
        e.strike(30 + i, if i == 3 { 0.1 } else { 0.8 }).stereo(0.02);
    }
    e.release(34).release(33).stereo(0.02);
    e.strike(60, 0.8).stereo(0.02);
    assert_eq!(e.ended, [33], "the softest of the two no key holds");
    e.strike(61, 0.8).stereo(0.02);
    assert_eq!(e.ended, [33, 34]);
    // A chord of new notes takes the old, not one another.
    for key in 70..78 {
        e.strike(key, 0.5);
    }
    e.stereo(0.02);
    assert!(e.ended.iter().all(|k| *k < 70), "{:?}", e.ended);
    assert_eq!(e.e.voices().count(), 8);
    e.e.set_limit(3);
    e.stereo(0.02);
    assert_eq!(e.e.voices().count(), 3);
}

#[test]
fn a_model_changes_while_notes_sound() {
    let mut other = Model::oscairn();
    other.board.len = 0;
    let mut e = Rig::new();
    e.strike(C3, 0.9).stereo(0.3);
    let step = |x: &[f32]| x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    let ringing = step(&e.mono(0.1));
    e.e.set_model(prepare(&other, RATE));
    assert!(e.e.is_changing());
    let x = e.mono(0.05);
    assert!(!e.e.is_changing() && e.e.retired().is_some());
    // A fade out and in over 64 samples each.
    assert!(step(&x) < ringing + peak(&x) / 20.0, "{} {ringing}", step(&x));
    assert!(e.ended.is_empty() && rms(&x) > 1.0e-3);
}

#[test]
fn a_reset_piano_plays_as_a_new_one() {
    let play = |e: &mut Rig| {
        e.sustain(0.6).strike(C4, 0.7).strike(60, 0.4).stereo(0.2);
        e.release(C4).stereo(0.3)
    };
    let new = play(&mut Rig::new());
    let mut used = Rig::new();
    used.sustain(1.0).strike(10, 1.0).stereo(0.5);
    used.e.set_soft(1.0);
    used.e.reset();
    assert!(used.e.is_silent());
    assert!(play(&mut used) == new);
    // And one that fell silent by itself, once its pedal is where the new one's was.
    used.e.release_all(&used.p);
    used.sustain(0.0).stereo(12.0);
    assert!(used.e.is_silent());
    assert!(play(&mut used) == new);
}

#[test]
fn a_silent_piano_plays_the_same_after_an_odd_or_an_even_number_of_frames() {
    let play = |frames: usize| {
        let mut e = Rig::with(Rig::strings_only());
        e.sustain(1.0).strike(C3, 0.7);
        e.e.render(&e.p, &mut vec![0.0; frames], &mut vec![0.0; frames], |_, _| {});
        e.release(C3).sustain(0.0).stereo(12.0);
        assert!(e.e.is_silent());
        e.sustain(1.0).strike(C4, 0.7).stereo(0.3)
    };
    assert!(play(37) == play(38));
}

#[test]
fn random_playing_stays_bounded() {
    let mut e = Rig::new();
    let mut seed = 12345u32;
    let mut random = |n: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) % n
    };
    for _ in 0..4000 {
        let key = random(88) as usize;
        match random(8) {
            0..=3 => drop(e.strike(key, random(128) as f32 / 127.0)),
            4 | 5 => drop(e.release(key)),
            6 => drop(e.sustain(random(128) as f32 / 127.0)),
            _ => match random(4) {
                0 => e.e.set_sostenuto(random(2) == 1),
                1 => e.e.choke(key),
                2 => e.e.set_soft(random(128) as f32 / 127.0),
                _ => {
                    e.p.hardness = random(201) as f32 / 100.0 - 1.0;
                    e.p.strike_point = 0.5 + random(150) as f32 / 100.0;
                    e.p.tone = random(201) as f32 / 100.0 - 1.0;
                    e.p.board_decay = 0.25 + random(300) as f32 / 100.0;
                    e.p.lid = random(101) as f32 / 100.0;
                    e.p.mic = random(4) as usize;
                }
            },
        }
        let n = random(700) as usize;
        let (l, r) = e.stereo(n as f64 / RATE);
        assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() < 30.0));
    }
    e.e.release_all(&e.p);
    e.e.set_sostenuto(false);
    e.sustain(0.0).stereo(12.0);
    assert!(e.e.is_silent());
}

#[test]
fn it_plays_at_other_sample_rates() {
    for rate in [22_050.0, 44_100.0, 96_000.0, 192_000.0] {
        let p = Params::default();
        let mut e = Engine::new(prepare(&Model::oscairn(), rate));
        for key in 0..KEYS {
            e.reset();
            e.strike(key, 1.0, &p);
            let (mut l, mut r) = (vec![0.0; 4096], vec![0.0; 4096]);
            e.render(&p, &mut l, &mut r, |_, _| {});
            assert!(l.iter().chain(&r).all(|x| x.is_finite()) && peak(&l) < 0.8 && rms(&l) > 1.0e-4, "key {key} at {rate}: {} {}", peak(&l), rms(&l));
        }
    }
}

fn synthetic_bank() -> oscairn_piano_core::SampleBank {
    use oscairn_piano_core::{SampleBank, SampleRegion};
    use oscairn_sample_playback::SampleView;
    let tone = |hz: f64, amp: f64, frames: usize| -> SampleView {
        let pcm: Vec<i16> = (0..frames)
            .map(|i| {
                let t = i as f64 / RATE;
                let env = (-t * 1.5).exp();
                (amp * env * (std::f64::consts::TAU * hz * t).sin() * 30_000.0) as i16
            })
            .collect();
        SampleView::whole(&pcm, 1, RATE as f32).unwrap()
    };
    // Soft layer (vel 1..=63): 440 Hz, quiet; loud layer (vel 64..=127): 440 Hz + 880 Hz, louder.
    let soft = tone(440.0, 0.35, 48_000);
    let loud_pcm: Vec<i16> = (0..48_000)
        .map(|i| {
            let t = i as f64 / RATE;
            let env = (-t * 1.5).exp();
            let s = 0.65 * (std::f64::consts::TAU * 440.0 * t).sin() + 0.30 * (std::f64::consts::TAU * 880.0 * t).sin();
            (env * s * 30_000.0) as i16
        })
        .collect();
    let loud = SampleView::whole(&loud_pcm, 1, RATE as f32).unwrap();
    let region = |vel_lo, vel_hi, sample| SampleRegion {
        key_lo: 21,
        key_hi: 108,
        vel_lo,
        vel_hi,
        root: 69,
        transpose: 0,
        tune_cents: 0.0,
        gain: 1.0,
        pan: 0.0,
        start: 0,
        end: 0,
        loop_start: 0,
        loop_end: 0,
        looped: false,
        sample,
    };
    SampleBank { samples: vec![soft, loud], regions: vec![region(1, 63, 0), region(64, 127, 1)], soft_regions: Vec::new() }
}

#[test]
fn sampled_and_hybrid_models_play_multi_velocity_half_pedal_and_sympathetic_resonance() {
    use oscairn_piano_core::{prepare_any, prepare_sampled, AnySource, SourceKind};
    const A4: usize = 48; // MIDI 69 - 21
    let model = Model::oscairn();
    let bank = synthetic_bank();
    let p = Params::default();

    // 1. Multi-velocity playback & half-pedaling on sampled engine.
    let mut sampled = Engine::new(prepare_sampled(&model, bank.clone(), false, RATE));
    sampled.strike(A4, 0.3, &p);
    let (mut l_soft, mut r_soft) = (vec![0.0; 4800], vec![0.0; 4800]);
    sampled.render(&p, &mut l_soft, &mut r_soft, |_, _| {});
    sampled.reset();
    sampled.strike(A4, 0.95, &p);
    let (mut l_loud, mut r_loud) = (vec![0.0; 4800], vec![0.0; 4800]);
    sampled.render(&p, &mut l_loud, &mut r_loud, |_, _| {});
    assert!(rms(&l_soft) > 0.01 && rms(&l_loud) > rms(&l_soft) * 1.5, "loud={} soft={}", rms(&l_loud), rms(&l_soft));

    // Half-pedaling: pedal up damps faster than half-pedal, which damps faster than pedal down.
    let tail_at = |pedal: f32| {
        let mut e = Engine::new(prepare_sampled(&model, bank.clone(), false, RATE));
        e.set_sustain(pedal, &p);
        e.strike(A4, 0.8, &p);
        let (mut l, mut r) = (vec![0.0; 2400], vec![0.0; 2400]);
        e.render(&p, &mut l, &mut r, |_, _| {});
        e.release(A4, &p);
        let (mut l, mut r) = (vec![0.0; 14_400], vec![0.0; 14_400]);
        e.render(&p, &mut l, &mut r, |_, _| {});
        rms(&l[9600..])
    };
    let (up, half, down) = (tail_at(0.0), tail_at(0.55), tail_at(1.0));
    assert!(down > half * 1.2 && half > up * 1.2, "up={up} half={half} down={down}");

    // 2. Hybrid has sympathetic resonance on held open strings; sampled does not.
    let sympathetic_ring = |hybrid: bool| {
        let mut p_quiet = p;
        p_quiet.pedal_noise_db = -60.0;
        let mut e = Engine::new(prepare_sampled(&model, bank.clone(), hybrid, RATE));
        // Press sustain pedal, strike A3 (octave below A4), choke A3 after 100 ms so only open strings ring.
        e.set_sustain(1.0, &p_quiet);
        e.strike(A4 - 12, 0.9, &p_quiet);
        let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);
        e.render(&p_quiet, &mut l, &mut r, |_, _| {});
        e.choke(A4 - 12);
        let (mut l, mut r) = (vec![0.0; 9600], vec![0.0; 9600]);
        e.render(&p_quiet, &mut l, &mut r, |_, _| {});
        rms(&l[4800..])
    };
    let hybrid_ring = sympathetic_ring(true);
    let sampled_ring = sympathetic_ring(false);
    assert!(hybrid_ring > 1.0e-3 && sampled_ring < 1.0e-5, "hybrid_ring={hybrid_ring} sampled_ring={sampled_ring}");

    // 3. Runtime switching across Modeled -> Hybrid -> Sampled -> Modeled in Engine<AnySource>.
    let mut any = Engine::<AnySource>::new(prepare_any(&model, SourceKind::Modeled, None, RATE));
    any.strike(C4, 0.8, &p);
    let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
    any.render(&p, &mut l, &mut r, |_, _| {});
    for (kind, b) in [(SourceKind::Hybrid, Some(bank.clone())), (SourceKind::Sampled, Some(bank)), (SourceKind::Modeled, None)] {
        any.set_model(prepare_any(&model, kind, b, RATE));
        any.render(&p, &mut l, &mut r, |_, _| {});
        assert!(any.retired().is_some());
        any.strike(A4, 0.8, &p);
        any.render(&p, &mut l, &mut r, |_, _| {});
        assert!(l.iter().chain(&r).all(|x| x.is_finite()) && peak(&l) > 0.01, "kind={kind:?}");
    }
}
