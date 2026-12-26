# Models

A **model** is what makes one piano sound unlike another: the measures of its hammers, strings, dampers and soundboard.
Models are library items ([RFC 0052](https://github.com/oscairn/oscairn/blob/main/docs/rfcs/0052-models-as-library-items.md)),
chosen with the **Model** picker, never a parameter.

The built-in model is **Oscairn**: a neutral grand, no one instrument. It is compiled in, so the piano plays with no
package, sample or download, and it plays whenever a chosen model is not installed. Hammers and strings are in the range
of published measurements of grand pianos; its levels and its soundboard are chosen for an even sound, not measured.

The phantom partials of loud bass notes and the duplex scale are worked out from a model's strings; a document says only
how loud they are and which keys have a duplex string. Modeled pianos have both, hybrid ones the duplex scale (those with
`onset` both), sampled ones neither.

## Choosing a model

- The host hands the choice over through `oscairn.item-choice/draft-1`, picker `model`, type
  `org.oscairn.piano.model`. The document is read and checked in that call; one that is not valid is refused with the
  reason, and nothing changes.
- **While notes sound**, the output fades out and in again within two runs of up to 64 samples (2.7 ms at 48 kHz).
  Strings already struck ring on as the model they were struck with; dampers, open strings and soundboard are the new
  model's at once.
- **A saved sound** names the item by id and content hash. It gets the installed item with both, else the same contents,
  else the same id, else Oscairn. The state then keeps naming the missing item, so installing it and opening the
  sound again brings it back.

## The document

The type is declared in `Types/org.oscairn.piano/model.json`. An item is a folder,
`Items/org.oscairn.piano.model/<Name>.opiano-model/`, holding `model.json`:

```json
{
  "format": "org.oscairn.piano.model",
  "version": 2,
  "info": { "id": "com.example.piano.small-upright", "name": "Small Upright" },
  "source": "modeled",
  "lowKey": 21,
  "highKey": 108,
  "level": [[21, 0.0], [108, 3.0]],
  "tuning": { "stretch": [[21, -20.0], [60, 0.0], [108, 30.0]] },
  "voicing": [
    { "key": 45, "inharmonicity": 0.0003, "brightness": -0.5, "decay": 1.2, "level": 0.8, "tuning": -1.5 },
    { "key": 46, "level": -0.6 }
  ],
  "hammer": {
    "mass": [[21, 0.008], [108, 0.0016]],
    "stiffness": [[21, 3e8], [60, 5e9], [108, 3e12]],
    "exponent": [[21, 2.2], [108, 3.1]],
    "loss": 0.3,
    "strikePoint": [[21, 0.12], [108, 0.07]],
    "knock": 2.0,
    "muffler": { "stiffness": 0.05, "loss": 0.5, "width": 2.0 }
  },
  "strings": {
    "partials": 64,
    "mass": [[21, 0.09], [60, 0.0035], [108, 0.0002]],
    "inharmonicity": [[21, 0.0008], [40, 0.0004], [108, 0.02]],
    "decay": [[21, 16.0], [60, 9.0], [108, 0.7]],
    "highLoss": 0.035,
    "detune": [[21, 0.4], [108, 2.5]],
    "phantom": -6.0,
    "duplex": { "level": -3.0, "from": 72, "to": 100 }
  },
  "damper": { "start": 0.35, "end": 0.75, "curve": 2.0, "highestDamped": 88, "time": [[21, 0.5], [88, 0.1]] },
  "soundboard": {
    "modes": [
      { "hz": 95.0, "decay": 0.4, "left": 1.0, "right": 0.8 },
      { "hz": 142.0, "decay": 0.35, "left": -0.7, "right": 0.9 }
    ],
    "mics": { "close": { "low": -3.0, "high": 2.0 }, "room": { "low": 4.0, "high": 1.0 } }
  },
  "pickup": { "blend": 0.2, "level": 0.0 },
  "keyBottom": { "level": -30.0, "hz": 90.0, "decay": 0.08 }
}
```

The values show the form; they are no real instrument's.

**Version 2** added what is marked 2 below. A version 1 document is still read, and means what the same document means as
version 2; a field of version 2 in it is refused as unknown.

Everything but `format`, `version`, `info` and `source` may be left out and is then the built-in model's. An unknown
field, a wrong type or a value out of range is refused, never clamped. A **curve** is 1 to 12 points `[MIDI key, value]`
in rising key order, held flat past the ends; between points values of `level`, `stretch`, `exponent`, `strikePoint`,
`inharmonicity` and `detune` run in straight lines, the others in equal ratios.

| Field | Range | What it is |
| --- | --- | --- |
| `source` | `"modeled"`, `"hybrid"`, `"sampled"` | Where notes come from. `"hybrid"` layers `.owf`/`.osp` recordings with sympathetic open-string resonance and soundboard coloration; `"sampled"` plays recordings with damper and pedal mechanics only |
| `notes.waveform` | 64-hex id or relative `.owf` path | Required for `"hybrid"` and `"sampled"`, refused for `"modeled"`. Maps keys and velocities to `.osp` samples |
| `notes.pedal` | `"up"` (default) or `"down"` | Whether the recordings were made with the dampers on or off |
| `notes.soft` | 64-hex id or relative `.owf` path | Optional una corda waveform played when the soft pedal is down |
| `onset.waveform` (2) | 64-hex id or relative `.owf` path | For `"hybrid"`, in place of `notes`: recorded onsets without their partials, over modeled strings (see below) |
| `lowKey`, `highKey` (2) | 12 to 108 | The first and last MIDI key it has: 21 and 108 unless given. A piano of 97 keys, from C0, has 12 and 108 |
| `voicing` (2) | a list, one entry a `key` | What single keys have of their own, on top of the curves; every field but `key` may be left out |
| `voicing[].inharmonicity` (2) | 0 to 0.1 | In place of the curve's |
| `voicing[].brightness` (2) | -6 to 6 dB | An octave above the first partial |
| `voicing[].decay` (2) | 0.1 to 10 | Times the curve's |
| `voicing[].level` (2) | -24 to 24 dB | On top of the curve's |
| `voicing[].tuning` (2) | -100 to 100 cents | On top of the stretch |
| `level` | curve, -24 to 24 dB | Evens out the keyboard |
| `tuning.stretch` | curve, -100 to 100 cents | Away from equal temperament |
| `hammer.mass` | curve, 0.0001 to 0.1 kg | The share of the hammer that meets one string |
| `hammer.stiffness`, `hammer.exponent` | curves, 1e6 to 1e14 and 1.5 to 5 | The felt pushes back with `stiffness * x ^ exponent` newtons, pressed by x meters |
| `hammer.loss` | 0 to 0.9 | How much less the felt gives back than it took |
| `hammer.strikePoint` | curve, 0.01 to 0.5 | Where it strikes, as a fraction of the string |
| `hammer.knock` | -60 to 24 dB | The blow heard through the soundboard |
| `hammer.muffler` (2) | `stiffness` 0.001 to 1, `loss` 0 to 0.9, `width` 1 to 10 | A strip of felt between hammers and strings, as an upright's practice pedal lowers: its stiffness against the hammer felt's (0.05), what it takes (0.5), and how much wider the blow lands (2). None unless given |
| `strings.partials` | 1 to 80 | Partials a string has at most |
| `strings.mass` | curve, 0.00001 to 1 kg | Of one string |
| `strings.inharmonicity` | curve, 0 to 0.1 | B in `n * f0 * sqrt(1 + B * n^2)` |
| `strings.decay` | curve, 0.05 to 120 s | The first partial's time to fall by 60 dB |
| `strings.highLoss` | 0 to 10 | Added to `1 / decay` for each kHz squared: high partials die sooner |
| `strings.detune` | curve, 0 to 50 cents | Between the strings of a unison |
| `strings.phantom` (2) | -60 to 12 dB | How loud a bass string's phantom partials are against the built-in model's |
| `strings.duplex` (2) | `level` -60 to 12 dB, `from` and `to` 12 to 108 | How loud the duplex scale is against the built-in model's, and the keys that have it (69 to 108) |
| `damper.start`, `damper.end` | 0 to 1 | Pedal positions where the dampers begin to lift and are clear of the strings |
| `damper.curve` | 0.5 to 8 | The damping between them: `(1 - lift) ^ curve` |
| `damper.highestDamped` | 21 to 108, from 12 in version 2 | The highest MIDI key that has a damper |
| `damper.time` | curve, 0.01 to 10 s | A damped string's time to fall by 60 dB |
| `soundboard.modes` | up to 96 | Its resonances: `hz` (20 to 16,000), `decay` (0.005 to 10 s), `left` and `right` (-4 to 4), all four required |
| `soundboard.mics` (2) | `player`, `close`, `stage`, `room`: `low` and `high`, -24 to 24 dB | How each place hears the lowest and the highest resonance; those between in proportion to their pitch |
| `pickup` (2) | `blend` 0 to 1, `level` -24 to 24 dB | An electric grand's pickups at the bridge, before any soundboard: at `blend` 1 they are all that is heard. Not for a `"hybrid"` piano with `notes` |
| `keyBottom` (2) | `level` -60 to 0 dB, `hz` 20 to 2,000, `decay` 0.005 to 1 s | The key landing on its bed, a short resonance as loud as the key is fast (-30 dB, 90 Hz, 0.08 s). None unless given |

A `"sampled"` piano takes no `hammer`, `strings`, `soundboard`, `pickup` or `keyBottom`, and from `voicing` only `level`
and `tuning`: the rest is in its recordings. A `"hybrid"` one with `notes` takes no `voicing[].brightness`.

## A recorded onset over modeled strings

The first milliseconds of a note hold what a model of strings does not: the action, the frame, the noise of felt. A
`"hybrid"` piano with `onset` plays the modeled strings and, over them, a short recording of that alone:

```text
"source": "hybrid",
"onset": { "waveform": "onsets.owf" }
```

- The samples must be **residuals**: a recorded note less its partials. A plain recording would sound the attack twice.
  One that is looped or longer than 1 s is refused.
- They follow keys and velocities as `notes` do, may cover zones of keys, and are heard directly: they move neither
  strings nor soundboard.
- `hammer.knock` is -60 dB unless given, as the residual has the knock in it.

## Fitting to recordings

`oscairn_piano_core::fit` measures, offline and never while playing:

- `fit::board(left, right, rate, count)` finds up to 96 resonances in the stereo impulse response of a tap on the bridge
  and gives them as a `Board`, whose `modes` are the fields of `soundboard.modes`. The response must begin with the tap.
  The loudest gain is made 1, as a recording does not say how hard the tap was.
- `fit::onset(note, rate, how)` fits a note's partials once the blow is over, follows them back to it, subtracts them and
  fades the rest out: the residual an `onset` sample holds.
- `fit::damped` is what both use: a sound as a sum of damped sinusoids.

They have been tested on synthetic sounds whose makeup is known, not on a recorded piano.

## Makers' names

A model made to sound like a particular maker's instrument ships in a package of its own. No maker's name appears in
this plugin, its parameters, its layouts or its built-in model.
