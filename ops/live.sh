#!/bin/sh
# The whole live proof with one command: brings a one-server Virtax cluster to the
# release that mutfork is built for, installs the guest service, and runs the live
# tests, the engines' parity on all examples and the benchmark on it.
#
#   ops/live.sh path/to/cluster.toml [RESULTS]
#
# Run it on the computer that keeps this cluster.toml with its `.virtax-state`, and
# that reaches the host by the `ssh` line in it. The host needs rustup, a C linker,
# passwordless sudo and its API key in ~/.config/virtax/api-key. It is the host that
# builds and runs everything. RESULTS, ./live-results unless given, is made for the
# reports and must not exist yet: those of an earlier run would pass for this one's.
#
#   QUICK=1     only the live tests and one run of each engine at -j 4
#   FRESH=1     there is no cluster yet: make it, and put its key on the host
#   BENCH="..." options for every `mutfork bench`, such as "--memory 1G --timeout 60"
#   NOTE="..."  what the host is, for the tables
#
# What it changes: cluster.toml gets the release and the guest service, and the file
# as it was stays beside it as cluster.toml.before-mutfork. Virtax does not upgrade
# its only worker while machines are on it. Then nothing has changed on the cluster:
# stop them, or remove those you no longer need, and run this again. While it runs the
# host also has a registry on port 5017 and, if it has Docker, two firewall rules that
# let the machines reach the internet. Both are gone at the end, however it comes.
set -eu
cluster=${1:?usage: ops/live.sh path/to/cluster.toml [RESULTS]}
results=${2:-live-results}
root=$(cd "$(dirname "$0")/.." && pwd)
home=$(cd "$(dirname "$cluster")" && pwd)
cluster=$home/$(basename "$cluster")

say() { printf '\n== %s\n' "$*"; }
fail() {
    echo "$*" >&2
    exit 1
}
value() { sed -n "s/^$1 *= *\"\([^\"]*\)\".*/\1/p" "$2" | head -n 1; }

host=$(value ssh "$cluster")
at=$(value at "$cluster")
release=$(value version "$root/ops/cluster.toml")
[ -n "$host" ] && [ -n "$at" ] || fail "$cluster has no \`ssh\` or no \`at\` line"
[ ! -e "$results" ] || fail "$results exists already: name another place for the results"
# Without its state, virtax-install would take a cluster that runs for a new one.
[ -n "${FRESH:-}" ] || [ -d "$home/.virtax-state" ] ||
    fail "there is no .virtax-state beside $cluster: run this where the cluster was installed from"
work=$(mktemp -d)
# Until the tests run, which do it themselves at their end, even without this computer.
undo='if [ -e mutfork-live/undo.sh ]; then sh mutfork-live/undo.sh; rm mutfork-live/undo.sh; fi'
handed_over=
ended() {
    [ -n "$handed_over" ] || ssh "$host" "$undo" || echo "$host: run mutfork-live/undo.sh there" >&2
    rm -rf "$work"
}
trap ended EXIT
trap 'exit 130' INT TERM

say "Send the source to the host, build it there and offer the guest service's image"
# Only what is needed: a checkout may have more in it, such as other cluster files.
source=$work/source.tar
tar -C "$root" --exclude=target -cf "$source" Cargo.toml Cargo.lock rust-toolchain.toml \
    src guest tests examples scripts ops/live.sh ops/cluster.toml
echo "commit $(git -C "$root" describe --always --dirty --abbrev=12 2>/dev/null || echo unknown)," \
    "sources $(cksum <"$source" | cut -d " " -f 1)"
ssh "$host" "$undo; rm -rf mutfork-live/src && mkdir -p mutfork-live/src && tar -x -C mutfork-live/src" <"$source"
ssh "$host" sh -s -- "$at" >"$work/service.toml" <<'HOST'
set -eu
exec 3>&1 >&2
at=$1
cd ~/mutfork-live
PATH=$HOME/.cargo/bin:$PATH
command -v rustup >/dev/null || { echo "the host has no rustup: see https://rustup.rs"; exit 1; }

# The registry that the cluster takes the guest service from, on the host's own
# address and only until this is done.
machine=$(uname -m)
case $machine in
x86_64) file=Linux_x86_64 sum=0ab7a1d6932a213aed964ce97666c3077fe691c8606413674a8b3e0b9ec4cda0 ;;
aarch64) file=Linux_arm64 sum=898c0cff975f898a33e8c4580bdafb0e7c02c7faa33374e946762f97c4ab7110 ;;
*) echo "no crane is pinned for $machine"; exit 1 ;;
esac
if ! echo "$sum  crane.tar.gz" | sha256sum -c --quiet 2>/dev/null; then
    curl -fsSL -o crane.tar.gz \
        "https://github.com/google/go-containerregistry/releases/download/v0.22.1/go-containerregistry_$file.tar.gz"
    echo "$sum  crane.tar.gz" | sha256sum -c --quiet
fi
tar -xzf crane.tar.gz crane
mkdir -p registry
# Each line takes back one change, and is there before the change is.
undoing() { echo "$* || true" >>undo.sh; }
undoing sudo systemctl stop mutfork-registry
sudo systemd-run --quiet --collect --unit mutfork-registry --uid "$(id -u)" \
    "$PWD/crane" registry serve --address "$at:5017" --disk "$PWD/registry"

# Docker's firewall drops what the machines send to the internet, which they
# install packages from.
if sudo iptables -n -L DOCKER-USER >/dev/null 2>&1; then
    allow() {
        if sudo iptables -C DOCKER-USER "$@" 2>/dev/null; then return; fi
        undoing sudo iptables -D DOCKER-USER "$@"
        sudo iptables -I DOCKER-USER "$@"
    }
    allow -s 10.64.0.0/10 -j ACCEPT
    allow -d 10.64.0.0/10 -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
fi

cd src
export CARGO_TARGET_DIR="$HOME/mutfork-live/target"
rustup toolchain install
rustup target add "$machine-unknown-linux-musl"
cargo build --release --locked
cargo test --release --locked --test live_virtax --no-run
CRANE=$HOME/mutfork-live/crane guest/push "$at:5017/mutfork-guest" >&3
HOST
grep -q '^image = ' "$work/service.toml" || fail "the host did not say which image to install"

say "Bring the cluster to Virtax $release with the guest service"
[ -e "$cluster.before-mutfork" ] || cp -p "$cluster" "$cluster.before-mutfork"
now=$(value version "$cluster")
newest=$(printf '%s\n' "$now" "$release" | sort -V | tail -n 1)
awk -v newest="$newest" '
    function flush() {
        if (!(service && block ~ /\nname *= *"mutfork"/)) printf "%s", block
        block = ""
    }
    /^\[/ { flush(); service = /guest_services/; versions = /^\[release\]/ }
    versions && /^version *=/ { $0 = "version = \"" newest "\"" }
    { block = block $0 "\n" }
    END { flush() }
' "$cluster" >"$work/cluster.toml"
cat "$work/service.toml" >>"$work/cluster.toml"
cat "$work/cluster.toml" >"$cluster"
curl -fsSL https://storage.googleapis.com/virtax-releases/install-virtax-install.sh -o "$work/install.sh"
VIRTAX_VERSION=$newest VIRTAX_INSTALL_DIR=$work sh "$work/install.sh"
(cd "$home" && "$work/virtax-install" up "$cluster")

if ! ssh "$host" 'test -s ~/.config/virtax/api-key'; then
    [ -n "${FRESH:-}" ] || fail "the host has no API key in ~/.config/virtax/api-key"
    ssh "$host" 'umask 077 && mkdir -p ~/.config/virtax && cat >~/.config/virtax/api-key' \
        <"$home/.virtax-state/api-key"
fi

say "Test it on the host. This goes on there if the connection breaks: ~/mutfork-live/run.log"
ssh "$host" 'cat >mutfork-live/run.sh' <<'HOST'
trap 'sh ~/mutfork-live/undo.sh; rm -f ~/mutfork-live/undo.sh' EXIT
cd ~/mutfork-live/src
PATH=$HOME/.cargo/bin:$PATH
export CARGO_TARGET_DIR="$HOME/mutfork-live/target" VIRTAX_API="$1"
quick=$2 bench=$3 note=$4 key=$HOME/.config/virtax/api-key out=$HOME/mutfork-live/results
rm -rf "$out"
status=0
VIRTAX_API_KEY=$(cat "$key") cargo test --release --locked --test live_virtax -- --ignored || status=1
# $bench is many words.
compare() {
    to=$1
    shift
    scripts/bench_compare.sh "$out/$to" --api-key-file "$key" --note "$note" $bench "$@" || status=1
}
compare parity --at 4 --trials 1
[ -n "$quick" ] || compare bench
echo $status >"$out/status"
HOST
quoted() { printf "'%s' " "$(printf %s "$1" | sed "s/'/'\\\\''/g")"; }
arguments="$(quoted "$at")$(quoted "${QUICK:-}")$(quoted "${BENCH:-}")$(quoted "${NOTE:-}")"
handed_over=1
ssh "$host" "cd mutfork-live && { nohup sh run.sh $arguments >run.log 2>&1 </dev/null & tail -n +1 -f --pid=\$! run.log; }"

mkdir -p "$results"
ssh "$host" 'cp mutfork-live/run.log mutfork-live/results/ && tar -c -C mutfork-live/results .' | tar -x -C "$results"
say "The reports are in $results"
[ "$(cat "$results/status")" = 0 ] || fail "something failed or was not clean: see $results/run.log"
