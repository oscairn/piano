# Models

A **model** is what makes one piano sound unlike another: the measures of its hammers, strings, dampers and soundboard.
Models are library items ([RFC 0052](https://github.com/oscairn/oscairn/blob/main/docs/rfcs/0052-models-as-library-items.md)),
chosen with the **Model** picker, never a parameter.

The built-in model is **Oscairn**: a neutral grand, no one instrument. It is compiled in, so the piano plays with no
package, sample or download, and it plays whenever a chosen model is not installed. Hammers and strings are in the range
of published measurements of grand pianos; its levels and its soundboard are chosen for an even sound, not measured.

The phantom partials of loud bass notes and the duplex scale are the instrument's own, worked out from a model's strings;
a document has no field for them. Modeled pianos have both, hybrid ones the duplex scale, sampled ones neither.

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
  "version": 1,
  "info": { "id": "com.example.piano.small-upright", "name": "Small Upright" },
  "source": "modeled",
  "level": [[21, 0.0], [108, 3.0]],
  "tuning": { "stretch": [[21, -20.0], [60, 0.0], [108, 30.0]] },
  "hammer": {
    "mass": [[21, 0.008], [108, 0.0016]],
    "stiffness": [[21, 3e8], [60, 5e9], [108, 3e12]],
    "exponent": [[21, 2.2], [108, 3.1]],
    "loss": 0.3,
    "strikePoint": [[21, 0.12], [108, 0.07]],
    "knock": 2.0
  },
  "strings": {
    "partials": 64,
    "mass": [[21, 0.09], [60, 0.0035], [108, 0.0002]],
    "inharmonicity": [[21, 0.0008], [40, 0.0004], [108, 0.02]],
    "decay": [[21, 16.0], [60, 9.0], [108, 0.7]],
    "highLoss": 0.035,
    "detune": [[21, 0.4], [108, 2.5]]
  },
  "damper": { "start": 0.35, "end": 0.75, "curve": 2.0, "highestDamped": 88, "time": [[21, 0.5], [88, 0.1]] },
  "soundboard": {
    "modes": [
      { "hz": 95.0, "decay": 0.4, "left": 1.0, "right": 0.8 },
      { "hz": 142.0, "decay": 0.35, "left": -0.7, "right": 0.9 }
    ]
  }
}
```

The values show the form; they are no real instrument's.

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
| `level` | curve, -24 to 24 dB | Evens out the keyboard |
| `tuning.stretch` | curve, -100 to 100 cents | Away from equal temperament |
| `hammer.mass` | curve, 0.0001 to 0.1 kg | The share of the hammer that meets one string |
| `hammer.stiffness`, `hammer.exponent` | curves, 1e6 to 1e14 and 1.5 to 5 | The felt pushes back with `stiffness * x ^ exponent` newtons, pressed by x meters |
| `hammer.loss` | 0 to 0.9 | How much less the felt gives back than it took |
| `hammer.strikePoint` | curve, 0.01 to 0.5 | Where it strikes, as a fraction of the string |
| `hammer.knock` | -60 to 24 dB | The blow heard through the soundboard |
| `strings.partials` | 1 to 80 | Partials a string has at most |
| `strings.mass` | curve, 0.00001 to 1 kg | Of one string |
| `strings.inharmonicity` | curve, 0 to 0.1 | B in `n * f0 * sqrt(1 + B * n^2)` |
| `strings.decay` | curve, 0.05 to 120 s | The first partial's time to fall by 60 dB |
| `strings.highLoss` | 0 to 10 | Added to `1 / decay` for each kHz squared: high partials die sooner |
| `strings.detune` | curve, 0 to 50 cents | Between the strings of a unison |
| `damper.start`, `damper.end` | 0 to 1 | Pedal positions where the dampers begin to lift and are clear of the strings |
| `damper.curve` | 0.5 to 8 | The damping between them: `(1 - lift) ^ curve` |
| `damper.highestDamped` | 21 to 108 | The highest MIDI key that has a damper |
| `damper.time` | curve, 0.01 to 10 s | A damped string's time to fall by 60 dB |
| `soundboard.modes` | up to 96 | Its resonances: `hz` (20 to 16,000), `decay` (0.005 to 10 s), `left` and `right` (-4 to 4), all four required |

## Makers' names

A model made to sound like a particular maker's instrument ships in a package of its own. No maker's name appears in
this plugin, its parameters, its layouts or its built-in model.
