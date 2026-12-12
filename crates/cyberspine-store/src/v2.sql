ALTER TABLE current_state RENAME TO legacy_state;
CREATE TABLE current_state (
    source TEXT NOT NULL,
    kind TEXT NOT NULL,
    event_id INTEGER NOT NULL REFERENCES events(id) ON DELETE CASCADE,
    observed_at_ms INTEGER NOT NULL,
    PRIMARY KEY (source, kind)
);
CREATE UNIQUE INDEX state_event_idx ON current_state(event_id);
INSERT INTO current_state
    SELECT e.source, e.kind, e.id, e.observed_at_ms
    FROM legacy_state s JOIN events e USING (fact_id, source, kind);
DROP TABLE legacy_state;

CREATE INDEX events_retention_idx ON events(privacy, observed_at_ms DESC, id DESC);

CREATE VIRTUAL TABLE event_search USING fts5(source, kind, key_class, tokenize='unicode61');
CREATE VIEW search_terms AS
    SELECT id, source, kind,
           CASE WHEN dedupe_key IS NULL THEN 'unkeyed' ELSE 'keyed' END AS key_class
    FROM events WHERE privacy IN ('public', 'internal');
INSERT INTO event_search(rowid, source, kind, key_class) SELECT * FROM search_terms;

CREATE TRIGGER event_insert AFTER INSERT ON events BEGIN
    INSERT INTO current_state VALUES (NEW.source, NEW.kind, NEW.id, NEW.observed_at_ms)
    ON CONFLICT(source, kind) DO UPDATE SET
        event_id = excluded.event_id,
        observed_at_ms = excluded.observed_at_ms
    WHERE excluded.observed_at_ms >= current_state.observed_at_ms;

    INSERT INTO event_search(rowid, source, kind, key_class)
        SELECT * FROM search_terms WHERE id = NEW.id;
END;
CREATE TRIGGER event_delete AFTER DELETE ON events
WHEN OLD.privacy IN ('public', 'internal') BEGIN
    DELETE FROM event_search WHERE rowid = OLD.id;
END;
UPDATE schema_meta SET value = '2' WHERE key = 'schema_version';
