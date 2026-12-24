# Security Policy

## Core Invariants

- **Loopback-only home host:** `catbot-server` listens on `127.0.0.1` only. Remote access uses a separate paired-key door over Tailscale Funnel.
- **Fail-closed approvals:** Sensitive commands, edits, and budgeted autonomous runs require explicit user approval (`approval-port`). Untrusted attachments and external outputs are fenced before model ingestion.
- **No secrets in repo or logs:** Never commit credentials, keys, tokens, or runtime databases.
- **Out-of-process expansion boundary:** Expansions authenticate with per-run loopback keys (`x-catbot-expansion-key` / `x-catbot-expansion-token`) and never inherit Catbot's secret environment variables.
- **Computer-driving safety:** Desktop actuation must enforce an independent OS-thread kill switch and a `[safety].blocked_apps` blacklist before screen capture or input injection.
