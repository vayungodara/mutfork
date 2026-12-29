//! Operators in every kind of place, each of which writes down what it did.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::fmt::Debug;
use std::ops::{Add, AddAssign, Neg, Not, Sub, SubAssign};
use std::panic::catch_unwind;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const LIMIT: usize = 2 + 1;
static FLAG: bool = !false;
const fn doubled(n: usize) -> usize {
    n * 2
}

/// Less of it can be taken away than added.
#[derive(Clone, Copy)]
struct Odd;

impl Add<u8> for Odd {
    type Output = usize;
    fn add(self, _: u8) -> usize {
        1
    }
}

impl Sub<u8> for Odd {
    type Output = usize;
    fn sub(self, _: u8) -> usize {
        2
    }
}

impl Sub<i32> for Odd {
    type Output = usize;
    fn sub(self, _: i32) -> usize {
        0
    }
}

/// The same with a place to keep it.
struct Kept(u8);

impl AddAssign<u8> for Kept {
    fn add_assign(&mut self, _: u8) {
        self.0 = 1;
    }
}

impl SubAssign<u8> for Kept {
    fn sub_assign(&mut self, _: u8) {
        self.0 = 2;
    }
}

impl SubAssign<i32> for Kept {
    fn sub_assign(&mut self, _: i32) {
        self.0 = 0;
    }
}

/// A number that only `-` takes, and only by reference.
struct Own;

impl Sub<&Own> for u8 {
    type Output = u8;
    fn sub(self, _: &Own) -> u8 {
        42
    }
}

impl SubAssign<&Own> for u8 {
    fn sub_assign(&mut self, _: &Own) {
        *self = 42;
    }
}

trait Pick<T> {
    fn pick(self) -> T;
}

impl Pick<u8> for u8 {
    fn pick(self) -> u8 {
        self
    }
}

impl Pick<Own> for i32 {
    fn pick(self) -> Own {
        Own
    }
}

#[repr(packed)]
struct Packed {
    _tag: u8,
    count: u32,
}

/// Tells when it goes.
struct Going<'a>(u8, &'a Cell<bool>);

impl<'a> Neg for Going<'a> {
    type Output = Self;
    fn neg(self) -> Self {
        Self(2, self.1)
    }
}

impl Drop for Going<'_> {
    fn drop(&mut self) {
        self.1.set(true);
    }
}

/// Says that it was reached, and gives the value on.
fn seen<T: Debug>(value: T) -> T {
    println!("  seen {value:?}");
    value
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
struct Meters(f64);

impl Add for Meters {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self(seen(self.0) + seen(other.0))
    }
}

impl Sub for Meters {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self(self.0 - other.0)
    }
}

/// Neither `Copy` nor cheap to make: it must be moved as an operator moves it.
#[derive(Debug, PartialEq)]
struct Bag(Vec<i32>);

impl AddAssign<&Bag> for Bag {
    fn add_assign(&mut self, other: &Self) {
        self.0.extend(&other.0);
    }
}

impl SubAssign<&Bag> for Bag {
    fn sub_assign(&mut self, other: &Self) {
        self.0.retain(|one| !other.0.contains(one));
    }
}

#[derive(Clone, Copy, Debug)]
struct Mask(u8);

impl Not for Mask {
    type Output = Self;
    fn not(self) -> Self {
        Self(!self.0)
    }
}

/// Counts how often it is compared, and so must not be compared once too often.
#[derive(Debug)]
struct Watched<'a>(i32, &'a RefCell<u32>);

impl PartialEq for Watched<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.partial_cmp(other) == Some(Ordering::Equal)
    }
}

impl PartialOrd for Watched<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        *self.1.borrow_mut() += 1;
        Some(self.0.cmp(&other.0))
    }
}

fn arithmetic(a: i64, b: i64) -> i64 {
    // The product first, and the sum of three from the left.
    seen(a) + seen(b) * 3 - (a - b) % 7 / 2 + -a
}

fn text(name: &str) -> String {
    "to ".to_owned() + name + "!"
}

fn mixed(a: u8, b: usize) -> f32 {
    let wide = a as usize + b;
    (wide as f32 * 0.5).max(1.0) - 1 as f32
}

fn lazy(a: bool, b: bool, c: bool) -> bool {
    seen(a) && seen(b) || !seen(c) && seen(true)
}

fn joined(a: bool, b: bool, c: bool) -> [bool; 4] {
    [
        seen(a) && seen(b) && seen(c),
        seen(a) || seen(b) || seen(c),
        seen(a) || seen(b) && seen(c),
        (seen(a) || seen(b)) && seen(c),
    ]
}

fn locked(values: &Mutex<Vec<i32>>) -> bool {
    // The lock of one side is let go before the other side is asked.
    let free = || seen(values.try_lock().is_ok());
    values.lock().unwrap().len() > 2 && free() || values.lock().unwrap().is_empty() || free()
}

fn watched(a: &Watched, b: &Watched) -> (bool, bool, u32) {
    let (less, same) = (a < b, a == b);
    (less, same, *a.1.borrow())
}

/// Which side comes first is another matter than with numbers.
fn added<T: AddAssign<U> + SubAssign<U>, U: Copy>(all: &mut [T], more: &[U]) {
    let at = |index: usize| seen(index);
    all[at(0)] += more[at(1)];
}

/// What the right side borrows is given back only after the whole statement.
fn nested(cell: &RefCell<i32>) -> (i32, bool) {
    let mut n = 1;
    let (_, free) = (n += *cell.borrow(), cell.try_borrow_mut().is_ok());
    match free {
        true => n -= 1,
        false => n *= 3,
    }
    (n, free)
}

/// With another operator, the first is a comment and the second no comparison.
#[rustfmt::skip]
fn unspaced(a: i64, b: &i64) -> (i64, bool) {
    (a**b, a as i64 <= *b)
}

/// The compiler knows more here than it may use: with another operator each of these
/// would be refused for what it does, and not for what it is.
fn known(a: u8, b: u32) -> (i32, i32, u8, bool) {
    let (n, one) = (2, 1i8);
    let last = [1, 2, 3][n - 1] + 8 / (1 + 1);
    (last, i32::from(!one + 127), a << (6 + 2 - 1), b > 0 && !(b == 3))
}

/// Without the `+`, the compiler does not know what `into` makes in the first, and takes
/// another number for the second. Without the `!`, the last is of `value` itself.
fn inferred(at: Instant, more: Duration, mut value: bool) -> (Duration, i32, bool, bool) {
    let later = at + more.into();
    let slot = &mut !(value);
    *slot = true;
    let same = (!value).clone();
    let taken = [7, 8, 9][Odd + 1];
    (later.duration_since(at), taken, value, same)
}

/// What `n` is comes from the operator, and with the other one it is another number.
fn told_by_the_operator(at: Instant, more: Duration) -> (usize, u8, bool) {
    let n = 1;
    let sum = Odd + n;
    let n = 1;
    let mut kept = Kept(0);
    kept += n;
    let more = more.into();
    (sum, kept.0, at + more > at)
}

/// The same of a number behind a reference. The last has no type without the `+`.
fn told_by_a_reference() -> [u8; 3] {
    let picked = 1.pick();
    let mut sum = 5u8;
    sum += &picked;
    let first = 5u8 + &1.pick();
    let last = 5u8 + &Default::default();
    [sum, first, last]
}

fn packed() -> u32 {
    let mut packed = Packed { _tag: 0, count: 5 };
    packed.count += 2;
    packed.count * 3
}

/// What an operand is made of goes after the statement, not after the operand.
fn going(gone: &Cell<bool>) -> (u8, bool, bool, bool) {
    let pair = ((-Going(1, gone)).0 + 1, gone.replace(false));
    let mut sum = 1;
    let of = |n| Going(n, gone);
    let whole = (!(of(3).0 > 2), gone.replace(false));
    sum += of(sum).0;
    (pair.0 + sum, pair.1, whole.0, whole.1)
}

fn borrowed(values: &Mutex<Vec<i32>>, cell: &RefCell<i32>) -> bool {
    if values.lock().unwrap().len() > 2 && *cell.borrow() < 9 {
        *cell.borrow_mut() += 1;
        values.lock().unwrap().push(7);
        return values.lock().unwrap()[0] == 1;
    }
    false
}

fn chained(pair: Option<(i32, i32)>, more: bool) -> i32 {
    if let Some((a, b)) = pair
        && a < b
        && more
    {
        a * b
    } else {
        0
    }
}

fn places(mut grid: [[i32; doubled(2)]; LIMIT]) -> [[i32; 4]; 3] {
    let mut next = 0;
    let mut step = || {
        next += 1;
        next
    };
    grid[1][step()] += grid[0][step()] - 5;
    grid[2][0] *= 3;
    grid[2][1] /= -2;
    grid[2][2] -= [1; 1 + 1].len() as i32;
    grid
}

fn walk(limit: u32) -> Vec<u32> {
    let mut found = Vec::new();
    let mut at = 0;
    loop {
        at += 1;
        if at > 20 {
            break;
        }
        if at % 2 == 0 {
            continue;
        }
        found.push(match at {
            n if n >= limit => n - limit,
            n => n + n,
        });
    }
    found
}

fn generic<T: PartialOrd + Copy + Debug>(a: T, b: T) -> T {
    if seen(a) <= seen(b) { a } else { b }
}

fn question(text: &str) -> Result<i32, std::num::ParseIntError> {
    Ok(text.parse::<i32>()? + "4".parse::<i32>()? * 2)
}

fn bags(mut a: Bag, b: Bag) -> (Bag, bool) {
    a += &b;
    let same = a != b;
    (a, same)
}

fn shown<T: Debug>(name: &str, work: impl FnOnce() -> T + std::panic::UnwindSafe) {
    println!("{name}");
    match catch_unwind(work) {
        Ok(value) => println!("  = {value:?}"),
        Err(_) => println!("  panicked"),
    }
}

fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    shown("arithmetic", || (arithmetic(9, 4), arithmetic(-3, 8)));
    shown("overflow", || mixed(255, usize::MAX - 254));
    shown("mixed", || (mixed(3, 4), mixed(0, 1)));
    shown("text", || text("you"));
    for bits in 0..8 {
        let bit = |n: u8| bits & (1 << n) != 0;
        shown("lazy", || lazy(bit(0), bit(1), bit(2)));
        shown("joined", || joined(bit(0), bit(1), bit(2)));
    }
    shown("locked", || {
        [vec![], vec![1], vec![1, 2, 3]].map(|values| locked(&Mutex::new(values)))
    });
    shown("watched", || {
        let count = RefCell::new(0);
        let of = |value| Watched(value, &count);
        [(1, 2), (2, 2), (3, 2)].map(|(a, b)| watched(&of(a), &of(b)))
    });
    shown("added", || {
        let mut all = [5, 6];
        added(&mut all, &[3, 4]);
        all
    });
    shown("nested", || nested(&RefCell::new(4)));
    shown("unspaced", || (unspaced(3, &4), unspaced(4, &4)));
    shown("known", || (known(1, 0), known(3, 3)));
    shown("inferred", || {
        inferred(Instant::now(), Duration::from_secs(2), false)
    });
    shown("told", || {
        told_by_the_operator(Instant::now(), Duration::from_secs(2))
    });
    shown("told by a reference", told_by_a_reference);
    shown("packed", packed);
    shown("going", || going(&Cell::new(false)));
    shown("borrowed", || {
        let (values, cell) = (Mutex::new(vec![1, 2, 3]), RefCell::new(8));
        let first = borrowed(&values, &cell);
        (first, borrowed(&values, &cell), values, cell)
    });
    shown("chained", || {
        [Some((2, 3)), Some((3, 3)), None].map(|pair| chained(pair, FLAG))
    });
    shown("places", || places([[8, 7, 6, 5], [4, 3, 2, 1], [9, 8, 7, 6]]));
    shown("walk", || walk(9));
    shown("generic", || (generic("b", "a"), generic(1.5, f64::NAN)));
    shown("question", || (question("3"), question("x")));
    shown("bags", || bags(Bag(vec![1, 2]), Bag(vec![2])));
    shown("meters", || Meters(1.0) + Meters(2.5) == Meters(3.5));
    shown("mask", || !Mask(5));
}
