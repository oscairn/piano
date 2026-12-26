# Performance

The target is that the piano adds no block of latency; the plugin itself reports none.

## Held keys

Blocks of 128 frames (2,667 µs at 48 kHz), the built-in piano with the sustain pedal down, so that every string is open:
`crates/piano-core/examples/voices.rs`, 2026-12-26.

| Case | Instructions a block | Before | On an Apple silicon Mac | Before | Cortex-A53, estimated |
| --- | --- | --- | --- | --- | --- |
| No keys | 0.08 million | 0.07 million | 0.005 ms | 0.004 ms | 0.11 ms, 4 % of a block |
| 16 keys 0.3 s after they are struck | 0.34 million | 0.51 million | 0.023 ms | 0.053 ms | 0.49 ms, 18 % |
| 48 keys 0.3 s after | 0.56 million | 0.91 million | 0.033 ms | 0.095 ms | 0.81 ms, 30 % |
| 64 keys 0.3 s after | 0.67 million | 1.12 million | 0.039 ms | 0.113 ms | 0.97 ms, 36 % |
| 88 keys 0.3 s after | 0.84 million | 1.41 million | 0.047 ms | 0.140 ms | 1.21 ms, 45 % |
| 88 keys struck at once, first 2 blocks | 6.60 million | 7.20 million | 0.38 ms | 0.44 ms | over 6 ms, more than two blocks |

- **Before** is the piano with phantom partials and the duplex scale, and none of what follows.
- **Instructions** are counted by callgrind, built with `-C target-cpu=cortex-a53` for arm64 Linux.
- **The Mac's times** are the mean of two runs, each the best of 15, with other work running.
- **The Cortex-A53's are estimates, not measurements**: 1.44 µs for 1,000 instructions. With 88 keys sounding the
  build measured below took 1.41, and the one before it 1.44 (1,864 µs for 1.30 million). Runs on the device differ by
  about 5 %. This build has not been timed there.

Three things made held keys cheaper:

- A string whose hammer has left is computed four samples at a time: its modes are heard at each sample and moved once.
- Its lowest partials are heard at every second or fourth sample and filled in between, by a filter that leaves less than
  -80 dB of error.
- Partials 90 dB below the whole piano's peak are left out, and open strings run at half the rate.

Striking is not cheaper: while a hammer touches its strings, their modes are computed sample by sample with its force.
All 88 keys struck in one block still take more than two blocks' time while their hammers are in contact.

`voices render <file>` writes a fixed 12 s performance as raw floats, to compare two builds sample by sample.

## Measured on a Cortex-A53

Microseconds a block at 1.8 GHz, with other audio work running alongside, for an earlier build that had the open strings
at half the rate but neither the rest of the above nor phantom partials and the duplex scale: `voices.rs` built static for
`aarch64-unknown-linux-musl`, the mean of four runs, 2026-12-24.

| Case | µs a block | Instructions a block |
| --- | --- | --- |
| No keys, pedal down | 55 | 0.07 million |
| 16 keys 0.3 s after they are struck, pedal down | 462 | 0.38 million |
| 48 keys 0.3 s after, pedal down | 1,010 | 0.75 million |
| 88 keys 0.3 s after, pedal down | 1,700 | 1.20 million |
| 88 keys struck at once, pedal down, first 2 blocks | 6,337 | 6.54 million |

## Counted

Instructions for a block of 128 frames (2.67 ms at 48 kHz) in other cases, `crates/piano-core/examples/cost.rs` built with
`-C target-cpu=cortex-a53` for arm64 Linux and counted by callgrind, 2026-12-26:

| Case | Instructions a block |
| --- | --- |
| 10 notes struck, pedal up, first 2 blocks | 0.80 million |
| 10 notes struck, pedal down, first 2 blocks | 0.89 million |
| 64 notes 0.1 s after, pedal down | 0.72 million |
| 64 notes 2 s after, pedal down | 0.60 million |
| 64 notes sounding, 10 struck again, pedal down, first 2 blocks | 1.29 million |

To count again, take the difference between a run without and with the measured blocks, and divide it by the blocks the
second prints:

```sh
RUSTFLAGS="-C target-cpu=cortex-a53" cargo build --release -p oscairn-piano-core --example cost
valgrind --tool=callgrind target/release/examples/cost 2 0
valgrind --tool=callgrind target/release/examples/cost 2 1
```

Without arguments `cost` prints microseconds a block on the machine it runs on.
