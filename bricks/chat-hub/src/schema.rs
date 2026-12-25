//! The tables of the `chat` block, one revision after another.

use sql_ledger::SqlMigration;

pub const SQL_BLOCK_ID: &str = "chat";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create bot_profiles, chat_threads, and chat_messages tables".into(),
        sql: "CREATE TABLE IF NOT EXISTS bot_profiles (
                  bot_id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  title TEXT NOT NULL DEFAULT '',
                  instructions TEXT NOT NULL DEFAULT '',
                  default_slot_id TEXT,
                  color TEXT NOT NULL DEFAULT '#2dd4bf',
                  source TEXT NOT NULL DEFAULT 'v2',
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS chat_threads (
                  thread_id TEXT PRIMARY KEY,
                  bot_id TEXT NOT NULL REFERENCES bot_profiles(bot_id) ON DELETE CASCADE,
                  title TEXT NOT NULL,
                  created_at TEXT NOT NULL,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS chat_messages (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  thread_id TEXT NOT NULL REFERENCES chat_threads(thread_id) ON DELETE CASCADE,
                  role TEXT NOT NULL,
                  sender TEXT NOT NULL,
                  content TEXT NOT NULL,
                  slot_id TEXT,
                  prompt_tokens INTEGER NOT NULL DEFAULT 0,
                  cached_tokens INTEGER NOT NULL DEFAULT 0,
                  completion_tokens INTEGER NOT NULL DEFAULT 0,
                  tool_trace_json TEXT,
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_chat_messages_thread
                  ON chat_messages(thread_id, id);"
            .into(),
    },
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 2,
        description: "create chat_v1_import_map for idempotent V1 conversation/message/attachment import"
            .into(),
        sql: "CREATE TABLE IF NOT EXISTS chat_v1_import_map (
                  v1_kind TEXT NOT NULL,
                  v1_id TEXT NOT NULL,
                  v2_id TEXT NOT NULL,
                  imported_at TEXT NOT NULL,
                  PRIMARY KEY (v1_kind, v1_id)
              );"
            .into(),
    },
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 3,
        description: "add bot mascot mark plus bot_teams and bot_team_members tables".into(),
        sql: "ALTER TABLE bot_profiles ADD COLUMN mark TEXT NOT NULL DEFAULT 'cat-head';
              CREATE TABLE IF NOT EXISTS bot_teams (
                  team_id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  chief_bot_id TEXT,
                  color TEXT NOT NULL DEFAULT 'teal',
                  instructions TEXT NOT NULL DEFAULT '',
                  sort_order INTEGER NOT NULL DEFAULT 0,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS bot_team_members (
                  team_id TEXT NOT NULL REFERENCES bot_teams(team_id) ON DELETE CASCADE,
                  bot_id TEXT NOT NULL REFERENCES bot_profiles(bot_id) ON DELETE CASCADE,
                  sort_order INTEGER NOT NULL DEFAULT 0,
                  PRIMARY KEY (team_id, bot_id)
              );"
            .into(),
    },
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 4,
        description: "add per-bot V1 engine/model/effort/approval/folders/backups/customized fields and thread_checkpoints".into(),
        sql: "ALTER TABLE bot_profiles ADD COLUMN engine_id TEXT NOT NULL DEFAULT 'ollama';
              ALTER TABLE bot_profiles ADD COLUMN model TEXT;
              ALTER TABLE bot_profiles ADD COLUMN effort TEXT;
              ALTER TABLE bot_profiles ADD COLUMN approval_mode TEXT NOT NULL DEFAULT 'default';
              ALTER TABLE bot_profiles ADD COLUMN workspace_dir TEXT;
              ALTER TABLE bot_profiles ADD COLUMN extra_folders_json TEXT NOT NULL DEFAULT '[]';
              ALTER TABLE bot_profiles ADD COLUMN codex_access INTEGER NOT NULL DEFAULT 1;
              ALTER TABLE bot_profiles ADD COLUMN backups_json TEXT NOT NULL DEFAULT '[]';
              ALTER TABLE bot_profiles ADD COLUMN v2_customized INTEGER NOT NULL DEFAULT 0;
              CREATE TABLE IF NOT EXISTS thread_checkpoints (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  thread_id TEXT NOT NULL REFERENCES chat_threads(thread_id) ON DELETE CASCADE,
                  bot_id TEXT NOT NULL,
                  workspace_dir TEXT NOT NULL,
                  before_commit TEXT NOT NULL,
                  after_commit TEXT,
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_thread_checkpoints_thread
                  ON thread_checkpoints(thread_id, id);"
            .into(),
    },
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 5,
        // Older rows keep store = '': their ids are commits in the person's own repository, so
        // an undo must never use them.
        description: "keep checkpoints in Catbot's own store, with what changed and undo state".into(),
        sql: "ALTER TABLE thread_checkpoints ADD COLUMN store TEXT NOT NULL DEFAULT '';
              ALTER TABLE thread_checkpoints ADD COLUMN files_json TEXT NOT NULL DEFAULT '[]';
              ALTER TABLE thread_checkpoints ADD COLUMN undone INTEGER NOT NULL DEFAULT 0;
              ALTER TABLE thread_checkpoints ADD COLUMN undo_point TEXT;"
            .into(),
    },
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 6,
        // Older chats count as named by the person (named = 1), so no name is changed.
        description: "chats: archive, Main, folders, drafts, summaries, sessions, the queue; messages: files, reactions, turns".into(),
        sql: "ALTER TABLE chat_threads ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;
              ALTER TABLE chat_threads ADD COLUMN is_main INTEGER NOT NULL DEFAULT 0;
              ALTER TABLE chat_threads ADD COLUMN folder TEXT NOT NULL DEFAULT '';
              ALTER TABLE chat_threads ADD COLUMN draft TEXT NOT NULL DEFAULT '';
              ALTER TABLE chat_threads ADD COLUMN named INTEGER NOT NULL DEFAULT 1;
              ALTER TABLE chat_threads ADD COLUMN origin_key TEXT;
              ALTER TABLE chat_threads ADD COLUMN summary TEXT;
              ALTER TABLE chat_threads ADD COLUMN summary_through INTEGER NOT NULL DEFAULT 0;
              ALTER TABLE chat_threads ADD COLUMN context_json TEXT;
              CREATE UNIQUE INDEX idx_chat_threads_origin ON chat_threads(bot_id, origin_key) WHERE origin_key IS NOT NULL;
              ALTER TABLE chat_messages ADD COLUMN attachments_json TEXT NOT NULL DEFAULT '[]';
              ALTER TABLE chat_messages ADD COLUMN reactions_json TEXT NOT NULL DEFAULT '[]';
              ALTER TABLE chat_messages ADD COLUMN untold_json TEXT NOT NULL DEFAULT '[]';
              ALTER TABLE chat_messages ADD COLUMN notices_json TEXT NOT NULL DEFAULT '[]';
              ALTER TABLE chat_messages ADD COLUMN turn_id TEXT;
              ALTER TABLE chat_messages ADD COLUMN stopped_early INTEGER NOT NULL DEFAULT 0;
              ALTER TABLE thread_checkpoints ADD COLUMN turn_id TEXT;
              ALTER TABLE thread_checkpoints ADD COLUMN untold INTEGER NOT NULL DEFAULT 0;
              ALTER TABLE bot_profiles ADD COLUMN context_tokens INTEGER;
              CREATE TABLE chat_sessions (
                  thread_id TEXT NOT NULL REFERENCES chat_threads(thread_id) ON DELETE CASCADE,
                  engine_id TEXT NOT NULL,
                  session_id TEXT NOT NULL,
                  through INTEGER NOT NULL,
                  PRIMARY KEY (thread_id, engine_id)
              );
              CREATE TABLE chat_turn_queue (
                  seq INTEGER PRIMARY KEY AUTOINCREMENT,
                  turn_id TEXT NOT NULL UNIQUE,
                  thread_id TEXT NOT NULL REFERENCES chat_threads(thread_id) ON DELETE CASCADE,
                  bot_id TEXT NOT NULL,
                  message_id INTEGER NOT NULL,
                  state TEXT NOT NULL,
                  engine_id TEXT,
                  model TEXT,
                  origin_json TEXT NOT NULL,
                  survives INTEGER NOT NULL,
                  partial TEXT NOT NULL DEFAULT '',
                  created_at TEXT NOT NULL
              );
              CREATE INDEX idx_chat_turn_queue_thread ON chat_turn_queue(thread_id, seq);"
            .into(),
    },
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 7,
        description: "what a line in a chat is about".into(),
        sql: "ALTER TABLE chat_messages ADD COLUMN detail_json TEXT;".into(),
    },
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 8,
        description: "a bot's own picture".into(),
        sql: "ALTER TABLE bot_profiles ADD COLUMN picture_asset TEXT;".into(),
    }]
}
