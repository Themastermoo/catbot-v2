# crew-port

**Job:** the contracts that teamwork and automation bricks share with their host. Types, traits and small text helpers. No storage, no HTTP, no AI.

| Contract | Trait | Given by |
|---|---|---|
| `crew.bots/v1` | `CrewPort` | host, from the brick that keeps the bots |
| `crew.chats/v1` | `ChatDeskPort` | host, from the brick that keeps the chats |
| `crew.steer/v1` | `SteerPort` | host, from the brick that runs turns |
| `crew.news/v1` | `NewsPort` | `inbox` |
| `crew.events/v1` | `EventPort` | host, onto its event bus |
| `job.run/v1` | `JobRunPort` | `job-runs` |
| `crew.arrivals/v1` | `ArrivalsPort` | `automation-hub`; the email and app bricks call it |
| `channel.say/v1` | `ChannelSayPort` | `automation-hub` |

`TurnSlot` holds the host's `TurnRunnerPort`. Until the host puts one in, the bricks keep their work queued.

`fence` marks words from outside Catbot. Its tag has a random part, so the words cannot close it.

The `stand-in` feature gives fakes for tests.

A brick never holds the ledger while it calls one of these traits: the host may need the ledger to answer.

**Tables:** none.

**Remove it:** remove the bricks in the table first.
