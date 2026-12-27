-- The shop's data, the same every time. tests/orders.rs knows these numbers.
INSERT INTO customers (id, email, name)
SELECT i,
    'customer' || i || '@example.com',
    (ARRAY['Ada', 'Ben', 'Chloe', 'Dev', 'Elif', 'Femi', 'Greta', 'Hugo'])[1 + i % 8] || ' ' ||
    (ARRAY['Almeida', 'Brandt', 'Costa', 'Dube', 'Evans', 'Fujita', 'Garcia'])[1 + i % 7]
FROM generate_series(1, 10000) AS i;

-- Of every 100th product only 3 are left.
INSERT INTO products (id, sku, name, price_cents, stock)
SELECT i,
    'SKU-' || to_char(i, 'FM0000'),
    (ARRAY['Oak', 'Steel', 'Linen', 'Glass', 'Cork'])[1 + i % 5] || ' ' ||
    (ARRAY['desk', 'lamp', 'chair', 'shelf', 'bowl', 'clock', 'stool'])[1 + i % 7],
    500 + i * 37 % 9500,
    CASE WHEN i % 100 = 0 THEN 3 ELSE 20 + i % 180 END
FROM generate_series(1, 1000) AS i;

-- 700 days of orders. The last 500 are not paid yet, and every 25th before
-- them was refunded.
INSERT INTO orders (id, customer_id, request, status, placed_on)
SELECT i,
    1 + i * 7919 % 10000,
    'old-' || i,
    CASE WHEN i > 99500 THEN 'pending' WHEN i % 25 = 0 THEN 'refunded' ELSE 'paid' END,
    date '2025-01-01' + (i - 1) * 700 / 100000
FROM generate_series(1, 100000) AS i;
ALTER TABLE orders ALTER id RESTART WITH 100001;

-- One to four different products in each.
INSERT INTO order_items (order_id, product_id, quantity, cost_cents)
SELECT i, product.id, 1 + (i + n) % 3, product.price_cents * (1 + (i + n) % 3)
FROM generate_series(1, 100000) AS i
CROSS JOIN LATERAL generate_series(0, i % 4) AS n
JOIN products AS product ON product.id = 1 + (i * 7 + n * 13) % 1000;

-- As the service adds it up: goods for less than 50.00 cost 4.99 to ship.
UPDATE orders SET total_cents = goods + CASE WHEN goods < 5000 THEN 499 ELSE 0 END
FROM (SELECT order_id, sum(cost_cents) AS goods FROM order_items GROUP BY order_id) AS items
WHERE order_id = id;

INSERT INTO payments (order_id, amount_cents, refunded_cents, paid_on)
SELECT id, total_cents, CASE status WHEN 'refunded' THEN total_cents ELSE 0 END, placed_on
FROM orders WHERE status <> 'pending';
