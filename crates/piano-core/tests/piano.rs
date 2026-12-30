// SPDX-License-Identifier: AGPL-3.0-or-later
//! The instrument as a player hears it.
use oscairn_piano_core::{prepare, Engine, KeyBottom, MicWeight, Model, Muffler, Params, Pickup, Voicing, FIRST_KEY, KEYS, MAX_POLYPHONY};
use std::f64::consts::TAU;

const RATE: f64 = 48_000.0;
/// The built-in model's first key.
const A0: usize = 9;
const C3: usize = 36;
const C4: usize = 48;
const E4: usize = 52;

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
        Rig::of(&Model::oscairn(), p)
    }
    fn of(model: &Model, p: Params) -> Rig {
        Rig { e: Engine::new(prepare(model, RATE)), p, ended: Vec::new() }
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
    440.0 * 2f64.powf((key as f64 - 57.0) / 12.0)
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
    for key in A0..KEYS {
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
    for key in (21..KEYS).step_by(5) {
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
    for key in [24, C4, 72] {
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
    let board = |lid: f32| board_alone(Params { lid, ..p }, 24).0;
    let (closed, half, open) = (board(0.0), board(0.5), board(1.0));
    let change = |x: &[f32], n: usize| {
        let near = hz(24) * n as f64;
        db(tone(x, near) / tone(&open, near))
    };
    // Below the shelf's reach, the weights alone: C2's fundamental, and its partials near 1 kHz.
    assert!(change(&closed, 1) > 0.5 && change(&closed, 15) < -2.0, "{} {}", change(&closed, 1), change(&closed, 15));
    assert!((change(&closed, 1)..0.0).is_empty() && change(&half, 1) > 0.2 && change(&half, 1) < change(&closed, 1));

    // The shelf, on the strings' own sound.
    let shine = |lid: f32| {
        let x = Rig::with(Params { lid, ..Rig::strings_only() }).strike(96, 0.9).mono(0.1);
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
        let (l, r) = e.strike(72, 0.9).stereo(0.3);
        let side: Vec<f32> = l.iter().zip(&r).map(|(l, r)| l - r).collect();
        let mid: Vec<f32> = l.iter().zip(&r).map(|(l, r)| l + r).collect();
        let bright = Rig::with(Params { mic, ..Rig::strings_only() }).strike(96, 0.9).mono(0.1);
        // The board after the note's end: how much is left 80 ms later.
        e.e.choke(72);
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
    for key in [A0, C3, C4, E4, 96] {
        e.strike(key, 1.0);
    }
    assert!(!e.e.is_silent());
    e.stereo(0.5);
    for key in [A0, C3, C4, E4, 96] {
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
        e.strike(39 + i, if i == 3 { 0.1 } else { 0.8 }).stereo(0.02);
    }
    e.release(43).release(42).stereo(0.02);
    e.strike(69, 0.8).stereo(0.02);
    assert_eq!(e.ended, [42], "the softest of the two no key holds");
    e.strike(70, 0.8).stereo(0.02);
    assert_eq!(e.ended, [42, 43]);
    // A chord of new notes takes the old, not one another.
    for key in 79..87 {
        e.strike(key, 0.5);
    }
    e.stereo(0.02);
    assert!(e.ended.iter().all(|k| *k < 79), "{:?}", e.ended);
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
        e.sustain(0.6).strike(C4, 0.7).strike(69, 0.4).stereo(0.2);
        e.release(C4).stereo(0.3)
    };
    let new = play(&mut Rig::new());
    let mut used = Rig::new();
    used.sustain(1.0).strike(19, 1.0).stereo(0.5);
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
        let key = A0 + random(88) as usize;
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
        for key in A0..KEYS {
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
    const A4: usize = 57;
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

/// The built-in model with every key there can be.
fn imperial() -> Model {
    let mut m = Model::oscairn();
    (m.low_key, m.high_key) = (FIRST_KEY, FIRST_KEY + KEYS as u8 - 1);
    m
}

/// How much of a sound is high.
fn shine(x: &[f32]) -> f64 {
    rms(&x.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>()) / rms(x)
}

#[test]
fn a_piano_of_97_keys_plays_them_all() {
    let model = imperial();
    assert_eq!((model.low_key, model.high_key), (12, 108));
    let p = Params::default();
    for rate in [22_050.0, 48_000.0, 192_000.0] {
        let mut e = Engine::new(prepare(&model, rate));
        for key in 0..KEYS {
            for velocity in [0.0, 0.5, 1.0] {
                e.reset();
                assert_eq!(e.strike(key, velocity, &p), key);
                let (mut l, mut r) = (vec![0.0; 9600], vec![0.0; 9600]);
                e.render(&p, &mut l, &mut r, |_, _| {});
                assert!(l.iter().chain(&r).all(|x| x.is_finite()) && peak(&l).max(peak(&r)) < 0.8, "key {key} at {velocity}, {rate} Hz");
                assert!(rms(&l) > 1.0e-6, "key {key} at {velocity}, {rate} Hz is silent");
            }
        }
        // Together, with every string open.
        e.reset();
        e.set_sustain(1.0, &p);
        (0..KEYS).for_each(|key| assert_eq!(e.strike(key, 0.6, &p), key));
        let (mut l, mut r) = (vec![0.0; 9600], vec![0.0; 9600]);
        e.render(&p, &mut l, &mut r, |_, _| {});
        assert!(l.iter().chain(&r).all(|x| x.is_finite()) && e.voices().count() == KEYS);
        // C0 has a damper like the rest.
        e.set_sustain(0.0, &p);
        e.release_all(&p);
        for _ in 0..12 {
            let n = rate as usize;
            e.render(&p, &mut vec![0.0; n], &mut vec![0.0; n], |_, _| {});
        }
        assert!(e.is_silent());
    }
    // The lowest string at its pitch: 16.35 Hz, by its fifth partial.
    let mut m = model;
    m.voicing[0].inharmonicity = Some(0.0);
    let mut e = Rig::of(&m, Params { stretch: 0.0, detune: 0.0, ..Rig::strings_only() });
    e.strike(0, 0.5).stereo(0.1);
    let x = e.mono(1.0);
    assert!(tone(&x, 5.0 * hz(0)) > 10.0 * tone(&x, 5.5 * hz(0)));
}

#[test]
fn keys_a_model_does_not_have_are_refused_and_fall_silent() {
    let mut e = Rig::new();
    for key in [0, A0 - 1, KEYS, usize::MAX] {
        assert_eq!(e.e.strike(key, 0.8, &e.p), MAX_POLYPHONY);
        e.release(key);
    }
    assert_eq!(e.e.voices().count(), 0);
    let mut short = Model::oscairn();
    (short.low_key, short.high_key) = (36, 96);
    // A model with fewer keys takes over from one with more, open strings ringing, and back.
    let mut e = Rig::of(&imperial(), Params::default());
    e.sustain(1.0).strike(0, 0.8).strike(C4, 0.8).stereo(0.3);
    for model in [short, imperial(), Model::oscairn()] {
        e.e.set_model(prepare(&model, RATE));
        let (l, r) = e.stereo(0.3);
        assert!(e.e.retired().is_some() && l.iter().chain(&r).all(|x| x.is_finite()) && rms(&l) > 1.0e-4);
        for (key, midi) in (0..KEYS).zip(FIRST_KEY..) {
            assert_eq!(e.e.strike(key, 0.3, &e.p) == key, (model.low_key..=model.high_key).contains(&midi));
        }
    }
    e.e.release_all(&e.p);
    e.sustain(0.0).stereo(12.0);
    assert!(e.e.is_silent());
}

#[test]
fn a_keys_voicing_is_its_own() {
    let p = Params { stretch: 1.0, detune: 0.0, resonance_db: -60.0, ..Rig::strings_only() };
    let play = |voicing: Voicing, key: usize| {
        let mut m = Model::oscairn();
        m.voicing[C4] = voicing;
        let mut e = Rig::of(&m, p);
        e.strike(key, 0.7);
        (e.mono(0.2), {
            e.stereo(1.0);
            e.mono(0.5)
        })
    };
    let plain = play(Voicing::NONE, C4);
    // The key beside it stays as it was.
    let all = Voicing { inharmonicity: Some(2.0e-3), brightness: -3.0, decay: 0.5, level: 6.0, tuning: 30.0 };
    assert!(play(all, C4 + 1) == play(Voicing::NONE, C4 + 1) && play(all, C4) != plain);

    let louder = play(Voicing { level: 6.0, ..Voicing::NONE }, C4);
    assert!((db(rms(&louder.0) / rms(&plain.0)) - 6.0).abs() < 0.1);
    let (dark, bright) = (play(Voicing { brightness: -3.0, ..Voicing::NONE }, C4), play(Voicing { brightness: 3.0, ..Voicing::NONE }, C4));
    assert!(shine(&dark.0) < 0.9 * shine(&plain.0) && shine(&plain.0) < 0.9 * shine(&bright.0));
    let short = play(Voicing { decay: 0.5, ..Voicing::NONE }, C4);
    assert!(db(rms(&short.1) / rms(&short.0)) < db(rms(&plain.1) / rms(&plain.0)) - 3.0);
    let at = |x: &[f32], partial: f64, b: f64, cents: f64| tone(x, partial * hz(C4) * (1.0 + b * partial * partial).sqrt() * 2f64.powf(cents / 1200.0));
    let sharp = play(Voicing { tuning: 50.0, ..Voicing::NONE }, C4);
    assert!(at(&sharp.1, 1.0, 0.0, 50.0) > 10.0 * at(&sharp.1, 1.0, 0.0, 0.0));
    let stiff = play(Voicing { inharmonicity: Some(2.0e-3), ..Voicing::NONE }, C4);
    assert!(at(&stiff.1, 4.0, 2.0e-3, 0.0) > 5.0 * at(&stiff.1, 4.0, 4.0e-4, 0.0));
}

#[test]
fn a_model_has_its_own_phantoms_duplex_and_microphones() {
    let play = |change: &dyn Fn(&mut Model), p: Params, key: usize| {
        let mut m = Model::oscairn();
        change(&mut m);
        Rig::of(&m, p).strike(key, 1.0).mono(0.3)
    };
    let less = |a: &[f32], b: &[f32]| rms(&a.iter().zip(b).map(|(a, b)| a - b).collect::<Vec<_>>());
    let p = Params { resonance_db: -60.0, ..Rig::strings_only() };
    // What is left without phantoms is the same; twice as loud adds as much again.
    let phantom = |db: f32| play(&|m| m.strings.phantom = db, p, A0 + 3);
    let (off, own, twice) = (phantom(-60.0), phantom(0.0), phantom(6.0206));
    assert!(less(&own, &off) > 1.0e-4 && (less(&twice, &off) / less(&own, &off) - 2.0).abs() < 0.01);

    let p = Rig::strings_only();
    let duplex = |level: f32, from: u8, to: u8| play(&|m| (m.strings.duplex.level, m.strings.duplex.from, m.strings.duplex.to) = (level, from, to), p, 79);
    let (off, own, half) = (duplex(-60.0, 69, 108), duplex(0.0, 69, 108), duplex(0.0, 90, 108));
    assert!(less(&own, &off) > 1.0e-5 && less(&half, &off) > 0.0 && less(&half, &off) < less(&own, &off));
    // Beyond the keys there are, none is left.
    let none = play(&|m| (m.high_key, m.strings.duplex.from) = (100, 101), p, 79);
    assert!(none.iter().all(|x| x.is_finite()));

    let stage = |low: f32| play(&|m| m.board.mics[2] = MicWeight { low, high: 0.0 }, Params { mic: 2, ..Params::default() }, C3);
    let player = |low: f32| play(&|m| m.board.mics[2] = MicWeight { low, high: 0.0 }, Params::default(), C3);
    assert!(less(&stage(12.0), &stage(1.5)) > 1.0e-3 && stage(1.5) == play(&|_| {}, Params { mic: 2, ..Params::default() }, C3));
    assert!(player(12.0) == player(1.5));
}

#[test]
fn a_muffler_is_softer_and_darker() {
    let play = |muffler: Option<Muffler>, velocity: f32| {
        let mut m = Model::oscairn();
        m.hammer.muffler = muffler;
        Rig::of(&m, Rig::strings_only()).strike(C4, velocity).mono(0.3)
    };
    let felt = Some(Muffler { stiffness: 0.05, loss: 0.5, width: 2.0 });
    for velocity in [0.2, 0.6, 1.0] {
        let (open, muffled) = (play(None, velocity), play(felt, velocity));
        assert!(rms(&muffled) < rms(&open) && rms(&muffled) > 0.05 * rms(&open), "at {velocity}: {} of {}", rms(&muffled), rms(&open));
        assert!(shine(&muffled) < 0.8 * shine(&open), "at {velocity}: {} of {}", shine(&muffled), shine(&open));
    }
    // Every key plays through the softest and widest strip.
    let mut m = imperial();
    m.hammer.muffler = Some(Muffler { stiffness: 0.001, loss: 0.9, width: 10.0 });
    let mut e = Rig::of(&m, Params::default());
    for key in 0..KEYS {
        e.e.reset();
        let x = e.strike(key, 1.0).mono(0.1);
        assert!(x.iter().all(|x| x.is_finite()) && peak(&x) < 0.8 && rms(&x) > 1.0e-7, "key {key}");
    }
}

#[test]
fn pickups_hear_the_strings_without_the_board() {
    let play = |pickup: Option<Pickup>, p: Params| {
        let mut m = Model::oscairn();
        m.pickup = pickup;
        Rig::of(&m, p).strike(A0 + 6, 0.8).mono(0.5)
    };
    let (air, dry) = (Params::default(), Params { board_db: -60.0, ..Params::default() });
    let only = |blend: f32| Some(Pickup { blend, level: 0.0 });
    // The pickups alone have no board left to turn down; no blend is no pickup.
    let (with, without) = (play(only(1.0), air), play(only(1.0), dry));
    assert!(with == without, "the board is heard");
    assert!(play(None, air) != play(None, dry) && play(only(0.0), air) == play(None, air));
    // A low fundamental, which a soundboard hardly gives off, is there at the bridge.
    let low = |x: &[f32]| tone(x, hz(A0 + 6)) / rms(x);
    let (acoustic, half, electric) = (play(None, dry), play(only(0.5), dry), play(only(1.0), dry));
    assert!(low(&electric) > 1.5 * low(&acoustic) && low(&half) > low(&acoustic), "{} {} {}", low(&acoustic), low(&half), low(&electric));
    let louder = play(Some(Pickup { blend: 1.0, level: 6.0 }), Params { knock_db: -60.0, ..dry });
    assert!(rms(&louder) > 1.5 * rms(&electric));
}

#[test]
fn the_key_bottom_is_as_loud_as_the_key_is_fast() {
    let thump = |velocity: f32, seconds: f64| {
        let play = |key_bottom: Option<KeyBottom>| {
            let mut m = Model::oscairn();
            m.key_bottom = key_bottom;
            let mut e = Rig::of(&m, Params::default());
            e.strike(C4, velocity).stereo(seconds);
            e.mono(0.1)
        };
        let (with, without) = (play(Some(KeyBottom { level: -20.0, hz: 90.0, decay: 0.08 })), play(None));
        rms(&with.iter().zip(&without).map(|(a, b)| a - b).collect::<Vec<_>>())
    };
    let (soft, loud) = (thump(0.2, 0.0), thump(1.0, 0.0));
    assert!(soft > 1.0e-5 && loud > 3.0 * soft, "{soft} {loud}");
    assert!(thump(1.0, 1.0) < 0.01 * loud, "it does not die away");
    // The instrument still falls silent.
    let mut m = Model::oscairn();
    m.key_bottom = Some(KeyBottom { level: 0.0, hz: 20.0, decay: 1.0 });
    let mut e = Rig::of(&m, Params::default());
    e.strike(C4, 1.0).stereo(0.1);
    e.release(C4).stereo(10.0);
    assert!(e.e.is_silent());
}

/// A burst of noise 50 ms long over every key, as the onset of a hybrid piano.
fn burst() -> oscairn_piano_core::SampleBank {
    use oscairn_sample_playback::SampleView;
    let mut seed = 1u32;
    let pcm: Vec<i16> = (0..2400)
        .map(|i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (f64::from((seed >> 16) as i16) * 0.3 * (1.0 - f64::from(i) / 2400.0).powi(3)) as i16
        })
        .collect();
    let mut bank = synthetic_bank();
    bank.samples = vec![SampleView::whole(&pcm, 1, RATE as f32).unwrap()];
    bank.regions.truncate(1);
    bank.regions[0].root = 60;
    (bank.regions[0].key_lo, bank.regions[0].vel_hi, bank.regions[0].sample) = (12, 127, 0);
    bank
}

#[test]
fn a_recorded_onset_is_heard_over_the_strings_and_moves_nothing() {
    use oscairn_piano_core::{prepare_any, AnySource, SourceKind};
    let play = |kind: SourceKind, strikes: usize| {
        let p = Params::default();
        let bank = (kind == SourceKind::Onset).then(burst);
        let mut e = Engine::<AnySource>::new(prepare_any(&Model::oscairn(), kind, bank, RATE));
        // Every string open: what drove the bridge would ring on in them.
        e.set_sustain(1.0, &p);
        let mut out = Vec::new();
        for _ in 0..strikes {
            e.strike(C4, 0.8, &p);
            let (mut l, mut r) = (vec![0.0; 960], vec![0.0; 960]);
            e.render(&p, &mut l, &mut r, |_, _| {});
            out.extend(l);
        }
        let (mut l, mut r) = (vec![0.0; 9600], vec![0.0; 9600]);
        e.render(&p, &mut l, &mut r, |_, _| {});
        out.extend(l);
        out
    };
    for strikes in [1, 5] {
        let (with, without) = (play(SourceKind::Onset, strikes), play(SourceKind::Modeled, strikes));
        let onset: Vec<f32> = with.iter().zip(&without).map(|(a, b)| a - b).collect();
        assert!(rms(&onset[..960]) > 1.0e-3, "no onset is heard");
        assert!(peak(&onset[960 * strikes + 2400..]) < 1.0e-5, "it goes on after its 50 ms");
        // The strings are the modeled ones, not a recording's.
        assert!(rms(&without) > 1.0e-3 && rms(&with[with.len() - 4800..]) > 1.0e-3);
    }
    // Struck twice within 20 ms, the first onset is not cut short: the second adds to it.
    let (once, twice) = (play(SourceKind::Onset, 1), play(SourceKind::Onset, 2));
    let (plain1, plain2) = (play(SourceKind::Modeled, 1), play(SourceKind::Modeled, 2));
    for i in (960..1920).step_by(37) {
        let (first, second) = (once[i] - plain1[i], once[i - 960] - plain1[i - 960]);
        assert!((twice[i] - plain2[i] - first - second).abs() < 1.0e-4, "at {i}");
    }
}

#[test]
fn stereo_soundstage_spreads_keys_and_collapses_cleanly_to_mono() {
    let lr_db = |key: usize, p: Params| {
        let (l, r) = Rig::with(p).strike(key, 0.8).stereo(0.4);
        db(rms(&l) / rms(&r))
    };
    // Direct strings + ITD + decorrelation: strong player-perspective separation across the keyboard.
    let dry = Rig::strings_only();
    assert!(lr_db(21, dry) > 8.0, "A1 direct should be >8 dB Left: {:.2} dB", lr_db(21, dry));
    assert!(lr_db(C3, dry) > 4.0, "C3 direct should be >4 dB Left: {:.2} dB", lr_db(C3, dry));
    assert!(lr_db(72, dry) < -4.5, "C6 direct should be >4.5 dB Right: {:.2} dB", lr_db(72, dry));
    assert!(lr_db(84, dry) < -8.0, "C7 direct should be >8 dB Right: {:.2} dB", lr_db(84, dry));

    // Full piano (with soundboard): bass clearly Left, treble clearly Right, wider than the old ±35% pan.
    let p = Params::default();
    let a1 = lr_db(21, p);
    let c3 = lr_db(C3, p);
    let c6 = lr_db(72, p);
    let c7 = lr_db(84, p);
    assert!(a1 > 4.0, "A1 should be clearly louder on Left: {a1:.2} dB");
    assert!(c3 > 2.0, "C3 should lean Left: {c3:.2} dB");
    assert!(c6 < -3.0, "C6 should lean Right: {c6:.2} dB");
    assert!(c7 < -6.0, "C7 should be clearly louder on Right: {c7:.2} dB");

    // Center note (E4) stays balanced left/right while carrying subtle stereo decorrelation.
    let (el, er) = Rig::with(dry).strike(E4, 0.8).stereo(0.4);
    let e_side: Vec<f32> = el.iter().zip(&er).map(|(l, r)| 0.5 * (l - r)).collect();
    let e_mid: Vec<f32> = el.iter().zip(&er).map(|(l, r)| 0.5 * (l + r)).collect();
    assert!(db(rms(&el) / rms(&er)).abs() < 1.0, "E4 should be centered: {:.2} dB", db(rms(&el) / rms(&er)));
    assert!(rms(&e_side) / rms(&e_mid) > 0.03, "E4 should have subtle stereo bloom");

    // Stereo Width = 0% collapses bit-exactly to mono with no comb filtering across the keyboard.
    let mono_p = Params { width: 0.0, ..dry };
    for key in [A0, 21, C3, E4, 72, 84, 96] {
        let (l, r) = Rig::with(mono_p).strike(key, 0.8).stereo(0.3);
        assert_eq!(l, r, "key {key} is not bit-exact mono at width = 0%");
    }
    // Mono sum at width = 0% vs stereo L+R sum stays close in energy (no deep comb cancellation).
    let (ml, _) = Rig::with(mono_p).strike(21, 0.8).stereo(0.4);
    let (sl, sr) = Rig::with(dry).strike(21, 0.8).stereo(0.4);
    let sum: Vec<f32> = sl.iter().zip(&sr).map(|(l, r)| 0.5 * (l + r)).collect();
    assert!(db(rms(&sum) / rms(&ml)).abs() < 1.5, "mono sum shifted by {:.2} dB", db(rms(&sum) / rms(&ml)));
}

#[test]
fn render_handles_zero_one_large_and_mismatched_buffer_lengths() {
    let mut e = Engine::new(prepare(&Model::oscairn(), RATE));
    let p = Params::default();
    e.strike(C4, 0.8, &p);

    // Zero-length block.
    e.render(&p, &mut [], &mut [], |_, _| {});

    // 1-sample blocks.
    for _ in 0..32 {
        let (mut l, mut r) = ([0.0; 1], [0.0; 1]);
        e.render(&p, &mut l, &mut r, |_, _| {});
        assert!(l[0].is_finite() && r[0].is_finite());
    }

    // Mismatched L/R buffer lengths must never panic and must zero any excess tail.
    let mut l = vec![1.0; 100];
    let mut r = vec![1.0; 37];
    e.render(&p, &mut l, &mut r, |_, _| {});
    assert!(l.iter().all(|x| x.is_finite()) && r.iter().all(|x| x.is_finite()));
    assert!(l[37..].iter().all(|x| *x == 0.0));

    let mut l = vec![1.0; 23];
    let mut r = vec![1.0; 90];
    e.render(&p, &mut l, &mut r, |_, _| {});
    assert!(l.iter().all(|x| x.is_finite()) && r.iter().all(|x| x.is_finite()));
    assert!(r[23..].iter().all(|x| *x == 0.0));

    // Large block (4096).
    let (mut l, mut r) = (vec![0.0; 4096], vec![0.0; 4096]);
    e.render(&p, &mut l, &mut r, |_, _| {});
    assert!(l.iter().all(|x| x.is_finite()) && r.iter().all(|x| x.is_finite()));
}

#[test]
fn extreme_sample_rates_and_board_decay_stay_finite_and_stable() {
    for rate in [8_000.0, 44_100.0, 48_000.0, 96_000.0, 192_000.0, 384_000.0] {
        let mut e = Engine::new(prepare(&Model::oscairn(), rate));
        // Mid EQ at 4000 Hz (Nyquist at 8 kHz), extreme board_decay & decay.
        let p = Params { mid_hz: 4000.0, mid_db: 12.0, low_db: 12.0, high_db: 12.0, board_decay: 0.0, decay: 0.0, mic: 1, ..Params::default() };
        e.strike(A0, 0.9, &p);
        e.strike(C4, 0.9, &p);
        e.strike(96, 0.9, &p);
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        for _ in 0..8 {
            e.render(&p, &mut l, &mut r, |_, _| {});
            assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() < 100.0), "unstable output at {rate} Hz");
        }
    }
}

#[test]
fn non_finite_inputs_do_not_poison_engine_state() {
    let mut e = Engine::new(prepare(&Model::oscairn(), RATE));
    let p = Params::default();
    e.set_sustain(f32::NAN, &p);
    e.set_sustain(f32::INFINITY, &p);
    e.set_soft(f32::NAN);
    e.set_soft(10.0);
    let slot = e.strike(C4, f32::NAN, &p);
    e.set_voice_volume(slot, f32::NAN);
    e.set_voice_volume(slot, f32::INFINITY);
    e.set_voice_volume(slot, -5.0);
    let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
    e.render(&p, &mut l, &mut r, |_, _| {});
    assert!(l.iter().chain(&r).all(|x| x.is_finite()), "NaN/Inf leaked into audio output");
    e.release(C4, &p);
    e.set_sustain(0.0, &p);
    for _ in 0..1000 {
        e.render(&p, &mut l, &mut r, |_, _| {});
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        if e.is_silent() {
            break;
        }
    }
    assert!(e.is_silent(), "engine failed to return to silence after non-finite inputs");
}
