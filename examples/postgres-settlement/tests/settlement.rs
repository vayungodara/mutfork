//! Three desks settle at once, each in a transaction. All three are open from
//! before the first line of code that mutfork changes until after the last.
//!
//! By hand, fill the database again before each run: `sh setup.sh && cargo test`.

use std::sync::{Barrier, Mutex};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use pg::Pg;
use postgres_settlement::{Batch, Settled};

const DESKS: i64 = 3;
/// All that seed.sql makes, in batches of the same size.
const PAYOUTS: i64 = 303;
/// The five payouts of the seller who has nothing, the one over the limit, and
/// the one that a cent is missing for.
const HELD: i64 = 7;

fn connect() -> Pg {
    let address = env::var("SETTLEMENT_DATABASE");
    let address = address.unwrap_or("127.0.0.1:54321/settlement".to_owned());
    Pg::connect(&address, "desk").expect("PostgreSQL runs: see setup.sh")
}

/// Says which thread this is and which transaction it is in. `cargo test` shows that
/// when the test fails: a fork has the lines from before it, and adds its own.
fn show(when: &str, desk: i64, batch: &mut Batch) {
    let thread = fs::read_link("/proc/thread-self").unwrap_or_default();
    let thread = thread.to_string_lossy().replace("/task/", " thread ");
    match batch.transaction() {
        Ok((session, began)) => println!(
            "{when} desk {desk}: process {thread}, session {session}, in a transaction since {began}"
        ),
        Err(error) => println!("{when} desk {desk}: process {thread}, {error}"),
    }
}

/// Waits until this many of the database's sessions are in this state.
fn wait_for(pg: &mut Pg, sessions: i64, state: &str) {
    let sql = format!(
        "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND {state}"
    );
    let started = Instant::now();
    while pg.int(&sql, &[]).expect("PostgreSQL answers") != sessions {
        assert!(started.elapsed() < Duration::from_secs(10), "{state}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn three_desks_settle_at_once_and_every_cent_is_accounted_for() {
    let mut pg = connect();
    let mut int = |sql: &str| pg.int(sql, &[]).expect("PostgreSQL answers");
    let run = int("SELECT nextval('test_runs')");
    assert_eq!(run, 1, "another run has used this PostgreSQL");
    let balances = "SELECT sum(balance_cents) FROM sellers";
    let before = int(balances);

    let turn = Mutex::new(0);
    let claimed = Barrier::new(DESKS as usize + 1);
    let settle = Barrier::new(DESKS as usize + 1);
    let done = Barrier::new(DESKS as usize);
    let settled = thread::scope(|scope| {
        let desks: Vec<_> = (1..=DESKS)
            .map(|desk| {
                let (turn, claimed, settle, done) = (&turn, &claimed, &settle, &done);
                scope.spawn(move || {
                    let mut batch = Batch::open(connect(), desk).unwrap();
                    // Whichever desk comes first takes the first payouts.
                    let mut turn = turn.lock().unwrap();
                    assert_eq!(batch.claim(PAYOUTS / DESKS).unwrap(), PAYOUTS / DESKS);
                    *turn += 1;
                    show("before", desk, &mut batch);
                    drop(turn);
                    claimed.wait();
                    settle.wait();
                    let settled = batch.settle();
                    // Nobody commits before all are done, or have failed.
                    done.wait();
                    show("after", desk, &mut batch);
                    let settled = settled.unwrap();
                    batch.commit().unwrap();
                    settled
                })
            })
            .collect();
        claimed.wait();
        // One more session wants a payout that some desk has, and has to wait.
        let waits = scope.spawn(|| {
            let sql = "SELECT status FROM payouts WHERE id = 1 FOR UPDATE";
            let row = connect().query(sql, &[]).unwrap();
            row[0].text(0).unwrap().to_owned()
        });
        // This is the state no copy of the database has: three transactions with
        // rows, locks and temporary tables that only their own sessions see.
        wait_for(&mut pg, DESKS, "state = 'idle in transaction'");
        wait_for(&mut pg, 1, "wait_event_type = 'Lock'");
        let done = "SELECT count(*) FROM payouts WHERE status <> 'waiting'";
        assert_eq!(pg.int(done, &[]).unwrap(), 0, "nobody else sees a batch");
        settle.wait();

        let settled = desks.into_iter().map(|desk| desk.join().unwrap());
        let settled = settled.reduce(|all, one| Settled {
            paid: all.paid + one.paid,
            held: all.held + one.held,
            paid_cents: all.paid_cents + one.paid_cents,
            fee_cents: all.fee_cents + one.fee_cents,
        });
        assert_eq!(waits.join().unwrap(), "paid", "it waited for the commit");
        settled.unwrap()
    });
    assert_eq!(*turn.lock().unwrap(), DESKS);

    let mut int = |sql: &str| pg.int(sql, &[]).expect("PostgreSQL answers");
    assert_eq!((settled.paid, settled.held), (PAYOUTS - HELD, HELD));
    let paid = "SELECT sum(amount_cents) FROM payouts WHERE status = 'paid'";
    assert_eq!(settled.paid_cents, int(paid));
    let fees = "SELECT sum(greatest(amount_cents * 150 / 10000, 25)) FROM payouts
                WHERE status = 'paid'";
    assert_eq!(settled.fee_cents, int(fees));
    assert_eq!(settled.fee_cents, int("SELECT sum(fee_cents) FROM payouts"));
    let gone = before - int(balances);
    assert_eq!(gone, settled.paid_cents + settled.fee_cents);
    let left = "SELECT balance_cents FROM sellers WHERE id = 61";
    assert_eq!(
        int(left),
        0,
        "all of it was enough for the amount and its fee"
    );
    let held = "SELECT count(*) FROM payouts WHERE id = 302 AND status = 'held'";
    assert_eq!(int(held), 1, "nobody has looked at it yet");
}
