# Reproducible export resource comparisons

`tools/benchmark_resources.py` compares two existing vrfkit executables on the
same replay. It measures complete exports and checks that every run produces
equivalent output before publishing comparison ratios. It requires Python
3.11 or newer and the standard library; it does not require PyArrow or an
external timing executable.

This complements `tools/bench_export.py`, the existing wall-time regression
guard. It does not update that guard's committed baseline, publish artifacts,
download a corpus, or run a competitor with a different work contract.

Functional validation and measured performance remain separate acceptance
gates.

## Run a paired comparison

Build both revisions in separate worktrees, with the same Rust toolchain,
features and release profile. Use **separate, initially absent Cargo target
directories** too: a shared `CARGO_TARGET_DIR` can retain another worktree's
artifacts. Select each executable from a successful Cargo `compiler-artifact`
record and retain source/lockfile/compiler/binary hashes.
Set `BASELINE_EXE` and `CANDIDATE_EXE` to their absolute paths and keep both
executables unchanged. Run from a source checkout with a local `match.vrf`
and new paths for the work directory and report.

```bash
python tools/benchmark_resources.py \
  --baseline-exe "$BASELINE_EXE" \
  --candidate-exe "$CANDIDATE_EXE" \
  --replay match.vrf \
  --work-dir run-work \
  --output run-report.json \
  --warmups 1 --repeats 5 --checkpoints
```

Windows accepts native executable and
directory paths, including an `.exe` suffix. Omit `--checkpoints` to compare
main-pass exports; both executables always receive the same mode. Both modes
should be measured when the changed code affects checkpoint work. Add
`--low-resource` to either comparison to run both exporters serially.
The report records both flags in `configuration`. The same equivalence
checks apply to the serial and threaded runs.

Each round runs both executables sequentially. Order alternates baseline /
candidate, then candidate / baseline, to reduce systematic order effects.
Warmup pairs use the same alternation and undergo the same output checks, but
their measurements are excluded from statistics. Five measured pairs are the
default; more repetitions are useful when dispersion is large. The private
run directories use equal-length names such as `sample-000-base` and
`sample-000-test`. Different output path lengths can change allocation sizes
enough to skew peak RSS even when both slots run the same executable.

For example, running `b851b1aa` in both slots on the reference replay with
`--low-resource --checkpoints` on Linux gave a 6.1% paired RSS gap
when the directory names differed by one byte. With equal-length names
the gap fell below 0.1%. Each control used one warmup and three measured
pairs. A same-binary control can help interpret small differences.

Run the comparison without other builds, tests or parser jobs on the same
machine. Filesystem cache state is not reset: this is a warmed comparison, not
a cold-storage benchmark. Hashing outputs between runs also warms the
filesystem cache. Alternation reduces ordering bias but cannot remove machine
noise or make runs on different hosts comparable.

## Recorded comparisons

These historical medians use the 13.01 reference replay. This harness runs
`export` only. The linked experiments measured `validate` and Python
conversion separately.

| Comparison | Reference replay | Where |
|---|---|---|
| 0.8.2 vs `v0.8.1` | `validate` -15.0%, `export` -12.6%, `export --checkpoints` -13.4% wall | [0.8.2 pass](PERFORMANCE_NOTES.md#tier-1-hot-path-pass-and-rejected-experiments-082) |
| 0.9.0 vs `v0.8.2` | `validate` -3.4%, `export` -3.9% (RSS -6.6%), `export --checkpoints` -4.0% (RSS -8.4%), `export --checkpoints --low-resource` RSS -24.8% | [0.9.0 pass](PERFORMANCE_NOTES.md#090-performance-and-peak-rss-pass) |
| After PR 104, shared Linux host | Against `b851b1aa`, `validate` CPU -22.9%, `export` CPU -3.0% and RSS -10.6%, `export --checkpoints` CPU -7.9% and RSS -8.4%, serial checkpoint CPU -5.6% and RSS -7.3% | [Same-overlay measurements](PERFORMANCE_NOTES.md#shared-linux-measurements-after-pr-104) |
| Checkpoint export, bundle and two JSONL tables on the shared Linux host | Against `b851b1aa`, total CPU -51.5% and peak RSS -54.5% | [Sequential measurements](PERFORMANCE_NOTES.md#sequential-export-and-conversion) |
| Quiet Linux Xeon, `v0.8.1` to `v0.9.0` | Wall time for `validate` -13.5%, `export` -14.8%, checkpoint export -21.1%. RSS for `validate` +9.9%, serial checkpoint export -17.9% | [Release trajectory](PERFORMANCE_NOTES.md#release-trajectory-v081---v082---v090) |
| Quiet Linux Xeon, `v0.9.0` to `0c9bc6c` | Wall time for `validate` -0.6%, `export` -3.8%, checkpoint export +8.8%. Checkpoint CPU +1.8%, RSS -0.6 MiB. Serial checkpoint RSS +1.9 MiB (+3.6%) | [Additive routes and typing](PERFORMANCE_NOTES.md#post-090-additive-routes-and-typing-v090-vs-0c9bc6c) |

The exact-output gate below compares two executables that must write the same
bytes, so it cannot span a release that adds typed values, array routes or
manifest keys on purpose: compare against a baseline built from the same
overlay, or retain both exports with `--keep-exports` and check values
independently as described under the gates.

## Measurements and units

Each export is launched by a fresh measurement worker. Its only child is the
selected executable, so earlier exports cannot contaminate the next export's
child high-water memory measurement. Wall time begins before process launch
and ends when the child exits. Worker interpreter startup, output hashing,
manifest checks, cleanup and report writing are outside that interval. A
watchdog permits a blocking process wait rather than timeout polling, which
would add avoidable delay to short runs.

| Field | Meaning |
| --- | --- |
| `wall_seconds` | Process launch through completion, including all export I/O |
| `cpu_user_seconds`, `cpu_system_seconds` | Child user and kernel CPU time |
| `cpu_total_seconds` | Sum of child user and kernel CPU time |
| `cpu_utilization_percent` | `100 * cpu_total_seconds / wall_seconds`; 100% means one logical CPU fully occupied, and a threaded parser can exceed 100% |
| `peak_rss_bytes` | Child peak resident memory, normalized to bytes |
| `input_mib_per_second` | Input bytes divided by wall seconds and 1,048,576; compressed input throughput, not decoded-byte throughput |
| `io_input_blocks`, `io_output_blocks` | OS-reported block I/O operation counts; these are neither bytes nor I/O time |
| `parquet_bytes` | Total bytes in the expected Parquet files |
| `output_bytes` | Total Parquet plus manifest bytes; the manifest's elapsed-time text can vary in length |

On Unix, resource measurements use `getrusage(RUSAGE_CHILDREN)`. CPU time may
include descendants waited for by the measured command. On Linux, peak RSS is
reported by the OS in KiB and multiplied by 1,024; on macOS it is already in
bytes. On Windows, CPU times (`GetProcessTimes`) and peak working set
(`K32GetProcessMemoryInfo` / `GetProcessMemoryInfo`, in bytes) are queried from
the exited child handle before it is closed; only the launched process is
measured (not descendants), and POSIX block I/O counts remain `null`. Other
platforms with unknown RSS units report `null` for RSS. Any failed OS query
reports `null` rather than substituting a machine-wide measurement or
fabricating zero usage.

Child peak RSS is the largest reported process peak, **not the sum of
simultaneously resident processes**. The harness is intended for the vrfkit
process and its threads. On timeout or Ctrl+C the worker tries to stop the
measured process group on POSIX or the process tree with `taskkill /T /F`
on Windows. It also handles SIGTERM and SIGHUP on POSIX and Ctrl+Break on
Windows. Forced termination of the worker can bypass cleanup, and a detached
descendant can survive. Run the executable directly and avoid launchers
that daemonize the work.

Allocation counts, allocated bytes, separate I/O time and independent semantic
correctness are explicitly listed as unmeasured. A faster wall time can cost
more CPU or memory; compare those measurements separately. A low utilization
percentage alone is not evidence of efficiency.

## Equivalence and validity gates

Before accepting a sample, the harness requires all of the following:

1. Successful process exit before the timeout.
2. Exactly the expected main tables and, when requested, checkpoint tables.
   Entries must be regular files and have a Parquet header/footer envelope.
3. A strict JSON manifest, with no duplicate keys or nonfinite constants.
4. Required nonnegative integer quality counters, the existing zero-error
   decoder/preservation gates, matching parser/sink event tallies, no unmatched
   RPC-loss count, and positive main decoding work. Requested checkpoints must
   have observed checkpoint chunks and decoded content.
5. Exactly one complete line for each required CLI summary counter. The printed
   parser and sink counts must agree, movement counts must reconcile and the
   five main overlay buckets must add up. Checkpoint trailing bytes and discarded
   checkpoint RPC suffix bits must both be zero.
6. Identical Parquet SHA-256 hashes, identical summary counters, and identical
   normalized manifests across **every warmup and measured run**.
7. Unchanged input, executable and harness hashes after the complete run.
8. Known worker status, a numeric process result and only the expected measurement
   keys. CPU times, total and utilization must agree when available. Byte and
   block counts must be nonnegative integers when measured.

Only `source_file` and `elapsed_ms` are excluded from manifest equality. Other
metadata, including player identities, still participates through a canonical
hash; none of those private values is copied into the report.

The comparison is deliberately strict. Different Parquet bytes invalidate it
even when an independent decoder could establish equal rows after an encoding
change. In that case, retain exports with `--keep-exports`, perform the
independent value/raw-preservation comparison separately, and report this
harness's result as invalid until its equivalence requirement is satisfied.
Do not remove output to obtain a favorable timing.

Byte equality proves equality to the baseline for this input and mode. The
lightweight Parquet envelope check is not a full footer or row decoder, and
the counter gates do not independently prove game semantics or reconstruction
of all original bytes. Continue to run `verify_build_corpus.py`, raw/typed
evidence checks and targeted mutation tests for parser changes.

## Reports, privacy and interpreting results

The work directory must be new and is created with owner-only permissions on
platforms honoring POSIX modes. It contains command requests, raw parser logs
and diagnostic details, which can identify private inputs. Treat it as private
on every platform. Exports are removed after fingerprinting unless
`--keep-exports` is specified; this limits disk use to one export at a time.

The JSON report contains executable/input/harness SHA-256 provenance, platform
information without a hostname, numbered samples, fixed counter names,
output digests and statistics. It omits input basenames, absolute paths,
command lines, player identities and decoded values. Content hashes still
identify inputs to someone who already has the same files; review report
sharing under the corpus owner's policy.

The report is checkpointed after each sample. A partial report has
`status: "running"`, `equivalent: false` and `comparison: null`, so an
interrupted run cannot look like a completed comparison. Existing report/work
paths are refused, and the report must live outside the work directory so it
cannot overwrite per-run diagnostics. Use new paths for a rerun. No baseline
is silently replaced.

For each variant, measured samples provide the median, minimum, maximum,
sample standard deviation and median absolute deviation. A single sample has
no estimated standard deviation (`null`). Paired ratios are candidate /
baseline, with one ratio per measured round and their median. For example,
`0.80` wall time means the candidate took 80% of baseline time in the paired
median; the corresponding reciprocal speed ratio is 1.25. These are measured
ratios, not confidence intervals or a universal speed guarantee. Missing
metrics, or a zero denominator caused by CPU timer resolution, produce a
`null` ratio.

Any failed export, missing/invalid counter, output mismatch or changed input
invalidates equivalence and suppresses all comparison ratios. The exit status
is 0 for completed equivalent work and 2 for invalid arguments. A failed
comparison or an I/O error, including a permission error while checking
the output paths, exits 1. The first failure stops the run. A comparison
report retains earlier valid samples for diagnosis.

## Measurement references

- [Python `resource.getrusage` and resource fields](https://docs.python.org/3/library/resource.html#resource.getrusage)
- [Linux `getrusage(2)` units and child-process accounting](https://man7.org/linux/man-pages/man2/getrusage.2.html)
- [Python subprocess timeout and process-wait behavior](https://docs.python.org/3/library/subprocess.html#subprocess.Popen.wait)

The dedicated test suite executes synthetic child processes and checks
failure, timeout, peak-RSS isolation, output mutation, missing counters and
input modification. Run it with:

```bash
python -W error -m unittest discover -b -s tools/tests -p 'test_benchmark_resources.py'
```
