# context-fit

**Job:** decides how a chat request is made to fit a model's memory. A calculation: no AI, no
storage, no clock.

**Input:** messages in the chat-completions shape (`role`, `content`, `tool_calls`,
`tool_call_id`), the tools as JSON, and a `Fit` (tokens the model holds, bytes per token).

**Order of use:** `fold_old_steps` (keep 3), `plan_summary` + `summary_request` (the caller asks
the AI), `fold_old_steps` (keep 1), `cut_newest_result`. The instructions, the tools and the
person's latest message are never shortened.

**Tables:** none. **To remove it:** drop the calls in chat-hub's runner; long chats then fail when
the AI refuses them.
