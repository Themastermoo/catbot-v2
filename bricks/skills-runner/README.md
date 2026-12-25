# skills-runner

**Job:** skills. Written ones (a folder with a `SKILL.md`) tell a bot how to do a job. Script skills run fixed steps and can go on after a failed step.

- **Provides:** `skills.catalog/v1`, `skills.run/v1`, and `bot.tools/v1` through `SkillTools`: `skill_read`, `skill_offer`, `skill_run`.
- **For the chat:** `SkillLibrary::instructions_for(bot)` goes into the bot's instructions. `SkillLibrary::command(bot, text)` turns `/name request` into the words the bot reads.
- **Needs:** `sql.pool/v1`, `approval.check/v1` (batch install), `approval.ask/v1`.
- **Asks:** saving an offered skill (the card shows all of it) and running a script skill (the card shows every step). A step marked as a gate asks again. "Always" is for the steps as they are; a changed script asks again. Reading asks nothing.
- **Imported skills are off** until the person switches them on. So is a folder that something else put in the library.
- **Steps:** a command cut into words, never a shell line, or `METHOD https://...`. A step gets none of Catbot's keys.
- **Keeps:** `<home>/skills/<name>/`. Tables (block `skills`): `skills_registry`, `skills_runs`, `skills_step_state`, `skills_library`.
- **Remove it:** take its lines out of `assembly.rs`, `tool_wiring.rs` and `routes/tools.rs`. The folders and rows stay.
