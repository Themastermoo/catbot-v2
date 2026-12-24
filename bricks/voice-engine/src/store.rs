//! SQLite WAL persistence for the `voice` block (`voice_settings`, `voice_profiles`).

use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};

use crate::paths::{KOKORO_DEFAULT_VOICE, PIPER_DEFAULT_VOICE};
use crate::{SQL_BLOCK_ID, VoiceEngineError};

/// Returns the strictly monotonic migrations owned by the `voice` SQL block.
pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.to_string(),
        revision: 1,
        description: "create voice_settings and voice_profiles tables".to_string(),
        sql: "CREATE TABLE IF NOT EXISTS voice_settings (
                  id INTEGER PRIMARY KEY CHECK (id = 1),
                  listen_enabled INTEGER NOT NULL DEFAULT 1,
                  listen_engine TEXT NOT NULL DEFAULT 'whisper-cli',
                  listen_model TEXT NOT NULL DEFAULT 'base.en',
                  stt_endpoint TEXT,
                  auto_send INTEGER NOT NULL DEFAULT 0,
                  reply_enabled INTEGER NOT NULL DEFAULT 1,
                  reply_engine TEXT NOT NULL DEFAULT 'kokoro',
                  default_voice TEXT NOT NULL DEFAULT '3',
                  tts_endpoint TEXT,
                  first_chunk_min_chars INTEGER NOT NULL DEFAULT 4,
                  soft_clause_chars INTEGER NOT NULL DEFAULT 72,
                  max_chunk_chars INTEGER NOT NULL DEFAULT 180,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS voice_profiles (
                  bot_id TEXT NOT NULL,
                  engine TEXT NOT NULL,
                  voice_id TEXT NOT NULL,
                  speaking_rate REAL NOT NULL DEFAULT 1.0,
                  updated_at TEXT NOT NULL,
                  PRIMARY KEY (bot_id, engine)
              );"
        .to_string(),
    }]
}

/// Global voice pipeline settings persisted in `voice_settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceSettings {
    pub listen_enabled: bool,
    pub listen_engine: String,
    pub listen_model: String,
    pub stt_endpoint: Option<String>,
    pub auto_send: bool,
    pub reply_enabled: bool,
    pub reply_engine: String,
    pub default_voice: String,
    pub tts_endpoint: Option<String>,
    pub first_chunk_min_chars: usize,
    pub soft_clause_chars: usize,
    pub max_chunk_chars: usize,
    pub updated_at: String,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            listen_enabled: true,
            listen_engine: "whisper-cli".to_string(),
            listen_model: "base.en".to_string(),
            stt_endpoint: None,
            auto_send: false,
            reply_enabled: true,
            reply_engine: "kokoro".to_string(),
            default_voice: KOKORO_DEFAULT_VOICE.to_string(),
            tts_endpoint: None,
            first_chunk_min_chars: 4,
            soft_clause_chars: 72,
            max_chunk_chars: 180,
            updated_at: Utc::now().to_rfc3339(),
        }
    }
}

/// Per-bot voice override persisted in `voice_profiles`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceProfile {
    pub bot_id: String,
    pub engine: String,
    pub voice_id: String,
    pub speaking_rate: f32,
    pub updated_at: String,
}

impl VoiceProfile {
    pub fn new(
        bot_id: impl Into<String>,
        engine: impl Into<String>,
        voice_id: impl Into<String>,
    ) -> Self {
        Self {
            bot_id: bot_id.into(),
            engine: engine.into(),
            voice_id: voice_id.into(),
            speaking_rate: 1.0,
            updated_at: Utc::now().to_rfc3339(),
        }
    }
}

/// Repository helpers operating on the `voice` SQLite block inside a shared `SqlLedger`.
pub struct VoiceStore;

impl VoiceStore {
    /// Applies the `voice` block migrations via `sql-ledger`.
    pub fn apply_migrations(ledger: &mut SqlLedger) -> Result<usize, VoiceEngineError> {
        Ok(ledger.apply_migrations(&migrations())?)
    }

    /// Loads `voice_settings`, returning `VoiceSettings::default()` if not yet initialized.
    pub fn load_settings(ledger: &SqlLedger) -> Result<VoiceSettings, VoiceEngineError> {
        let row = ledger
            .connection()
            .query_row(
                "SELECT listen_enabled, listen_engine, listen_model, stt_endpoint, auto_send,
                        reply_enabled, reply_engine, default_voice, tts_endpoint,
                        first_chunk_min_chars, soft_clause_chars, max_chunk_chars, updated_at
                 FROM voice_settings
                 WHERE id = 1",
                [],
                |r| {
                    Ok(VoiceSettings {
                        listen_enabled: r.get::<_, i64>(0)? != 0,
                        listen_engine: r.get(1)?,
                        listen_model: r.get(2)?,
                        stt_endpoint: r.get(3)?,
                        auto_send: r.get::<_, i64>(4)? != 0,
                        reply_enabled: r.get::<_, i64>(5)? != 0,
                        reply_engine: r.get(6)?,
                        default_voice: r.get(7)?,
                        tts_endpoint: r.get(8)?,
                        first_chunk_min_chars: r.get::<_, i64>(9)?.max(1) as usize,
                        soft_clause_chars: r.get::<_, i64>(10)?.max(12) as usize,
                        max_chunk_chars: r.get::<_, i64>(11)?.max(16) as usize,
                        updated_at: r.get(12)?,
                    })
                },
            )
            .optional()?;
        Ok(row.unwrap_or_default())
    }

    /// Saves `voice_settings` atomically.
    pub fn save_settings(
        ledger: &mut SqlLedger,
        settings: &VoiceSettings,
    ) -> Result<(), VoiceEngineError> {
        validate_non_empty("listen_engine", &settings.listen_engine)?;
        validate_non_empty("listen_model", &settings.listen_model)?;
        validate_non_empty("reply_engine", &settings.reply_engine)?;
        validate_non_empty("default_voice", &settings.default_voice)?;
        if settings.first_chunk_min_chars == 0
            || settings.soft_clause_chars < 12
            || settings.max_chunk_chars < settings.soft_clause_chars
        {
            return Err(VoiceEngineError::InvalidInput(
                "invalid chunk size thresholds in voice_settings".into(),
            ));
        }

        let now = Utc::now().to_rfc3339();
        let tx = ledger.connection_mut().transaction()?;
        tx.execute(
            "INSERT INTO voice_settings (
                 id, listen_enabled, listen_engine, listen_model, stt_endpoint, auto_send,
                 reply_enabled, reply_engine, default_voice, tts_endpoint,
                 first_chunk_min_chars, soft_clause_chars, max_chunk_chars, updated_at
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET
                 listen_enabled = excluded.listen_enabled,
                 listen_engine = excluded.listen_engine,
                 listen_model = excluded.listen_model,
                 stt_endpoint = excluded.stt_endpoint,
                 auto_send = excluded.auto_send,
                 reply_enabled = excluded.reply_enabled,
                 reply_engine = excluded.reply_engine,
                 default_voice = excluded.default_voice,
                 tts_endpoint = excluded.tts_endpoint,
                 first_chunk_min_chars = excluded.first_chunk_min_chars,
                 soft_clause_chars = excluded.soft_clause_chars,
                 max_chunk_chars = excluded.max_chunk_chars,
                 updated_at = excluded.updated_at",
            params![
                i64::from(settings.listen_enabled),
                settings.listen_engine.trim(),
                settings.listen_model.trim(),
                settings.stt_endpoint.as_deref(),
                i64::from(settings.auto_send),
                i64::from(settings.reply_enabled),
                settings.reply_engine.trim(),
                settings.default_voice.trim(),
                settings.tts_endpoint.as_deref(),
                settings.first_chunk_min_chars as i64,
                settings.soft_clause_chars as i64,
                settings.max_chunk_chars as i64,
                now,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Inserts or updates a bot's voice profile for a given engine.
    pub fn set_bot_voice(
        ledger: &mut SqlLedger,
        profile: &VoiceProfile,
    ) -> Result<(), VoiceEngineError> {
        validate_non_empty("bot_id", &profile.bot_id)?;
        validate_non_empty("engine", &profile.engine)?;
        validate_non_empty("voice_id", &profile.voice_id)?;
        if !profile.speaking_rate.is_finite() || !(0.25..=4.0).contains(&profile.speaking_rate) {
            return Err(VoiceEngineError::InvalidInput(
                "speaking_rate must be finite and within [0.25, 4.0]".into(),
            ));
        }

        let now = Utc::now().to_rfc3339();
        let tx = ledger.connection_mut().transaction()?;
        tx.execute(
            "INSERT INTO voice_profiles (bot_id, engine, voice_id, speaking_rate, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(bot_id, engine) DO UPDATE SET
                 voice_id = excluded.voice_id,
                 speaking_rate = excluded.speaking_rate,
                 updated_at = excluded.updated_at",
            params![
                profile.bot_id.trim(),
                profile.engine.trim(),
                profile.voice_id.trim(),
                f64::from(profile.speaking_rate),
                now,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_bot_voice(
        ledger: &SqlLedger,
        bot_id: &str,
        engine: &str,
    ) -> Result<Option<VoiceProfile>, VoiceEngineError> {
        let profile = ledger
            .connection()
            .query_row(
                "SELECT bot_id, engine, voice_id, speaking_rate, updated_at
                 FROM voice_profiles
                 WHERE bot_id = ?1 AND engine = ?2",
                params![bot_id, engine],
                |r| {
                    Ok(VoiceProfile {
                        bot_id: r.get(0)?,
                        engine: r.get(1)?,
                        voice_id: r.get(2)?,
                        speaking_rate: r.get::<_, f64>(3)? as f32,
                        updated_at: r.get(4)?,
                    })
                },
            )
            .optional()?;
        Ok(profile)
    }

    pub fn list_bot_voices(
        ledger: &SqlLedger,
        bot_id: &str,
    ) -> Result<Vec<VoiceProfile>, VoiceEngineError> {
        let mut stmt = ledger.connection().prepare(
            "SELECT bot_id, engine, voice_id, speaking_rate, updated_at
             FROM voice_profiles
             WHERE bot_id = ?1
             ORDER BY engine ASC",
        )?;
        let rows = stmt.query_map(params![bot_id], |r| {
            Ok(VoiceProfile {
                bot_id: r.get(0)?,
                engine: r.get(1)?,
                voice_id: r.get(2)?,
                speaking_rate: r.get::<_, f64>(3)? as f32,
                updated_at: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn list_all_profiles(ledger: &SqlLedger) -> Result<Vec<VoiceProfile>, VoiceEngineError> {
        let mut stmt = ledger.connection().prepare(
            "SELECT bot_id, engine, voice_id, speaking_rate, updated_at
             FROM voice_profiles
             ORDER BY bot_id ASC, engine ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(VoiceProfile {
                bot_id: r.get(0)?,
                engine: r.get(1)?,
                voice_id: r.get(2)?,
                speaking_rate: r.get::<_, f64>(3)? as f32,
                updated_at: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_bot_voice(
        ledger: &mut SqlLedger,
        bot_id: &str,
        engine: &str,
    ) -> Result<bool, VoiceEngineError> {
        let deleted = ledger.connection().execute(
            "DELETE FROM voice_profiles WHERE bot_id = ?1 AND engine = ?2",
            params![bot_id, engine],
        )?;
        Ok(deleted > 0)
    }

    /// Resolves the effective voice id for `bot_id` on `engine`, falling back to global settings
    /// or engine defaults (`"3"` for Kokoro, `"0"` for Piper).
    pub fn resolve_voice_for_bot(
        ledger: &SqlLedger,
        bot_id: Option<&str>,
        engine: &str,
    ) -> Result<String, VoiceEngineError> {
        if let Some(id) = bot_id
            && let Some(profile) = Self::get_bot_voice(ledger, id, engine)?
        {
            return Ok(profile.voice_id);
        }
        let settings = Self::load_settings(ledger)?;
        if settings.reply_engine == engine && !settings.default_voice.is_empty() {
            return Ok(settings.default_voice);
        }
        Ok(match engine {
            "piper" => PIPER_DEFAULT_VOICE.to_string(),
            _ => KOKORO_DEFAULT_VOICE.to_string(),
        })
    }
}

fn validate_non_empty(field: &str, value: &str) -> Result<(), VoiceEngineError> {
    if value.trim().is_empty() {
        return Err(VoiceEngineError::InvalidInput(format!(
            "{field} must not be empty"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_and_persists_settings_and_bot_profiles_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("voice.db");
        {
            let mut ledger = SqlLedger::open(&db).unwrap();
            assert_eq!(VoiceStore::apply_migrations(&mut ledger).unwrap(), 1);
            assert_eq!(VoiceStore::apply_migrations(&mut ledger).unwrap(), 0);

            let settings = VoiceSettings {
                listen_enabled: true,
                listen_model: "small.en".into(),
                reply_engine: "kokoro".into(),
                default_voice: "af_heart".into(),
                auto_send: true,
                first_chunk_min_chars: 6,
                soft_clause_chars: 64,
                max_chunk_chars: 160,
                ..Default::default()
            };
            VoiceStore::save_settings(&mut ledger, &settings).unwrap();

            let mut p = VoiceProfile::new("scout", "kokoro", "am_adam");
            p.speaking_rate = 1.15;
            VoiceStore::set_bot_voice(&mut ledger, &p).unwrap();
        }

        let ledger = SqlLedger::open(&db).unwrap();
        let loaded = VoiceStore::load_settings(&ledger).unwrap();
        assert_eq!(loaded.listen_model, "small.en");
        assert_eq!(loaded.default_voice, "af_heart");
        assert!(loaded.auto_send);
        assert_eq!(loaded.soft_clause_chars, 64);

        let resolved = VoiceStore::resolve_voice_for_bot(&ledger, Some("scout"), "kokoro").unwrap();
        assert_eq!(resolved, "am_adam");
        let fallback = VoiceStore::resolve_voice_for_bot(&ledger, Some("other"), "kokoro").unwrap();
        assert_eq!(fallback, "af_heart");
        let piper_fallback = VoiceStore::resolve_voice_for_bot(&ledger, Some("other"), "piper").unwrap();
        assert_eq!(piper_fallback, "0");
    }

    #[test]
    fn rejects_invalid_speaking_rate_and_chunk_limits() {
        let mut ledger = SqlLedger::open_in_memory().unwrap();
        VoiceStore::apply_migrations(&mut ledger).unwrap();

        let mut bad_profile = VoiceProfile::new("bot", "kokoro", "3");
        bad_profile.speaking_rate = 9.0;
        assert!(VoiceStore::set_bot_voice(&mut ledger, &bad_profile).is_err());

        let bad_settings = VoiceSettings {
            soft_clause_chars: 100,
            max_chunk_chars: 50,
            ..Default::default()
        };
        assert!(VoiceStore::save_settings(&mut ledger, &bad_settings).is_err());
    }
}
