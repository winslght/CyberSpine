CREATE TABLE IF NOT EXISTS schema_meta (
   key TEXT PRIMARY KEY,
   value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS current_state (
   source TEXT NOT NULL,
   kind TEXT NOT NULL,
   fact_id TEXT NOT NULL,
   observed_at_ms INTEGER NOT NULL,
   valid_until_ms INTEGER,
   privacy TEXT NOT NULL,
   availability TEXT NOT NULL,
   payload_json TEXT NOT NULL,
   PRIMARY KEY (source, kind)
);
CREATE TABLE IF NOT EXISTS events (
   id INTEGER PRIMARY KEY AUTOINCREMENT,
   fact_id TEXT NOT NULL UNIQUE,
   source TEXT NOT NULL,
   kind TEXT NOT NULL,
   observed_at_ms INTEGER NOT NULL,
   valid_until_ms INTEGER,
   privacy TEXT NOT NULL,
   availability TEXT NOT NULL,
   dedupe_key TEXT,
   payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS events_observed_idx
   ON events (observed_at_ms DESC);
CREATE INDEX IF NOT EXISTS events_source_kind_idx
   ON events (source, kind, observed_at_ms DESC);
CREATE TABLE IF NOT EXISTS audit (
   id INTEGER PRIMARY KEY AUTOINCREMENT,
   created_at_ms INTEGER NOT NULL,
   actor TEXT NOT NULL,
   action TEXT NOT NULL,
   subject TEXT NOT NULL,
   detail_json TEXT NOT NULL,
   previous_hash TEXT NOT NULL,
   hash TEXT NOT NULL UNIQUE
);
INSERT INTO schema_meta (key, value) VALUES ('schema_version', '1')
   ON CONFLICT(key) DO NOTHING;
