# postgres-settlement: engines compared

12 mutants on Virtax build 14b855de77d891b0. One server in Frankfurt with 8 vCPUs and 32 GiB, itself a VM. Each run of the tests begins with 30 s of sleep.

## Wall clock

All mutants, from the first one started to the last one removed. The VM that
they come from is prepared before. Median of the runs, with the least and the most.
There is no comparison with runs that failed, that left a mutant untried, or whose
verdicts are not those of the reference below.

| Engine | -j | Runs | Wall clock | Least to most | Over `pg-template` | Over `legacy` |
|---|--:|--:|--:|--:|--:|--:|
| `pg-template` | 4 | 5 | 92.0 s | 91.8 s to 92.3 s | 1.00x | – |
| `legacy` | 4 | 4 of 5 | 104.2 s | 103.7 s to 105.1 s | – | – |
| `midtest` | 4 | 5 | 34.8 s | 34.7 s to 35.2 s | 2.64x | – |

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
| `pg-template` | 4 | 71 ms / 134 ms / 185 ms | – | 92 ms / 112 ms / 114 ms | – | 30.7 s / 30.8 s / 30.9 s |
| `legacy` | 4 | 211 ms / 396 ms / 434 ms | – | 705 ms / 888 ms / 918 ms | – | 34.5 s / 35.3 s / 35.5 s |
| `midtest` | 4 | 472 ms / 592 ms / 644 ms | 504 ms / 633 ms / 662 ms | 806 ms / 953 ms / 979 ms | 101 ms / 182 ms / 253 ms | 1.4 s / 1.7 s / 1.7 s |

## Preparation

Once in every run and not part of the wall clock above: boot, setup, build and the
first point. `pg-template` builds once for each worker, in one VM for all of them.
The other two have a VM of this size for each mutant.

| Engine | -j | VM | Median | Least to most |
|---|--:|--:|--:|--:|
| `pg-template` | 4 | 8 processors, 8G | 55.9 s | 54.0 s to 58.5 s |
| `legacy` | 4 | 2 processors, 2G | 51.7 s | 50.6 s to 53.0 s |
| `midtest` | 4 | 2 processors, 2G | 51.2 s | 50.1 s to 359.3 s |

## Verdicts

Every run that ended came to the same for each mutant: 11 killed, 1 survived.

Left on the cluster by all runs: 0.

Runs that failed:

- legacy -j 4, run 4: make disk mutfork-f6f539897110346bt11-boot from docker.io/library/rust:1-slim: no answer within 900 s
