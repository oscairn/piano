# Saved test states

Saved states of Oscairn Piano (plugin id `org.oscairn.piano`), one folder per published version,
each written by that version's CLAP `state.save` implementation. `cargo test` loads every `.state`
file under `tests/states/` through the plugin's CLAP entry points (`saved_test_states_open_and_sound`):
each must open cleanly, round-trip through `state.save`, and render finite, non-silent audio.
The `oscairn/packages` `state-check` job plays these same files against published builds.

## Versions covered

- `0.1.0`: initial release (built-in modeled Oscairn piano; `oscairn-plugin` CLAP state).
- `0.2.0`: polyphony to 256, hybrid and sampled models; the last version without Lid and Mic Position (24 parameters).
- `0.3.0`: phantom partials, duplex scale, Lid and Mic Position (26 parameters); model format 2.
- `0.3.2`: v0.3.2 release (26 parameters; model format 2).
- `0.4.0`: v0.4.0 release (`oscairn/samplepack` disk streaming; 26 parameters; model format 2).
- `0.4.1`: v0.4.1 release (per-sample streaming, configurable ring pool, and ring-aware voice stealing; 26 parameters; model format 2).
- `0.4.2`: v0.4.2 release (`oscairn/samplepack@ff5e3888` `OSCAIRN_MAX_STREAM_RINGS=0` uncapped ring pool; 26 parameters; model format 2).
- `0.4.3`: v0.4.3 release (RT audio path, state restore, and edge sample-rate hardening; 26 parameters; model format 2).
- `0.4.4`: v0.4.4 release (deep audit pass 2 FFI/engine hardening and `oscairn/samplepack@d18e3b8`; 26 parameters; model format 2).
- `0.4.5`: v0.4.5 release (widget focus stop geometry fixes; 26 parameters; model format 2).

## The files

### 0.1.0

- `default-oscairn.state`: fresh instance at defaults (built-in Oscairn piano).
- `bright-concert.state`: brighter concert voicing (`hardness=0.78`, `tone=0.65`, `resonance=0.7`, `width=0.85`).
- `soft-intimate.state`: softer intimate voicing (`hardness=0.25`, `tone=0.3`, `decay=0.6`, `board=0.65`).

### 0.2.0

- `default-oscairn.state`: fresh instance at defaults.
- `bright-concert.state`: Hammer Hardness 45, Tone 35, String Resonance 3 dB, Stereo Width 130, Polyphony Limit 128.
- `soft-intimate.state`: Hammer Hardness -40, Tone -30, String Decay 80, Soundboard -4 dB, Board Decay 150.

Written by the source at tag `v0.2.0`, with the generator below pointed at `0.2.0` and given these values. Do not write
them again with a later build: they would gain its parameters.

### 0.3.0

- `default-oscairn.state`: fresh instance at defaults.
- `bright-concert.state`: Hammer Hardness 45, Tone 35, String Resonance 3 dB, Stereo Width 130, Polyphony Limit 128, Lid 100, Mic Position Stage (2).
- `soft-intimate.state`: Hammer Hardness -40, Tone -30, String Decay 80, Soundboard -4 dB, Board Decay 150, Lid 35, Mic Position Close (1).

Written by the source at tag `v0.3.0`, with the generator below pointed at `0.3.0` and given these values. Do not write
them again with a later build: they would gain its parameters.

### 0.3.2

- `default-oscairn.state`: fresh instance at defaults.
- `bright-concert.state`: Hammer Hardness 45, Tone 35, String Resonance 3 dB, Stereo Width 130, Polyphony Limit 128, Lid 100, Mic Position Stage (2).
- `soft-intimate.state`: Hammer Hardness -40, Tone -30, String Decay 80, Soundboard -4 dB, Board Decay 150, Lid 35, Mic Position Close (1).

Written by the source at tag `v0.3.2`, with the generator below pointed at `0.3.2` and given these values. Do not write
them again with a later build: they would gain its parameters.

## Regenerating 0.1.0 states

```sh
cargo test --test plugin generate_0_1_0_states -- --ignored
```
