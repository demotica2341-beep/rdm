# Benchmark results

Recorded 2026-11-03 on Windows 11 Pro (x86_64), Rust 1.99.1, release build,
loopback to the bundled mock server.

```text
cargo build --release -p idm-cli -p idm-testserver
powershell -ExecutionPolicy Bypass -File bench\bench.ps1
```

| Scenario | Client | Time (s) | MiB/s | CPU (s) | Peak memory (MiB) | SHA-256 |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| 256 MiB, 5 MiB/s per connection | curl | 51.27 | 5.0 | 0.47 | 8.4 | ok |
| 256 MiB, 5 MiB/s per connection | idm -c 1 --no-adaptive | 51.25 | 5.0 | 0.41 | 8.4 | ok |
| 256 MiB, 5 MiB/s per connection | idm -c 8 --no-adaptive | 6.50 | 39.4 | 0.08 | 13.6 | ok |
| 256 MiB, 5 MiB/s per connection | idm (adaptive, 4 to 16) | 9.10 | 28.1 | 0.47 | 12.8 | ok |
| 1 GiB, unthrottled loopback | curl | 1.66 | 618.1 | 1.22 | 8.4 | ok |
| 1 GiB, unthrottled loopback | idm -c 1 --no-adaptive | 1.13 | 907.6 | 0.66 | 9.5 | ok |
| 1 GiB, unthrottled loopback | idm -c 8 --no-adaptive | 1.72 | 596.6 | 2.03 | 20.4 | ok |
| 1 GiB, unthrottled loopback | idm (adaptive, 4 to 16) | 1.40 | 730.4 | 1.28 | 13.9 | ok |

aria2c was not installed on the benchmark machine, so it has no rows. The
script adds them automatically when `aria2c` is on `PATH`.

## Milestone tests

```text
cargo test --release -p idm-core --test perf -- --ignored --nocapture --test-threads=1
```

- 1 GiB, 1 connection: 1.17 s, SHA-256 matches (M1)
- 1 GiB, 8 connections: 1.63 s, SHA-256 matches (M2)
- 80 MiB at 5 MiB/s per connection: 1 connection 16.02 s, 8 connections
  2.02 s, **7.93x** (M2)
- `work_stealing_beats_fixed_split` (in `tests/download.rs`): one of four
  connections at 512 KiB/s. The fixed split takes about 4 s, work stealing
  less than half of that (M6)

```text
IDM_CRASH_ITERS=100 cargo test -p idm-cli --test crash -- --nocapture
```

- 100 kills in 127 s, final resume matches SHA-256 (M3)

## Observations

- Splitting only pays off when each connection is limited (per-connection
  throttling, long-distance TCP). On unthrottled loopback, one connection
  is fastest. More connections there only add CPU and random-offset writes.
- The adaptive controller adds one connection per 2 s evaluation, so on
  a 50 s transfer it ends up behind a fixed `-c 8`. It is also capped by the
  default per-host limit of 8. A faster ramp (for example doubling while
  throughput scales) is the obvious next tuning step.
