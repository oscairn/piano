# Oscairn Piano

> **Status: In development** — the built-in modeled piano and hybrid and sampled models play; it has no release yet. Follow progress on the [roadmap issue](https://github.com/oscairn/piano/issues/1).

Oscairn Piano (`org.oscairn.piano`) is an acoustic piano for Oscairn whose sound is computed from its hammers, strings and soundboard, with no samples to download.

## How it plays

- **Touch** — velocity changes the tone and not only the volume: the felt hammer hardens as it strikes faster, without steps between layers.
- **Strings that answer** — hold a chord silently and strike another, and the held strings ring with it. With the sustain pedal down, every open string does.
- **Pedals** — sustain with half-pedaling (from a pedal that sends it), sostenuto, and a continuous soft pedal. Pressing the sustain pedal again while a note dies away catches what is left.
- **Bass and treble** — loud bass notes gain the metallic growl of a string stretched by its own swing; the short lengths of string beyond the bridge ring on over the treble.
- **Lid and microphones** — close the lid by degrees, and hear the piano from the player's seat, close up, on the stage or in the room.
- **Mechanism** — the hammer's knock, dampers falling and the pedal's action each have a level of their own.

## Shaping the sound

The panel has a page each for the piano as a whole, Hammer, Strings, Soundboard, Pedals and Tone. Every parameter is described in [parameters](parameters.md).

## Models

The built-in model, **Oscairn**, is a neutral grand. More modeled pianos can be installed as model packages under `Items/org.oscairn.piano.model/` and chosen with the Model picker, and so can hybrid and sampled ones, which play recorded notes from Oscairn `.osp`/`.owf` assets with or without the modeled resonance, or recorded onsets over modeled strings. A model may have up to 97 keys, down to C0, and voice each of them; [models](models.md) describes the format. (Electric pianos live in the companion [Oscairn EP](https://oscairn.org/docs/instruments-and-effects/ep/) instrument.)

## Further reading

- [Design & roadmap (GitHub Issue #1)](https://github.com/oscairn/piano/issues/1) — architecture notes and implementation milestones.
- [Repository README](../README.md) — project overview and license details.
