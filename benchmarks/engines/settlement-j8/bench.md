# postgres-settlement: engines compared

12 mutants on Virtax build 14b855de77d891b0. VMs nested three deep on a shared desktop. pg-template at -j 8 once more: in the full benchmark two of its five runs found no room for their 4 GiB VM.

## Wall clock

All mutants, from the first one started to the last one removed. The VM that
they come from is prepared before. Median of the runs, with the least and the most.
There is no comparison with runs that failed, that left a mutant untried, or whose
verdicts are not those of the reference below.

| Engine | -j | Runs | Wall clock | Least to most | Over `pg-template` | Over `legacy` |
|---|--:|--:|--:|--:|--:|--:|
| `pg-template` | 8 | 5 | 1.8 s | 1.7 s to 1.8 s | 1.00x | – |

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
| `pg-template` | 8 | 137 ms / 333 ms / 363 ms | – | 136 ms / 236 ms / 253 ms | – | 1.1 s / 1.3 s / 1.3 s |

## Preparation

Once in every run and not part of the wall clock above: boot, setup, build and the
first point. `pg-template` builds once for each worker, in one VM for all of them.
The other two have a VM of this size for each mutant.

| Engine | -j | VM | Median | Least to most |
|---|--:|--:|--:|--:|
| `pg-template` | 8 | 6 processors, 4096M | 83.8 s | 82.9 s to 88.6 s |

## Verdicts

Every run came to the same for each mutant: 11 killed, 1 survived.

Left on the cluster by all runs: 0.
