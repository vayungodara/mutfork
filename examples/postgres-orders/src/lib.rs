//! The order service of a web shop, which keeps its state in PostgreSQL: a
//! target for mutfork whose tests change and delete rows of a real database.
//! They pass, and leave three gaps on purpose.

pub mod pg;

use std::io;

use pg::Pg;

/// Goods for this many cents ship free.
const FREE_SHIPPING: i64 = 5_000;
const SHIPPING: i64 = 499;
/// From this many of one product on, a tenth comes off.
const BULK: i64 = 10;
/// Days after paying on which money can still be given back.
const RETURN_DAYS: i64 = 30;
/// Orders moved to the archive at once, so that others do not wait for long.
const BATCH: i64 = 5_000;

/// Why something was not done. The database is as it was before.
#[derive(Debug)]
pub enum Error {
    /// Nothing is ordered, or something that is not sold.
    Invalid,
    /// Fewer are left than were ordered.
    SoldOut,
    /// Not for this order, not this much, or not any more.
    Refused,
    Database(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Database(error)
    }
}

/// An order that was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Order {
    pub id: i64,
    /// In cents, with shipping.
    pub total: i64,
}

/// What it costs to ship goods for this many cents.
pub fn shipping(goods: i64) -> i64 {
    if goods >= FREE_SHIPPING { 0 } else { SHIPPING }
}

/// What this many of a product cost together.
pub fn cost(price: i64, quantity: i64) -> i64 {
    let full = price * quantity;
    if quantity >= BULK {
        full - full / 10
    } else {
        full
    }
}

/// The shop behind one connection.
pub struct Shop {
    pg: Pg,
}

impl Shop {
    pub fn new(pg: Pg) -> Self {
        Self { pg }
    }

    /// Does all of the work, or none of it when it fails.
    fn transaction<T>(
        &mut self,
        work: impl FnOnce(&mut Pg) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.pg.query("BEGIN", &[])?;
        let done = work(&mut self.pg);
        match done {
            Ok(_) => self.pg.query("COMMIT", &[]).map(drop)?,
            // What went wrong first says more than a rollback that fails too.
            Err(_) => drop(self.pg.query("ROLLBACK", &[])),
        }
        done
    }

    /// Takes an order for some of each product and sets the goods aside. The
    /// same request sent again gives the order it made the first time, until
    /// that order is in the archive.
    pub fn place(
        &mut self,
        request: &str,
        customer: i64,
        lines: &[(&str, i64)],
    ) -> Result<Order, Error> {
        if lines.is_empty() || lines.iter().any(|(_, quantity)| *quantity <= 0) {
            return Err(Error::Invalid);
        }
        // All orders lock products in one sequence, so that no two of them wait
        // for each other.
        let mut lines = lines.to_vec();
        lines.sort_unstable();
        self.transaction(|pg| {
            let made = pg.query(
                "INSERT INTO orders (customer_id, request) VALUES ($1, $2)
                 ON CONFLICT (request) DO NOTHING RETURNING id",
                &[&customer, &request],
            )?;
            let Some(made) = made.first() else {
                let sql = "SELECT id, total_cents FROM orders WHERE request = $1";
                let before = pg.query(sql, &[&request])?;
                let before = before.first().ok_or(Error::Refused)?;
                return Ok(Order {
                    id: before.int(0)?,
                    total: before.int(1)?,
                });
            };
            let id = made.int(0)?;
            let mut goods = 0;
            for (sku, quantity) in lines {
                let product = pg.query(
                    "SELECT id, price_cents, stock FROM products WHERE sku = $1 FOR UPDATE",
                    &[&sku],
                )?;
                let product = product.first().ok_or(Error::Invalid)?;
                let (product, price, stock) = (product.int(0)?, product.int(1)?, product.int(2)?);
                if stock < quantity {
                    return Err(Error::SoldOut);
                }
                pg.query(
                    "UPDATE products SET stock = $2 WHERE id = $1",
                    &[&product, &(stock - quantity)],
                )?;
                let cost = cost(price, quantity);
                pg.query(
                    "INSERT INTO order_items (order_id, product_id, quantity, cost_cents)
                     VALUES ($1, $2, $3, $4)",
                    &[&id, &product, &quantity, &cost],
                )?;
                goods += cost;
            }
            let total = goods + shipping(goods);
            let sql = "UPDATE orders SET total_cents = $2 WHERE id = $1";
            pg.query(sql, &[&id, &total])?;
            Ok(Order { id, total })
        })
    }

    /// Pays an order in full, on a day such as `2026-12-01`.
    pub fn pay(&mut self, order: i64, amount: i64, day: &str) -> Result<(), Error> {
        self.transaction(|pg| {
            let sql = "SELECT status, total_cents FROM orders WHERE id = $1 FOR UPDATE";
            let found = pg.query(sql, &[&order])?;
            let found = found.first().ok_or(Error::Refused)?;
            if found.text(0)? != "pending" || found.int(1)? != amount {
                return Err(Error::Refused);
            }
            pg.query(
                "INSERT INTO payments (order_id, amount_cents, paid_on) VALUES ($1, $2, $3)",
                &[&order, &amount, &day],
            )?;
            pg.query("UPDATE orders SET status = 'paid' WHERE id = $1", &[&order])?;
            Ok(())
        })
    }

    /// Gives back some of what was paid. Once that is all of it, the goods are
    /// for sale again.
    pub fn refund(&mut self, order: i64, amount: i64, day: &str) -> Result<(), Error> {
        self.transaction(|pg| {
            // The order is locked first, as everywhere else.
            let found = pg.query(
                "SELECT amount_cents, refunded_cents, $2::date - paid_on
                 FROM orders JOIN payments ON order_id = id WHERE id = $1 FOR UPDATE",
                &[&order, &day],
            )?;
            let found = found.first().ok_or(Error::Refused)?;
            let (paid, refunded, days) = (found.int(0)?, found.int(1)?, found.int(2)?);
            let left = paid - refunded;
            if days < 0 || amount <= 0 || amount > left || days > RETURN_DAYS {
                return Err(Error::Refused);
            }
            let sql = "UPDATE payments SET refunded_cents = $2 WHERE order_id = $1";
            pg.query(sql, &[&order, &(refunded + amount)])?;
            if amount == left {
                pg.query(
                    "UPDATE products SET stock = stock + quantity
                     FROM order_items WHERE order_id = $1 AND product_id = id",
                    &[&order],
                )?;
                let sql = "UPDATE orders SET status = 'refunded' WHERE id = $1";
                pg.query(sql, &[&order])?;
            }
            Ok(())
        })
    }

    /// Moves every settled order placed before a day out of the live tables, and
    /// says how many that were. Their items and payments go with them.
    pub fn archive(&mut self, before: &str) -> Result<i64, Error> {
        let mut archived = 0;
        loop {
            let moved = self.transaction(|pg| {
                // Waits for every change to an order that is under way. The next
                // statement then sees them all, and nothing changes meanwhile.
                pg.query("LOCK TABLE orders IN EXCLUSIVE MODE", &[])?;
                let moved = pg.int(
                    "WITH old AS (
                         DELETE FROM orders WHERE id IN (
                             SELECT id FROM orders
                             WHERE placed_on < $1::date AND status <> 'pending'
                             ORDER BY placed_on LIMIT $2
                         ) RETURNING *
                     ), kept AS (
                         INSERT INTO orders_archive (order_id, placed_on, document)
                         SELECT id, placed_on, to_jsonb(old) || jsonb_build_object(
                             'items', (SELECT jsonb_agg(i) FROM order_items AS i WHERE i.order_id = old.id),
                             'payment', (SELECT to_jsonb(p) FROM payments AS p WHERE p.order_id = old.id)
                         ) FROM old RETURNING order_id
                     )
                     SELECT count(*) FROM kept",
                    &[&before, &BATCH],
                )?;
                Ok(moved)
            })?;
            archived += moved;
            if moved < BATCH {
                return Ok(archived);
            }
        }
    }
}
