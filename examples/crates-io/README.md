# The job queue of crates.io

mutfork on code that is not its own: [`crates_io_worker`](https://github.com/rust-lang/crates.io/tree/18ce7c5c148b2719a4818378d3dc9ae680a829c0/crates/crates_io_worker) runs the background jobs of crates.io. It keeps them in PostgreSQL, and its tests need a real server with crates.io's 300 migrations.

```sh
examples/crates-io/fetch.sh /tmp/crates.io   # one commit from GitHub, nothing in it changed
mutfork run /tmp/crates.io
```

[`mutfork.toml`](mutfork.toml) mutates this one crate of the workspace. [`mutfork-setup.sh`](mutfork-setup.sh) installs PostgreSQL and gets the dependencies in the source VM.

## What came out

11 mutants: 4 killed, 3 timed out, 1 did not build, and 3 survived. The crate's own 13 tests pass with each of these three.

| Mutant | What it does | Who would notice |
| - | - | - |
| `src/storage.rs:23` `now - 1.minute() * power(2, retries)`, `*` → `/` | A failed job may run again after 30 s, 15 s, 7.5 s and so on, where it should wait 2, 4 and 8 minutes, counted from when the failed try began. The more often it fails, the sooner it runs again. | Nobody. No test in the repository looks at how long a job waits. |
| `src/listener.rs:36` `delay = (delay * 2).min(…)`, `*` → `/` | The listener tries to reconnect to a database that is gone faster and faster, where it should slow down. | Nobody. No test loses the connection. |
| `src/runner.rs:137` `if failed_jobs == 0`, `==` → `!=` | `check_for_failed_jobs` says the opposite of what is true. | Not this crate's tests. The main application's test helper calls it, and is not part of this run. |

**None of these is a bug in crates.io.** The code is right as it is. The first two are gaps in its tests: the crate's README promises "automatic retry with exponential backoff", and a change that breaks it would pass.

The whole repository at this commit was searched for other tests of the two waits. The tests that read `retries` check how often a job failed, and not when it runs again. Nothing was reported to the project.

## How they ran

This was one run with `midtest` at `-j 2`, in Virtax on a desktop and not on the server of the benchmark. Its report, JSON and output are in [`benchmarks/crates-io/`](../../benchmarks/crates-io).

4 of the 11 are in the one build that `midtest` makes. 3 of those were forked in the middle of the tests, and the fourth, `runner.rs:137`, never made a difference to them. The other 7 got a build of their own in a fork: three are operators of Diesel, where each makes an expression of another type, and one is an operator of `Duration`. One is in a constant, one in a `let` chain, and one is a `!` whose result a method is called on.
