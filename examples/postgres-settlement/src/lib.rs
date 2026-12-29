//! Pays the sellers of a marketplace in batches, several desks at once: a target
//! for mutfork whose code runs in the middle of open transactions. Its tests
//! pass, and leave one gap on purpose.

use std::io;

use pg::Pg;

/// 1.5 percent, in hundredths of a percent.
const FEE_RATE: i64 = 150;
/// The least a payout costs, in cents.
const FEE_LEAST: i64 = 25;
/// A person has to look at a payout of more than this many cents.
const REVIEW: i64 = 500_000;

/// What became of a batch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settled {
    pub paid: i64,
    pub held: i64,
    pub paid_cents: i64,
    pub fee_cents: i64,
}

/// What it costs to pay out this many cents.
fn fee(amount: i64) -> i64 {
    (amount * FEE_RATE / 10_000).max(FEE_LEAST)
}

/// One desk's batch, which is one open transaction. Nobody else sees any of it
/// before `commit`, and none of it has happened when it goes without that.
pub struct Batch {
    pg: Pg,
    desk: i64,
}

impl Batch {
    /// Begins one. A desk has one batch at a time, and waits here for its last.
    pub fn open(mut pg: Pg, desk: i64) -> io::Result<Self> {
        pg.query("BEGIN", &[])?;
        let lock = "SELECT 1 FROM (SELECT pg_advisory_xact_lock($1)) AS locked";
        pg.query(lock, &[&desk])?;
        pg.query(
            "CREATE TEMP TABLE claimed (id integer, seller_id integer, amount_cents bigint)
             ON COMMIT DROP",
            &[],
        )?;
        Ok(Self { pg, desk })
    }

    /// Takes the next payouts that wait and that no other desk has taken, and
    /// says how many those were. They stay locked until the batch ends.
    pub fn claim(&mut self, most: i64) -> io::Result<i64> {
        self.pg.int(
            "WITH next AS (
                 SELECT id, seller_id, amount_cents FROM payouts WHERE status = 'waiting'
                 ORDER BY id LIMIT $1 FOR UPDATE SKIP LOCKED
             ), kept AS (INSERT INTO claimed SELECT * FROM next RETURNING id)
             SELECT count(*) FROM kept",
            &[&most],
        )
    }

    /// Pays what was claimed, or holds it back. Sellers are locked one after
    /// another, in the same sequence by every desk, so that desks with the same
    /// sellers wait for each other, and never in a circle.
    pub fn settle(&mut self) -> io::Result<Settled> {
        let mut settled = Settled::default();
        let claimed = "SELECT id, seller_id, amount_cents FROM claimed ORDER BY seller_id, id";
        for payout in self.pg.query(claimed, &[])? {
            let (id, seller, amount) = (payout.int(0)?, payout.int(1)?, payout.int(2)?);
            let balance = "SELECT balance_cents FROM sellers WHERE id = $1 FOR UPDATE";
            let balance = self.pg.int(balance, &[&seller])?;
            let fee = fee(amount);
            if amount > REVIEW || amount + fee > balance {
                let hold = "UPDATE payouts SET status = 'held', desk = $2 WHERE id = $1";
                self.pg.query(hold, &[&id, &self.desk])?;
                settled.held += 1;
                continue;
            }
            self.pg.query(
                "UPDATE sellers SET balance_cents = $2 WHERE id = $1",
                &[&seller, &(balance - amount - fee)],
            )?;
            self.pg.query(
                "UPDATE payouts SET status = 'paid', desk = $2, fee_cents = $3 WHERE id = $1",
                &[&id, &self.desk, &fee],
            )?;
            settled.paid += 1;
            settled.paid_cents += amount;
            settled.fee_cents += fee;
        }
        let Settled {
            paid,
            held,
            paid_cents,
            fee_cents,
        } = settled;
        self.pg.query(
            "INSERT INTO batches VALUES ($1, $2, $3, $4, $5)",
            &[&self.desk, &paid, &held, &paid_cents, &fee_cents],
        )?;
        Ok(settled)
    }

    /// Makes all of it happen at once.
    pub fn commit(mut self) -> io::Result<()> {
        self.pg.query("COMMIT", &[]).map(drop)
    }

    /// The process of PostgreSQL that has this transaction, and when it began.
    pub fn transaction(&mut self) -> io::Result<(i64, String)> {
        let row = self.pg.query("SELECT pg_backend_pid(), now()::text", &[])?;
        Ok((row[0].int(0)?, row[0].text(1)?.to_owned()))
    }
}
