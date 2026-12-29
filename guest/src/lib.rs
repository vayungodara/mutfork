//! What runs inside every machine of `mutfork run --engine midtest`.
//!
//! All mutants are compiled into the tests at once, each switched off. The tests
//! ask the [`Agent`] at each place where a mutant would first make a difference,
//! and stand still until it answers. mutfork then captures the machine, and every
//! machine started from that point is told so by Virtax: the agent in it answers
//! "you are the mutant", and the one in the captured machine "go on as you were".
//! Nothing is started again for it: not the tests, not their threads, and not the
//! databases they have open transactions with.

mod agent;
mod service;

pub use agent::{Agent, Command, Event, Exited, Refused, Status};
pub use service::serve;

/// The messages of both protocols, generated from `proto/`.
pub mod proto {
    /// What mutfork asks of the agent.
    pub mod agent {
        tonic::include_proto!("mutfork.guest");
    }
    /// What Virtax's init tells every guest service.
    pub mod init {
        tonic::include_proto!("virtax.init");
    }
}

/// The name the cluster's configuration gives this guest service.
pub const SERVICE: &str = "mutfork";
/// Where the tests ask. The runtime that mutfork adds to them has the same path.
/// One that gets no answer makes a directory of this name and [`UNANSWERED`], and
/// writes [`UNANSWERED_SAID`] to its errors: either may not get through.
pub const HOOK_SOCKET: &str = "/run/mutfork/hook";
/// What the mark of a test that got no answer has after the socket's name.
pub const UNANSWERED: &str = ".unanswered";
/// What a test that got no answer says.
pub const UNANSWERED_SAID: &str = "mutfork: the agent of this VM does not answer";
/// Counted up with every change of what mutfork and the agent mean by a message. A
/// cluster keeps the agent it was given, and mutfork uses only one of its own kind.
pub const PROTOCOL: u32 = 2;
