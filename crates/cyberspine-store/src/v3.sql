-- Existing rows have no per-write plaintext grant. SQLite checks this
-- constraint against legacy rows during ALTER, before the upgrade commits.
ALTER TABLE events ADD COLUMN sensitive_plaintext INTEGER NOT NULL DEFAULT 0
    CHECK (typeof(observed_at_ms) = 'integer' AND
           ((privacy IN ('public', 'internal') AND sensitive_plaintext = 0)
            OR (privacy = 'sensitive' AND sensitive_plaintext = 1)));

CREATE VIEW admitted_events AS
    SELECT * FROM events WHERE typeof(observed_at_ms) = 'integer' AND
        ((privacy IN ('public', 'internal') AND sensitive_plaintext = 0)
         OR (privacy = 'sensitive' AND sensitive_plaintext = 1));

CREATE TABLE private_markers (
    privacy TEXT NOT NULL CHECK (privacy IN ('sensitive', 'restricted')),
    observed_at_ms INTEGER NOT NULL CHECK (typeof(observed_at_ms) = 'integer'),
    length_bucket INTEGER NOT NULL CHECK (typeof(length_bucket) = 'integer' AND length_bucket BETWEEN 0 AND 64)
);
CREATE INDEX marker_retention_idx ON private_markers(privacy, observed_at_ms);

CREATE VIEW retained_records AS
    SELECT privacy, observed_at_ms, id, 0 AS marker FROM events
    UNION ALL
    SELECT privacy, observed_at_ms, rowid, 1 FROM private_markers;

UPDATE schema_meta SET value = '3' WHERE key = 'schema_version';
