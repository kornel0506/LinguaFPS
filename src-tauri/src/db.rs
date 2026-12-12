use crate::config::{Overlay, Profile, Settings};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    path::Path,
    sync::{Mutex, MutexGuard},
};

pub struct Database(Mutex<Connection>);
pub type DbResult<T> = Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    pub timestamp: i64,
    pub game: String,
    pub source: String,
    pub translated: String,
    pub latency_ms: f64,
    pub cached: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub name: String,
    pub style: Overlay,
}

impl Database {
    pub fn global_overlay(&self) -> DbResult<Overlay> {
        if let Some(style) = self.get("overlay-default", "global")? {
            return Ok(style);
        }
        let settings = self.settings()?;
        Ok(if settings.active_profile_id.is_none() {
            settings.overlay
        } else {
            Overlay::default()
        })
    }

    pub fn save_global_overlay(&self, style: &Overlay) -> DbResult<()> {
        self.put("overlay-default", "global", style)
    }

    pub fn presets(&self) -> DbResult<Vec<Preset>> {
        self.list("overlay")
    }

    pub fn save_preset(&self, preset: &Preset) -> DbResult<()> {
        self.put("overlay", &preset.name, preset)
    }

    pub fn rename_preset(&self, old: &str, name: &str) -> DbResult<()> {
        if old == name {
            return Ok(());
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction().map_err(err)?;
        let json: String = tx
            .query_row(
                "SELECT value FROM documents WHERE kind='overlay' AND id=?1",
                [old],
                |row| row.get(0),
            )
            .map_err(err)?;
        let mut preset: Preset = serde_json::from_str(&json).map_err(err)?;
        preset.name = name.into();
        tx.execute(
            "UPDATE documents SET id=?1,value=?2 WHERE kind='overlay' AND id=?3",
            params![name, serde_json::to_string(&preset).map_err(err)?, old],
        )
        .map_err(err)?;
        tx.commit().map_err(err)
    }

    pub fn delete_preset(&self, name: &str) -> DbResult<()> {
        self.connection()?
            .execute(
                "DELETE FROM documents WHERE kind='overlay' AND id=?1",
                [name],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn active_profile(&self, settings: &Settings) -> DbResult<Option<Profile>> {
        let Some(id) = settings.active_profile_id.as_deref() else {
            return Ok(None);
        };
        let mut profile: Option<Profile> = self.get("profile", id)?;
        if let Some(profile) = &mut profile {
            profile.settings.upgrade_timing();
        }
        Ok(profile)
    }
    pub fn open(path: &Path) -> DbResult<Self> {
        let mut connection = Connection::open(path).map_err(err)?;
        connection
            .execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")
            .map_err(err)?;
        let version: u32 = connection
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(err)?;
        if version > 2 {
            return Err("This database needs a newer LinguaPlay version.".into());
        }
        if version == 0 {
            let tx = connection.transaction().map_err(err)?;
            tx.execute_batch(include_str!("../../migrations/001_initial.sql"))
                .map_err(err)?;
            tx.pragma_update(None, "user_version", 1).map_err(err)?;
            tx.commit().map_err(err)?;
        }
        if version < 2 {
            let tx = connection.transaction().map_err(err)?;
            tx.execute_batch(include_str!("../../migrations/002_translation_memory.sql"))
                .map_err(err)?;
            tx.pragma_update(None, "user_version", 2).map_err(err)?;
            tx.commit().map_err(err)?;
        }
        Ok(Self(Mutex::new(connection)))
    }
    fn connection(&self) -> DbResult<MutexGuard<'_, Connection>> {
        self.0.lock().map_err(err)
    }
    pub fn settings(&self) -> DbResult<Settings> {
        let mut settings: Settings = self.get("settings", "global")?.unwrap_or_default();
        // v0.2.39 used -12% as the initial OBS correction; the screenshots
        // show that the source still needs a little more leftward adjustment.
        // Migrate only the old default so explicitly chosen offsets survive.
        if settings.overlay.presentation.obs_offset_x == -12 {
            settings.overlay.presentation.obs_offset_x = -18;
            self.put("settings", "global", &settings)?;
        }
        settings.upgrade_timing();
        Ok(settings)
    }
    pub fn cloud_secret(&self, slot: &str) -> DbResult<Option<Vec<u8>>> {
        self.get("cloud-credential", slot)
    }
    pub fn save_cloud_secret(&self, slot: &str, value: Option<&Vec<u8>>) -> DbResult<()> {
        if let Some(value) = value {
            self.put("cloud-credential", slot, value)
        } else {
            self.connection()?
                .execute(
                    "DELETE FROM documents WHERE kind='cloud-credential' AND id=?1",
                    [slot],
                )
                .map_err(err)?;
            Ok(())
        }
    }
    pub fn write_preferences(&self, settings: &Settings, update_profile: bool) -> DbResult<()> {
        use rusqlite::OptionalExtension;
        let mut connection = self.connection()?;
        let tx = connection.transaction().map_err(err)?;
        Self::put_document(&tx, "settings", "global", settings)?;
        if update_profile && let Some(id) = &settings.active_profile_id {
            let stored: Option<String> = tx
                .query_row(
                    "SELECT value FROM documents WHERE kind='profile' AND id=?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(err)?;
            if let Some(stored) = stored {
                let mut profile: Profile = serde_json::from_str(&stored).map_err(err)?;
                profile.settings = settings.clone();
                profile.settings.active_profile_id = None;
                profile.updated_at = crate::pipeline::now();
                Self::put_document(&tx, "profile", id, &profile)?;
            }
        }
        tx.commit().map_err(err)
    }
    fn get<T: DeserializeOwned>(&self, kind: &str, id: &str) -> DbResult<Option<T>> {
        use rusqlite::OptionalExtension;
        let data = self
            .connection()?
            .query_row(
                "SELECT value FROM documents WHERE kind=?1 AND id=?2",
                [kind, id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(err)?;
        data.map(|s| serde_json::from_str(&s).map_err(err))
            .transpose()
    }
    fn put(&self, kind: &str, id: &str, value: &impl Serialize) -> DbResult<()> {
        let connection = self.connection()?;
        Self::put_document(&connection, kind, id, value)
    }
    fn put_document(
        connection: &Connection,
        kind: &str,
        id: &str,
        value: &impl Serialize,
    ) -> DbResult<()> {
        connection.execute("INSERT INTO documents(kind,id,value) VALUES(?1,?2,?3) ON CONFLICT(kind,id) DO UPDATE SET value=excluded.value",
            params![kind,id,serde_json::to_string(value).map_err(err)?]).map_err(err)?;
        Ok(())
    }
    fn list<T: DeserializeOwned>(&self, kind: &str) -> DbResult<Vec<T>> {
        let connection = self.connection()?;
        let mut statement = connection
            .prepare("SELECT value FROM documents WHERE kind=?1 ORDER BY id")
            .map_err(err)?;
        statement
            .query_map([kind], |row| row.get::<_, String>(0))
            .map_err(err)?
            .map(|row| serde_json::from_str(&row.map_err(err)?).map_err(err))
            .collect()
    }
    pub fn profiles(&self) -> DbResult<Vec<Profile>> {
        let mut profiles: Vec<Profile> = self.list("profile")?;
        for profile in &mut profiles {
            profile.settings.upgrade_timing();
        }
        Ok(profiles)
    }
    pub fn profile(&self, profile: &Profile) -> DbResult<()> {
        self.put("profile", &profile.id, profile)
    }
    pub fn delete_profile(&self, id: &str) -> DbResult<()> {
        self.connection()?
            .execute("DELETE FROM documents WHERE kind='profile' AND id=?1", [id])
            .map_err(err)?;
        Ok(())
    }
    pub fn cached(&self, key: &str) -> DbResult<Option<String>> {
        use rusqlite::OptionalExtension;
        self.connection()?
            .query_row("SELECT value FROM cache WHERE key=?1", [key], |row| {
                row.get(0)
            })
            .optional()
            .map_err(err)
    }
    pub fn cache(&self, key: &str, value: &str) -> DbResult<()> {
        self.connection()?
            .execute(
                "INSERT OR REPLACE INTO cache(key,value) VALUES(?1,?2)",
                params![key, value],
            )
            .map_err(err)?;
        Ok(())
    }
    pub fn fuzzy_cached(&self, scope: &str, source: &str) -> DbResult<Option<String>> {
        let Some(query) = fuzzy_fingerprint(source) else {
            return Ok(None);
        };
        let query_words = source.split_whitespace().count() as i64;
        let query_len = query.chars().count() as i64;
        let connection = self.connection()?;
        let mut statement = connection
            .prepare("SELECT source,fingerprint,value FROM translation_memory WHERE scope=?1 AND word_count=?2 AND char_count BETWEEN ?3 AND ?4 ORDER BY updated_at DESC LIMIT 96")
            .map_err(err)?;
        let rows = statement
            .query_map(
                params![scope, query_words, query_len - 1, query_len + 1],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .map_err(err)?;
        for row in rows {
            let (candidate, fingerprint, translation) = row.map_err(err)?;
            if same_speaker(source, &candidate) && same_ocr_line(&query, &fingerprint) {
                return Ok(Some(translation));
            }
        }
        Ok(None)
    }
    pub fn remember_translation(&self, scope: &str, source: &str, value: &str) -> DbResult<()> {
        let Some(fingerprint) = fuzzy_fingerprint(source) else {
            return Ok(());
        };
        let words = source.split_whitespace().count() as i64;
        let chars = fingerprint.chars().count() as i64;
        let connection = self.connection()?;
        connection
            .execute(
                "INSERT INTO translation_memory(scope,fingerprint,source,value,word_count,char_count,updated_at) VALUES(?1,?2,?3,?4,?5,?6,unixepoch()) ON CONFLICT(scope,fingerprint) DO UPDATE SET source=excluded.source,value=excluded.value,word_count=excluded.word_count,char_count=excluded.char_count,updated_at=excluded.updated_at",
                params![scope, fingerprint, source, value, words, chars],
            )
            .map_err(err)?;
        // Keep the local memory bounded. The newest 20,000 entries are ample
        // for repeated game dialogue while preventing indefinite DB growth.
        connection
            .execute(
                "DELETE FROM translation_memory WHERE rowid IN (SELECT rowid FROM translation_memory ORDER BY updated_at DESC,rowid DESC LIMIT -1 OFFSET 20000)",
                [],
            )
            .map_err(err)?;
        Ok(())
    }
    pub fn add_history(&self, item: &History) -> DbResult<()> {
        self.connection()?.execute("INSERT INTO history(timestamp,game,source,translated,latency,cached) VALUES(?1,?2,?3,?4,?5,?6)",
            params![item.timestamp,item.game,item.source,item.translated,item.latency_ms,item.cached]).map_err(err)?;
        Ok(())
    }
    pub fn history(&self, search: &str, game: &str, limit: u32) -> DbResult<Vec<History>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare("SELECT timestamp,game,source,translated,latency,cached FROM history
            WHERE (?2='' OR game=?2) AND (?1='' OR instr(lower(source),lower(?1))>0 OR instr(lower(translated),lower(?1))>0 OR instr(lower(game),lower(?1))>0)
            ORDER BY id DESC LIMIT ?3").map_err(err)?;
        statement
            .query_map(params![search, game, limit.clamp(1, 50_000)], |r| {
                Ok(History {
                    timestamp: r.get(0)?,
                    game: r.get(1)?,
                    source: r.get(2)?,
                    translated: r.get(3)?,
                    latency_ms: r.get(4)?,
                    cached: r.get(5)?,
                })
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)
    }
    pub fn clear(&self, kind: &str) -> DbResult<()> {
        let connection = self.connection()?;
        match kind {
            "history" => {
                connection.execute("DELETE FROM history", []).map_err(err)?;
            }
            "cache" => connection
                .execute_batch("DELETE FROM cache; DELETE FROM translation_memory")
                .map_err(err)?,
            _ => return Err("Unknown data category.".into()),
        }
        Ok(())
    }
    pub fn session(&self, timestamp: i64, report: &impl Serialize) -> DbResult<()> {
        self.connection()?
            .execute(
                "INSERT INTO sessions(timestamp,metrics) VALUES(?1,?2)",
                params![timestamp, serde_json::to_string(report).map_err(err)?],
            )
            .map_err(err)?;
        Ok(())
    }
}

fn same_speaker(a: &str, b: &str) -> bool {
    match (
        crate::subtitle::speaker_label(a),
        crate::subtitle::speaker_label(b),
    ) {
        (Some((left, _)), Some((right, _))) => crate::subtitle::same_caption(left, right),
        (None, None) => true,
        _ => false,
    }
}

fn same_ocr_line(a: &str, b: &str) -> bool {
    let (a, b) = (
        a.split_whitespace().collect::<Vec<_>>(),
        b.split_whitespace().collect::<Vec<_>>(),
    );
    if a.len() != b.len() {
        return false;
    }
    let mut changed = 0;
    for (left, right) in a.iter().zip(b) {
        if left == &right {
            continue;
        }
        changed += 1;
        // A one-letter OCR correction in a short function word can change
        // meaning; only tolerate a single glyph in a longer word.
        if changed > 1
            || left.chars().count().min(right.chars().count()) < 4
            || strsim::levenshtein(left, right) > 1
        {
            return false;
        }
    }
    true
}

fn fuzzy_fingerprint(source: &str) -> Option<String> {
    let body = crate::subtitle::speaker_label(source).map_or(source, |(_, body)| body);
    let words = body.split_whitespace().collect::<Vec<_>>();
    if words.len() < 5 {
        return None;
    }
    // Avoid reusing a nearby line when it contains an objective number, date,
    // amount, or other meaningful numeric token.
    if words.iter().any(|word| {
        let alphanumeric = word
            .chars()
            .filter(|ch| ch.is_alphanumeric())
            .collect::<String>();
        alphanumeric.chars().any(|ch| ch.is_ascii_digit())
            && !alphanumeric.chars().any(char::is_alphabetic)
    }) {
        return None;
    }
    let fingerprint = words
        .iter()
        .map(|word| {
            let mixed = word.chars().filter(|ch| ch.is_alphabetic()).count() >= 2
                && word.chars().any(|ch| ch.is_ascii_digit());
            word.chars()
                .flat_map(char::to_lowercase)
                .filter(|ch| ch.is_alphanumeric())
                .map(|ch| {
                    if mixed {
                        match ch {
                            '0' => 'o',
                            '1' => 'l',
                            '5' => 's',
                            '8' => 'b',
                            _ => ch,
                        }
                    } else {
                        ch
                    }
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" ");
    (fingerprint
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .count()
        >= 24)
        .then_some(fingerprint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translation_memory_recovers_one_character_ocr_errors_safely() {
        let db = Database::open(Path::new(":memory:")).unwrap();
        let source = "Cal: I think we should get out before the guards arrive.";
        db.remember_translation(
            "model-context-a",
            source,
            "Cal: Szerintem tűnjünk el, mielőtt megérkeznek az őrök.",
        )
        .unwrap();
        assert_eq!(
            db.fuzzy_cached(
                "model-context-a",
                "Cal: I think we should get out before the guards arriue."
            )
            .unwrap()
            .as_deref(),
            Some("Cal: Szerintem tűnjünk el, mielőtt megérkeznek az őrök.")
        );
        assert!(
            db.fuzzy_cached(
                "model-context-b",
                "Cal: I think we should get out before the guards arriue."
            )
            .unwrap()
            .is_none()
        );
        assert!(
            db.fuzzy_cached(
                "model-context-a",
                "Mara: I think we should get out before the guards arriue."
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn translation_memory_skips_short_and_number_sensitive_cues() {
        assert!(fuzzy_fingerprint("Cal: Wait at gate 2 now please.").is_none());
        assert!(fuzzy_fingerprint("We should leave right now.").is_none());
        assert!(same_ocr_line(
            "we need to run quickly",
            "we need to run quicklv"
        ));
        assert!(!same_ocr_line(
            "we need to run quickly",
            "we need to move quickly"
        ));
        assert!(!same_ocr_line(
            "we need to run quickly",
            "we need t0 run quickly"
        ));
    }

    #[test]
    fn cache_clear_also_clears_translation_memory() {
        let db = Database::open(Path::new(":memory:")).unwrap();
        let source = "Cal: I think we should get out before the guards arrive.";
        db.remember_translation("scope", source, "Fordítás")
            .unwrap();
        db.clear("cache").unwrap();
        assert!(db.fuzzy_cached("scope", source).unwrap().is_none());
    }

    #[test]
    fn schema_upgrade_preserves_existing_user_data_and_exact_cache() {
        let file = std::env::temp_dir().join(format!(
            "linguaplay-db-v1-migration-{}-{}.sqlite3",
            std::process::id(),
            crate::pipeline::now()
        ));
        {
            let connection = Connection::open(&file).unwrap();
            connection
                .execute_batch(include_str!("../../migrations/001_initial.sql"))
                .unwrap();
            connection.pragma_update(None, "user_version", 1).unwrap();
            connection
                .execute(
                    "INSERT INTO documents(kind,id,value) VALUES('settings','global','{}')",
                    [],
                )
                .unwrap();
            connection
                .execute("INSERT INTO cache(key,value) VALUES('exact','saved')", [])
                .unwrap();
            connection
                .execute(
                    "INSERT INTO history(timestamp,game,source,translated,latency,cached) VALUES(1,'Game','Wait','Várj',5,0)",
                    [],
                )
                .unwrap();
        }
        let db = Database::open(&file).unwrap();
        assert_eq!(db.cached("exact").unwrap().as_deref(), Some("saved"));
        assert_eq!(db.history("", "", 10).unwrap().len(), 1);
        assert_eq!(
            db.connection()
                .unwrap()
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            2
        );
        drop(db);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn upgrades_only_legacy_default_capture_timing() {
        let db = Database::open(Path::new(":memory:")).unwrap();
        for (interval, stability, expected) in [
            (250, 2, (80, 1)),
            (120, 1, (80, 1)),
            (500, 2, (500, 2)),
            (250, 3, (250, 3)),
        ] {
            let mut document = serde_json::to_value(Settings::default()).unwrap();
            document.as_object_mut().unwrap().remove("timingRevision");
            document["intervalMs"] = interval.into();
            document["stabilityFrames"] = stability.into();
            db.put("settings", "global", &document).unwrap();
            let upgraded = db.settings().unwrap();
            assert_eq!((upgraded.interval_ms, upgraded.stability_frames), expected);
        }
        let custom = Settings {
            interval_ms: 250,
            stability_frames: 2,
            ..Settings::default()
        };
        db.write_preferences(&custom, false).unwrap();
        let loaded = db.settings().unwrap();
        assert_eq!((loaded.interval_ms, loaded.stability_frames), (250, 2));
    }

    #[test]
    fn keeps_global_overlay_and_renamed_presets_separate() {
        let db = Database::open(Path::new(":memory:")).unwrap();
        let style = Overlay {
            mode: "reconstruct".into(),
            ..Default::default()
        };
        db.save_global_overlay(&style).unwrap();
        db.save_preset(&Preset {
            name: "Scene".into(),
            style,
        })
        .unwrap();
        db.rename_preset("Scene", "Night").unwrap();
        assert_eq!(db.presets().unwrap()[0].name, "Night");
        assert_eq!(db.global_overlay().unwrap().mode, "reconstruct");
        db.delete_preset("Night").unwrap();
        assert_eq!(db.global_overlay().unwrap().mode, "reconstruct");
    }

    #[test]
    fn saves_active_profile_preferences_without_replacing_its_metadata() {
        let db = Database::open(Path::new(":memory:")).unwrap();
        db.profile(&Profile {
            id: "game".into(),
            name: "Game".into(),
            executable: "game.exe".into(),
            icon: None,
            auto_start: true,
            updated_at: 1,
            settings: Settings::default(),
        })
        .unwrap();
        let settings = Settings {
            active_profile_id: Some("game".into()),
            model: "qwen3.5:9b".into(),
            ..Settings::default()
        };
        db.write_preferences(&settings, true).unwrap();
        let profile = db.active_profile(&settings).unwrap().unwrap();
        assert_eq!(profile.settings.model, settings.model);
        assert_eq!(db.settings().unwrap().model, settings.model);
        assert!(profile.settings.active_profile_id.is_none());
        assert_eq!(profile.name, "Game");
        assert_eq!(profile.executable, "game.exe");
        assert!(profile.auto_start);
    }

    #[test]
    fn reopens_settings_saved_to_disk() {
        let file = std::env::temp_dir().join(format!(
            "linguaplay-db-test-{}-{}.sqlite3",
            std::process::id(),
            crate::pipeline::now()
        ));
        let settings = Settings {
            model: "gemma3:4b".into(),
            ..Settings::default()
        };

        Database::open(&file)
            .unwrap()
            .write_preferences(&settings, false)
            .unwrap();
        assert_eq!(
            Database::open(&file).unwrap().settings().unwrap().model,
            settings.model
        );

        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn migration_and_data_paths() {
        let db = Database::open(Path::new(":memory:")).unwrap();
        let mut settings = db.settings().unwrap();
        settings.model = "gemma3:4b".into();
        db.write_preferences(&settings, false).unwrap();
        assert_eq!(db.settings().unwrap().model, "gemma3:4b");
        db.cache("context-key", "Várj!").unwrap();
        assert_eq!(db.cached("context-key").unwrap().as_deref(), Some("Várj!"));
        db.add_history(&History {
            timestamp: 1,
            game: "Test".into(),
            source: "Wait!".into(),
            translated: "Várj!".into(),
            latency_ms: 32.0,
            cached: false,
        })
        .unwrap();
        assert_eq!(db.history("Várj", "Test", 20).unwrap().len(), 1);
        db.clear("history").unwrap();
        assert!(db.history("", "", 20).unwrap().is_empty());
    }
}
