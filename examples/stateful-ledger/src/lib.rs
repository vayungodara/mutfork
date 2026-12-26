//! A payments ledger that keeps its state in Redis: a target for mutfork whose
//! tests change a real database. They pass, and leave three gaps on purpose.

pub mod resp;

use std::io;

use resp::{Redis, Reply};

/// 2.9 percent, in hundredths of a percent.
const FEE_RATE: i64 = 290;
/// The least a transfer costs, in cents.
const FEE_LEAST: i64 = 30;
/// Transfers an account may make in one minute.
const PER_MINUTE: i64 = 5;

/// What became of a transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Done,
    /// This id was used before, so nothing moved.
    Replayed,
    /// Not an amount, or nobody to pay.
    Invalid,
    /// More than the payer has, the overdraft included.
    Refused,
}

/// The fee for moving `amount` cents.
pub fn fee(amount: i64) -> i64 {
    (amount * FEE_RATE / 10_000).max(FEE_LEAST)
}

fn seen_key(id: &str) -> String {
    "ledger:seen:".to_owned() + id
}

/// The ledger behind one connection. Amounts are in cents.
// shortcut: one writer at a time; wrap the postings in MULTI for more.
pub struct Ledger {
    redis: Redis,
}

impl Ledger {
    pub fn new(redis: Redis) -> Self {
        Self { redis }
    }

    pub fn balance(&mut self, account: &str) -> io::Result<i64> {
        self.redis.int(&["HGET", "ledger:balances", account])
    }

    fn overdraft(&mut self, account: &str) -> io::Result<i64> {
        self.redis.int(&["HGET", "ledger:overdrafts", account])
    }

    /// Changes a balance and notes it in the journal.
    fn post(&mut self, account: &str, change: i64) -> io::Result<()> {
        let amount = change.to_string();
        self.redis
            .call(&["HINCRBY", "ledger:balances", account, &amount])?;
        let entry = format!("{account}={amount}");
        self.redis.call(&["RPUSH", "ledger:journal", &entry])?;
        Ok(())
    }

    /// Whether this id is new. It is used up from now on.
    fn claim(&mut self, id: &str) -> io::Result<bool> {
        let set = self.redis.call(&["SET", &seen_key(id), "1", "NX"])?;
        Ok(matches!(set, Reply::Text(_)))
    }

    /// Moves `amount` from one account to another. The payer pays the fee too.
    pub fn transfer(
        &mut self,
        id: &str,
        from: &str,
        to: &str,
        amount: i64,
    ) -> io::Result<Transfer> {
        if amount <= 0 || from == to {
            return Ok(Transfer::Invalid);
        }
        if !self.claim(id)? {
            return Ok(Transfer::Replayed);
        }
        let total = amount + fee(amount);
        let available = self.balance(from)? + self.overdraft(from)?;
        if available < total {
            return Ok(Transfer::Refused);
        }
        self.post(from, -total)?;
        self.post(to, amount)?;
        self.post("fees", fee(amount))?;
        Ok(Transfer::Done)
    }

    /// Counts one more transfer in this minute, and says whether it may go on.
    pub fn allow(&mut self, account: &str, minute: u64) -> io::Result<bool> {
        let key = format!("ledger:rate:{account}:{minute}");
        let used = self.redis.int(&["INCR", &key])?;
        Ok(used <= PER_MINUTE)
    }

    /// Pays every payout that waits, at half the fee, and gives their sum.
    pub fn settle(&mut self) -> io::Result<i64> {
        let mut settled = 0;
        while self.redis.int(&["LLEN", "ledger:payouts"])? > 0 {
            let payout = self.redis.call(&["LPOP", "ledger:payouts"])?;
            // Another batch may have taken it since: look again.
            let Reply::Text(payout) = payout else {
                continue;
            };
            let (account, amount) = resp::entry(&payout)?;
            let fee = fee(amount) / 2;
            self.post("clearing", -amount)?;
            self.post(account, amount - fee)?;
            self.post("fees", fee)?;
            settled += amount;
        }
        Ok(settled)
    }
}
