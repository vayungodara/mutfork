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
#   QUICK=1     only the live tests, one `mutfork run` and one run of each engine at -j 4,
#               which leaves out the 175 runs that take hours
#   FRESH=1     there is no cluster yet: make it, and put its key on the host
#   BENCH="..." settings for every run but the live tests, such as "--memory 1G --timeout 60"
#   NOTE="..."  what the host is, for the tables
#
# What it changes: cluster.toml gets the release and the guest service, and the file
# as it was stays beside it as cluster.toml.before-mutfork. Virtax does not upgrade
# its only worker while machines are on it. Then nothing has changed on the cluster:
# stop them, or remove those you no longer need, and run this again. While it runs the
# host also has a registry on port 5017 and, if it has Docker, two firewall rules that
# let the machines reach the internet. Both are gone at the end, however it comes, and
# after a day at the latest. A second run is refused while one is on the host.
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
now=$(value version "$cluster")
# `latest`, which no version at all means too, could bring one that mutfork was not tried on.
case $now in
[0-9]*) ;;
*) fail "$cluster has to give the release that the cluster runs as a number, such as version = \"$release\"" ;;
esac
[ ! -e "$results" ] || fail "$results exists already: name another place for the results"
# Without its state, virtax-install would take a cluster that runs for a new one.
[ -n "${FRESH:-}" ] || [ -d "$home/.virtax-state" ] ||
    fail "there is no .virtax-state beside $cluster: run this where the cluster was installed from"
work=$(mktemp -d)
id=$(date +%s)-$$
# Until the tests run, which do it themselves at their end, even without this computer.
to_undo=
ended() {
    [ -z "$to_undo" ] || ssh "$host" 'sh mutfork-live/undo.sh' ||
        echo "$host is not as it was: run \`sh mutfork-live/undo.sh\` there" >&2
    rm -rf "$work"
}
trap ended EXIT
trap 'exit 130' INT TERM

say "Send the source to the host, build it there and offer the guest service's image"
# Only what is needed, and of a checkout only what git has: there may be more in it,
# such as keys and other cluster files, or links to them where a directory was.
source=$work/source.tar
paths="Cargo.toml Cargo.lock rust-toolchain.toml src guest tests examples scripts ops/live.sh ops/cluster.toml"
# $paths is many words.
if [ -e "$root/.git" ]; then
    # The work tree as a commit that no branch has, if it differs from the last one.
    changed=$(git -C "$root" stash create)
    git -C "$root" archive -o "$source" "${changed:-HEAD}" -- $paths ':(exclude,glob)**/.env*'
else
    tar -C "$root" --exclude=target --exclude='.env*' --exclude=.virtax-state -cf "$source" $paths
fi
echo "commit $(git -C "$root" describe --always --dirty --abbrev=12 2>/dev/null || echo unknown)," \
    "sources $(cksum <"$source" | cut -d " " -f 1), run $id"
# One run at a time has the host, until all it changed there is undone.
ssh "$host" 'mkdir -p mutfork-live && mkdir mutfork-live/lock' || fail "$host does not answer, or another run has it: \
see mutfork-live/run.log there. After one that was cut off, run \`sh mutfork-live/undo.sh\` there."
to_undo=1
# Does what each line of `undo` says. One that fails stays there, for another time.
ssh "$host" 'cat >mutfork-live/undo.sh' <<'HOST'
cd ~/mutfork-live || exit 1
# The tests do this themselves at their end.
if [ $# = 0 ] && [ -e started ] && read -r _ pid <started && grep -qs run.sh "/proc/$pid/cmdline"; then
    echo "the tests still run, as process $pid: all is undone when they end" >&2
    exit 1
fi
touch undo
while IFS= read -r line; do
    sh -c "$line" </dev/null >&2 || printf '%s\n' "$line"
done <undo >undo.left
mv undo.left undo
[ ! -s undo ] && rmdir lock
HOST
# -m: with the time they arrive, or cargo could take an older build there for theirs.
ssh "$host" 'rm -rf mutfork-live/src && mkdir mutfork-live/src && tar -x -m -C mutfork-live/src' <"$source"
ssh "$host" sh -s -- "$at" "$id" >"$work/service.toml" <<'HOST'
set -eu
exec 3>&1 >&2
at=$1 registry=mutfork-registry-$2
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
# Each line takes back one change, and is written before the change is made. It looks for
# it first: the exit codes in the middle say that it is not there, any other but 0 that
# nobody knows. All in one sudo, whose own failure would pass for such a code.
undoing() { echo "sudo -n sh -c '$1; case \$? in 0) $3 ;; $2) ;; *) exit 1 ;; esac'" >>undo; }
undoing "systemctl is-active --quiet $registry" "3|4" "systemctl stop $registry"
sudo systemd-run --quiet --collect --unit "$registry" --uid "$(id -u)" \
    "$PWD/crane" registry serve --address "$at:5017" --disk "$PWD/registry"
sleep 1
systemctl is-active --quiet "$registry" || { echo "no registry can run on $at:5017: is the port taken?"; exit 1; }

# Docker's firewall drops what the machines send to the internet, which they
# install packages from.
if sudo iptables -w -n -L DOCKER-USER >/dev/null 2>&1; then
    allow() {
        if sudo iptables -w -C DOCKER-USER "$@" 2>/dev/null; then return; fi
        undoing "iptables -w -C DOCKER-USER $* 2>/dev/null" 1 "iptables -w -D DOCKER-USER $*"
        sudo iptables -w -I DOCKER-USER "$@"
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

say "Test it on the host"
ssh "$host" 'cat >mutfork-live/run.sh' <<'HOST'
# Outlives the tests, even those that hang and are killed after a day.
cd ~/mutfork-live
trap 'sh undo.sh at-the-end' EXIT
# Not ignored, which the tests would take over.
trap : HUP INT TERM
mkdir results
echo "$1 $$" >started.new && mv started.new started
timeout -k 10m 24h sh tests.sh "$@"
HOST
ssh "$host" 'cat >mutfork-live/tests.sh' <<'HOST'
PATH=$HOME/.cargo/bin:$PATH
export CARGO_TARGET_DIR="$HOME/mutfork-live/target" VIRTAX_API="$2"
id=$1 quick=$3 bench=$4 note=$5 key=$HOME/.config/virtax/api-key out=$HOME/mutfork-live/results
cd ~/mutfork-live/src
# Only once the run that goes has removed what it made: a shell waits for it to end.
trap 'exit 1' INT TERM
status=0
VIRTAX_API_KEY=$(cat "$key") cargo test --release --locked --test live_virtax -- --ignored || status=1
# $bench is many words, here and below.
compare() {
    to=$1
    shift
    scripts/bench_compare.sh "$out/$to" --api-key-file "$key" --note "$note" $bench "$@" || status=1
}
# One run as anybody would make it, with what it prints and its page.
mkdir "$out/run"
"$CARGO_TARGET_DIR/release/mutfork" run examples/postgres-settlement --engine midtest -j 4 \
    $bench --api-key-file "$key" --json "$out/run/settlement.json" --html "$out/run/settlement.html" \
    >"$out/run/settlement.log" 2>&1 || status=1
cat "$out/run/settlement.log"
compare parity --at 4 --trials 1
if [ -z "$quick" ]; then
    compare bench
    # Where a fork pays: tests that take long to get to the mutants. The sleep stands in
    # for that, and is said to be one in the tables.
    note="$note Each run of the tests begins with 30 s of sleep." EXAMPLES=postgres-settlement
    export EXAMPLES
    compare slow-start --at 4 --test 'sleep 30 && cargo test --offline' --timeout 120
fi
echo "$id $status" >"$out/status"
HOST
quoted() { printf "'%s' " "$(printf %s "$1" | sed "s/'/'\\\\''/g")"; }
arguments="$(quoted "$id")$(quoted "$at")$(quoted "${QUICK:-}")$(quoted "${BENCH:-}")$(quoted "${NOTE:-}")"
pid=$(ssh "$host" "cd mutfork-live && rm -rf results started && {
        nohup sh run.sh $arguments >run.log 2>&1 </dev/null &
    } && for second in 1 2 3 4 5 6 7 8 9 10; do
        if { read -r started pid <started; } 2>/dev/null && [ \"\$started\" = $id ]; then
            echo \"\$pid\"
            exit 0
        fi
        sleep 1
    done; cat run.log >&2; exit 1") || fail "the tests did not start on the host"
to_undo=
echo "It goes on there if the connection breaks: ~/mutfork-live/run.log, and the reports in results/"
ssh "$host" "tail -n +1 -f --pid=$pid mutfork-live/run.log" ||
    fail "the connection to $host broke; the tests go on there"

ssh "$host" 'cd mutfork-live && cp run.log results/ && tar -c -C results .' >"$work/results.tar" ||
    fail "cannot fetch the reports: they are in mutfork-live/results on $host"
mkdir -p "$results"
tar -x -C "$results" -f "$work/results.tar"
say "The reports are in $results"
ssh "$host" '[ ! -s mutfork-live/undo ]' ||
    fail "$host is not as it was: run \`sh mutfork-live/undo.sh\` there"
[ "$(cat "$results/status" 2>/dev/null)" = "$id 0" ] ||
    fail "something failed or was not clean: see $results/run.log"
