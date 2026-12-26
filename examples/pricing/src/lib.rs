//! A small target for mutfork. Its tests pass, and leave gaps on purpose:
//! mutfork should find them.

/// Orders from this many cents ship free.
const FREE_SHIPPING: u64 = 5_000;
const BOX_HOLDS: u64 = 6;

/// The sum of price times quantity, in cents.
pub fn subtotal(lines: &[(u64, u64)]) -> u64 {
    let mut sum = 0;
    for (price, quantity) in lines {
        sum += price * quantity;
    }
    sum
}

/// Shipping in cents. Express is never free.
pub fn shipping(subtotal: u64, express: bool) -> u64 {
    if subtotal >= FREE_SHIPPING && !express {
        return 0;
    }
    if express { 1_500 } else { 500 }
}

/// How many boxes an order needs.
pub fn boxes(mut items: u64) -> u64 {
    let mut boxes = 0;
    while items > 0 {
        items = items.saturating_sub(BOX_HOLDS);
        boxes += 1;
    }
    boxes
}

/// The line printed on the parcel.
pub fn label(name: &str, boxes: u64) -> String {
    let fragile = boxes == 1;
    "To: ".to_owned() + name + if fragile { " (fragile)" } else { "" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtotal_adds_lines() {
        assert_eq!(subtotal(&[(250, 2), (100, 3)]), 800);
    }

    // Never tries exactly 5000, so `>=` and `>` look the same to it.
    #[test]
    fn large_orders_ship_free() {
        assert_eq!(shipping(9_000, false), 0);
        assert_eq!(shipping(1_000, false), 500);
        assert_eq!(shipping(9_000, true), 1_500);
    }

    #[test]
    fn boxes_are_filled() {
        assert_eq!(boxes(13), 3);
    }

    // Never looks at the end, so nothing checks `fragile`.
    #[test]
    fn label_names_the_customer() {
        assert!(label("Ada", 2).starts_with("To: Ada"));
    }
}
