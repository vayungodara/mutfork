#!/bin/sh
# Installs and starts PostgreSQL, and gets the dependencies. mutfork runs this once, as
# root in the source VM, and every fork takes over the running server.
set -eu
export DEBIAN_FRONTEND=noninteractive
mkdir -p /etc/postgresql-common/createcluster.d
echo 'create_main_cluster = false' >/etc/postgresql-common/createcluster.d/mutfork.conf
apt-get update -qq
apt-get install -y -qq --no-install-recommends postgresql libpq-dev pkg-config

# Only the VM itself reaches it, and there is nothing in it but the tests' own data.
data=/var/lib/postgresql/mutfork
owner() { runuser -u postgres -- "$@"; }
for bin in /usr/lib/postgresql/*/bin; do PATH=$bin:$PATH; done
owner initdb -D "$data" -E UTF8 -A trust >/dev/null
owner pg_ctl -D "$data" -w -l "$data/server.log" -o '-c listen_addresses=127.0.0.1' start \
    </dev/null >/dev/null

cargo fetch --locked
