#!/bin/sh
# Compares the engines on each example with a database: `mutfork bench`, three times.
#
#   scripts/bench_compare.sh OUT [OPTIONS of mutfork bench]
#
#   scripts/bench_compare.sh reports/bench --api-key-file ~/.config/virtax/api-key
#   scripts/bench_compare.sh reports/quick --at 4 --trials 1
#
# Unless told otherwise it makes 5 runs of every engine at -j 1, 2, 4 and 8, 160 in
# all. Each boots and prepares a VM of its own, so that takes hours. EXAMPLES chooses
# examples by name. OUT/EXAMPLE gets bench.json, bench.md and each run's report. Ends
# with 1 when a run failed, came to another verdict or left something on the cluster.
set -eu
out=${1:?usage: scripts/bench_compare.sh OUT [OPTIONS of mutfork bench]}
shift
root=$(cd "$(dirname "$0")/.." && pwd)
mutfork=${CARGO_TARGET_DIR:-$root/target}/release/mutfork
cargo build --quiet --release --locked --manifest-path "$root/Cargo.toml"

# Not before the benchmark that goes has removed what it made.
trap 'exit 1' INT TERM
unclean=
for example in ${EXAMPLES:-postgres-settlement postgres-orders stateful-ledger}; do
    "$mutfork" bench "$root/examples/$example" --out "$out/$example" "$@" ||
        unclean="$unclean $example"
done
[ -z "$unclean" ] || {
    echo "not clean, see bench.md:$unclean" >&2
    exit 1
}
