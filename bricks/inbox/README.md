# inbox

**Job:** one list of all that waits for the person: questions, things that need fixing, reviews and news.

A question goes when it is answered. A thing to fix goes when it works again. News stays for 30 days (500 items at most). An item with a key replaces the open one with the same key.

| Contract | |
|---|---|
| Provides `crew.news/v1` | `NewsPort`: other bricks file items here |
| Provides `inbox.items/v1` | `list`, `count`, `mark_read`, `mark_all_read`, `dismiss` |
| Provides `bot.tools/v1` | `message_person`, at most 10 an hour from one chat |
| Publishes | `inbox.changed` `{item, count}` |

The host passes on `ask.opened` and `ask.closed`. After a restart it calls `ask_opened` for the questions that still wait.

**Tables:** `inbox_items`.

**Remove it:** give the other bricks `NoNews`.
