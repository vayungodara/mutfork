#!/bin/sh
# Installs PostgreSQL if it is missing, starts a server of its own, applies the
# migrations and fills the database. mutfork runs this once, in the source VM;
# forks take over the running server with its memory.
set -eu
cd "$(dirname "$0")"

port=54320
# Only this script uses it, so other servers on this computer are left alone.
data=$PWD/target/mutfork-postgres

# Debian keeps the server's programs out of PATH. The newest version goes first.
find_server() {
    for bin in /usr/lib/postgresql/*/bin; do PATH=$bin:$PATH; done
    command -v initdb >/dev/null
}
if ! find_server; then
    export DEBIAN_FRONTEND=noninteractive
    # The package would make a server of its own too, which nothing here uses.
    no_cluster=/etc/postgresql-common/createcluster.d/mutfork.conf
    mkdir -p "$(dirname "$no_cluster")"
    trap 'rm -f "$no_cluster"' EXIT
    echo 'create_main_cluster = false' >"$no_cluster"
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends postgresql
    find_server
fi

# PostgreSQL does not run as root, which everything in the VM does.
if [ "$(id -u)" = 0 ]; then
    owner() { runuser -u postgres -- "$@"; }
else
    owner() { "$@"; }
fi
sql() { owner psql -X -q -v ON_ERROR_STOP=1 -h /tmp -p "$port" "$@"; }

# From an earlier run by hand. Never delete the files of a server that runs.
if [ -f "$data/postmaster.pid" ]; then
    status=0
    owner pg_ctl -D "$data" status >/dev/null 2>&1 || status=$?
    case $status in
    0) owner pg_ctl -D "$data" -m fast -w stop >/dev/null ;;
    3) ;; # It did not stop cleanly, but it is gone.
    *)
        echo "cannot tell whether a server still uses $data" >&2
        exit 1
        ;;
    esac
fi
rm -rf "$data"
mkdir -p "$data"
[ "$(id -u)" != 0 ] || chown postgres "$data"
owner initdb -D "$data" -E UTF8 --locale=C -A peer >/dev/null
# The service's role needs no password, and only that role gets in without one.
# So any user of this computer can reach the data, which is all made up.
printf '%s\n' 'local all all peer' 'host all shop 127.0.0.1/32 trust' >"$data/pg_hba.conf"

# pg_ctl gives the server a session of its own and its output to the log, so it
# lives on when the command that ran this script ends.
owner pg_ctl -D "$data" -w -l "$data/server.log" \
    -o "-p $port -k /tmp -c listen_addresses=127.0.0.1" start </dev/null >/dev/null || {
    echo "PostgreSQL did not start:" >&2
    cat "$data/server.log" >&2
    exit 1
}

# CREATEDB is for mutfork's own tests/postgres_orders.rs, which copies the database.
sql -d postgres -c 'CREATE ROLE shop LOGIN CREATEDB' -c 'CREATE DATABASE orders OWNER shop'
as_shop() { sql -d orders -1 -c 'SET ROLE shop' "$@"; }
as_shop -c 'CREATE TABLE schema_migrations (version text PRIMARY KEY)'
for file in migrations/*.sql; do
    version=$(basename "$file" .sql)
    as_shop -f - -c "INSERT INTO schema_migrations VALUES ('$version')" <"$file"
done
as_shop -f - <seed.sql
as_shop -f - <canary.sql
# So that no fork starts with housekeeping left over from all this.
sql -d orders -c 'VACUUM ANALYZE' -c 'CHECKPOINT'
