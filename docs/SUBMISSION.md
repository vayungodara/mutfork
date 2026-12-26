# Hackathon submission

## Entry

**Name:** mutfork

**One line:** Mutation testing for Rust where every mutant runs in its own live fork of one Virtax VM, with the database already running and full.

**Description:**

Mutation testing breaks your code on purpose and checks that your tests notice. If the tests write to a real database, you have to reset that database for every single change, and you can't run changes side by side because they'd see each other's data.

mutfork sets everything up once. It boots one Virtax VM, starts Redis in it, loads 282,252 commands, builds the project and captures the VM while it's running. Then every mutant gets its own fork from that point. Redis is the same process, still running and still full, so there's nothing to reset. When a mutant is done its VM and disk are removed.

The live runs were on Virtax 0.1.21, on one 8 vCPU server, with 15 mutants. At `-j 4` a fork took 161.6 ms at p50, and the mutant phase took 18.8 s against 40.7 s one at a time, which is 2.17×. At `-j 8` it was slower, 22.8 s, because eight Rust builds don't fit on 8 vCPUs. The score was 78.6% every time, the test that looks for another run's data never failed, and mutfork left nothing on the cluster.

**What it uses in Virtax:** `vx machine capture` for the live point, `vx disk copy` and `vx machine create --point` for each fork, `vx machine exec` and `vx machine fs write` to test the mutant, and tags to find and remove everything it made.

**What is new:** Tools like cargo-mutants copy the source tree for each parallel job, and a database is outside that copy. mutfork forks the whole running machine. All of its code was written during the hackathon.

**Repository:** https://github.com/vayungodara/mutfork

**Live showcase and reports:** https://vayungodara.github.io/mutfork/

**Live `-j 4` HTML report:** https://vayungodara.github.io/mutfork/reports/c4.html

**Video:** https://vayungodara.github.io/mutfork/ (the narrated demo is at the top of the page, and the file itself is https://vayungodara.github.io/mutfork/mutfork-demo.mp4)

## Demo video, 44 seconds

The clip is `docs/mutfork-demo.mp4`: 44 seconds, 1080p, narrated. Its terminal text comes from `benchmarks/live-run-2.log`, its numbers from the JSON files, and its pages are the real `c4.html` and `c8.html`. The waits before the first mutant are shortened, and the mutant phase plays at 2.5× speed. Both are labelled on screen.

The narration is in [`voiceover-script.txt`](voiceover-script.txt). [`voiceover-timing.md`](voiceover-timing.md) has the time of each sentence and what is on screen then.
