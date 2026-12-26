//! The helper for this brick's tests: what a host's `main` does first.

fn main() {
    if engine_bridge::run_if_asked() {
        return;
    }
    eprintln!("start me as a turn's helper");
}
