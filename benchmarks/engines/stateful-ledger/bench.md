# stateful-ledger: engines compared

15 mutants on Virtax build 14b855de77d891b0. One server in Frankfurt with 8 vCPUs and 32 GiB, itself a VM.

## Wall clock

All mutants, from the first one started to the last one removed. The VM that
they come from is prepared before. Median of the runs, with the least and the most.
There is no comparison with runs that failed, that left a mutant untried, or whose
verdicts are not those of the reference below.

| Engine | -j | Runs | Wall clock | Least to most | Over `pg-template` | Over `legacy` |
|---|--:|--:|--:|--:|--:|--:|
| `legacy` | 1 | 5 | 38.5 s | 38.4 s to 39.5 s | – | 1.00x |
| `midtest` | 1 | 5 | 14.3 s | 14.1 s to 15.1 s | – | 2.69x |
| `legacy` | 2 | 5 | 23.4 s | 22.6 s to 24.0 s | – | 1.00x |
| `midtest` | 2 | 5 | 8.1 s | 8.0 s to 8.2 s | – | 2.88x |
| `legacy` | 4 | 5 | 19.1 s | 18.5 s to 19.4 s | – | 1.00x |
| `midtest` | 4 | 5 | 7.2 s | 7.0 s to 8.5 s | – | 2.64x |
| `legacy` | 8 | 5 | 22.6 s | 22.1 s to 23.1 s | – | 1.00x |
| `midtest` | 8 | 5 | 6.6 s | 6.5 s to 6.7 s | – | 3.42x |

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
| `legacy` | 1 | 142 ms / 177 ms / 196 ms | – | – | – | 2.3 s / 7.0 s / 7.3 s |
| `midtest` | 1 | 261 ms / 305 ms / 312 ms | 264 ms / 316 ms / 322 ms | – | 66 ms / 115 ms / 130 ms | 748 ms / 5.0 s / 5.1 s |
| `legacy` | 2 | 152 ms / 214 ms / 231 ms | – | – | – | 2.8 s / 7.4 s / 7.6 s |
| `midtest` | 2 | 272 ms / 325 ms / 334 ms | 285 ms / 341 ms / 354 ms | – | 77 ms / 110 ms / 125 ms | 830 ms / 5.0 s / 5.1 s |
| `legacy` | 4 | 167 ms / 321 ms / 346 ms | – | – | – | 4.5 s / 9.2 s / 9.4 s |
| `midtest` | 4 | 380 ms / 487 ms / 521 ms | 394 ms / 505 ms / 543 ms | – | 96 ms / 168 ms / 190 ms | 1.1 s / 5.0 s / 5.1 s |
| `legacy` | 8 | 350 ms / 688 ms / 1.1 s | – | – | – | 10.1 s / 11.8 s / 12.4 s |
| `midtest` | 8 | 480 ms / 668 ms / 775 ms | 521 ms / 697 ms / 810 ms | – | 117 ms / 199 ms / 251 ms | 1.6 s / 4.5 s / 4.8 s |

## Preparation

Once in every run and not part of the wall clock above: boot, setup, build and the
first point. `pg-template` builds once for each worker, in one VM for all of them.
The other two have a VM of this size for each mutant.

| Engine | -j | VM | Median | Least to most |
|---|--:|--:|--:|--:|
| `legacy` | 1 | 2 processors, 2G | 38.0 s | 34.5 s to 44.9 s |
| `midtest` | 1 | 2 processors, 2G | 36.8 s | 35.7 s to 37.3 s |
| `legacy` | 2 | 2 processors, 2G | 36.5 s | 35.7 s to 37.9 s |
| `midtest` | 2 | 2 processors, 2G | 36.9 s | 36.4 s to 38.3 s |
| `legacy` | 4 | 2 processors, 2G | 36.1 s | 35.5 s to 37.3 s |
| `midtest` | 4 | 2 processors, 2G | 36.8 s | 36.7 s to 37.1 s |
| `legacy` | 8 | 2 processors, 2G | 36.3 s | 34.5 s to 39.5 s |
| `midtest` | 8 | 2 processors, 2G | 36.3 s | 35.2 s to 36.9 s |

## Verdicts

Every run came to the same for each mutant: 10 killed, 1 timeout, 3 survived, 1 unviable.

Left on the cluster by all runs: 0.
