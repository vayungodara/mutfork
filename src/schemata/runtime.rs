// Added by `mutfork run --engine midtest`, in the VM alone. All mutants are in
// this build, each behind `hit`, and at most one of them is ever on.
#![allow(warnings, clippy::all)]

use std::io::{Read, Result, Write};
use std::os::unix::net::UnixStream;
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
            eprintln!("mutfork: the agent of this VM does not answer: {error}");
            std::process::abort();
        }
    }
}

fn answer(mutant: u32) -> Result<u32> {
    let socket = std::env::var_os("MUTFORK_HOOK");
    let mut agent = UnixStream::connect(socket.unwrap_or(SOCKET.into()))?;
    agent.write_all(&mutant.to_le_bytes())?;
    let mut active = [0; 4];
    agent.read_exact(&mut active)?;
    Ok(u32::from_le_bytes(active))
}

// Each takes its operands once, in the order Rust does, and keeps what they
// borrow until the end of the whole expression, as an operator does.

/// Both forms are worked out, and only where they differ is there a mutant.
macro_rules! compare {
    ($mutant:literal, $a:expr, $from:tt $to:tt, $b:expr) => {
        match (&$a, &$b) {
            (a, b) => {
                let (from, to) = (*a $from *b, *a $to *b);
                if from != to && $crate::__mutfork::hit($mutant) { to } else { from }
            }
        }
    };
}

macro_rules! compute {
    ($mutant:literal, $a:expr, $from:tt $to:tt, $b:expr) => {
        match ($a, $b) {
            (a, b) => if $crate::__mutfork::hit($mutant) { a $to b } else { a $from b },
        }
    };
}

macro_rules! assign {
    ($mutant:literal, $a:expr, $from:tt $to:tt, $b:expr) => {
        match $b {
            b => if $crate::__mutfork::hit($mutant) { $a $to b } else { $a $from b },
        }
    };
}

/// Asked before the right side, which one of the two forms does not run.
macro_rules! decide {
    ($mutant:literal, $a:expr, $from:tt $to:tt, $b:expr) => {
        match $a {
            a => if $crate::__mutfork::hit($mutant) { a $to $b } else { a $from $b },
        }
    };
}

macro_rules! negate {
    ($mutant:literal, $a:expr) => {
        match $a {
            a => if $crate::__mutfork::hit($mutant) { a } else { !a },
        }
    };
}

macro_rules! literal {
    ($mutant:literal, $from:tt $to:tt) => {
        if $crate::__mutfork::hit($mutant) { $to } else { $from }
    };
}

pub(crate) use {assign, compare, compute, decide, literal, negate};
