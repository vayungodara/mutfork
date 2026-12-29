# Hackathon submission

## Entry

**Name:** mutfork

**One line:** Mutation testing for Rust that forks a running test in the middle, with the whole VM and its database, for every mutant.

**Description:**

Mutation testing breaks your code on purpose and checks that your tests notice. The slow part is that every change needs its own build and its own run of the tests from the start. If the tests write to a real database, every change needs a clean one too.

mutfork puts all the changes in one build, switched off, and runs the tests once in a Virtax VM. When a test gets to a line where a change would matter, the test stands still there and the running VM is captured. The test goes on as it was. A fork of the VM wakes up on that exact spot with the change switched on. It still has the threads and the open database transactions the test had, because nothing was started again.

The settlement example forks with three PostgreSQL transactions open. PostgreSQL won't copy a database while someone is using it, so a copy can't get you there. The forks print their threads, their database sessions and when their transactions began. In 9 of the 11 forks it's exactly what the original prints. In the other two the change itself made PostgreSQL abort a transaction. That was the same in all 27 runs on the server.

I also ran it on code that isn't mine. crates.io has a job queue that retries failed jobs, and its readme promises exponential backoff. mutfork changed one `*` to a `/`, so every failure halves the wait where it should double it, and all of the crate's tests still pass. The code itself is right, there's just no test that would tell you if it broke. 3 of the 11 changes got through like that.

There's also a simpler engine that forks before the build, one fork and one build for each change. It's how I check the other one, because both have to come to the same verdicts.

I ran all of it on one server in Frankfurt with 8 vCPUs, on Virtax 0.1.25. It was five runs of everything, 160 in total, with one, two, four and eight changes at a time. Every run came to the same verdicts and nothing was left on the cluster.

I also compared it with not forking at all, so just copying the PostgreSQL database for every change. These are the medians with four changes at a time. Getting ready isn't in there, that's up to about a minute once per run:

| All changes, wall clock | Settlement, 12 | PostgreSQL orders, 26 | Redis ledger, 15 |
| - | -: | -: | -: |
| Copying the database, no forks | 2.4 s | 22.1 s | can't |
| Forking in the middle of a test | 4.7 s | 34.8 s | 7.2 s |
| Forking before the build | 15.2 s | 61.1 s | 19.1 s |

So if your tests are quick and only use one PostgreSQL database, copying it is faster than forking. That changes when the tests take a while to get to the code you care about. I put a 30 s sleep in front of the settlement tests to see what happens:

| With a 30 s sleep in front | Settlement, 12 |
| - | -: |
| Forking in the middle of a test | 34.8 s |
| Copying the database, no forks | 92.0 s |
| Forking before the build | 104.2 s |

Forking in the middle of a test waits those 30 s once. The others wait them again for every change. The last row is from four runs, because Docker Hub didn't give out the image for the fifth one.

A fork takes about 0.4 s to run with four at a time, and the test stands still for about 0.1 s while the VM is captured.

The PostgreSQL tests in the orders example are rough on purpose. Eight buyers race for the last three items, 25,858 old orders get deleted, and nothing cleans up after itself. One test checks that every row is still how it was filled and that it's still the same server. It never failed in a fork.

**What it uses in Virtax:** The Rust SDK. It captures the running VM as a point, and every fork is a machine started from a point on its own copy of the disk. The mid-test engine adds a guest service of its own. Virtax tells it through the `after-start-from-point` hook that it's in a fork now, and that's when it switches the mutant on. Tags are how it finds and removes everything it made.

**What is new:** Tools like cargo-mutants copy the source tree for each parallel job, and a database is outside that copy. mutfork forks the whole running machine. Building all mutants into one binary is an old idea, but forking a running test at the line where the mutant starts to matter isn't something a copy of files or of a database can do. All of its code was written during the hackathon.

**Repository:** https://github.com/vayungodara/mutfork

**Live showcase:** https://mutfork.vercel.app/ (plays back nine real runs, three for each example)

**Live HTML reports at `-j 4`:** https://mutfork.vercel.app/reports/settlement-j4.html (settlement), https://mutfork.vercel.app/reports/orders-j4.html (PostgreSQL orders) and https://mutfork.vercel.app/reports/ledger-j4.html (Redis)

**Video:** https://mutfork.vercel.app/#demo (the file itself is https://mutfork.vercel.app/mutfork-demo.mp4)

## Demo video, 2 minutes 39 seconds

The clip is `docs/mutfork-demo.mp4`, in 1080p with sound and captions. It starts with the change in crates.io that no test notices. Then it shows the settlement example being forked in the middle of a test, with the times of a real run slowed down. The threads, database sessions and transaction times on screen are what that run printed.

The race between the three ways is from the Frankfurt runs too, just sped up. It says on screen by how much. The crates.io terminal is from a run on my own computer.

The voice is Kokoro, a text to speech model that ran on my computer. The music is "Cinematic 10" from kaino.dev (CC0) and the sound effects are from Pixabay.

The narration is in [`voiceover-script.txt`](voiceover-script.txt). [`voiceover-timing.md`](voiceover-timing.md) has the time of each sentence and what is on screen then.
