# engine-kit

**Job:** parts the engine drivers share, so each is written once.

- `Workspace`: a bot's folders, links followed. `resolve` to change a file, `resolve_read` to read one.
- `Homes`: Catbot's folder, the person's home, and where programs are. Tests use `Homes::at`, which reads no environment.
- `command`, `until_cancelled`, `AbortOnDrop`, `read_stderr_tail`, `PrivateDir`: a program that ends with its turn.
- `RpcLink`: JSON-RPC over a program's input and output.
- `Speaker`: turn events, and the reply as one text. `Asker`: `approval.ask/v1` for a step or a question.
- `StreamLines`: lines from HTTP chunks. `first_prompt`: what a new session is told.

Contracts used: `engine.turn/v1`, `turn.events/v1`, `approval.ask/v1`. Tables: none.
To remove it, remove the drivers first.
