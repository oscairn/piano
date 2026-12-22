# Oscairn Piano

> **Status: Planned** — Oscairn Piano is currently in design and planning. Follow progress on the [roadmap issue](https://github.com/oscairn/piano/issues/1).

Oscairn Piano (`org.oscairn.piano`) is a planned physically modeled, hybrid, and sampled acoustic piano instrument for Oscairn.

## What it will do

Oscairn Piano is being designed to cover solo concert grand, studio upright, and stage piano roles with expressive acoustic realism:

- **Concert grands & intimate uprights** — responsive dynamic range from delicate pianissimo to singing fortissimo.
- **Zero-download physical modeling** — a built-in physically modeled piano that loads instantly and runs cleanly on both desktop and embedded hardware.
- **Hybrid & sampled expansions** — support for detailed multi-velocity sampled and hybrid acoustic pianos when you want specific recorded instruments.

## How it will work

Oscairn Piano will bring acoustic string, hammer, and soundboard behavior together with Oscairn's sample-streaming architecture:

- **Physical modeling core** — models hammer strike dynamics, string vibration, sympathetic resonance, damper pedal behavior, and soundboard body character with zero sample downloads required.
- **Hybrid & sampled playback** — pairs physical resonance modeling with Oscairn `.osp`/`.owf` sample and waveform assets stored alongside model items for full sampled piano libraries.

## Models & customization

Oscairn Piano will ship with a built-in **Oscairn** physical-modeling default so it works out of the box with no extra downloads.

Additional acoustic piano characters — modeled, hybrid, or sampled — will install as RFC 0052 model packages under `Items/org.oscairn.piano.model/`. (Electric pianos live in the companion [Oscairn EP](https://oscairn.org/docs/instruments-and-effects/ep/) instrument.)

## Further reading

- [Design & roadmap (GitHub Issue #1)](https://github.com/oscairn/piano/issues/1) — architecture notes and implementation milestones.
- [Repository README](../README.md) — project overview and license details.
