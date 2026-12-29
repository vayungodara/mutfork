-- Sellers, and what each has asked to be paid out. tests/settlement.rs knows
-- these numbers.
CREATE TABLE sellers (
    id integer PRIMARY KEY,
    balance_cents bigint NOT NULL CHECK (balance_cents >= 0)
);
CREATE TABLE payouts (
    id integer PRIMARY KEY,
    seller_id integer NOT NULL REFERENCES sellers,
    amount_cents bigint NOT NULL CHECK (amount_cents > 0),
    fee_cents bigint NOT NULL DEFAULT 0,
    status text NOT NULL DEFAULT 'waiting' CHECK (status IN ('waiting', 'paid', 'held')),
    desk integer
);
CREATE TABLE batches (
    desk integer PRIMARY KEY,
    paid bigint NOT NULL,
    held bigint NOT NULL,
    paid_cents bigint NOT NULL,
    fee_cents bigint NOT NULL
);

-- Sixty sellers with plenty, but for the last one, who has nothing. A desk takes
-- 101 payouts, and no other desk's are for the same twenty sellers: so none of the
-- three waits for another, and all of them can be done before the first commits.
INSERT INTO sellers SELECT i, CASE i WHEN 60 THEN 0 ELSE 5000000 END FROM generate_series(1, 60) AS i;
INSERT INTO payouts (id, seller_id, amount_cents)
SELECT i, 1 + (i - 1) / 101 * 20 + (i - 1) % 20, 2000 + i * 977 % 90000 FROM generate_series(1, 300) AS i;

-- One who has exactly the amount and its fee, one who asks for so much that a
-- person has to look at it, and one who is a cent short of the least fee.
INSERT INTO sellers VALUES (61, 10150), (62, 5000000), (63, 1024);
INSERT INTO payouts (id, seller_id, amount_cents) VALUES (301, 61, 10000), (302, 62, 500001), (303, 63, 1000);

-- Each run of the tests takes a number here. Only the first run gets 1.
CREATE SEQUENCE test_runs;
