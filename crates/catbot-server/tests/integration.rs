//! Consolidated catbot-server integration test suite.
//!
//! Keeping non-env-mutating integration tests in one binary avoids linking 8 separate copies of
//! `catbot-server` on every Cargo build hash. `computers.rs` and `restart.rs` stay separate
//! because they mutate process-wide environment variables (`std::env::set_var`).

mod stand_in;

#[path = "suite/chat.rs"]
mod chat;
#[path = "suite/codex_and_notes.rs"]
mod codex_and_notes;
#[path = "suite/page.rs"]
mod page;
#[path = "suite/recovery.rs"]
mod recovery;
#[path = "suite/team.rs"]
mod team;
#[path = "suite/teams.rs"]
mod teams;
#[path = "suite/tools.rs"]
mod tools;
#[path = "suite/whole_path.rs"]
mod whole_path;
