# Voiceover timing

Each sentence of [`voiceover-script.txt`](voiceover-script.txt), and the part of `mutfork-demo.mp4` it belongs to. The clip is 44.0 seconds long. The scene times were checked against its frames.

| Say it from | Scene | Sentence | On screen |
| -: | - | - | - |
| 0:00.3 | 0:00.0–0:04.5 | Mutation testing breaks your code to see if your tests notice. | The title, then the command being typed from 0:02.4 |
| 0:04.6 | 0:04.5–0:08.9 | Mutfork fills a real Redis in one VM, then captures it live. | The source VM's bar: boot, Redis, build |
| 0:09.0 | 0:08.9–0:16.9 | Every mutant gets its own live fork of that VM. | The first forks start, four rows at a time |
| 0:12.9 | 0:08.9–0:16.9 | Redis is already running in there, and it's already full. | Mutants finish and the four rows fill up |
| 0:17.2 | 0:16.9–0:21.5 | When a mutant is done, its VM is removed. | The printed summary, which ends in "left behind 0" |
| 0:21.8 | 0:21.5–0:25.0 | Three mutants got past the tests. | The top of `c4.html`: 78.6%, and 3 survived |
| 0:25.0 | 0:25.0–0:28.2 | One did because nothing tests a transfer of zero. | The first survivor, `amount <= 0` → `amount < 0` |
| 0:28.4 | 0:28.2–0:31.4 | The forks are the thin blue edges. | Fork latency, and where the time went at `-j 4` |
| 0:31.5 | 0:31.4–0:35.1 | The orange is compiling, and eight at once gets slow. | The same two charts in `c8.html` |
| 0:35.3 | 0:35.1–0:40.7 | Four at once was fastest here, 2.17 times as fast as one. | Three bars: 40.7 s, 18.8 s and 22.8 s |
| 0:40.8 | 0:40.7–0:44.0 | The check for another fork's data never failed. | 78.6%, 0 canary failures, 0 things left |

The script is 104 words. At 150 to 155 words a minute that is 40 to 42 seconds.
