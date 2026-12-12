use super::{Store, StoreError, invalid};
use rusqlite::{Connection, params};
use std::collections::BTreeSet;

impl Store {
    // Only an exclusive opener may interpret a live guard as abandoned.
    // Multiple unclean exits before reconciliation preserve the first gap.
    pub(crate) fn recover_revocation_guard(db: &Connection) -> Result<(), StoreError> {
        if db
            .prepare("SELECT 1 FROM revocation_guard WHERE live=1")?
            .exists([])?
        {
            db.execute(
                "INSERT OR IGNORE INTO revocation_guard
                 SELECT 0,created_at_ms,coalesce((SELECT max(id) FROM revocation_fallback),0)
                 FROM revocation_guard WHERE live=1",
                [],
            )?;
            db.execute("UPDATE revocation_sources SET purge=1", [])?;
            if !db
                .prepare("SELECT 1 FROM revocation_guard WHERE live=0")?
                .exists([])?
                || db
                    .prepare("SELECT 1 FROM revocation_sources WHERE purge<>1")?
                    .exists([])?
                || db.execute("DELETE FROM revocation_guard WHERE live=1", [])? != 1
            {
                return Err(invalid());
            }
        }
        Ok(())
    }

    /// Reserve a gap before admission. The clock is the start of the
    /// uncertainty interval, never a fabricated revocation timestamp.
    pub fn arm_revocation_guard(&mut self, time: i64, sources: &[&str]) -> Result<(), StoreError> {
        let tx = self.connection.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO revocation_guard(live,created_at_ms) VALUES(1,?1)",
            [time],
        )?;
        if !tx
            .prepare("SELECT 1 FROM revocation_guard WHERE live=1")?
            .exists([])?
        {
            return Err(invalid());
        }
        for source in sources {
            tx.execute(
                "INSERT OR IGNORE INTO revocation_sources VALUES(?1,0)",
                [source],
            )?;
            if !tx
                .prepare("SELECT 1 FROM revocation_sources WHERE source=?1 AND purge=0")?
                .exists([source])?
            {
                return Err(invalid());
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Only after every in-process obligation has a durable representation.
    pub fn disarm_revocation_guard(&mut self) -> Result<(), StoreError> {
        let tx = self.connection.transaction()?;
        tx.execute("DELETE FROM revocation_sources WHERE purge=0", [])?;
        tx.execute("DELETE FROM revocation_guard WHERE live=1", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn queue_source_purges(&mut self, sources: &BTreeSet<String>) -> Result<(), StoreError> {
        let tx = self.connection.transaction()?;
        queue_sources(&tx, sources)?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn purge_revoked_sources(&mut self) -> Result<(), StoreError> {
        let sources = self
            .connection
            .prepare("SELECT source FROM revocation_sources WHERE purge=1")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let mut failure = None;
        for source in sources {
            // A retry after a crash between these writes is idempotent.
            if let Err(e) = self.purge_cached_source(&source).and_then(|()| {
                if self.connection.execute(
                    "DELETE FROM revocation_sources WHERE source=?1 AND purge=1",
                    [&source],
                )? != 1
                {
                    return Err(invalid());
                }
                Ok(())
            }) {
                failure = Some(e);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

pub(super) fn queue_sources(db: &Connection, sources: &BTreeSet<String>) -> Result<(), StoreError> {
    for source in sources {
        if db.execute(
            "INSERT INTO revocation_sources VALUES(?1,1)
             ON CONFLICT(source) DO UPDATE SET purge=1",
            params![source],
        )? != 1
        {
            return Err(invalid());
        }
    }
    Ok(())
}
