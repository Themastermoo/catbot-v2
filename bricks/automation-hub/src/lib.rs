//! Channels where bots and the person talk (`team.channels/v1`), and triggers: when something
//! happens, a bot does something (`automation.triggers/v1`).
//!
//! - [`Channels`] keeps the channels and lets their bots answer.
//! - [`Triggers`] keeps the triggers and takes in webhooks, events, mail and app events.

use sql_ledger::SqlMigration;

mod channel_store;
mod talk;
mod trigger_store;
mod trigger_tools;
mod triggers;

pub use channel_store::{Channel, ChannelMessage, OldJob};
pub use talk::Channels;
pub use trigger_store::{Trigger, TriggerKind};
pub use triggers::{HookCall, HookRefusal, Triggers};

pub const HUB_CONTRACT: &str = "automation.triggers/v1";
pub const CHANNELS_CONTRACT: &str = "team.channels/v1";
pub const SQL_BLOCK_ID: &str = "automation";

pub fn migrations() -> Vec<SqlMigration> {
    vec![
        SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create team channels, members, messages, triggers, and scheduled jobs tables"
            .into(),
        sql: "CREATE TABLE IF NOT EXISTS team_channels (
                  id TEXT PRIMARY KEY,
                  name TEXT NOT NULL UNIQUE,
                  topic TEXT NOT NULL DEFAULT '',
                  burst_mode INTEGER NOT NULL DEFAULT 0,
                  max_concurrency INTEGER NOT NULL DEFAULT 4,
                  max_burst_depth INTEGER NOT NULL DEFAULT 1,
                  created_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS channel_members (
                  channel_id TEXT NOT NULL REFERENCES team_channels(id) ON DELETE CASCADE,
                  bot_id TEXT NOT NULL,
                  role TEXT NOT NULL DEFAULT 'member',
                  joined_at TEXT NOT NULL,
                  PRIMARY KEY (channel_id, bot_id)
              );
              CREATE TABLE IF NOT EXISTS channel_messages (
                  id TEXT PRIMARY KEY,
                  channel_id TEXT NOT NULL REFERENCES team_channels(id) ON DELETE CASCADE,
                  sender_id TEXT NOT NULL,
                  sender_is_bot INTEGER NOT NULL DEFAULT 0,
                  body TEXT NOT NULL,
                  reply_to_id TEXT,
                  burst_root_id TEXT,
                  burst_depth INTEGER NOT NULL DEFAULT 0,
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_channel_messages_channel_created
                  ON channel_messages(channel_id, created_at ASC);
              CREATE INDEX IF NOT EXISTS idx_channel_messages_burst_root
                  ON channel_messages(burst_root_id);
              CREATE TABLE IF NOT EXISTS automation_triggers (
                  id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  on_event_topic TEXT NOT NULL,
                  payload_contains TEXT,
                  bot_id TEXT NOT NULL,
                  prompt_template TEXT NOT NULL,
                  enabled INTEGER NOT NULL DEFAULT 1,
                  cooldown_seconds INTEGER NOT NULL DEFAULT 0,
                  last_fired_at TEXT,
                  fire_count INTEGER NOT NULL DEFAULT 0,
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_automation_triggers_topic_enabled
                  ON automation_triggers(on_event_topic, enabled);
              CREATE TABLE IF NOT EXISTS scheduled_jobs (
                  id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  bot_id TEXT NOT NULL,
                  prompt TEXT NOT NULL,
                  next_run_at TEXT NOT NULL,
                  interval_seconds INTEGER,
                  enabled INTEGER NOT NULL DEFAULT 1,
                  last_run_at TEXT,
                  run_count INTEGER NOT NULL DEFAULT 0,
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_scheduled_jobs_due
                  ON scheduled_jobs(enabled, next_run_at ASC);"
            .into(),
        },
        SqlMigration {
            block_id: SQL_BLOCK_ID.into(),
            revision: 2,
            description: "channels that answer, team chats, webhooks, mail and app triggers".into(),
            sql: "ALTER TABLE team_channels ADD COLUMN instructions TEXT NOT NULL DEFAULT '';
              ALTER TABLE team_channels ADD COLUMN team_id TEXT;
              ALTER TABLE channel_messages ADD COLUMN kind TEXT NOT NULL DEFAULT 'message';
              ALTER TABLE channel_messages ADD COLUMN thread_id TEXT;
              CREATE TABLE IF NOT EXISTS channel_seats (
                  channel_id TEXT NOT NULL REFERENCES team_channels(id) ON DELETE CASCADE,
                  bot_id TEXT NOT NULL,
                  thread_id TEXT NOT NULL,
                  seen INTEGER NOT NULL DEFAULT 0,
                  PRIMARY KEY (channel_id, bot_id)
              );
              CREATE INDEX IF NOT EXISTS idx_channel_seats_thread ON channel_seats(thread_id);
              ALTER TABLE automation_triggers ADD COLUMN kind TEXT NOT NULL DEFAULT 'event';
              ALTER TABLE automation_triggers ADD COLUMN hook_hash TEXT;
              ALTER TABLE automation_triggers ADD COLUMN hook_last4 TEXT;
              ALTER TABLE automation_triggers ADD COLUMN filter_json TEXT NOT NULL DEFAULT '{}';
              ALTER TABLE automation_triggers ADD COLUMN problem TEXT;
              ALTER TABLE automation_triggers ADD COLUMN created_by TEXT NOT NULL DEFAULT 'person';
              CREATE INDEX IF NOT EXISTS idx_automation_triggers_hook ON automation_triggers(hook_hash);"
                .into(),
        },
    ]
}
