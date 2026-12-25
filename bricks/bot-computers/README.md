# bot-computers

**Job:** a computer for each bot: a small Linux desktop with a browser, in a container on this computer (Podman or Docker).

- **Provides:** `computers.box/v1`, and `bot.tools/v1` through `ComputerTools`: `computer_run`, `computer_screen`, `computer_open`, `computer_ask_help`, and `secret_to_file` where the bot may use secrets.
- **Needs:** `sql.pool/v1`, `approval.ask/v1` (for `computer_ask_help`), a `KeepScreen` that puts a screenshot on the Asset Bus, and a `SecretSource` (or `NoSecrets`).
- **Asks:** nothing inside the box: running, clicking and browsing there are free. Nothing of the person's is in it, and no folder of theirs is mounted.
- **The internet:** `open`, `listed` (only the sites given) or `offline`. The last two put the box on a network with no way out, beside a gate that carries its screen and lets the listed sites through.
- **Lifetime:** the image is built the first time a computer starts (a few minutes). Files stay between starts. Reset throws the box away. One that nobody used or watched for 30 minutes is stopped.
- **Watching:** the live view's files come out of the image once, when it is built, so nothing a bot does can change the page that runs at Catbot's address. The host carries the screen's websocket to `Computers::screen_port`.
- **Holding:** while the person holds a computer, the bot's calls wait, for two hours at most.
- **Tables:** `computers_boxes` (block `computers`).
- **Remove it:** take its lines out of `assembly.rs`, `tool_wiring.rs` and `routes/tools.rs`. The containers are named `catbot2-computer-…`.
