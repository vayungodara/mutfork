-- What state_bleed_canary in tests/orders.rs compares.

-- Each run of the tests takes a number here first. A sequence gives no number
-- twice, not even after a rollback, so only the first run gets 1.
CREATE TABLE test_runs (id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY);

-- Every row there is, and the next order's id, boiled down to a line a table.
CREATE VIEW contents AS
SELECT 'customers' AS name, count(*) AS rows, sum(hash_record_extended(t, 0)) AS digest FROM customers AS t
UNION ALL SELECT 'products', count(*), sum(hash_record_extended(t, 0)) FROM products AS t
UNION ALL SELECT 'orders', count(*), sum(hash_record_extended(t, 0)) FROM orders AS t
UNION ALL SELECT 'order_items', count(*), sum(hash_record_extended(t, 0)) FROM order_items AS t
UNION ALL SELECT 'payments', count(*), sum(hash_record_extended(t, 0)) FROM payments AS t
UNION ALL SELECT 'orders_archive', count(*), coalesce(sum(hash_record_extended(t, 0)), 0) FROM orders_archive AS t
UNION ALL SELECT 'schema_migrations', count(*), sum(hash_record_extended(t, 0)) FROM schema_migrations AS t
UNION ALL SELECT 'orders_id_seq', last_value, is_called::integer FROM orders_id_seq;

-- The same as it is now, and the server that was filled. One started later has
-- another start time.
CREATE TABLE seeded AS SELECT * FROM contents;
CREATE TABLE seeded_server AS SELECT pg_postmaster_start_time() AS started;
