# postgres-settlement: engines compared

12 mutants on Virtax build 14b855de77d891b0. VMs nested three deep on a shared desktop: compare the engines with each other, not these times with another host's. Each run of the tests begins with 30 s of sleep.

## Wall clock

All mutants, from the first one started to the last one removed. The VM that
they come from is prepared before. Median of the runs, with the least and the most.
There is no comparison with runs that failed, that left a mutant untried, or whose
verdicts are not those of the reference below.

| Engine | -j | Runs | Wall clock | Least to most | Over `pg-template` | Over `legacy` |
|---|--:|--:|--:|--:|--:|--:|
| `pg-template` | 4 | 5 | 92.9 s | 92.3 s to 93.3 s | 1.00x | 1.51x |
| `legacy` | 4 | 5 | 140.7 s | 137.0 s to 142.9 s | 0.66x | 1.00x |
| `midtest` | 4 | 5 | 48.0 s | 47.1 s to 48.8 s | 1.93x | 2.93x |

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
| `pg-template` | 4 | 90 ms / 252 ms / 330 ms | – | 95 ms / 133 ms / 139 ms | – | 30.7 s / 32.0 s / 32.0 s |
| `legacy` | 4 | 161 ms / 292 ms / 369 ms | – | 3.4 s / 4.9 s / 5.1 s | – | 46.3 s / 48.4 s / 49.1 s |
| `midtest` | 4 | 1.5 s / 2.1 s / 2.3 s | 1.6 s / 2.2 s / 2.5 s | 4.1 s / 4.6 s / 5.1 s | 276 ms / 709 ms / 1.1 s | 5.0 s / 6.2 s / 6.9 s |

## Preparation

Once in every run and not part of the wall clock above: boot, setup, build and the
first point. `pg-template` builds once for each worker, in one VM for all of them.
The other two have a VM of this size for each mutant.

| Engine | -j | VM | Median | Least to most |
|---|--:|--:|--:|--:|
| `pg-template` | 4 | 6 processors, 2048M | 73.2 s | 71.7 s to 78.3 s |
| `legacy` | 4 | 2 processors, 512M | 53.8 s | 50.8 s to 56.4 s |
| `midtest` | 4 | 2 processors, 512M | 54.2 s | 50.0 s to 55.4 s |

## Verdicts

Every run came to the same for each mutant: 11 killed, 1 survived.

Left on the cluster by all runs: 0.
