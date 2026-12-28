# Hackathon submission

## Entry

**Name:** mutfork

**One line:** Mutation testing for Rust where every mutant runs in its own live fork of one Virtax VM, with the database already running and full.

**Description:**

Mutation testing breaks your code on purpose and checks that your tests notice. If the tests write to a real database, you have to reset that database for every single change, and you can't run changes side by side because they'd see each other's data.

mutfork sets everything up once. It boots one Virtax VM, starts the database in it, fills it, builds the project and captures the VM while it's running. Then every mutant gets its own fork from that point. The database is the same process, still running and still full, so there's nothing to reset. When a mutant is done its VM and disk are removed.

It ran live on two real databases, on Virtax 0.1.21 and one 8 vCPU server:

| At `-j 4` | Redis ledger | PostgreSQL orders |
| - | -: | -: |
| What's in the database | 282,252 commands | 460,500 rows |
| Mutants | 15 | 26 |
| Boot, fill and build, once | 41.0 s | 63.3 s |
| Fork latency, p50 | 161.6 ms | 133.2 ms |
| Fork latency, p95 | 256.3 ms | 223.8 ms |
| All mutants, one at a time | 40.7 s | 138.2 s |
| All mutants, four at a time | 18.8 s | 60.2 s |
| Speedup, wall clock | 2.17× | 2.29× |
| Mutation score | 78.6% | 88.5% |
| Times a fork saw another fork's data | 0 | 0 |
| Things left on the cluster | 0 | 0 |

The PostgreSQL tests are the rough ones. Eight buyers race for the last three items, 25,858 old orders get deleted, and nothing cleans up after itself. One test checks that every row is still how it was filled and that it's still the same server, and it passed in every fork.

Redis at `-j 8` was slower than at `-j 4`, 22.8 s, because eight Rust builds don't fit on 8 vCPUs. PostgreSQL wasn't run at `-j 8`. Every setting ran once.

**What it uses in Virtax:** `vx machine capture` for the live point, `vx disk copy` and `vx machine create --point` for each fork, `vx machine exec` and `vx machine fs write` to test the mutant, and tags to find and remove everything it made.

**What is new:** Tools like cargo-mutants copy the source tree for each parallel job, and a database is outside that copy. mutfork forks the whole running machine. All of its code was written during the hackathon.

**Repository:** https://github.com/vayungodara/mutfork

**Live showcase:** https://mutfork.vercel.app/ (plays back the five real runs, with a switch between PostgreSQL and Redis)

**Live HTML reports at `-j 4`:** https://mutfork.vercel.app/reports/pg-c4.html (PostgreSQL) and https://mutfork.vercel.app/reports/c4.html (Redis)

**Video:** https://mutfork.vercel.app/#demo (the file itself is https://mutfork.vercel.app/mutfork-demo.mp4)

## Demo video, 44 seconds

The clip is `docs/mutfork-demo.mp4`: 44 seconds, 1080p, narrated, with captions on the showcase page. It shows the Redis runs. The PostgreSQL ones came after it. Its terminal text comes from `benchmarks/live-run-2.log`, its numbers from the JSON files, and its pages are the real `c4.html` and `c8.html`. The waits before the first mutant are shortened, and the mutant phase plays at 2.5× speed. Both are labelled on screen.

The narration is in [`voiceover-script.txt`](voiceover-script.txt). [`voiceover-timing.md`](voiceover-timing.md) has the time of each sentence and what is on screen then.
