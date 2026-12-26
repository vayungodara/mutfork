#!/bin/sh
# Prints the ledger's data as Redis commands, one a line. Amounts are in cents.
# tests/ledger.rs knows these numbers.
awk 'BEGIN {
    for (i = 1; i <= 20000; i++) {
        printf "HSET ledger:balances acct:%05d %d\n", i, 100000 + i
        if (i % 10 == 0) printf "HSET ledger:overdrafts acct:%05d 50000\n", i
    }
    # What was posted before today, and the ids of the transfers that did it.
    for (i = 1; i <= 200000; i++) printf "RPUSH ledger:journal acct:%05d=%d\n", i % 20000 + 1, i
    for (i = 1; i <= 50000; i++) printf "SET ledger:seen:old-%d 1\n", i
    # Transfers each account has made in minute 1000: from none to 4 of the 5 allowed.
    for (i = 1; i <= 10000; i++) printf "SET ledger:rate:acct:%05d:1000 %d\n", i, i % 5
    # Payouts that wait for the next batch, and the money set aside for them.
    for (i = 1; i <= 250; i++) printf "RPUSH ledger:payouts acct:%05d=%d\n", 15000 + i, 20000
    printf "HSET ledger:balances clearing %d\n", 250 * 20000
    printf "HSET ledger:balances fees 0\n"
}'
