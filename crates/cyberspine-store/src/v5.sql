-- Seeded once by the migration, never repaired on open.
CREATE TABLE settings_revision (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    counter INTEGER NOT NULL CHECK (counter >= 0),
    epoch BLOB NOT NULL CHECK (length(epoch) = 16),
    checksum BLOB NOT NULL CHECK (length(checksum) = 32)
) STRICT;
UPDATE schema_meta SET value = '5' WHERE key = 'schema_version';
