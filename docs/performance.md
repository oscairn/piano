# Performance

**Not yet measured on a FANTOM-0.** The target there is that the piano adds no block of latency; the plugin itself
reports none. What follows is counted, not timed on that machine.

Instructions for a block of 128 frames (2.67 ms at 48 kHz), `crates/piano-core/examples/cost.rs` built with
`-C target-cpu=cortex-a53` for arm64 Linux and counted by callgrind, 2026-12-22:

| Case | Instructions a block |
| --- | --- |
| 10 notes struck, pedal up, first 2 blocks | 0.86 million |
| 10 notes struck, pedal down, first 2 blocks | 1.05 million |
| 64 notes 0.1 s after, pedal down | 1.11 million |
| 64 notes 2 s after, pedal down | 0.87 million |
| 64 notes sounding, 10 struck again, pedal down, first 2 blocks | 1.69 million |

How many cycles these take on a Cortex-A53 is what the measurement on the instrument has to show.

To count again, take the difference between a run without and with the measured blocks, and divide it by the blocks the
second prints:

```sh
RUSTFLAGS="-C target-cpu=cortex-a53" cargo build --release -p oscairn-piano-core --example cost
valgrind --tool=callgrind target/release/examples/cost 2 0
valgrind --tool=callgrind target/release/examples/cost 2 1
```

Without arguments `cost` prints microseconds a block on the machine it runs on.
