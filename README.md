# Catbot V2

A team of AI bots that you chat with, on your own computer.

> **Early preview (0.1 alpha).** Catbot V2 works, but it changes often. Expect rough edges.

## Get Catbot V2

Download it from the [latest release](https://github.com/Themastermoo/catbot-v2/releases/latest):

| Your computer | Download | Then |
|---|---|---|
| **Windows 10 or 11** | `catbot-v2-<version>-windows-x86_64.zip` | Unzip it and open `Install.cmd`. It installs Catbot V2 for you only and adds a Desktop and Start Menu shortcut. No administrator is needed. Until Catbot V2 is signed, Windows can say "Windows protected your PC": choose **More info**, then **Run anyway**. |
| **Linux** (x86-64) | `catbot-v2-<version>-linux-x86_64.tar.gz` | Unpack it, run `./install.sh`, then open Catbot V2 from the application menu or Desktop. No sudo or Rust toolchain is needed. Tested minimum: Ubuntu 24.04 / glibc 2.39 or newer (x86-64). It needs WebKitGTK 4.1 (on Ubuntu, Kubuntu, Mint and Debian: `sudo apt install libwebkit2gtk-4.1-0`). |
| **macOS** (Apple Silicon & Intel) | `catbot-v2-<version>-macos-arm64.zip` / `catbot-v2-<version>-macos-x86_64.zip` | Unzip it and drag **Catbot V2.app** into **Applications**. Requires macOS 13 or newer. Unsigned alpha build (untested on real Mac hardware): on first launch, right-click **Catbot V2.app** and choose **Open** (on macOS Sequoia 15+, also click **Open Anyway** in **System Settings › Privacy & Security** if prompted). |
| **Android** | `catbot-v2-<version>-android.apk` | This is a companion app: it connects to Catbot V2 on your computer. Open the file on the phone and allow installs from your browser when asked. Then pair it in Catbot V2 from the **Remote** card. |

Open Catbot V2 and a short tour shows you around. Pick an AI for your first bot, and start to chat.

## What Catbot V2 is

Catbot V2 is one desktop app for a whole team of AI helpers. Each bot has a name, a job and its own instructions. You talk to each bot in its own chat, or to a whole team in a team chat.

The bots do real work on your computer. They read and change files in the folders you give them, run commands, keep notes, and hand work to each other. Catbot V2 asks you first before a bot does something you have not allowed.

## How it works

1. **Pick an AI for each bot.** Catbot V2 knows 31 AIs in three groups:
   - **Signed in with an account:** Claude Code, Codex and your ChatGPT plan, Antigravity, Grok CLI, Copilot, Cursor, Kimi and more. You use the subscription you already pay for.
   - **API keys:** Anthropic, OpenAI, Gemini, Grok, Groq, Mistral, DeepSeek, OpenRouter and more.
   - **On this computer:** Ollama and LM Studio. Nothing leaves your computer.

   Give each bot a list of backup AIs. When one AI is at its limit, the next one answers.
2. **Make bots and teams.** Group bots into teams. Each team has a team chat, a lead who answers first, a shared note and shared files. A Chief of Staff bot can take a job, hand parts to the right bots and give you one answer.
3. **Give them your projects.** The Projects card shows your project folders. Give a project to a bot or a team, and add tasks to it.
4. **Stay in control.** Each bot has an approval level. Catbot V2 keeps a checkpoint before each bot turn, so you can undo what a bot changed. The Inbox collects everything that waits for you.
5. **Let them remember.** Bots keep notes as plain Markdown files in a memory vault that you can open in Obsidian. If you keep your own notes vault, the bots can read and add to it too.

### More that it does

- **Voice:** talk to a bot with your microphone and hear the answer. Interrupt it at any time.
- **Schedules and triggers:** a bot can start at a set time, or when an event happens.
- **Connected apps:** give bots tools from MCP servers. Bots can also write email drafts and publish small web pages, but each send or page waits for your approval.
- **Your phone:** pair the Android app, or a second PC, and use Catbot V2 from away from home through Tailscale.
- **Updates you can undo:** a new version shows a banner. Settings › Updates & Recovery goes back to an earlier version.
- **Catbot Studio V2:** an optional companion for image, video and voice work with ComfyUI, which opens beside your chats.

## Why use Catbot V2

- **Your computer, your data.** Your chats, notes, keys and history stay on your computer. Catbot V2 answers only to its own window and to programs on your computer. Websites cannot reach it.
- **One place for every AI.** Use the AIs you already have, side by side. You do not need a new subscription.
- **A team, not a single chat.** Bots with clear jobs hand work to each other, so a large job gets done in parts.
- **Local models, done well.** Catbot V2 runs local models on one or two graphics cards and shares the memory between them.
- **Free and open.** Apache-2.0. Read the code, change it and build it yourself.

## For developers

Catbot V2 is written in Rust. It is a thin foundation with independent Rust and SQL "bricks", one for each feature. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the full list.

```sh
cargo test --workspace
cargo run -p catbot-cli -- doctor   # check this computer: AIs, graphics cards, folders
cargo run -p catbot-app             # start the desktop app
```

On Linux, `./scripts/install-app.sh` builds the app and adds it to your application menu and Desktop.

See [CONTRIBUTING.md](CONTRIBUTING.md) to help, and [SECURITY.md](SECURITY.md) to report a security problem.

## License

Apache-2.0 (see [LICENSE](LICENSE)). Catbot Studio V2 is a separate program under AGPL-3.0. It connects to Catbot V2 only on your own computer.
