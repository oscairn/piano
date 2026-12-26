# Parameters

The parameters of `org.oscairn.piano`. An id is the plugin's forever: saved sounds keep values by it, so an id never
moves and a new parameter takes a new one at the end. `crates/piano-clap/tests/docs.rs` compares every column but the
last with the code.

The model is not a parameter: see [models.md](models.md). Values "against the model's" are 100 % or 0 dB where the model
puts them. Fine Tune and the parameters of the Hammer and Strings pages but String Resonance act on a note as it is struck; a
sounding string keeps what it was struck with, except that Tuning Stretch and Fine Tune move the open strings at once.

| Id | Name | Page | Minimum | Maximum | Default | What it does |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | Level | Piano | -60.00 dB | 12.00 dB | 0.00 dB | The volume. -60 dB is off, as for every level here |
| 2 | Polyphony Limit | Piano | 1 | 256 | 256 | Notes at once, at most. Past it the least heard gives way within 3 ms: damped notes first, then those a pedal keeps, held keys last |
| 3 | Fine Tune | Piano | -100.00 cents | 100.00 cents | 0.00 cents | The whole piano's pitch, for notes struck from now on |
| 4 | Velocity Curve | Hammer | -100.00 % | 100.00 % | 0.00 % | Below 0 soft touches speak louder, above 0 they take more force |
| 5 | Hammer Hardness | Hammer | -100.00 % | 100.00 % | 0.00 % | The felt's stiffness: harder is brighter, most of all in loud notes |
| 6 | Strike Point | Hammer | 50.00 % | 200.00 % | 100.00 % | Where the hammer strikes, against the model's place: nearer the end of the string (lower) is thinner and brighter |
| 7 | Hammer Knock | Hammer | -60.00 dB | 12.00 dB | 0.00 dB | The hammer's blow heard through the soundboard |
| 8 | Unison Detune | Strings | 0.00 % | 400.00 % | 100.00 % | How far the strings of a unison are apart: the beating and the length of the late decay |
| 9 | String Decay | Strings | 25.00 % | 400.00 % | 100.00 % | How long strings ring |
| 10 | Tuning Stretch | Strings | 0.00 % | 200.00 % | 100.00 % | How much of the model's stretched tuning is used; 0 % is equal temperament |
| 11 | String Resonance | Strings | -60.00 dB | 12.00 dB | 0.00 dB | How much open strings and the duplex scale ring with the notes played |
| 12 | Soundboard | Soundboard | -60.00 dB | 12.00 dB | 0.00 dB | The soundboard's resonances against the strings' direct sound |
| 13 | Board Decay | Soundboard | 25.00 % | 400.00 % | 100.00 % | How long the soundboard rings |
| 14 | Stereo Width | Soundboard | 0.00 % | 200.00 % | 100.00 % | 0 % is mono |
| 15 | Pedal Resonance | Pedals | -60.00 dB | 12.00 dB | 0.00 dB | String Resonance's further change as the sustain pedal goes down |
| 16 | Half-Pedal Point | Pedals | -30.00 % | 30.00 % | 0.00 % | Moves the pedal positions where the dampers lift: higher needs a deeper pedal |
| 17 | Soft Pedal Depth | Pedals | 0.00 % | 100.00 % | 100.00 % | How much the soft pedal does |
| 18 | Damper Noise | Pedals | -60.00 dB | 12.00 dB | 0.00 dB | A damper falling on its string |
| 19 | Pedal Noise | Pedals | -60.00 dB | 12.00 dB | 0.00 dB | The sustain pedal's action, louder the faster it moves |
| 20 | Tone | Tone | -100.00 % | 100.00 % | 0.00 % | Darker or brighter: up to 6 dB from Low to High or back, on top of them |
| 21 | Low | Tone | -12.00 dB | 12.00 dB | 0.00 dB | A shelf at 180 Hz |
| 22 | Mid | Tone | -12.00 dB | 12.00 dB | 0.00 dB | A bell at Mid Frequency |
| 23 | Mid Frequency | Tone | 200.00 Hz | 4000.00 Hz | 1000.00 Hz | Mid's center |
| 24 | High | Tone | -12.00 dB | 12.00 dB | 0.00 dB | A shelf at 3.5 kHz |
| 25 | Lid | Soundboard | 0.00 % | 100.00 % | 100.00 % | 100 % is the full stick, 50 % the half stick, 0 % closed: up to 8 dB less from the shelf at 3.5 kHz, and the soundboard's high resonances softer, its low ones fuller |
| 26 | Mic Position | Soundboard | Player | Room | Player | Where the piano is heard from: Player, Close, Stage or Room. Changes the balance of strings, soundboard and highs, the width, and how long the soundboard is heard to ring |

Lid and Mic Position change only what is heard, never how a string rings. A sampled model has no soundboard to weigh, so
there they are the high shelf and the width alone. At their defaults they change nothing, and a sound saved before they
existed gets those.

## Pedals and other controllers

| Controller | What it does |
| --- | --- |
| CC 64, sustain | Lifts the dampers, continuously between the model's two positions: half-pedaling works with a pedal that sends it. Caught again while a note dies away, it keeps what is left |
| CC 66, sostenuto | From 64 up, holds the dampers of the keys down at that moment |
| CC 67, soft | Continuous: fewer strings struck by softer felt, for the notes struck while it is down |
| CC 120, 121, 123 to 127 | All sound off, controllers reset, all notes off |

Pitch bend and the modulation wheel do nothing, as on a piano. The piano has the keys its model has, 21 (A0) to 108 (C8) unless
it says otherwise and at most 12 (C0) to 108; notes outside end at once. Modeled pianos have one physical string set per key (a key struck again strikes the moving string); sampled
and hybrid models support up to 256 overlapping voices across repeated strikes.
