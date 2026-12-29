# postgres-settlement: engines compared

12 mutants on Virtax build 14b855de77d891b0. One server in Frankfurt with 8 vCPUs and 32 GiB, itself a VM.

## Wall clock

All mutants, from the first one started to the last one removed. The VM that
they come from is prepared before. Median of the runs, with the least and the most.
There is no comparison with runs that failed, that left a mutant untried, or whose
verdicts are not those of the reference below.

| Engine | -j | Runs | Wall clock | Least to most | Over `pg-template` | Over `legacy` |
|---|--:|--:|--:|--:|--:|--:|
| `pg-template` | 1 | 5 | 5.7 s | 5.1 s to 5.9 s | 1.00x | 4.99x |
| `legacy` | 1 | 5 | 28.6 s | 27.3 s to 29.1 s | 0.20x | 1.00x |
| `midtest` | 1 | 5 | 10.9 s | 10.4 s to 11.1 s | 0.53x | 2.64x |
| `pg-template` | 2 | 5 | 3.3 s | 2.8 s to 4.2 s | 1.00x | 5.70x |
| `legacy` | 2 | 5 | 18.5 s | 18.4 s to 19.4 s | 0.18x | 1.00x |
| `midtest` | 2 | 5 | 6.9 s | 6.5 s to 7.3 s | 0.47x | 2.69x |
| `pg-template` | 4 | 5 | 2.4 s | 2.2 s to 2.5 s | 1.00x | 6.26x |
| `legacy` | 4 | 5 | 15.2 s | 14.9 s to 15.5 s | 0.16x | 1.00x |
| `midtest` | 4 | 5 | 4.7 s | 4.6 s to 4.9 s | 0.52x | 3.26x |
| `pg-template` | 8 | 5 | 1.9 s | 1.7 s to 2.1 s | 1.00x | 8.20x |
| `legacy` | 8 | 5 | 15.7 s | 14.7 s to 16.8 s | 0.12x | 1.00x |
| `midtest` | 8 | 5 | 4.5 s | 4.2 s to 4.7 s | 0.42x | 3.47x |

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
| `pg-template` | 1 | 45 ms / 55 ms / 62 ms | – | 55 ms / 62 ms / 67 ms | – | 435 ms / 596 ms / 805 ms |
| `legacy` | 1 | 155 ms / 213 ms / 225 ms | – | 433 ms / 516 ms / 526 ms | – | 2.4 s / 2.5 s / 2.6 s |
| `midtest` | 1 | 259 ms / 316 ms / 329 ms | 280 ms / 334 ms / 340 ms | 442 ms / 483 ms / 516 ms | 69 ms / 118 ms / 128 ms | 939 ms / 1.0 s / 1.1 s |
| `pg-template` | 2 | 53 ms / 178 ms / 529 ms | – | 60 ms / 83 ms / 171 ms | – | 527 ms / 819 ms / 1.0 s |
| `legacy` | 2 | 160 ms / 210 ms / 219 ms | – | 482 ms / 526 ms / 567 ms | – | 3.0 s / 3.3 s / 3.5 s |
| `midtest` | 2 | 321 ms / 396 ms / 468 ms | 338 ms / 415 ms / 478 ms | 535 ms / 596 ms / 619 ms | 68 ms / 124 ms / 167 ms | 1.1 s / 1.2 s / 1.3 s |
| `pg-template` | 4 | 81 ms / 155 ms / 250 ms | – | 88 ms / 115 ms / 119 ms | – | 777 ms / 1.0 s / 1.1 s |
| `legacy` | 4 | 234 ms / 380 ms / 480 ms | – | 683 ms / 793 ms / 882 ms | – | 5.0 s / 5.4 s / 5.6 s |
| `midtest` | 4 | 399 ms / 490 ms / 526 ms | 425 ms / 506 ms / 540 ms | 731 ms / 862 ms / 954 ms | 98 ms / 139 ms / 181 ms | 1.3 s / 1.4 s / 1.5 s |
| `pg-template` | 8 | 160 ms / 286 ms / 319 ms | – | 148 ms / 216 ms / 235 ms | – | 1.2 s / 1.3 s / 1.4 s |
| `legacy` | 8 | 377 ms / 598 ms / 706 ms | – | 1.2 s / 1.6 s / 1.7 s | – | 9.9 s / 11.5 s / 11.7 s |
| `midtest` | 8 | 631 ms / 897 ms / 1.1 s | 656 ms / 935 ms / 1.1 s | 1.3 s / 2.1 s / 2.5 s | 127 ms / 212 ms / 463 ms | 1.8 s / 2.3 s / 2.4 s |

## Preparation

Once in every run and not part of the wall clock above: boot, setup, build and the
first point. `pg-template` builds once for each worker, in one VM for all of them.
The other two have a VM of this size for each mutant.

| Engine | -j | VM | Median | Least to most |
|---|--:|--:|--:|--:|
| `pg-template` | 1 | 2 processors, 2G | 50.6 s | 48.4 s to 60.8 s |
| `legacy` | 1 | 2 processors, 2G | 51.0 s | 49.5 s to 51.5 s |
| `midtest` | 1 | 2 processors, 2G | 50.9 s | 50.3 s to 51.9 s |
| `pg-template` | 2 | 4 processors, 4G | 51.6 s | 50.3 s to 58.5 s |
| `legacy` | 2 | 2 processors, 2G | 50.2 s | 49.7 s to 52.9 s |
| `midtest` | 2 | 2 processors, 2G | 50.9 s | 49.2 s to 53.5 s |
| `pg-template` | 4 | 8 processors, 8G | 54.8 s | 53.0 s to 58.6 s |
| `legacy` | 4 | 2 processors, 2G | 50.9 s | 50.4 s to 51.9 s |
| `midtest` | 4 | 2 processors, 2G | 50.0 s | 49.8 s to 52.6 s |
| `pg-template` | 8 | 8 processors, 16G | 60.1 s | 58.2 s to 62.2 s |
| `legacy` | 8 | 2 processors, 2G | 50.6 s | 49.6 s to 56.5 s |
| `midtest` | 8 | 2 processors, 2G | 51.4 s | 50.9 s to 85.4 s |

## Verdicts

Every run came to the same for each mutant: 11 killed, 1 survived.

Left on the cluster by all runs: 0.
