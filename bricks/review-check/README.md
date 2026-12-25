# review-check

**Job:** for each bot that has it on (off at first), the person gets the bot's answers in the Inbox to look at. "Looks good" closes one. "Needs work" sends the bot back to it with the person's words.

When another bot asked for the work, that bot looks it over: `team-runner` tells it to.

| Contract | |
|---|---|
| Provides `review.items/v1` | `ReviewCheck`: `set`, `open`, `answer` |
| Uses | `turn.run/v1`, `crew.*` |
| Publishes | `review.changed` |

The host passes on `turn.finished` of turns that the person started, and puts `is_on` into `BotCard::review`.

**Tables:** `review_check_bots`, `review_check_items`.

**Remove it:** give every `BotCard` `review: false`.
