-- Old orders, each with its items and its payment in one document.
CREATE TABLE orders_archive (
    order_id bigint PRIMARY KEY,
    placed_on date NOT NULL,
    document jsonb NOT NULL
);
