//! Tests that change a real Redis and never clean up after themselves.
//!
//! Under mutfork every run of them has a VM of its own, forked from one whose
//! Redis was filled once. By hand, fill it again before each run:
//! `sh setup.sh && cargo test`.

use std::env;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use stateful_ledger::resp::{Redis, Reply};
use stateful_ledger::{Ledger, Transfer, fee};

// What seed.sh makes.
const ACCOUNTS: i64 = 20_000;
const JOURNAL: i64 = 200_000;
const PAYOUTS: i64 = 250;
const PAYOUT: i64 = 20_000;
/// Every id, every minute's count, the two hashes, the two lists and the process.
const KEYS: i64 = 50_000 + 10_000 + 5;

/// The state as it was before this process changed any of it.
struct Fresh {
    runs: i64,
    keys: i64,
    journal: i64,
    payouts: i64,
    money: i64,
    fees: i64,
    filled: Reply,
    process: String,
}

static FRESH: LazyLock<Fresh> = LazyLock::new(|| {
    let mut redis = connect();
    let mut int = |words: &[&str]| redis.int(words).expect("Redis answers");
    Fresh {
        keys: int(&["DBSIZE"]),
        // The mark a run leaves. Any later run in the same Redis finds it.
        runs: int(&["INCR", "ledger:runs"]),
        journal: int(&["LLEN", "ledger:journal"]),
        payouts: int(&["LLEN", "ledger:payouts"]),
        fees: int(&["HGET", "ledger:balances", "fees"]),
        money: money(&mut redis),
        filled: redis
            .call(&["GET", "ledger:process"])
            .expect("Redis answers"),
        process: process(&mut redis),
    }
});

fn connect() -> Redis {
    let address = env::var("LEDGER_REDIS").unwrap_or("127.0.0.1:6379".to_owned());
    Redis::connect(&address).expect("Redis runs: see setup.sh")
}

/// All the money there is, wherever it is.
fn money(redis: &mut Redis) -> i64 {
    let balances = redis.call(&["HVALS", "ledger:balances"]);
    let Reply::List(balances) = balances.expect("Redis answers") else {
        panic!("the balances are a hash");
    };
    let cents = |reply| match reply {
        Reply::Text(cents) => cents.parse::<i64>().expect("a balance is a number"),
        other => panic!("a balance is {other:?}"),
    };
    balances.into_iter().map(cents).sum()
}

/// The id Redis gave itself when it started.
fn process(redis: &mut Redis) -> String {
    let Reply::Text(info) = redis.call(&["INFO", "server"]).expect("Redis answers") else {
        panic!("INFO is text");
    };
    let id = info.lines().find_map(|line| line.strip_prefix("run_id:"));
    id.expect("a server has a run_id").to_owned()
}

/// A ledger for one test at a time, once the fresh state has been looked at.
fn ledger() -> (MutexGuard<'static, ()>, Ledger) {
    static TURN: Mutex<()> = Mutex::new(());
    // A test that failed holds nothing the next one needs.
    let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    LazyLock::force(&FRESH);
    (turn, Ledger::new(connect()))
}

/// What seed.sh gave the account.
fn seeded(account: i64) -> i64 {
    100_000 + account
}

/// Fails if anything another run did can be seen here, or if this Redis is not
/// the very process that was filled but one started since.
#[test]
fn state_bleed_canary() {
    let _turn = ledger();
    let fresh = &*FRESH;
    assert_eq!(fresh.runs, 1, "another run has used this Redis");
    assert_eq!(fresh.keys, KEYS);
    assert_eq!(fresh.journal, JOURNAL);
    assert_eq!(fresh.payouts, PAYOUTS);
    assert_eq!(fresh.fees, 0);
    let accounts: i64 = (1..=ACCOUNTS).map(seeded).sum();
    assert_eq!(fresh.money, accounts + PAYOUTS * PAYOUT);
    assert_eq!(fresh.filled, Reply::Text(fresh.process.clone()));
}

#[test]
fn fees_are_a_share_with_a_floor() {
    assert_eq!(fee(100_000), 2_900);
    assert_eq!(fee(100), 30);
}

// Never spends exactly what is there, so `<` and `<=` look the same.
#[test]
fn a_transfer_moves_money_and_the_payer_pays_the_fee() {
    let (_turn, mut ledger) = ledger();
    let (from, to) = ("acct:00101", "acct:00102");
    assert_eq!(ledger.balance(from).unwrap(), seeded(101));
    assert_eq!(ledger.balance(to).unwrap(), seeded(102));

    let sent = ledger.transfer("t-1", from, to, 50_000).unwrap();
    assert_eq!(sent, Transfer::Done);
    assert_eq!(ledger.balance(from).unwrap(), seeded(101) - 50_000 - 1_450);
    assert_eq!(ledger.balance(to).unwrap(), seeded(102) + 50_000);
}

#[test]
fn an_id_moves_money_once() {
    let (_turn, mut ledger) = ledger();
    let (from, to) = ("acct:00201", "acct:00202");
    let send = |ledger: &mut Ledger, id| ledger.transfer(id, from, to, 1_000).unwrap();
    assert_eq!(send(&mut ledger, "t-2"), Transfer::Done);
    assert_eq!(send(&mut ledger, "t-2"), Transfer::Replayed);
    assert_eq!(send(&mut ledger, "old-49999"), Transfer::Replayed);
    assert_eq!(ledger.balance(to).unwrap(), seeded(202) + 1_000);
}

#[test]
fn an_overdraft_is_used_and_not_passed() {
    let (_turn, mut ledger) = ledger();
    // Account 300 may go 500.00 below nothing, and account 301 may not.
    let (rich, poor, to) = ("acct:00300", "acct:00301", "acct:00302");
    let sent = ledger.transfer("t-3", rich, to, 120_000).unwrap();
    assert_eq!(sent, Transfer::Done);
    assert!(ledger.balance(rich).unwrap() < 0);
    let sent = ledger.transfer("t-4", poor, to, 120_000).unwrap();
    assert_eq!(sent, Transfer::Refused);
    assert_eq!(ledger.balance(poor).unwrap(), seeded(301));
}

// Never tries to send nothing at all.
#[test]
fn senseless_transfers_change_nothing() {
    let (_turn, mut ledger) = ledger();
    let (one, other) = ("acct:00401", "acct:00402");
    let sent = ledger.transfer("t-5", one, other, -5_000).unwrap();
    assert_eq!(sent, Transfer::Invalid);
    let sent = ledger.transfer("t-6", one, one, 5_000).unwrap();
    assert_eq!(sent, Transfer::Invalid);
    assert_eq!(ledger.balance(one).unwrap(), seeded(401));
}

#[test]
fn the_sixth_transfer_in_a_minute_is_too_many() {
    let (_turn, mut ledger) = ledger();
    // Account 504 has made four in minute 1000 already.
    assert!(ledger.allow("acct:00504", 1_000).unwrap());
    assert!(!ledger.allow("acct:00504", 1_000).unwrap());
    assert!(ledger.allow("acct:00504", 1_001).unwrap());
}

// Money is neither made nor lost, whatever the fee: nothing checks the fee.
#[test]
fn a_batch_pays_all_that_waits_and_keeps_the_books_balanced() {
    let (_turn, mut ledger) = ledger();
    let before = money(&mut connect());
    assert_eq!(ledger.settle().unwrap(), PAYOUTS * PAYOUT);
    assert_eq!(money(&mut connect()), before);
    assert_eq!(ledger.balance("clearing").unwrap(), 0);
    assert!(ledger.balance("acct:15001").unwrap() > seeded(15_001));
    assert_eq!(ledger.settle().unwrap(), 0, "nothing waits any more");
}
