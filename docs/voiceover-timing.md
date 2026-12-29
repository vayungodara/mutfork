# Narration of the demo video

159.4 s, 1920 × 1080, 30 frames a second.

| From | To | On screen | Said |
| -: | -: | - | - |
| 0.6 s | 7.3 s | The line of crates.io, and how long a failed job waits | This line is from crates.io. It decides how long a failed job waits before it's tried again. |
| 7.6 s | 9.6 s | The line of crates.io, and how long a failed job waits | Every failure doubles the wait. |
| 10.1 s | 15.4 s | The line of crates.io, and how long a failed job waits | Now change one character. Every failure halves it, and all of its tests still pass. |
| 16.9 s | 23.5 s | Every change with a build of its own, then all in one | Finding that is called mutation testing. You break the code on purpose, and see if a test notices. |
| 23.8 s | 30.1 s | Every change with a build of its own, then all in one | The slow part is that every change needs its own build, and its own run of the tests from the start. |
| 31.0 s | 40.8 s | The run of the settlement example, from the times in its report | mutfork runs on Virtax, which can fork a running VM. So it puts all the changes in one build, switched off, and runs the tests once. |
| 41.5 s | 48.2 s | The run of the settlement example, from the times in its report | In this test, three threads pay sellers at the same time. Each one has a Postgres transaction open. |
| 48.8 s | 52.9 s | The run of the settlement example, from the times in its report | When they get to a line where a change matters, everything stands still. |
| 53.8 s | 59.7 s | The run of the settlement example, from the times in its report | Virtax captures the whole machine like that. The original goes on, and a fork of it starts. |
| 60.7 s | 68.3 s | The run of the settlement example, from the times in its report | The fork wakes up in the middle of the same line. The same three transactions are open, and one change is switched on. |
| 72.9 s | 77.4 s | The run of the settlement example, from the times in its report | Eleven forks, and in all eleven a test fails. That's what you want. |
| 77.9 s | 83.0 s | The run of the settlement example, from the times in its report | The twelfth change never made a difference in the whole run. That's a gap in the tests. |
| 84.3 s | 90.9 s | What is compiled, and how the agent answers | This is what the compiler gets. The operator asks a small agent in the VM which change it is. |
| 91.2 s | 101.6 s | What is compiled, and how the agent answers | The agent keeps it waiting until the capture's done. When Virtax starts the fork, it tells the agent in there that it's a copy, and that agent gives a different answer. |
| 102.7 s | 108.6 s | What the test printed before and after the fork | The fork also prints its threads, its database sessions, and when each transaction began. |
| 108.9 s | 113.2 s | What the test printed before and after the fork | They're the same as in the original, because nothing was started again. |
| 114.4 s | 119.8 s | PostgreSQL's answer to a copy | Copying the database can't do this. Postgres refuses while somebody's connected. |
| 120.9 s | 128.3 s | The three engines, from their reports | These are real times from a server in Frankfurt. When the tests are this quick, plain database copies are faster. |
| 129.3 s | 137.4 s | The three engines, from their reports | But say it takes thirty seconds to get to the code you care about. The copies wait for that every time. mutfork waits once. |
| 138.7 s | 144.3 s | The terminal of the run on crates.io | Then it got the job queue of crates.io. Eleven changes, and three survived. |
| 144.7 s | 152.5 s | The terminal of the run on crates.io | Its readme promises exponential backoff. The code does that, but no test checks it, so nothing would tell you if it broke. |
| 153.5 s | 156.8 s | Where it is | The code, every run and all the numbers are on GitHub. |
