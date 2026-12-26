#!/bin/sh
# Installs Redis if it is missing, starts it and fills it. mutfork runs this once,
# in the source VM; forks take over the running process with its memory.
set -eu

redis() { redis-cli -h 127.0.0.1 -p 6379 "$@"; }

if ! command -v redis-server >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends redis-server
fi

if ! redis ping >/dev/null 2>&1; then
    # In the background, in a session of its own and with no hold on this
    # script's streams: it lives on when the command that ran the script ends,
    # and that command does not wait for it.
    redis-server --daemonize yes --bind 127.0.0.1 --port 6379 --dir /tmp \
        --save '' --appendonly no --logfile /tmp/ledger-redis.log \
        </dev/null >/dev/null 2>&1
fi
tries=0
until redis ping 2>/dev/null | grep -q PONG; do
    tries=$((tries + 1))
    if [ "$tries" -ge 100 ]; then
        echo "Redis did not start:" >&2
        cat /tmp/ledger-redis.log >&2
        exit 1
    fi
    sleep 0.1
done

# On a developer's own computer, somebody else's data may be here.
if [ "$(redis dbsize)" != 0 ] && [ "$(redis exists ledger:process)" = 0 ]; then
    echo "the Redis on port 6379 holds other data, which this would delete" >&2
    exit 1
fi
redis flushall >/dev/null
sh "$(dirname "$0")/seed.sh" | redis --pipe
# The process that was filled. A restarted Redis has another run_id.
redis set ledger:process "$(redis info server | sed -n 's/^run_id:\([0-9a-f]*\).*/\1/p')"
