//! Parts the engine drivers share. No driver, no catalogue, no storage.

mod asker;
mod folders;
mod homes;
mod process;
mod prompt;
mod rpc;
mod speaker;
mod stream_lines;

pub use asker::{Asker, Decision, REFUSED_NEXT_STEP};
pub use folders::Workspace;
pub use homes::Homes;
pub use process::{AbortOnDrop, PrivateDir, command, read_stderr_tail, truncate_output, until_cancelled, write_private};
pub use prompt::{first_prompt, resumed_prompt};
pub use rpc::RpcLink;
pub use speaker::{Speaker, summary};
pub use stream_lines::StreamLines;

/// Whether words say that a sign-in is missing or has run out.
pub fn says_sign_in(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["/login", "log in", "logged in", "login", "sign in", "signed in", "signed out", "oauth", "unauthorized", "authentication", "credential", "api key", "auth.json", "token expired", "token has expired", "refresh token", " 401"]
        .iter()
        .any(|w| lower.contains(w))
}

/// Whether words say that the AI is out of reach or failing on its side.
pub fn says_down(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["couldn't reach", "stopped answering", "overloaded", "timed out", "timeout", "connection refused", "connection reset", "connection error", "service unavailable", "internal server error", "bad gateway", "error sending request", "api error: 5", "answered 5", "status 5"]
        .iter()
        .any(|w| lower.contains(w))
}

/// The kind of a program's failure, from its words. A limit is told apart by the hub.
pub fn kind_of(text: &str) -> engine_port::FailureKind {
    use engine_port::FailureKind;
    if says_down(text) {
        FailureKind::Unavailable
    } else if says_sign_in(text) {
        FailureKind::NotSignedIn
    } else {
        FailureKind::Failed
    }
}
