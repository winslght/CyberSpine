-- Slot zero precedes every retained record. A nonempty receipt is the
-- audit chain hash committed with this head, awaiting cleanup.
CREATE TABLE pending_revocations (
    id INTEGER PRIMARY KEY,
    outcome TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    detail_json TEXT CHECK (detail_json IS NULL),
    receipt TEXT NOT NULL DEFAULT '' CHECK (receipt = '' OR length(receipt) = 64),
    CHECK ((id = 0 AND outcome = 'overflow') OR
           (id > 0 AND outcome IN ('confirmed', 'non_widening', 'emergency_stop')))
) STRICT;
UPDATE schema_meta SET value = '4' WHERE key = 'schema_version';
