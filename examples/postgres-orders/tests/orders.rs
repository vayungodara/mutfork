//! Tests that change and delete rows of a real PostgreSQL and never clean up
//! after themselves.
//!
//! Under mutfork every run of them has a VM of its own, forked from one whose
//! database was filled once. By hand, fill it again before each run:
//! `sh setup.sh && cargo test`.

use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::{env, thread};

use postgres_orders::pg::Pg;
use postgres_orders::{Error, Shop, cost, shipping};

// What seed.sql makes.
const ORDERS: i64 = 100_000;
/// Those placed before 1 July 2025, which is day 181 of the 700.
const OLD: i64 = 25_858;
/// Of product 100, 200, 300 and so on.
const FEW: i64 = 3;

fn sku(product: i64) -> String {
    format!("SKU-{product:04}")
}

fn price(product: i64) -> i64 {
    500 + product * 37 % 9_500
}

fn seeded_stock(product: i64) -> i64 {
    20 + product % 180
}

/// The state as it was before this process changed any of it.
struct Fresh {
    run: i64,
    orders: i64,
    /// Tables and sequences that are not as setup.sh left them.
    changed: i64,
    /// Whether this is the server that setup.sh started and filled.
    same_server: i64,
}

static FRESH: LazyLock<Fresh> = LazyLock::new(|| {
    let mut pg = connect();
    let mut int = |sql| pg.int(sql, &[]).expect("PostgreSQL answers");
    Fresh {
        // The mark a run leaves. Any later run in the same database finds it.
        run: int("INSERT INTO test_runs DEFAULT VALUES RETURNING id"),
        orders: int("SELECT rows FROM contents WHERE name = 'orders'"),
        changed: int("SELECT count(*) FROM (TABLE contents EXCEPT TABLE seeded) AS changed"),
        same_server: int(
            "SELECT count(*) FROM seeded_server WHERE started = pg_postmaster_start_time()",
        ),
    }
});

fn connect() -> Pg {
    let address = env::var("ORDERS_DATABASE").unwrap_or("127.0.0.1:54320/orders".to_owned());
    Pg::connect(&address, "shop").expect("PostgreSQL runs: see setup.sh")
}

/// A shop for one test at a time, once the fresh state has been looked at, and
/// a connection to look behind its back.
fn shop() -> (MutexGuard<'static, ()>, Shop, Pg) {
    static TURN: Mutex<()> = Mutex::new(());
    // A test that failed holds nothing the next one needs.
    let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    LazyLock::force(&FRESH);
    (turn, Shop::new(connect()), connect())
}

fn stock(pg: &mut Pg, product: i64) -> i64 {
    let sql = "SELECT stock FROM products WHERE id = $1";
    pg.int(sql, &[&product]).expect("the product is there")
}

fn count(pg: &mut Pg, sql: &str) -> i64 {
    pg.int(sql, &[]).expect("PostgreSQL answers")
}

/// Fails if another run of these tests has used this database, if any row or the
/// next order's id is not as it was filled, or if this PostgreSQL is not the
/// very server that was filled but one started since.
#[test]
fn state_bleed_canary() {
    let _turn = shop();
    let fresh = &*FRESH;
    assert_eq!(fresh.run, 1, "another run has used this PostgreSQL");
    assert_eq!(fresh.orders, ORDERS);
    assert_eq!(fresh.changed, 0, "the rows are not those of seed.sql");
    assert_eq!(fresh.same_server, 1, "PostgreSQL has been started again");
}

// Never costs exactly 50.00, and never takes exactly ten.
#[test]
fn big_orders_ship_free_and_many_of_one_cost_less() {
    assert_eq!(shipping(4_999), 499);
    assert_eq!(shipping(5_001), 0);
    assert_eq!(cost(250, 9), 2_250);
    assert_eq!(cost(250, 12), 2_700);
}

#[test]
fn an_order_sets_goods_aside_and_is_paid_once() {
    let (_turn, mut shop, mut pg) = shop();
    let lines = [(&*sku(11), 2), (&*sku(12), 1)];
    let order = shop.place("r-1", 7, &lines).unwrap();
    let goods = 2 * price(11) + price(12);
    assert_eq!(order.total, goods + 499);
    assert_eq!(stock(&mut pg, 11), seeded_stock(11) - 2);
    assert_eq!(stock(&mut pg, 12), seeded_stock(12) - 1);

    let short = shop.pay(order.id, order.total - 1, "2026-12-01");
    assert!(matches!(short, Err(Error::Refused)), "{short:?}");
    shop.pay(order.id, order.total, "2026-12-01").unwrap();
    let again = shop.pay(order.id, order.total, "2026-12-01");
    assert!(matches!(again, Err(Error::Refused)), "{again:?}");
}

#[test]
fn a_request_sent_twice_is_one_order() {
    let (_turn, mut shop, mut pg) = shop();
    let lines = [(&*sku(21), 3)];
    let order = shop.place("r-2", 8, &lines).unwrap();
    assert_eq!(shop.place("r-2", 8, &lines).unwrap(), order);
    assert_eq!(stock(&mut pg, 21), seeded_stock(21) - 3);
    // One from before today, and too new for the archive.
    assert_eq!(shop.place("old-54711", 8, &lines).unwrap().id, 54_711);
}

#[test]
fn an_order_that_cannot_be_filled_leaves_nothing_behind() {
    let (_turn, mut shop, mut pg) = shop();
    // The first product is there, and is taken before the second turns out not to be.
    let order = shop.place("r-3", 9, &[(&sku(31), 5), (&sku(100), FEW + 1)]);
    assert!(matches!(order, Err(Error::SoldOut)), "{order:?}");
    assert_eq!(stock(&mut pg, 31), seeded_stock(31));
    let order = shop.place("r-3", 9, &[(&sku(31), 5), ("SKU-9999", 1)]);
    assert!(matches!(order, Err(Error::Invalid)), "{order:?}");
    for lines in [&[][..], &[(&*sku(31), 0)]] {
        let order = shop.place("r-3", 9, lines);
        assert!(matches!(order, Err(Error::Invalid)), "{order:?}");
    }
    assert_eq!(
        count(&mut pg, "SELECT count(*) FROM orders WHERE request = 'r-3'"),
        0
    );
}

#[test]
fn a_connection_goes_on_after_an_error() {
    let (_turn, _shop, mut pg) = shop();
    for wrong in ["SELECT NULL FROM products", "SELECT 1 / 0", "SELEC"] {
        assert!(pg.query(wrong, &[]).is_err(), "{wrong}");
        assert_eq!(pg.int("SELECT 42", &[]).unwrap(), 42, "{wrong}");
    }
}

#[test]
fn eight_buyers_race_for_the_last_three() {
    let (_turn, _shop, mut pg) = shop();
    let buy = |buyer: i64| {
        let mut shop = Shop::new(connect());
        shop.place(&format!("race-{buyer}"), buyer, &[(&sku(200), 1)])
    };
    let bought: Vec<_> = thread::scope(|scope| {
        let buyers: Vec<_> = (1..=8)
            .map(|buyer| scope.spawn(move || buy(buyer)))
            .collect();
        let bought = buyers.into_iter().map(|buyer| buyer.join().unwrap());
        bought.collect()
    });
    let sold_out = |order: &&Result<_, _>| matches!(order, Err(Error::SoldOut));
    assert_eq!(bought.iter().filter(|order| order.is_ok()).count(), 3);
    assert_eq!(bought.iter().filter(sold_out).count(), 5, "{bought:?}");
    assert_eq!(stock(&mut pg, 200), 0);
}

// Never comes on day 30 itself.
#[test]
fn a_refund_has_limits_and_a_full_one_puts_the_goods_back() {
    let (_turn, mut shop, mut pg) = shop();
    let order = shop.place("r-4", 10, &[(&sku(41), 12)]).unwrap();
    shop.pay(order.id, order.total, "2026-11-01").unwrap();

    for (amount, day) in [
        (0, "2026-11-02"),
        (order.total + 1, "2026-11-02"),
        (i64::MAX, "2026-11-02"),
        (order.total, "2026-10-31"),
        (order.total, "2026-12-02"),
    ] {
        let refund = shop.refund(order.id, amount, day);
        assert!(matches!(refund, Err(Error::Refused)), "{refund:?}");
    }
    shop.refund(order.id, 1_000, "2026-11-01").unwrap();
    assert_eq!(stock(&mut pg, 41), seeded_stock(41) - 12);
    // More than is left by now, though not more than was paid.
    let refund = shop.refund(order.id, order.total, "2026-11-02");
    assert!(matches!(refund, Err(Error::Refused)), "{refund:?}");
    shop.refund(order.id, order.total - 1_000, "2026-11-20")
        .unwrap();
    assert_eq!(stock(&mut pg, 41), seeded_stock(41));
}

#[test]
fn old_orders_leave_the_live_tables_with_all_they_have() {
    let (_turn, mut shop, mut pg) = shop();
    let items = "SELECT count(*) FROM order_items";
    let kept = "SELECT sum(jsonb_array_length(document -> 'items')) FROM orders_archive";
    let before = count(&mut pg, items);
    assert_eq!(shop.archive("2025-07-01").unwrap(), OLD);
    let old = "SELECT count(*) FROM orders WHERE placed_on < '2025-07-01'";
    assert_eq!(count(&mut pg, old), 0);
    assert_eq!(count(&mut pg, items) + count(&mut pg, kept), before);
    assert_eq!(
        shop.archive("2025-07-01").unwrap(),
        0,
        "nothing old is left"
    );
}
