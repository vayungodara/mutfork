# mutfork

Mutation testing for Rust, built on [Virtax](https://docs.virtax.dev). It changes your code in small ways and checks that your tests notice.

mutfork runs the tests once, in a VM together with their database. Where a change would first matter, it captures the running VM and forks it, and the fork goes on **from the middle of that test** with the change switched on. It is the same process with the same threads, the same connections and the same open database transactions. Nothing is compiled, filled or run again to get there.

- [Showcase page](https://mutfork.vercel.app/) with the demo video, and with live runs that play back second by second
- [How it works](#how-it-works): one build with every mutant in it, a guest service, and Virtax's points
- [What it found in crates.io](#on-the-job-queue-of-cratesio): a change that turns the retry backoff around, and that no test notices
- [When a fork is worth it](#is-a-fork-worth-it), and when a plain copy of the database is faster

[![The PostgreSQL run at -j 4 on one time axis: one VM is prepared in 63.3 s and captured while it runs, then 26 live forks go four at a time and take 60.2 s](docs/og.png)](https://mutfork.vercel.app/)

## How it works

There are two engines that fork. `midtest` forks in the middle of a test. `legacy`, the default, forks before the build. It needs no guest service, and it is what `midtest` is checked against. A third one, `pg-template`, makes no forks and is there to compare with.

### A fork in the middle of a test

`--engine midtest` builds once and runs the tests once:

```text
 source VM: one build with every mutant in it, all of them off

 BEGIN ── BEGIN ── BEGIN ──●─────────────────────●──────▶ the tests end, unmutated
                           │ a test reaches m4   │ … m7
                           │ and stands still    │
                           │ for the capture     ▼
                           ▼                     a fork of its own
      fork of that instant: the same test on
      the same line, in the same transactions
                           │ Virtax asks the guest service: after-start-from-point
                           ▼ the answer switches m4 on
             the test goes on as m4: killed or survived
```

1. Every mutant is compiled in behind a switch. One that cannot be, or does not compile with the others, is left out and gets a fork and a build of its own as with `legacy`. An example is `a || b || c` with the last `||` changed: that is `a || (b && c)`, and no switch at one operator makes it so. Another is `+` between two values of a type of your own: the compiler may read the line in another way with `-` there, so only arithmetic on Rust's own numbers is switched.
2. At a comparison of plain values, such as numbers and strings, the test works out both results. While they are the same, the mutant makes no difference and the test goes on. A mutant that never makes a difference has survived, and no fork was needed to know it.
3. When they first differ, or at any other mutant, the test stands still, the VM is captured, and the test goes on unmutated. The capture is this mutant's own point.
4. In the fork, mutfork's [guest service](guest/README.md) answers Virtax's `after-start-from-point` hook by switching the mutant on. mutfork takes no verdict from a fork until the agent in it has said that it is a fork, which machine it is, and that this mutant is on.

`examples/postgres-settlement` is made for this. Three desks pay the sellers of a marketplace at the same time. 11 of the 12 mutants make a difference, and each of those is forked while all three transactions are open. PostgreSQL refuses to copy a database at such a moment: `CREATE DATABASE ... TEMPLATE` ends with `55006`, `source database is being accessed by other users`. A copy made afterwards would not have the open transactions in it.

### A fork before the build

`legacy` starts every mutant from the same point, before the tests. Each fork changes a file, builds it and runs all the tests. The drawing shows the Redis ledger. `postgres-orders` goes the same way, with a PostgreSQL that `setup.sh` installs, migrates and fills.

```text
   your project
        │  upload
        ▼
┌──────────────────────────────────────────────┐
│ source VM                      prepared once │
│   1. boot rust:1-slim                        │
│   2. start Redis, load 282,252 commands      │
│   3. cargo test --no-run                     │
└───────────────────────┬──────────────────────┘
                        │  capture
                        ▼
┌──────────────────────────────────────────────┐
│ point: live RAM + frozen boot disk           │
└───┬────────────┬───────────┬───────────┬─────┘
    │            │           │           │      copy the boot disk,
    ▼            ▼           ▼           ▼      start a machine from the point
┌─────────┐  ┌────────┐  ┌────────┐  ┌────────┐
│ control │  │ m1     │  │ m2     │  │ m15    │ one live fork each,
│         │  │        │  │        │… │        │ -j N at a time
│ no edit │  │ mutate │  │ mutate │  │ mutate │
│ build   │  │ build  │  │ build  │  │ build  │ the same Redis process,
│ test    │  │ test   │  │ test   │  │ test   │ still running, still full
│ canary  │  │ canary │  │ canary │  │ canary │ fails on another run's writes
└───┬─────┘  └───┬────┘  └───┬────┘  └───┬────┘
    ▼            ▼           ▼           ▼
  each VM goes, with its disk, once its result is in
                        │
                        ▼
  the source VM, point, disks and network go,
  and mutfork asks the cluster what is left
```

1. mutfork finds the mutants on your computer, by parsing every `.rs` file under a `src` directory.
2. It makes a network and a boot disk from an OCI image, and boots the source VM.
3. It uploads the project to `/work`, then runs the setup and build commands. `target/`, `.git/`, `.virtax-state/` and everything whose name starts with `.env` are never uploaded.
4. It captures a point of the running VM. The point holds the VM's memory, its processes and a frozen copy of its disk.
5. It forks once without a mutation. If the tests fail there, the run stops: otherwise a broken fork would look like a perfect score.
6. For each mutant it copies the point's disk, starts a machine from the point, writes the changed file, builds, tests and removes the machine.
7. It removes everything the run made, also after a failure, a panic or Ctrl-C, and asks the cluster what is left. A mutant whose fork fails is an `error`, and the others go on.

### The two have to agree

`tests/` compares them on every mutant of every example, 15 for Redis, 26 for PostgreSQL orders and 12 for settlement, with real processes and a real PostgreSQL server but without VMs. `mutfork bench` compares them again in every live run.

### What it uses of Virtax

mutfork talks to the cluster with the Rust SDK, all of it in [`src/sdk.rs`](src/sdk.rs):

| Virtax | What mutfork does with it |
| - | - |
| A point of a running machine | Holds the memory, the processes and the disk at one instant. With `legacy` it is taken once, before the first mutant. With `midtest` each mutant that makes a difference has one of its own, taken while the test stands still |
| A disk copied from the point's frozen one, and a machine started from both | The fork. Nothing it writes gets to another one |
| A guest service and its `after-start-from-point` hook | How the program in the VM learns that it is in a fork now. Virtax waits for the answer before it says that the fork runs, and the mutant is switched on inside that answer |
| A call into a guest service from outside | How mutfork hears that a test has reached a mutant, lets it go on after the capture, and asks a fork what it is before it takes a verdict from it |
| Tags | Everything that a run makes has one. By it a run finds what is left at its end, and `mutfork clean` what a killed one left behind |

[`guest/README.md`](guest/README.md) has the conversation between the test, the agent, mutfork and Virtax step by step.

### How state bleed is caught

The ledger's tests move money, use up ids, hit rate limits and pay out a whole batch, and they never clean up. `state_bleed_canary` reads the database before any of them changes it. It fails if another run has used this Redis, if a count or the sum of all money differs, or if this Redis is not the very process that was filled.

The shop's tests are rougher. They let eight buyers race for the last three items, roll transactions back and delete 25,858 old orders. Its canary first takes a number from a PostgreSQL sequence, which never gives one twice, not even after a rollback. Then it compares a hash over all rows of each table, the next order number and the server's start time with what was recorded when the data went in.

In each live Redis run the canary passed in the control fork and in the 13 mutants whose tests ran to the end. The other two give no answer: one does not compile, and one ran into the timeout.

That timeout is `m12`. It turns `> 0` into `>= 0` in the loop that pays the batch, so the loop never ends. The 5 s limit stopped it, its VM was removed, and the other mutants went on.

In both PostgreSQL runs all 26 mutants had their tests run to the end, and the canary passed in every one and in the control forks.

## On the job queue of crates.io

[`examples/crates-io`](examples/crates-io/README.md) runs mutfork on `crates_io_worker`, the crate that runs the background jobs of crates.io, with its own tests and a real PostgreSQL. 3 of its 11 mutants survive. With one of them, a failed job is tried again sooner after every failure, where its README promises exponential backoff:

```diff
- .lt(now - 1.minute().into_sql::<Interval>() * power(2, background_jobs::retries)),
+ .lt(now - 1.minute().into_sql::<Interval>() / power(2, background_jobs::retries)),
```

The code there is right. What is missing is a test that would notice if it broke.

## How fast it is

### Is a fork worth it?

Not for a small suite on one PostgreSQL database: copying the database is faster. It is for tests that take long to reach the mutant, and for state that a copy of the database does not have.

`mutfork bench` ran all 12 mutants of `examples/postgres-settlement` with each engine, five times at each setting, on 29 December 2026. These are medians of the wall clock for all mutants. The preparation before them, once in every run, is not in it:

| Engine | `-j 1` | `-j 2` | `-j 4` | `-j 8` | `-j 4`, tests that start with 30 s of sleep |
| - | -: | -: | -: | -: | -: |
| `pg-template`, no forks | **7.7 s** | **2.7 s** | **2.8 s** | **1.8 s** | 92.9 s |
| `midtest` | 26.9 s | 22.3 s | 18.2 s | 18.4 s | **48.0 s** |
| `legacy` | 84.3 s | 58.6 s | 54.9 s | 52.5 s | 140.7 s |

**These times are not from the host above.** The VMs were nested three deep on a shared desktop, on a machine with 6 processors and 9 GiB, with 512 MiB for each VM. Compare the engines with each other, and not these times with the first table. The benchmark has not run on a server yet.

- `midtest` took about a third of `legacy`'s time at every setting. It builds once and not once for each mutant.
- `pg-template` was 3.5 to 10 times as fast as `midtest`. These tests take less than a second, and copying their database took 87 ms at `-j 4`.
- The preparation at `-j 4` took 77.3 s for `pg-template`, 55.0 s for `midtest` and 55.2 s for `legacy`. `pg-template` builds the project once for each of its four workers, in one larger VM.
- With the sleep, `midtest` was 1.9 times as fast as `pg-template`. It waits those 30 s once, and the others wait them for every mutant. By these two measurements both would take the same with a start of about 8 s, which was not tried.
- A fork at `-j 4` ran after 1.4 s with `midtest` (p95 2.2 s, max 2.3 s) and after 149 ms with `legacy` (p95 258 ms, max 344 ms). The first answer from the database in it took 4.4 s and 4.0 s. At `-j 1` that was 1.8 s and 1.2 s, so most of it is probably the VMs waiting for those 6 processors. Capturing the VM took 239 ms (p95 751 ms, max 1.6 s).

Every run that ended had the same verdicts, 11 killed and 1 survived, and no run left anything on the cluster. Two of the 60 runs without the sleep did not end: `pg-template` at `-j 8` found no memory for its 4 GiB VM. That setting ran five times more afterwards, by itself, and 1.8 s is from those. The three that had ended took 2.7 s.

All tables are in [`benchmarks/engines/`](benchmarks/engines).

### The first live runs

These are runs of the default engine, on a server in Frankfurt. **They were made on 26 and 27 December 2026 with the code of then**, which drove Virtax 0.1.21 through its `vx` command. mutfork has used the Rust SDK since 29 December. For the engines side by side, see [Is a fork worth it?](#is-a-fork-worth-it)

Two targets, each with a real database that the tests change:

- **Redis**, `examples/stateful-ledger`: a payments ledger, filled by 282,252 commands. 15 mutants, measured on 26 December 2026.
- **PostgreSQL**, `examples/postgres-orders`: a web shop's orders, 460,500 rows. 26 mutants, measured on 27 December 2026.

Virtax 0.1.21 ran on one host with 8 vCPUs and 32 GiB. Each VM had 2 vCPUs and 2 GiB.

| | Redis `-j 1` | Redis `-j 4` | Redis `-j 8` | PostgreSQL `-j 1` | PostgreSQL `-j 4` |
| - | -: | -: | -: | -: | -: |
| Fork latency, p50 | 125.0 ms | 161.6 ms | 339.7 ms | 138.4 ms | 133.2 ms |
| Fork latency, p95 | 149.3 ms | 256.3 ms | 467.6 ms | 157.8 ms | 223.8 ms |
| Fork latency, max | 155.3 ms | 298.6 ms | 533.3 ms | 162.4 ms | 276.7 ms |
| Mutant phase, wall clock | 40.7 s | **18.8 s** | 22.8 s | 138.2 s | **60.2 s** |
| **Measured speedup over `-j 1`** | 1.00× | **2.17×** | **1.79×** | 1.00× | **2.29×** |
| Build of one mutant, median of those that compiled | 1.9 s | 3.7 s | 7.0 s | 2.0 s | 4.2 s |
| Installing and filling the database, once | 6.5 s | 6.3 s | 6.8 s | 31.4 s | 29.9 s |
| Preparing the source VM in all, once | 42.1 s | 41.0 s | 42.0 s | 66.3 s | 63.3 s |
| Capturing the running VM, once | 1.6 s | 572 ms | 1.7 s | 3.2 s | 891 ms |
| Whole command, start to end | 87.1 s | 63.1 s | 69.1 s | not timed | not timed |
| Mutation score | 78.6% | 78.6% | 78.6% | 88.5% | 88.5% |
| Killed / timeout / survived / unviable / error | 10 / 1 / 3 / 1 / 0 | 10 / 1 / 3 / 1 / 0 | 10 / 1 / 3 / 1 / 0 | 23 / 0 / 3 / 0 / 0 | 23 / 0 / 3 / 0 / 0 |
| Mutants the state-bleed canary failed for | 0 | 0 | 0 | 0 | 0 |
| VMs, points, disks and networks left | 0 | 0 | 0 | 0 | 0 |

**`-j 8` is slower than `-j 4` for Redis.** Eight forks run eight `rustc` builds and eight Redis servers in VMs that ask for 16 vCPUs, next to Virtax itself, on a host that has 8. The median build goes from 3.7 s to 7.0 s, and that costs more than the extra forks gain. Of the three settings measured, `-j 4` is the sweet spot for this host. PostgreSQL was not run at `-j 8`.

**The speedup is wall clock against wall clock.** It is the `-j 1` wall clock divided by that of the other run on the same database, without the one-time preparation. The HTML reports show the same number. The `speedup` in the five JSON files is an older, different one, and is no speedup over `-j 1`: it adds up the mutants' own times, which flatters a crowded host because a slow build counts as work done. mutfork now calls that `in_flight`, and gives a `speedup` only with `--baseline`.

**Not every fork is below 200 ms.** At `-j 4` the median fork ran after 161.6 ms (Redis) and 133.2 ms (PostgreSQL). The p95 is 256.3 ms and 223.8 ms, and the slowest forks took 298.6 ms and 276.7 ms.

**The Redis runs are older than one fix.** mutfork did not mutate the `if` of a match arm then. With the fix, the ledger still has the same 15 mutants.

**What these numbers don't show.** Each setting ran once, so there is no spread between runs. Only 15 or 26 forks stand behind each p95. The host's CPU was not profiled: the reason for `-j 8` comes from the step times in the JSON.

The raw files are in [`benchmarks/`](benchmarks): the JSON and HTML report of each run, and the full output in `live-run-2.log` (Redis at `-j 1` and `-j 4`), `live-run-3.log` (Redis at `-j 8`) and `live-run-pg.log` (PostgreSQL). The HTML reports are also online:

- Redis: [`-j 1`](https://mutfork.vercel.app/reports/c1.html), [`-j 4`](https://mutfork.vercel.app/reports/c4.html) and [`-j 8`](https://mutfork.vercel.app/reports/c8.html)
- PostgreSQL: [`-j 1`](https://mutfork.vercel.app/reports/pg-c1.html) and [`-j 4`](https://mutfork.vercel.app/reports/pg-c4.html)

Two things in the logs need explaining:

- The canary count in `live-run-2.log` ended in a `jq` error, from a quoting mistake in the shell. The zeros above are counted from the JSON files, with the command under [Reproduce the numbers](#reproduce-the-numbers).
- The lists of what is left on the cluster, in `live-run-2.log` and `live-run-pg.log`, show `smoke-*` resources. They belong to a manual test of Virtax from before the runs. Nothing named `mutfork-*` is there. After Redis at `-j 8` no such list was taken, so that 0 is mutfork's own check of the cluster.

## What is new

`cargo-mutants` gives each parallel job its own copy of the source tree. A database is outside that copy, and [its docs](https://mutants.rs/parallelism.html) say that a suite which talks to one may not work with parallel jobs. mutfork copies the whole running machine instead, so each mutant has a database of its own, running and filled.

To compile all mutants in at once is not new: it is known as mutant schemata. What is new is where the fork is made. A running test, its threads and its open transactions are copied at the instant they reach the mutant, which no copy of files or of a database can do.

All of mutfork's code was written during the Virtax Holiday Hackathon, starting on 26 December 2026. It drives Virtax through its [Rust SDK](https://crates.io/crates/virtax). The third-party code is the crates in `Cargo.toml`, and the part of Virtax's guest protocol in `guest/proto/virtax/`.

## Quickstart

You need Rust 1.100 or later. This lists the mutants and needs no cluster:

```bash
git clone https://github.com/vayungodara/mutfork
cd mutfork
cargo build --release
export PATH="$PWD/target/release:$PATH"
mutfork mutants examples/stateful-ledger
mutfork mutants examples/postgres-orders
```

To run them you need a Virtax cluster of release 0.1.25. [One server](https://docs.virtax.dev/setup/install/one-server.md) is enough, and [`ops/cluster.toml`](ops/cluster.toml) describes one.

```bash
export VIRTAX_API=192.0.2.10     # your cluster's API address, or use --api
mutfork run examples/stateful-ledger -j 4 \
  --api-key-file ~/.config/virtax/api-key \
  --json reports/c4.json --html reports/c4.html
```

For PostgreSQL, put `examples/postgres-orders` in its place.

`--engine midtest` needs mutfork's guest service on the cluster, once: [`guest/README.md`](guest/README.md) says how. `examples/postgres-settlement` uses that engine unless told otherwise.

`VIRTAX_API_KEY` works in place of `--api-key-file`. The key is never an argument, and never enters a VM: a key file inside the project is refused.

`mutfork run` exits with 0 when every mutant was tried, survivors included, and nothing is left on the cluster. Otherwise it exits with 1.

The stateful examples install Redis or PostgreSQL with `apt-get` in the source VM, so VMs must reach the internet. On a host that also runs Docker, Docker's firewall blocks them until you add two rules:

```bash
sudo iptables -I DOCKER-USER -s 10.64.0.0/10 -j ACCEPT
sudo iptables -I DOCKER-USER -d 10.64.0.0/10 -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
```

`examples/pricing` has no dependencies and needs no internet in the VM.

### Clean up after a run that was killed

Ctrl-C and `SIGTERM` end a run in order: it removes all it made, and then exits. A second Ctrl-C ends it on the spot. After that, or after a `kill -9` or a lost connection, things may be left on the cluster. The first line of a run has its id:

```bash
mutfork clean --run ID   # that run only
mutfork clean --all      # every run, those still going included
```

Only things tagged `mutfork` whose name starts with `mutfork-` are touched.

### Everything live, with one command

```bash
ops/live.sh path/to/cluster.toml
```

Run it where the cluster was installed from. It takes a one-server cluster to release 0.1.25, installs the guest service, and then runs the live tests, every engine on all three examples, and the benchmark with 5 runs of each setting, also with tests that start slowly. The first lines of [`ops/live.sh`](ops/live.sh) say what it needs and what it changes. `QUICK=1` leaves the benchmark out.

### Reproduce the numbers

The engines side by side, 160 runs in all, and then the one with the sleep:

```bash
scripts/bench_compare.sh reports/bench --api-key-file ~/.config/virtax/api-key
EXAMPLES=postgres-settlement scripts/bench_compare.sh reports/slow-start --at 4 \
  --api-key-file ~/.config/virtax/api-key --test 'sleep 30 && cargo test --offline' --timeout 120
```

The table under [The first live runs](#the-first-live-runs):

```bash
key=~/.config/virtax/api-key
for n in 1 4 8; do
  [ $n = 1 ] || over="--baseline reports/c1.json"
  mutfork run examples/stateful-ledger -j $n --api-key-file $key ${over:-} \
    --json reports/c$n.json --html reports/c$n.html
done
unset over
for n in 1 4; do
  [ $n = 1 ] || over="--baseline reports/pg-c1.json"
  mutfork run examples/postgres-orders -j $n --api-key-file $key ${over:-} \
    --json reports/pg-c$n.json --html reports/pg-c$n.html
done
```

These commands print the speedups and the canary's failures. Put `benchmarks` in place of `reports` to check the table there:

```bash
jq -s '.[0].timing.wall_ms as $one | .[] | $one / .timing.wall_ms' reports/c1.json reports/c4.json reports/c8.json
jq -s '.[0].timing.wall_ms as $one | .[] | $one / .timing.wall_ms' reports/pg-c1.json reports/pg-c4.json
jq '[.mutants[] | select(.killed_by | index("state_bleed_canary"))] | length' reports/c1.json reports/c4.json reports/c8.json reports/pg-c1.json reports/pg-c4.json
```

## Reading a result

| Outcome | Meaning | In the score |
| - | - | - |
| killed | The tests failed | noticed |
| timeout | The tests did not end in time | noticed |
| survived | The tests passed: nothing checks this code | not noticed |
| unviable | The mutant does not compile. In the VMs a lint is never more than a warning, so `deny(warnings)` alone makes no mutant unviable | left out |
| error | The cluster failed, not the tests | left out |

The score is noticed ÷ (noticed + survived). For the ledger that is 11 of 14, and for the shop 23 of 26. The three survivors of each are gaps left in the tests on purpose:

| Survivor | What no test notices |
| - | - |
| **Redis ledger** | |
| `amount <= 0` → `amount < 0` | A transfer of nothing is accepted |
| `available < total` → `available <= total` | Nobody can spend their last cent |
| `fee(amount) / 2` → `fee(amount) * 2` | Batches charge four times the fee, and the books still balance |
| **PostgreSQL orders** | |
| `goods >= FREE_SHIPPING` → `goods > FREE_SHIPPING` | An order of exactly 50.00 pays for shipping |
| `quantity >= BULK` → `quantity > BULK` | Ten of one product cost the full price |
| `days > RETURN_DAYS` → `days >= RETURN_DAYS` | A refund on the last allowed day is refused |

### Reports

The summary is always printed. `--json PATH` and `--html PATH` write the whole report too. The HTML page is one file that loads nothing from the network.

| In the JSON | What it is |
| - | - |
| `run` | The image, the size, the commands, the concurrency, the timeout, and `mutate`: the paths to mutate, or none for all |
| `summary` | A count for each outcome, `score` from 0 to 1, and `leaked`: things left on the cluster |
| `prepare`, `control` | The work done once, and the fork without a mutation |
| `fork_latency` | `p50_ms`, `p95_ms`, `max_ms` and `mean_ms`, from asking for the disk copy until the fork runs |
| `copy_latency` | The same for `pg-template`, which makes a copy of the database and no fork |
| `capture_latency`, `activation_latency` | The same for `midtest`: how long it took to take a point, for which the tests stand still, and how long until the fork's tests went on as the mutant |
| `timing` | `wall_ms`; `speedup`, the wall clock of the `--baseline` run divided by it, or `null` without one; `trunk_ms`, how long the one run of the tests took that `midtest` forks from; `sequential_ms`, the mutants' own times added up; and `in_flight`, how many were under way at once on average |
| `survivors` | Each surviving mutant with the line before and after, and three lines around it |
| `mutants` | Each mutant with its outcome, the tests that failed, the last 40 lines of what they said, and the time of each step |

The printed summary and the HTML page cut milliseconds to whole numbers, so the 161.6 ms in the JSON is 161 ms there.

## Your own project

A `mutfork.toml` in the project's directory can have any of `image`, `cpus`, `memory`, `setup`, `build`, `test`, `timeout`, `concurrency`, `engine`, `database` and `mutate`. An option on the command line wins over it. A name that does not exist is an error.

```toml
setup = "sh setup.sh"
timeout = 5
```

**Services.** Start what the tests need in the setup command, in the background. `redis-server --daemonize yes` works. A process with a session of its own lives on when the setup command ends. Send its output to a file or `/dev/null`, because the command's pipes close behind it.

**Dependencies.** The default setup is `cargo fetch`, so a project with dependencies needs a source VM that reaches the internet, or vendored crates. Builds and tests after that are `--offline`.

**A part of a project.** `mutate = ["crates/jobs"]` changes only the source at or under these paths. All of the project is still sent. In a workspace, give `build` and `test` the package too, such as `cargo test --offline -p jobs`. They have to be about the same code: a mutant in a crate that they leave out survives, because nothing runs it.

**Concurrency.** `-j N` is how many forks run at the same time: 4 unless given. Start with the host's vCPUs divided by `--cpus`, such as 4 for a host with 8 and VMs with 2.

**Source that reads itself.** With `midtest` the tests run on source that has switches in it, on the same lines but not in the same columns. A project that looks at its own text, with `column!()`, `include_str!` or a build script, sees them and may come to another verdict. So may one whose own cargo settings replace both compiler wrappers, which are what keeps lints at warnings, or one whose tests depend on what the compiler makes of it, such as the size of a future or two constants having one address. `legacy` builds every mutant from its plain text.

### Mutations

| Code | Becomes |
| - | - |
| `+` `-` `*` `/` `%` | `-` `+` `/` `*` `*` |
| `+=` `-=` `*=` `/=` | `-=` `+=` `/=` `*=` |
| `<` `<=` `>` `>=` | `<=` `<` `>=` `>` |
| `==` `!=` | `!=` `==` |
| `&&` `\|\|` | `\|\|` `&&` |
| `!x` | `x` |
| `true` `false` | `false` `true` |

The `if` of a match arm is mutated too. Types, patterns, attributes, code inside macros, `#[test]` functions and `#[cfg(test)]` modules are left alone.

## The code

| File | What it has |
| - | - |
| `src/mutate.rs` | The mutation operators |
| `src/project.rs` | Which files are mutated and uploaded |
| `src/settings.rs` | The options and `mutfork.toml` |
| `src/runner.rs` | The run, the parallel workers, the cleanup, and the engine `legacy` |
| `src/midtest.rs`, `src/schemata/` | The engine `midtest`, and the build with all mutants in it |
| `src/agent.rs`, `guest/` | The calls to the agent in a VM, and the agent: a guest service |
| `src/template.rs` | The engine `pg-template`: no forks, a database copy for each mutant |
| `src/bench.rs` | `mutfork bench`, which compares the engines |
| `src/report.rs` | The outcomes, the numbers, and the text and JSON reports |
| `src/html.rs`, `src/html/` | The HTML report |
| `src/virtax.rs` | The `Virtax` trait: the operations a cluster must offer |
| `src/sdk.rs` | The real backend, on Virtax's Rust SDK |
| `src/mock.rs` | The in-memory backend for tests |
| `examples/stateful-ledger` | A payments ledger whose tests change a real Redis |
| `examples/postgres-orders` | A web shop's order service whose tests change and delete rows of a real PostgreSQL |
| `examples/postgres-settlement` | Three desks that settle in transactions open at the same time, for `midtest` |
| `examples/crates-io` | What it takes to run on crates.io's job queue, and what came out |
| `examples/pricing` | A small target whose tests have gaps on purpose |
| `ops/`, `scripts/` | A cluster file to fill in, the live proof with one command, and the comparison of the engines |
| `docs/` | The showcase page, with its demo and copies of the reports in `benchmarks/` |

`cargo test --workspace` runs 101 tests and needs no cluster and no database. Whole runs use a cluster in memory, or one whose "forks" are real processes with the real agent (`tests/replay`). `tests/stateful_ledger.rs` builds and tests every mutant of the ledger with both engines, each against its own copy of the filled database, which `tests/fake_redis` serves.

Seven more are ignored unless you ask for them, and the first lines of each file say how. `tests/postgres_orders.rs` and `tests/postgres_settlement.rs` do the same on a real PostgreSQL server, and CI runs them on every push. `tests/live_virtax.rs` asks a real cluster whether it does what mutfork relies on.

## License

[MIT](LICENSE)
