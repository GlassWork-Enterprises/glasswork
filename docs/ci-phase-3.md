# Phase 3 CI evidence

## January 1, 2027 · contention after rollout

Keep general job selection in observation mode. The most promising coverage-preserving experiment is to spread out full runs and reduce the number of runners occupied by short setup tasks.

### What happened

The snapshot covers GlassWork CI runs created from 10:22:30 through 22:41 Eastern, starting with the rollout on main. Of 33 runs, 21 finished successfully with normal workloads, two were README-only, nine were cancelled and one was active. Normal runs include both PRs and main pushes with the existing platform filters. They are not all full packaging runs.

| Longest job start delay in a run | Successful normal runs | Median wall time |
| --- | ---: | ---: |
| Under five minutes | 12 | 29m 20s |
| At least five minutes | 9 | 44m 57s |
| All | 21 | 35m 09s |

The organization was on GitHub Free. Its [standard runner limit](https://docs.github.com/en/actions/reference/limits) was 20 concurrent jobs including at most five macOS jobs. GlassWork CI alone reached 20 for about 40 cumulative minutes. Other workflows also compete for slots. The median difference is descriptive. More extensive changes can also require more work.

- [Sign-in run](https://github.com/GlassWork-Enterprises/glasswork/actions/runs/53229990728) took 58m 54s. The first Linux Playwright shard waited 30m 56s after job creation and ran for 20m 33s. Another 7m 20s elapsed before GitHub created that job.
- [Overlapping PR](https://github.com/GlassWork-Enterprises/glasswork/actions/runs/53230150963) took 59m 19s. Linux packaging waited 21m 17s and ran for 35m 11s.
- Windows finished last on 15 of 21 runs. Within those 15, Windows frontend shard 1 finished last nine times and NSIS six times. Shard 1 also runs frontend unit tests. Linux packaging finished last five times and Linux Playwright once.
- Cancelled runs consumed approximately 774 summed job-minutes. One [superseded run](https://github.com/GlassWork-Enterprises/glasswork/actions/runs/53230322056) consumed about 226. These figures count work already performed, not time that can all be recovered.

### What the observer learned

The 30 saved observation reports included 15 successful PR runs. Nine were mixed or unknown, two lacked a usable PR association, two README runs were inconclusive because workloads already skipped, and two merged PRs supplied usable observations.

| PR | Hypothetical omissions, all passed | Summed job time | Last check |
| --- | --- | ---: | --- |
| [#74](https://github.com/GlassWork-Enterprises/glasswork/actions/runs/53206075248) | Linux Playwright shards | 37m 53s | Windows |
| [#78](https://github.com/GlassWork-Enterprises/glasswork/actions/runs/53221345552) | Rust Clippy and Windows Rust regressions | 43m 58s | Windows |

Removing those jobs from the recorded timelines would leave both finish times unchanged. Freed capacity could help concurrent runs, but that requires measurement. Count one eligible case each for host and frontend, zero for docs and cloud. Keep the [#84 adoption criteria](https://github.com/GlassWork-Enterprises/glasswork/pull/84) per unchanged rule. Neither rule has enough evidence.

Three cancellations before any job started broke the observer, not the app checks. [#94](https://github.com/GlassWork-Enterprises/glasswork/pull/94) proposes treating them as inconclusive. Missing associations and cancellations must never count as clean observations.

### Experiments that retain coverage

1. Stagger independent PR updates, starting with two concurrent long runs across PRs and main combined. Batch related pushes locally before submitting a revision. Keep existing cancellation of superseded revisions. Avoid a shared cancel group across PRs. Measure time from submission as well as Actions time so waiting outside GitHub stays visible.
2. Benchmark two Playwright workers on one runner per OS against two one-worker shards. This frees two slots per run. Preserve every test ID, platform, real-core setup, retries, traces and required check. Check for shared fixture conflicts, memory pressure and extra retries. If slower, keep both shards and rebalance by duration including Windows unit tests.
3. Consolidate short Linux checks that repeat checkout and pnpm installation. Retain separate commands, failure reporting and required check names. Measure whether aggregate jobs erase the savings. Keep heavy native jobs independent. [Matrix max-parallel](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#jobsjob_idstrategymax-parallel) controls a single matrix and cannot enforce a repository-wide budget.
4. Ask GitHub Support whether a standard concurrency increase is available at no cost. Do not depend on approval. Do not run untrusted public PRs on a developer workstation.

Compare matched revisions at one, two and three simultaneous runs, separating warm and cold caches and packaging eligibility. Record median and p90 completion, time until all PRs finish, per-job start delay, job-minutes, retries and correctness. Reject any coverage change. Keep full main and release validation.

### Measurement method

Use GitHub Actions run and job metadata plus the saved observation JSON for the same run ID and attempt. Use run creation to completion for wall time, job creation to start for scheduling delay, and start to finish for runner occupancy. Count only completed jobs with recorded steps when summing occupancy. Sweep start and finish timestamps across runs, subtracting finishes at the same instant. Job delay includes provisioning. Run creation to job start also includes upstream dependencies. Preserve original reports since associations can disappear after merge.

## Phase 3A · first retrospective benchmark

Across the same 21 successful normal runs, the first Playwright shard took longer in 20 of 21 runs on each OS. Median browser step durations were 25m 10s and 17m 05s on Windows, 19m 51s and 13m 01s on Linux. These exclude Windows unit tests.

For each OS within each run, replace both browser durations with their arithmetic mean while holding job starts and all other step durations fixed. Compare the latest workload finish before and after, excluding the Windows and Linux browser result checks. This models even duration splits without changing total work, provisioning or queue order. Nine runs improved. The modeled saving was zero at the median, 57 seconds on average and 5m 14s at most. This is a scheduling replay, not a live test.

Prioritize a one-runner, two-worker trial per OS over rebalancing alone. Measure contention at the batch level. Require identical test lists and platform-specific execution, separate evidence and unchanged retry limits. Never use this simulation as evidence for omitting tests.

## Release timing · separate from PR scheduling

[Beta.2](https://github.com/GlassWork-Enterprises/glasswork/actions/runs/53124651940) took 2h 20m 23s from tag-triggered run creation until publication approval became available. The next 1h 40m 30s preceded the publishing job starting. The macOS job took 88m 41s. Its two sequential optimized builds took 39m 51s and 39m 09s. Apple notarization took 41s.

[Beta.3](https://github.com/GlassWork-Enterprises/glasswork/actions/runs/53241331238) reached the Mac build job after 53m 28s. Rust preflight took 52m 56s, web 40m 59s. Both started within eight seconds of creation. Raising concurrency alone would have little impact here.

First benchmark unsigned, per-architecture compilation on parallel Mac runners using the exact release features and pinned tools. Keep credentials out of build workers. Verify binary architectures, resources, provenance and the bundled universal app against the existing process before adopting. Preserve all preflights before signing, notarization, installation smoke tests, signature verification and publication approval. Separately trial the CI test profile and browser parallelism in preflight. Avoid sharing untrusted or mutable build outputs with signing. No live release changes were made.

[Actions limits](https://docs.github.com/en/actions/reference/limits) directs concurrency requests to Support. [Ticket eligibility](https://docs.github.com/en/support/contacting-github-support/creating-a-support-ticket) limits direct technical tickets on Free. Treat any additional capacity as optional.
