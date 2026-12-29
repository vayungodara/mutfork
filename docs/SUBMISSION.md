# Hackathon submission

## Entry

**Name:** mutfork

**One line:** Mutation testing for Rust that forks a running test in the middle, with the whole VM and its database, for every mutant.

**Description:**

Mutation testing breaks your code on purpose and checks that your tests notice. The slow part is that every change needs its own build and its own run of the tests from the start. If the tests write to a real database, every change needs a clean one too.

mutfork puts all the changes in one build, switched off, and runs the tests once in a Virtax VM. When a test gets to a line where a change would matter, the test stands still there and the running VM is captured. The test goes on as it was. A fork of the VM wakes up on that exact spot with the change switched on. It still has the threads and the open database transactions the test had, because nothing was started again.

The settlement example forks with three PostgreSQL transactions open. PostgreSQL won't copy a database while someone is using it, so a copy can't get you there. The forks print their threads, their database sessions and when their transactions began. In 9 of the 11 forks it's exactly what the original prints. In the other two the change itself made PostgreSQL abort a transaction.

I also ran it on code that isn't mine. crates.io has a job queue that retries failed jobs, and its readme promises exponential backoff. mutfork changed one `*` to a `/`, so every failure halves the wait where it should double it, and all of the crate's tests still pass. The code itself is right, there's just no test that would tell you if it broke. 3 of the 11 changes got through like that.

There's also a simpler engine that forks before the build, one fork and one build for each change. It's how I check the other one, because both have to come to the same verdicts.

That simpler engine ran live on two real databases on 26 and 27 December, on Virtax 0.1.21 and one 8 vCPU server. That was the code from back then, which still ran the `vx` command. It uses the Rust SDK now.

| At `-j 4` | Redis ledger | PostgreSQL orders |
| - | -: | -: |
| What's in the database | 282,252 commands | 460,500 rows |
| Mutants | 15 | 26 |
| Boot, fill and build, once | 41.0 s | 63.3 s |
| Fork latency, p50 | 161.6 ms | 133.2 ms |
| Fork latency, p95 | 256.3 ms | 223.8 ms |
| All mutants, one at a time | 40.7 s | 138.2 s |
| All mutants, four at a time | 18.8 s | 60.2 s |
| Speedup over one at a time | 2.17× | 2.29× |
| Mutation score | 78.6% | 88.5% |
| Times a fork saw another fork's data | 0 | 0 |
| Things left on the cluster | 0 | 0 |

The PostgreSQL tests are the rough ones. Eight buyers race for the last three items, 25,858 old orders get deleted, and nothing cleans up after itself. One test checks that every row is still how it was filled and that it's still the same server, and it passed in every fork.

Redis at `-j 8` was slower than at `-j 4`, 22.8 s, because eight Rust builds don't fit on 8 vCPUs. PostgreSQL wasn't run at `-j 8`. Every setting ran once.

I compared both engines with plain database copies too, on the settlement example with 12 mutants. It's five runs of each, four mutants at a time. The times are for the mutants only. Getting ready took about a minute before that, 77 s for the copies and 55 s for the other two. It ran in nested VMs on a shared desktop, so only compare these times with each other. The slow start isn't a real one, it's a 30 s sleep put in front of the tests:

| Median of five runs | Tests as they are | With a 30 s sleep in front |
| - | -: | -: |
| Copying the database, no forks | 2.8 s | 92.9 s |
| Forking in the middle of a test | 18.2 s | 48.0 s |
| Forking before the build | 54.9 s | 140.7 s |

If your tests are quick and only use one PostgreSQL database, copying it is a lot faster than forking. Forking in the middle of a test wins when the tests take a while to get going, because they only do that once. It also works where a database copy can't, like with an open transaction or with Redis.

**What it uses in Virtax:** The Rust SDK. It captures the running VM as a point, and every fork is a machine started from a point on its own copy of the disk. The mid-test engine adds a guest service of its own. Virtax tells it through the `after-start-from-point` hook that it's in a fork now, and that's when it switches the mutant on. Tags are how it finds and removes everything it made.

**What is new:** Tools like cargo-mutants copy the source tree for each parallel job, and a database is outside that copy. mutfork forks the whole running machine. Building all mutants into one binary is an old idea, but forking a running test at the line where the mutant starts to matter isn't something a copy of files or of a database can do. All of its code was written during the hackathon.

**Repository:** https://github.com/vayungodara/mutfork

**Live showcase:** https://mutfork.vercel.app/ (plays back the five real runs, with a switch between PostgreSQL and Redis)

**Live HTML reports at `-j 4`:** https://mutfork.vercel.app/reports/pg-c4.html (PostgreSQL) and https://mutfork.vercel.app/reports/c4.html (Redis)

**Video:** https://mutfork.vercel.app/#demo (the file itself is https://mutfork.vercel.app/mutfork-demo.mp4)

## Demo video, 44 seconds

The clip is `docs/mutfork-demo.mp4`: 44 seconds, 1080p, narrated, with captions on the showcase page. It shows the Redis runs. The PostgreSQL ones came after it. Its terminal text comes from `benchmarks/live-run-2.log`, its numbers from the JSON files, and its pages are the real `c4.html` and `c8.html`. The waits before the first mutant are shortened, and the mutant phase plays at 2.5× speed. Both are labelled on screen.

The narration is in [`voiceover-script.txt`](voiceover-script.txt). [`voiceover-timing.md`](voiceover-timing.md) has the time of each sentence and what is on screen then.
