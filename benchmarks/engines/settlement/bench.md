# postgres-settlement: engines compared

12 mutants on Virtax build 14b855de77d891b0. VMs nested three deep on a shared desktop: compare the engines with each other, not these times with another host's.

## Wall clock

All mutants, from the first one started to the last one removed. The VM that
they come from is prepared before. Median of the runs, with the least and the most.
There is no comparison with runs that failed, that left a mutant untried, or whose
verdicts are not those of the reference below.

| Engine | -j | Runs | Wall clock | Least to most | Over `pg-template` | Over `legacy` |
|---|--:|--:|--:|--:|--:|--:|
| `pg-template` | 1 | 5 | 7.7 s | 4.3 s to 8.5 s | 1.00x | 10.92x |
| `legacy` | 1 | 5 | 84.3 s | 76.4 s to 90.6 s | 0.09x | 1.00x |
| `midtest` | 1 | 5 | 26.9 s | 25.9 s to 31.6 s | 0.29x | 3.14x |
| `pg-template` | 2 | 5 | 2.7 s | 2.6 s to 3.0 s | 1.00x | 21.59x |
| `legacy` | 2 | 5 | 58.6 s | 55.7 s to 61.1 s | 0.05x | 1.00x |
| `midtest` | 2 | 5 | 22.3 s | 18.9 s to 23.2 s | 0.12x | 2.62x |
| `pg-template` | 4 | 5 | 2.8 s | 2.4 s to 3.5 s | 1.00x | 19.56x |
| `legacy` | 4 | 5 | 54.9 s | 51.0 s to 57.3 s | 0.05x | 1.00x |
| `midtest` | 4 | 5 | 18.2 s | 18.0 s to 20.6 s | 0.15x | 3.01x |
| `pg-template` | 8 | 3 of 5 | 2.7 s | 2.0 s to 2.8 s | – | – |
| `legacy` | 8 | 5 | 52.5 s | 49.7 s to 57.1 s | – | 1.00x |
| `midtest` | 8 | 5 | 18.4 s | 18.4 s to 21.1 s | – | 2.85x |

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
| `pg-template` | 1 | 51 ms / 65 ms / 71 ms | – | 43 ms / 56 ms / 59 ms | – | 601 ms / 896 ms / 963 ms |
| `legacy` | 1 | 66 ms / 95 ms / 111 ms | – | 1.2 s / 1.7 s / 1.9 s | – | 6.9 s / 8.0 s / 8.9 s |
| `midtest` | 1 | 538 ms / 781 ms / 894 ms | 585 ms / 818 ms / 945 ms | 1.8 s / 2.0 s / 2.2 s | 107 ms / 631 ms / 856 ms | 2.2 s / 3.0 s / 3.4 s |
| `pg-template` | 2 | 47 ms / 69 ms / 179 ms | – | 63 ms / 134 ms / 146 ms | – | 443 ms / 576 ms / 676 ms |
| `legacy` | 2 | 87 ms / 160 ms / 176 ms | – | 2.3 s / 2.7 s / 3.1 s | – | 9.6 s / 10.8 s / 11.5 s |
| `midtest` | 2 | 881 ms / 1.2 s / 1.4 s | 950 ms / 1.3 s / 1.5 s | 2.1 s / 2.8 s / 3.1 s | 183 ms / 844 ms / 1.1 s | 3.4 s / 4.3 s / 4.8 s |
| `pg-template` | 4 | 87 ms / 176 ms / 423 ms | – | 98 ms / 151 ms / 167 ms | – | 838 ms / 2.0 s / 2.1 s |
| `legacy` | 4 | 149 ms / 258 ms / 344 ms | – | 4.0 s / 5.4 s / 5.9 s | – | 17.9 s / 20.3 s / 21.2 s |
| `midtest` | 4 | 1.4 s / 2.2 s / 2.3 s | 1.6 s / 2.4 s / 2.4 s | 4.4 s / 5.1 s / 5.5 s | 239 ms / 751 ms / 1.6 s | 5.0 s / 6.8 s / 7.6 s |
| `pg-template` | 8 | 279 ms / 455 ms / 563 ms | – | 166 ms / 274 ms / 278 ms | – | 1.4 s / 2.1 s / 2.1 s |
| `legacy` | 8 | 324 ms / 749 ms / 886 ms | – | 8.9 s / 10.8 s / 11.7 s | – | 33.4 s / 39.5 s / 40.8 s |
| `midtest` | 8 | 2.6 s / 3.6 s / 4.2 s | 2.7 s / 3.9 s / 4.3 s | 9.1 s / 10.6 s / 10.9 s | 390 ms / 1.2 s / 1.7 s | 8.6 s / 10.2 s / 11.1 s |

## Preparation

Once in every run and not part of the wall clock above: boot, setup, build and the
first point. `pg-template` builds once for each worker, in one VM for all of them.
The other two have a VM of this size for each mutant.

| Engine | -j | VM | Median | Least to most |
|---|--:|--:|--:|--:|
| `pg-template` | 1 | 2 processors, 512M | 56.4 s | 51.6 s to 60.0 s |
| `legacy` | 1 | 2 processors, 512M | 58.7 s | 56.6 s to 60.7 s |
| `midtest` | 1 | 2 processors, 512M | 58.4 s | 57.9 s to 64.4 s |
| `pg-template` | 2 | 4 processors, 1024M | 66.7 s | 64.4 s to 68.6 s |
| `legacy` | 2 | 2 processors, 512M | 52.7 s | 52.1 s to 57.3 s |
| `midtest` | 2 | 2 processors, 512M | 57.5 s | 54.0 s to 67.2 s |
| `pg-template` | 4 | 6 processors, 2048M | 77.3 s | 74.9 s to 86.1 s |
| `legacy` | 4 | 2 processors, 512M | 55.2 s | 51.7 s to 56.0 s |
| `midtest` | 4 | 2 processors, 512M | 55.0 s | 52.6 s to 59.1 s |
| `pg-template` | 8 | 6 processors, 4096M | 89.3 s | 83.5 s to 90.8 s |
| `legacy` | 8 | 2 processors, 512M | 55.1 s | 53.0 s to 62.0 s |
| `midtest` | 8 | 2 processors, 512M | 54.0 s | 51.4 s to 63.3 s |

## Verdicts

Every run that ended came to the same for each mutant: 11 killed, 1 survived.

Left on the cluster by all runs: 0.

Runs that failed:

- pg-template -j 8, run 2: start machine mutfork-1a8e0b25a57e1a5bt24-source: exhausted: no worker has room for the machine (why every worker lacks free memory: worker-0 has 4.0 GiB free of 8.7 GiB and the machine needs 4.0 GiB)
- pg-template -j 8, run 3: start machine mutfork-1a8e0b25a57e1a5bt35-source: exhausted: no worker has room for the machine (why every worker lacks free memory: worker-0 has 3.8 GiB free of 8.7 GiB and the machine needs 4.0 GiB)
