#!/bin/sh
# Gets crates.io as it was on 28 December 2026 from GitHub, and puts mutfork's two files
# beside its own. Nothing of crates.io is changed.
#
#   examples/crates-io/fetch.sh DIRECTORY
#   mutfork run DIRECTORY
set -eu
to=${1:?usage: examples/crates-io/fetch.sh DIRECTORY}
commit=18ce7c5c148b2719a4818378d3dc9ae680a829c0
here=$(cd "$(dirname "$0")" && pwd)

mkdir "$to"
# A download that fails would be in the way of the next one.
trap 'rm -rf "$to"' EXIT
trap 'exit 130' INT TERM
git -C "$to" init -q
git -C "$to" fetch -q --depth 1 https://github.com/rust-lang/crates.io "$commit"
git -C "$to" -c advice.detachedHead=false checkout -q "$commit"
cp "$here/mutfork.toml" "$here/mutfork-setup.sh" "$to/"
trap - EXIT
echo "crates.io at $commit is in $to"
