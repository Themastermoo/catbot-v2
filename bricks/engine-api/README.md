# engine-api

**Job:** `engine.turn/v1` on chat APIs: OpenAI-style (OpenAI, xAI, Groq, Mistral, Cerebras, DeepSeek, OpenRouter,
MiniMax, Gemini, LM Studio), Anthropic's own, and Ollama's own.

- `ApiDriver::new(ApiEngine { id, name, kind, url, key, local, patience })`. One run is one answer.
- Words and thinking go to the observer as they come. Tool calls are put together from their parts and given back in
  `EngineOutcome::tool_calls`. Tool results go out in each API's own form.
- An API that refuses thinking, tools, pictures or the usage option is asked again without it.
- An answer that is cut short is carried on, at most 3 times (no limit on this computer). A stream that breaks with
  nothing said is asked again twice, then fails with `Broken`.
- A model that only says what it will do next is told to go on, at most 3 times. Then `stop_reason` is `stalled`.
- One `Usage` event for each run, equal to `EngineOutcome::usage`.
- `TooLong` says how many tokens the model holds, when the API says. Shortening the chat is the caller's job.
- `models(&ApiEngine)`: the API's own list.

Tables: none. Remove it from `engine-hub`, then delete the folder.
