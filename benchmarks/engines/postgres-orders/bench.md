# postgres-orders: engines compared

26 mutants on Virtax build 14b855de77d891b0. One server in Frankfurt with 8 vCPUs and 32 GiB, itself a VM.

## Wall clock

All mutants, from the first one started to the last one removed. The VM that
they come from is prepared before. Median of the runs, with the least and the most.
There is no comparison with runs that failed, that left a mutant untried, or whose
verdicts are not those of the reference below.

| Engine | -j | Runs | Wall clock | Least to most | Over `pg-template` | Over `legacy` |
|---|--:|--:|--:|--:|--:|--:|
| `pg-template` | 1 | 5 | 44.5 s | 44.4 s to 46.6 s | 1.00x | 2.96x |
| `legacy` | 1 | 5 | 131.9 s | 128.0 s to 133.7 s | 0.34x | 1.00x |
| `midtest` | 1 | 5 | 84.4 s | 82.7 s to 86.1 s | 0.53x | 1.56x |
| `pg-template` | 2 | 5 | 27.2 s | 26.4 s to 31.7 s | 1.00x | 2.93x |
| `legacy` | 2 | 5 | 79.5 s | 77.9 s to 82.3 s | 0.34x | 1.00x |
| `midtest` | 2 | 5 | 50.3 s | 48.9 s to 53.5 s | 0.54x | 1.58x |
| `pg-template` | 4 | 5 | 22.1 s | 21.0 s to 22.5 s | 1.00x | 2.77x |
| `legacy` | 4 | 5 | 61.1 s | 60.1 s to 62.3 s | 0.36x | 1.00x |
| `midtest` | 4 | 5 | 34.8 s | 33.7 s to 36.6 s | 0.63x | 1.76x |
| `pg-template` | 8 | 5 | 26.5 s | 26.0 s to 26.9 s | 1.00x | 2.16x |
| `legacy` | 8 | 5 | 57.2 s | 56.2 s to 58.7 s | 0.46x | 1.00x |
| `midtest` | 8 | 5 | 31.0 s | 30.0 s to 31.6 s | 0.85x | 1.84x |

## Latency

Each is p50 / p95 / max over all mutants of all runs. *Fork* is from asking for a
fork until Virtax says it runs, and for `pg-template` how long
`CREATE DATABASE ... TEMPLATE` took. *Mutant on* is from the same moment until the
fork's tests go on as the mutant. *First query* is from asking for a fork, or a
copy, until `SELECT 1` came back from the database in it, in forks made for that
alone after the mutants. *Capture* is from asking for a point until it is there; the
tests stand still that long, and before it as long as no fork is free.

| Engine | -j | Fork or copy | Mutant on | First query | Capture | One mutant, all steps |
|---|--:|--:|--:|--:|--:|--:|
| `pg-template` | 1 | 168 ms / 201 ms / 243 ms | – | 173 ms / 213 ms / 235 ms | – | 1.8 s / 1.9 s / 2.1 s |
| `legacy` | 1 | 151 ms / 184 ms / 215 ms | – | 415 ms / 483 ms / 509 ms | – | 5.1 s / 5.4 s / 5.8 s |
| `midtest` | 1 | 277 ms / 345 ms / 373 ms | 289 ms / 361 ms / 386 ms | 466 ms / 550 ms / 609 ms | 73 ms / 152 ms / 202 ms | 3.6 s / 5.4 s / 6.0 s |
| `pg-template` | 2 | 289 ms / 369 ms / 459 ms | – | 303 ms / 366 ms / 380 ms | – | 2.1 s / 2.6 s / 2.9 s |
| `legacy` | 2 | 186 ms / 270 ms / 302 ms | – | 516 ms / 598 ms / 630 ms | – | 6.1 s / 6.5 s / 6.8 s |
| `midtest` | 2 | 332 ms / 392 ms / 480 ms | 343 ms / 407 ms / 495 ms | 569 ms / 632 ms / 674 ms | 78 ms / 114 ms / 217 ms | 4.1 s / 6.8 s / 7.2 s |
| `pg-template` | 4 | 546 ms / 1.4 s / 1.7 s | – | 525 ms / 614 ms / 628 ms | – | 2.7 s / 6.1 s / 6.3 s |
| `legacy` | 4 | 211 ms / 361 ms / 564 ms | – | 681 ms / 805 ms / 835 ms | – | 9.2 s / 9.6 s / 9.9 s |
| `midtest` | 4 | 463 ms / 611 ms / 656 ms | 485 ms / 640 ms / 696 ms | 805 ms / 948 ms / 1.1 s | 99 ms / 139 ms / 198 ms | 5.5 s / 8.3 s / 8.8 s |
| `pg-template` | 8 | 1.2 s / 5.7 s / 6.3 s | – | 1.2 s / 1.7 s / 1.7 s | – | 5.0 s / 15.0 s / 15.0 s |
| `legacy` | 8 | 384 ms / 657 ms / 852 ms | – | 1.1 s / 1.7 s / 1.7 s | – | 17.1 s / 18.3 s / 19.1 s |
| `midtest` | 8 | 777 ms / 1.1 s / 1.3 s | 823 ms / 1.2 s / 1.4 s | 1.4 s / 1.8 s / 2.0 s | 143 ms / 223 ms / 347 ms | 9.3 s / 13.0 s / 13.6 s |

## Preparation

Once in every run and not part of the wall clock above: boot, setup, build and the
first point. `pg-template` builds once for each worker, in one VM for all of them.
The other two have a VM of this size for each mutant.

| Engine | -j | VM | Median | Least to most |
|---|--:|--:|--:|--:|
| `pg-template` | 1 | 2 processors, 2G | 60.7 s | 58.9 s to 63.7 s |
| `legacy` | 1 | 2 processors, 2G | 61.1 s | 59.7 s to 62.3 s |
| `midtest` | 1 | 2 processors, 2G | 61.4 s | 59.9 s to 62.8 s |
| `pg-template` | 2 | 4 processors, 4G | 61.8 s | 60.9 s to 67.2 s |
| `legacy` | 2 | 2 processors, 2G | 61.7 s | 61.0 s to 62.0 s |
| `midtest` | 2 | 2 processors, 2G | 62.5 s | 59.3 s to 92.7 s |
| `pg-template` | 4 | 8 processors, 8G | 66.9 s | 65.7 s to 67.1 s |
| `legacy` | 4 | 2 processors, 2G | 60.7 s | 59.8 s to 64.7 s |
| `midtest` | 4 | 2 processors, 2G | 60.4 s | 59.9 s to 62.8 s |
| `pg-template` | 8 | 8 processors, 16G | 71.6 s | 70.7 s to 72.9 s |
| `legacy` | 8 | 2 processors, 2G | 62.0 s | 61.8 s to 63.1 s |
| `midtest` | 8 | 2 processors, 2G | 62.2 s | 59.8 s to 63.0 s |

## Verdicts

Every run came to the same for each mutant: 23 killed, 3 survived.

Left on the cluster by all runs: 0.
