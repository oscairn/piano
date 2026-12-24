# Performance

The target is that the piano adds no block of latency; the plugin itself reports none.

## On a Cortex-A53

Microseconds for a block of 128 frames (2,667 µs at 48 kHz) on a Cortex-A53 at 1.8 GHz, with other audio work running
alongside: `crates/piano-core/examples/voices.rs` built static for `aarch64-unknown-linux-musl`, the mean of four runs,
2026-12-24. Runs differ by about 5 %.

| Case | µs a block |
| --- | --- |
| No keys, pedal down | 55 |
| 16 keys 0.3 s after they are struck, pedal down | 462 |
| 48 keys 0.3 s after, pedal down | 1,010 |
| 88 keys 0.3 s after, pedal down | 1,700 |
| 88 keys struck at once, pedal down, first 2 blocks | 6,337 |

Fitted to the held cases: about 190 µs for the instrument around its notes, and 17 µs a key. While a hammer touches
its strings, their modes are computed sample by sample with its force, and the key costs about four times as much as
ringing on. All 88 keys struck in one block take over two blocks' time while their hammers are in contact.
`voices render <file>` writes a fixed 12 s performance as raw floats, to compare two builds sample by sample.

## Counted

Instructions for a block of 128 frames (2.67 ms at 48 kHz), `crates/piano-core/examples/cost.rs` built with
`-C target-cpu=cortex-a53` for arm64 Linux and counted by callgrind, 2026-12-22:

| Case | Instructions a block |
| --- | --- |
| 10 notes struck, pedal up, first 2 blocks | 0.86 million |
| 10 notes struck, pedal down, first 2 blocks | 1.05 million |
| 64 notes 0.1 s after, pedal down | 1.11 million |
| 64 notes 2 s after, pedal down | 0.87 million |
| 64 notes sounding, 10 struck again, pedal down, first 2 blocks | 1.69 million |

To count again, take the difference between a run without and with the measured blocks, and divide it by the blocks the
second prints:

```sh
RUSTFLAGS="-C target-cpu=cortex-a53" cargo build --release -p oscairn-piano-core --example cost
valgrind --tool=callgrind target/release/examples/cost 2 0
valgrind --tool=callgrind target/release/examples/cost 2 1
```

Without arguments `cost` prints microseconds a block on the machine it runs on.
