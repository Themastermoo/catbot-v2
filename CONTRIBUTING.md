# Contributing to Catbot V2

Catbot V2 follows the **Foundation + Modular Rust Bricks** architecture.

## Rules

1. **One brick, one job:** Bricks in `bricks/` must not depend on `catbot-foundation`, server routes, or UI shells. Communicate only through narrow traits and versioned contracts (`contract.name/v1`).
2. **One SQL owner per table:** Every brick that stores data owns its own SQL migrations tracked by `(block_id, revision)` in `sql-ledger`.
3. **License firewall:** Only permissive (`Apache-2.0`, `MIT`, `BSD`, `ISC`, `Zlib`) crates are allowed in `CatbotV2`. `GPL` and `AGPL` software runs out of process through `catbot-connector-sdk`.
4. **Offline deterministic tests:** Unit and contract tests must never reach the internet or a live AI model. Use mock providers behind port traits.
5. **Checks before commit:**

```sh
cargo clippy --workspace --all-targets
cargo test --workspace
```
