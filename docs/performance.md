# Talos performance benchmarks

Run the release-mode benchmarks with synthetic fixtures. They use the existing
test harness and dependencies. The benchmarks are ignored during normal tests.

```sh
cargo test --release --all-features --locked --lib perf_ -- \
  --ignored --nocapture --test-threads=1
```

The runner warms up each workload and records nine samples of at least 40 ms
each. Each sample measures average wall-clock time per operation across many
operations. It prints the median and the 25th and 75th percentiles of those
batch averages. Build both versions with the same toolchain and feature set
and alternate runs on an otherwise quiet host for comparisons.

- Snowflake workloads parse four decimal IDs directly and through JSON,
  including the largest valid snowflake.
- REST workloads observe response headers and check whether the next call can
  proceed. Each exhausted channel uses two entries, one for its route and one
  for its shared bucket. The churn workload uses distinct channels with 32 ms
  cooldowns and advances the simulated time by 1 ms per request.
- Gateway workloads decode batches of 256 `MESSAGE_CREATE` or `GUILD_CREATE`
  frames. The mean JSON frame sizes are 281 bytes and 20,549 bytes. The zlib
  and Zstandard workloads each use one compression stream per batch. The
  split zlib case divides the flush marker between two packets.
- Interaction verification checks an Ed25519 signature and decodes a nested
  autocomplete request against a fixed clock.

The benchmarks measure local library work. Discord request latency, OAuth
browser flows, and voice media are outside this measurement.

## Comparison with `4b1b1e7`

The baseline and `893c500` used Rust 1.100.1, the locked dependencies, and
all features on Linux x86-64. Both executables used the same benchmark
fixtures, including the Zstandard cases added to the baseline harness.
Five pairs ran in alternating order on the same pinned AMD EPYC 9V74
virtual CPU. The table reports the median of each build's five process
medians. The ratio is baseline time divided by candidate time.

| Workload | Baseline | Candidate | Throughput ratio |
| --- | ---: | ---: | ---: |
| REST, zero cooldowns | 138.41 ns | 70.51 ns | 1.96× |
| REST, 64 cooldowns | 240.04 ns | 175.32 ns | 1.37× |
| REST, 1,024 cooldowns | 239.87 ns | 176.83 ns | 1.36× |
| REST, short cooldown churn | 544.08 ns | 383.12 ns | 1.42× |
| Gateway `MESSAGE_CREATE`, JSON | 1.221 µs | 1.201 µs | 1.02× |
| Gateway `MESSAGE_CREATE`, zlib whole | 3.546 µs | 3.505 µs | 1.01× |
| Gateway `MESSAGE_CREATE`, zlib split | 3.603 µs | 3.469 µs | 1.04× |
| Gateway `MESSAGE_CREATE`, Zstandard | 1.463 µs | 1.343 µs | 1.09× |
| Gateway `GUILD_CREATE`, JSON | 110.46 µs | 110.25 µs | 1.00× |
| Gateway `GUILD_CREATE`, zlib whole | 114.86 µs | 117.62 µs | 0.98× |
| Gateway `GUILD_CREATE`, zlib split | 116.94 µs | 120.29 µs | 0.97× |
| Gateway `GUILD_CREATE`, Zstandard | 118.53 µs | 115.26 µs | 1.03× |
| Snowflake parse | 19.32 ns | 19.96 ns | 0.97× |
| Snowflake from JSON | 28.45 ns | 29.76 ns | 0.96× |
| Signed autocomplete verification | 54.18 µs | 54.66 µs | 0.99× |

REST reuses validated header names and looks up each cooldown once when
inserting or updating it. The Gateway reuses decompression buffers and
accumulates partial zlib packets in the WebSocket receive buffer. Its
regression tests exercise the 8 MiB payload limit and verify that a
smaller payload can reuse the same buffer afterward.

The two large zlib workloads had 2–3% slower medians, with overlapping
run ranges. Both builds used about 31 MiB peak process RSS and seven CPU
seconds per run, including fixture setup and the fixed-duration samples.

## Comparison with `0f4f314`

Both builds used Rust 1.85.0 with the locked dependencies and all features on
Linux x86-64. The host reported an Intel Xeon Platinum 8370C. Each executable
ran on the same pinned virtual CPU. The baseline used the same benchmark code
with the production sources from `0f4f314`. Separate Cargo target directories
kept the build artifacts isolated. Each reported value is the median of five
process medians. The baseline and candidate order alternated within pairs.

| Workload | Baseline | Optimized | Throughput ratio |
| --- | ---: | ---: | ---: |
| Snowflake parse | 32.33 ns | 27.52 ns | 1.17× |
| Snowflake from JSON | 48.57 ns | 40.08 ns | 1.21× |
| REST, zero cooldowns | 217.45 ns | 175.28 ns | 1.24× |
| REST, 64 cooldowns | 829.00 ns | 305.29 ns | 2.72× |
| REST, 1,024 cooldowns | 9.39 µs | 0.30 µs | 31.62× |
| REST, short cooldown churn | 1.36 µs | 0.78 µs | 1.75× |

The REST workload with 1,024 active cooldowns went from about 107,000 to
3.37 million header-observation and request-check cycles per second. Checks
now look up the applicable cooldowns directly and reuse bucket identifiers.
Expired entries can remain in the bounded table until an insertion reaches
the 2,048-entry limit. At capacity, the coordinator reclaims expired entries
and preserves its client-wide fallback when all entries are still active.
Snowflake parsing checks the leading byte and uses Rust's integer parser for
the full decimal conversion.

Gateway and signed interaction measurements serve as controls. Their
run-to-run variation overlaps across builds.

| Workload | Baseline | Optimized |
| --- | ---: | ---: |
| Gateway `MESSAGE_CREATE`, JSON | 1.52 µs | 1.41 µs |
| Gateway `MESSAGE_CREATE`, zlib whole | 4.71 µs | 4.46 µs |
| Gateway `MESSAGE_CREATE`, zlib split | 4.77 µs | 4.55 µs |
| Gateway `GUILD_CREATE`, JSON | 159.56 µs | 152.71 µs |
| Gateway `GUILD_CREATE`, zlib whole | 164.38 µs | 158.34 µs |
| Gateway `GUILD_CREATE`, zlib split | 173.53 µs | 164.47 µs |
| Signed autocomplete verification | 71.18 µs | 68.68 µs |

Both executables used about 24 MiB of peak process RSS and about six CPU
seconds per full run, including fixture setup and the fixed-duration samples.

The correctness suites passed on Linux with Rust 1.85.0 and stable 1.100.1.
The all-feature run passed 70 tests. The core-only run passed nine tests on
Rust 1.85.0. Formatting, all-target Clippy, independent `rest`, `interactions`,
and `gateway` builds, and warning-free rustdoc also passed.
