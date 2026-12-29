// Added by `mutfork run --engine midtest`, in the VM alone. All mutants are in
// this build, each behind `hit`, and at most one of them is ever on.
#![allow(warnings, clippy::all)]

use std::io::{Read, Result, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// The mutant that is on in this process, or 0 while none is known to be.
static ACTIVE: AtomicU32 = AtomicU32::new(0);
const NEVER: AtomicBool = AtomicBool::new(false);
/// The mutants this process went past while none was on.
static PASSED: [AtomicBool; COUNT + 1] = [NEVER; COUNT + 1];

/// Whether to be this mutant from here on. The first time in a process that it
/// would make a difference, this stands still until the agent knows.
#[inline]
pub(crate) fn hit(mutant: u32) -> bool {
    match ACTIVE.load(Ordering::Acquire) {
        0 if PASSED[mutant as usize].load(Ordering::Acquire) => false,
        0 => ask(mutant),
        active => active == mutant,
    }
}

#[cold]
fn ask(mutant: u32) -> bool {
    match answer(mutant) {
        Ok(0) => {
            PASSED[mutant as usize].store(true, Ordering::Release);
            false
        }
        Ok(active) => {
            ACTIVE.store(active, Ordering::Release);
            active == mutant
        }
        // To go on either way would be a guess, and its verdict worth nothing.
        Err(error) => {
            // The agent looks for both of these, so that nobody takes what follows for
            // a failed test. Not `eprintln!`: a test's own output goes when it aborts.
            let said = format!("{CRY}: {error}\n");
            let _ = std::io::stderr().write_all(said.as_bytes());
            // It needs no file descriptor: the tests may have used up theirs.
            let _ = std::fs::create_dir(format!("{}{UNANSWERED}", socket().display()));
            std::process::abort();
        }
    }
}

fn socket() -> PathBuf {
    std::env::var_os("MUTFORK_HOOK").map_or(SOCKET.into(), PathBuf::from)
}

fn answer(mutant: u32) -> Result<u32> {
    let mut agent = UnixStream::connect(socket())?;
    agent.write_all(&mutant.to_le_bytes())?;
    let mut active = [0; 4];
    agent.read_exact(&mut active)?;
    Ok(u32::from_le_bytes(active))
}

/// An operand, to ask whether its type is [`Pure`].
pub(crate) struct Operand<'a, T: ?Sized>(pub(crate) &'a T);

/// Types whose comparison runs no code but the compiler's and the standard
/// library's: to do it twice changes nothing.
pub(crate) trait Pure {}

macro_rules! pure {
    ($($type:ty)*) => { $(impl Pure for $type {})* };
}
pure! {
    () u8 u16 u32 u64 u128 usize i8 i16 i32 i64 i128 isize f32 f64 bool char str String
}
impl<T: Pure + ?Sized> Pure for &T {}
impl<T: Pure + ?Sized> Pure for &mut T {}

// Of these two methods Rust takes the first where it can, as it needs no reference
// to the reference. In a generic function it takes the second, whatever the type
// turns out to be.
pub(crate) trait IsPure {
    fn pure(&self) -> bool {
        true
    }
}
impl<T: Pure + ?Sized> IsPure for Operand<'_, T> {}

pub(crate) trait MayBePure {
    fn pure(&self) -> bool {
        false
    }
}
impl<T: ?Sized> MayBePure for &Operand<'_, T> {}

// Each takes its operands once, in the order Rust does, and keeps what they borrow
// for as long as the operator does.

/// Where both forms may be worked out, there is a mutant only if they differ.
macro_rules! compare {
    ($mutant:literal, $a:expr, $from:tt $to:tt, $b:expr) => {
        match (&$a, &$b) {
            (a, b) => {
                #[allow(unused_imports)]
                use $crate::__mutfork::{IsPure as _, MayBePure as _};
                let pure = (&$crate::__mutfork::Operand(a)).pure()
                    && (&$crate::__mutfork::Operand(b)).pure();
                if !(pure && (*a $from *b) == (*a $to *b)) && $crate::__mutfork::hit($mutant) {
                    *a $to *b
                } else {
                    *a $from *b
                }
            }
        }
    };
}

/// The numbers of the language, and `bool`. All their operators are there for the same
/// types and give the same, so what the compiler takes an operand for is the same with
/// each of them. Of other types it may take another one for the mutant, or none, or run
/// other code when an operand goes. A reference is such a type too: what `&x.into()` is
/// comes from the operator, as `u8 + &_` leaves only `&u8`, and a project may have its
/// own `u8 - &_`. Such a mutant does not build here, and gets a build of its own.
pub(crate) trait Plain {}

macro_rules! plain {
    ($($type:ty)*) => { $(impl Plain for $type {})* };
}
plain! { u8 u16 u32 u64 u128 usize i8 i16 i32 i64 i128 isize f32 f64 bool }

pub(crate) fn plain<T: Plain>(_: &T) {}

macro_rules! compute {
    ($mutant:literal, $a:expr, $from:tt $to:tt, $b:expr) => {
        match ($a, $b) {
            (a, b) => {
                $crate::__mutfork::plain(&a);
                $crate::__mutfork::plain(&b);
                if $crate::__mutfork::hit($mutant) { a $to b } else { a $from b }
            }
        }
    };
}

/// Asked before the operands, whose order depends on their types.
macro_rules! assign {
    ($mutant:literal, $a:expr, $from:tt $to:tt, $b:expr) => {{
        // Never runs, and never gets to what follows: nothing is moved here. Of copies,
        // as there is no reference to a field of a packed struct.
        if false {
            $crate::__mutfork::plain(&{ $a });
            $crate::__mutfork::plain(&{ $b });
            loop {}
        }
        if $crate::__mutfork::hit($mutant) { $a $to $b } else { $a $from $b }
    }};
}

/// Asked before the right side, which one of the two forms does not run. What the
/// left side borrows is given back before that, as by `&&`: an `if` does so too.
macro_rules! decide {
    ($mutant:literal, $a:expr, $from:tt $to:tt, $b:expr) => {
        match [if $a { true } else { false }] {
            [a] => if $crate::__mutfork::hit($mutant) { a $to $b } else { a $from $b },
        }
    };
}

macro_rules! negate {
    ($mutant:literal, $a:expr) => {
        match $a {
            a => {
                $crate::__mutfork::plain(&a);
                if $crate::__mutfork::hit($mutant) { a } else { !a }
            }
        }
    };
}

macro_rules! literal {
    ($mutant:literal, $from:tt $to:tt) => {
        if $crate::__mutfork::hit($mutant) { $to } else { $from }
    };
}

pub(crate) use {assign, compare, compute, decide, literal, negate};
