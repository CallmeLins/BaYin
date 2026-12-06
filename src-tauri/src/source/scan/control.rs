use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct ScanControl(Arc<Mutex<bool>>);

impl ScanControl {
    pub fn cancel(&self) {
        *self.0.lock().unwrap_or_else(|err| err.into_inner()) = true;
    }

    pub fn check(&self) -> Result<(), String> {
        if *self.0.lock().unwrap_or_else(|err| err.into_inner()) {
            Err("scan_cancelled".into())
        } else {
            Ok(())
        }
    }

    pub fn commit(&self, tx: rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
        let cancelled = self.0.lock().unwrap_or_else(|err| err.into_inner());
        if *cancelled {
            return Err(Self::interrupted());
        }
        tx.commit()
    }

    pub fn check_db(&self) -> rusqlite::Result<()> {
        self.check().map_err(|_| Self::interrupted())
    }

    fn interrupted() -> rusqlite::Error {
        rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
            Some("scan_cancelled".into()),
        )
    }
}
