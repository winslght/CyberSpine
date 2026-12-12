-- Independent of the primary queue's insert/receipt path. Slot zero
-- records the first failed enqueue, even before any eviction.
CREATE TABLE revocation_fallback (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    outcome TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    CHECK ((id = 0 AND outcome = 'overflow') OR
           (id > 0 AND outcome IN ('confirmed', 'non_widening', 'emergency_stop')))
) STRICT;

-- Live guard covers the interval before the first post-close commit.
-- On unclean reopen, convert it to a gap and erase watched caches.
CREATE TABLE revocation_guard (
    live INTEGER PRIMARY KEY CHECK (live IN (0,1)),
    created_at_ms INTEGER NOT NULL,
    -- New records cannot overtake a gap even if the old suffix drains.
    after_id INTEGER NOT NULL DEFAULT 0 CHECK (after_id >= 0)
) STRICT;
CREATE TABLE revocation_sources (
    source TEXT PRIMARY KEY,
    purge INTEGER NOT NULL CHECK (purge IN (0,1))
) STRICT;
UPDATE schema_meta SET value = '6' WHERE key = 'schema_version';
