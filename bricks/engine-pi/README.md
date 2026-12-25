# engine-pi

**Job:** `engine.turn/v1` on Pi (`pi --mode rpc`), with the person's own models and keys.

- Pi asks nothing on its own. Catbot's extension (`src/catbot-pi.ts`) stops each step that would change something and
  asks through Pi's own question, which comes here and goes to `approval.ask/v1`. It also gives Pi Catbot's tools, and
  refuses changes in read-only folders at every level.
- `--no-approve`: files a bot leaves in its own folder are never loaded as extensions.
- Sessions are in `<catbot>/agents/pi/bots/<bot>/sessions`. A lost one starts again with the chat so far.
- Pi's `registerMcpServer` starts a program, so Catbot's tools need `engine-bridge`'s helper.
- Pi can't take words into a running turn here: `Steering::send` answers false.
- `models`: `pi --list-models`.

Tables: none. Remove it from `engine-hub`, then delete the folder.
