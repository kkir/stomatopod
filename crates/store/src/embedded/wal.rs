use std::{
    marker::PhantomData,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::Result;
use parking_lot::Mutex;
use serde::{de::DeserializeOwned, Serialize};
use stomatopod_core::domain::{event::Event, metric::MetricPoint};
use tracing::info;

use super::{
    buffer::Buffer,
    wal_common::{append_batch, open_segment, replay_all, rotate_locked, WalInner},
};

const MAGIC: &[u8; 4] = b"WAL!";
const PREFIX: &str = "wal";
const METRICS_MAGIC: &[u8; 4] = b"MWL!";
const METRICS_PREFIX: &str = "mwal";

/// Write-ahead log for one record stream. Each stream lives in its own
/// directory with its own magic header, so replay never mixes types.
pub struct Wal<T = Event> {
    dir: PathBuf,
    prefix: &'static str,
    magic: &'static [u8; 4],
    label: &'static str,
    fsync_interval: Duration,
    inner: Mutex<WalInner>,
    /// Paths of segments rotated away from the active writer. Deleted by
    /// [`Self::reclaim_sealed`] after a successful Parquet flush.
    sealed: Mutex<Vec<PathBuf>>,
    _records: PhantomData<fn(T)>,
}

pub type MetricsWal = Wal<MetricPoint>;

impl Wal<Event> {
    pub fn open(dir: &Path, fsync_interval_ms: u64) -> Result<Arc<Self>> {
        Self::open_stream(dir, fsync_interval_ms, PREFIX, MAGIC, "events")
    }
}

impl Wal<MetricPoint> {
    pub fn open_metrics(dir: &Path, fsync_interval_ms: u64) -> Result<Arc<Self>> {
        Self::open_stream(
            dir,
            fsync_interval_ms,
            METRICS_PREFIX,
            METRICS_MAGIC,
            "metric points",
        )
    }
}

impl<T: Serialize + DeserializeOwned> Wal<T> {
    fn open_stream(
        dir: &Path,
        fsync_interval_ms: u64,
        prefix: &'static str,
        magic: &'static [u8; 4],
        label: &'static str,
    ) -> Result<Arc<Self>> {
        let (dir, inner) = open_segment(dir, prefix, magic)?;
        Ok(Arc::new(Self {
            dir,
            prefix,
            magic,
            label,
            fsync_interval: Duration::from_millis(fsync_interval_ms),
            inner,
            sealed: Mutex::new(Vec::new()),
            _records: PhantomData,
        }))
    }

    pub fn fsync_interval(&self) -> Duration {
        self.fsync_interval
    }

    /// Append a batch of records to the WAL. Called by the flush worker,
    /// not the hot ingest path (which writes to the in-memory buffer first).
    pub fn append(&self, records: &[T]) -> Result<()> {
        if let Some(path) = append_batch(&self.inner, &self.dir, self.prefix, self.magic, records)?
        {
            self.sealed.lock().push(path);
        }
        Ok(())
    }

    /// Sync the underlying file to disk.
    pub fn fsync(&self) -> Result<()> {
        let inner = self.inner.lock();
        inner.writer.get_ref().sync_all()?;
        Ok(())
    }

    /// Replay all WAL files on startup, loading records into the buffer.
    pub fn replay(&self, buffer: &Buffer<T>) -> Result<()> {
        let active = self.inner.lock().path.clone();
        let total = replay_all(&self.dir, self.magic, buffer, &active, self.label)?;
        info!("WAL replay complete: {total} total {}", self.label);
        Ok(())
    }

    /// Delete sealed (rotated-away) segments and, because the caller only
    /// invokes this when the in-memory buffer is empty, also replace the
    /// active segment with a fresh empty file so unreclaimed WAL data is
    /// only ever for events still buffered.
    pub fn reclaim_sealed(&self) -> Result<()> {
        let sealed: Vec<PathBuf> = std::mem::take(&mut *self.sealed.lock());
        for path in &sealed {
            if path.exists() {
                std::fs::remove_file(path)?;
            }
        }

        // Buffer is empty: rotate the active segment and drop the old one.
        let mut guard = self.inner.lock();
        let old_active = rotate_locked(&mut guard, &self.dir, self.prefix, self.magic)?;
        drop(guard);
        if old_active.exists() {
            std::fs::remove_file(&old_active)?;
        }
        Ok(())
    }

    /// Delete a specific WAL file after successful Parquet flush.
    pub fn delete_file(&self, path: &Path) -> Result<()> {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        Ok(())
    }
}
