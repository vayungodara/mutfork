# mutfork's guest service

`mutfork run --engine midtest` needs this small agent in every VM. Virtax calls
such a program a guest service: the cluster's operator installs it once, and a
machine that asks for it by name gets it beside whatever its image runs. The
default engine, `legacy`, needs nothing on the cluster.

## What it does

```
 trunk VM                                    forked VM
 ────────────────────────────                ────────────────────────────
 a test reaches mutant 7 and
 asks: /run/mutfork/hook
 the agent lets it stand still
 mutfork: Next → "reached 7"
 mutfork captures the VM ──────────────────▶ the same test stands still here
 mutfork: Proceed 7                          Virtax: Configure (a new machine id)
 the test goes on, unmutated                 Virtax: after-start-from-point
                                             the agent answers "you are 7"
                                             the test goes on as mutant 7
```

Nothing is started again in the fork. The test process, its threads, its open
connections and the transactions behind them are those of the trunk at the
instant of the capture.

- The mutant is switched on inside the answer to `after-start-from-point`, which
  Virtax waits for before it says that the fork runs.
- Virtax starts a fork even when that answer is missing after 10 seconds. So
  mutfork asks `Status` and takes no verdict from a fork that does not say that
  it is one, which machine it is, and that the right mutant is on.
- A mutant that is on stays on until the machine is gone, for every process that
  asks. A mutant that the trunk has gone past cannot be switched on any more.
- If the agent does not answer a test, the test leaves a mark and aborts. It never
  guesses, and mutfork takes no verdict from a machine with that mark.
- The agent counts how long the tests have run, but not while they stand still. So
  a mutant has as much time as in a whole run, whenever its fork was made.

The agent listens on a Unix socket that any process in the VM can use. That is no
boundary: everything in the VM is the project under test already.

## Install it

You need [crane](https://github.com/google/go-containerregistry), and a registry
that every worker of the cluster can pull from without a login.

```sh
guest/push registry.example.com/mutfork-guest >>cluster.toml
./virtax-install up cluster.toml
```

The first line builds one static program, pushes it as an image that holds
nothing else, and prints the `[[cluster.guest_services]]` entry. Run the second on
the computer that keeps the cluster's `.virtax-state`. Machines that run already
are left alone.

The image is named by a digest of the program. After a change to the agent, push
again and replace the entry.

## Work on it

`cargo test -p mutfork-guest` runs the agent on its real sockets, with the tests
playing Virtax's init, mutfork and the tests under mutation. No VM is needed.
[`tests/live_virtax.rs`](../tests/live_virtax.rs) checks the same against a cluster.

`proto/virtax/init/guest.proto` is the part of Virtax's own protocol that a guest
service answers. It is Virtax's, under the Apache License 2.0.
