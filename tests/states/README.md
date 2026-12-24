# Saved test states

Saved states of Oscairn Piano (plugin id `org.oscairn.piano`), one folder per published version,
each written by that version's CLAP `state.save` implementation. `cargo test` loads every `.state`
file under `tests/states/` through the plugin's CLAP entry points (`saved_test_states_open_and_sound`):
each must open cleanly, round-trip through `state.save`, and render finite, non-silent audio.
The `oscairn/packages` `state-check` job plays these same files against published builds.

## Versions covered

- `0.1.0`: initial release (built-in modeled Oscairn piano; `oscairn-plugin` CLAP state).

## The files

- `default-oscairn.state`: fresh instance at defaults (built-in Oscairn piano).
- `bright-concert.state`: brighter concert voicing (`hardness=0.78`, `tone=0.65`, `resonance=0.7`, `width=0.85`).
- `soft-intimate.state`: softer intimate voicing (`hardness=0.25`, `tone=0.3`, `decay=0.6`, `board=0.65`).

## Regenerating 0.1.0 states

```sh
cargo test --test plugin generate_0_1_0_states -- --ignored
```
