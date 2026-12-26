# Oscairn Piano (`org.oscairn.piano`)

An acoustic piano for the [Oscairn](https://oscairn.org) synth platform: a CLAP instrument, written in Rust, whose
hammers, strings, dampers and soundboard are computed. The built-in piano has no samples and needs no download; other
models may play recordings.

This is the first milestone of [oscairn/piano#1](https://github.com/oscairn/piano/issues/1). Electric pianos live in
[oscairn/ep](https://github.com/oscairn/ep).

## What is done

- **Hammer.** A mass with nonlinear felt that meets the moving string, so loud notes are brighter as well as louder, and
  a key struck again strikes the string as it then is.
- **Strings.** Up to 80 partials a note with inharmonicity, stretched tuning, and unison strings slightly out of tune
  that beat and give a second, slower decay.
- **Open strings and soundboard.** Strings without their dampers ring with what is played, for held keys and with the
  pedal down. The stereo soundboard has 96 resonances.
- **Phantom partials.** A loud bass string is stretched by its own swing and sounds sums and differences of its
  partials, after Bank and Sujbert (2005): quadratic, so soft notes stay clean.
- **Duplex scale.** The undamped lengths beyond the bridge, one resonance for each of the top 40 keys.
- **Lid and microphones.** The lid from closed to full stick, and four places to listen from: player, close, stage, room.
- **Pedals.** Sustain with half-pedaling and catching a dying note, sostenuto, and a continuous soft pedal; the noise of
  dampers and pedal.
- **Models.** The built-in one is **Oscairn**; others are library items chosen in a picker
  ([docs/models.md](docs/models.md)). A model is modeled, sampled (`.owf`/`.osp` recordings with modeled dampers and
  pedals) or hybrid (recordings with modeled open strings and soundboard as well, or recorded onsets over modeled
  strings). It may have up to 97 keys, C0 to C8, a voicing for each of them, a muffler, an electric grand's pickups, and
  the sound of the key landing on its bed. `oscairn_piano_core::fit` fits soundboards and onsets to recordings, offline.
- **26 parameters** ([docs/parameters.md](docs/parameters.md)), a layout of six pages, saved state, and an init library.

It reports no latency and allocates nothing while it plays.

## Not yet

- A release workflow.
- A measurement of this build on a Cortex-A53: [docs/performance.md](docs/performance.md) estimates it from counted
  instructions and an earlier build's times.
- A model fitted to a recorded piano: the fitting functions have been tested on synthetic sounds only.
- Voicing by ear: the built-in model was tuned with the numbers `examples/survey.rs` prints.

## Layout

| Folder | What it holds |
| --- | --- |
| `crates/piano-core` | The instrument: `no_std`, no allocation while playing |
| `crates/piano-clap` | The CLAP plugin: parameters, state, the model picker |
| `Layouts`, `Types` | The panel and the model item type |
| `tools/release` | Writes the init library |

## Building

```sh
cargo test --workspace
cargo build --release -p oscairn-piano
cargo run --release -p oscairn-piano-core --example survey -- phrase.wav   # levels and decays, and a phrase to hear
```

## License

GNU Affero General Public License v3.0 — see [LICENSE](LICENSE).
