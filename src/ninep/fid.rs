use super::wire;
use crate::vfs::{FileSystem, Metadata};
use anyhow::{Result, ensure};

pub(super) const MAX_SNAPSHOT: usize = 64 * 1024 * 1024;
pub(super) struct Fid {
    pub path: String,
    pub id: u64,
    pub opened: Option<Opened>,
}
pub(super) struct Opened {
    pub mode: u8,
    pub snapshot: Vec<u8>,
    pub boundaries: Option<Vec<usize>>,
}
impl Fid {
    pub fn metadata(&self, fs: &mut impl FileSystem) -> Result<Metadata> {
        let mut meta = fs.stat(&self.path)?;
        ensure!(meta.id == self.id, "stale fid");
        if let Some(open) = &self.opened {
            meta.length = open.snapshot.len() as u64;
        }
        Ok(meta)
    }
    pub fn open(&mut self, fs: &mut impl FileSystem, mode: u8, budget: usize) -> Result<Metadata> {
        ensure!(self.opened.is_none(), "fid is already open");
        ensure!(
            matches!(mode, 0 | 1 | 17),
            "only OREAD and OWRITE (optionally OTRUNC) are supported"
        );
        // Command files have no stored contents; truncation is a harmless no-op.
        let mode = mode & !16;
        let meta = self.metadata(fs)?;
        ensure!(
            if mode == 0 {
                meta.readable
            } else {
                meta.writable && !meta.directory
            },
            "permission denied"
        );
        let mut snapshot = Vec::new();
        let mut boundaries = None;
        if mode == 0 && meta.directory {
            let mut ends = vec![0];
            for name in fs.list(&self.path)? {
                let path = format!("{}/{}", self.path.trim_end_matches('/'), name);
                snapshot.extend(wire::stat(&path, &fs.stat(&path)?));
                ensure!(snapshot.len() <= budget, "snapshot budget exceeded");
                ends.push(snapshot.len());
            }
            boundaries = Some(ends);
        } else if mode == 0 {
            ensure!(meta.length <= budget as u64, "snapshot budget exceeded");
            snapshot = fs.read(&self.path)?;
            ensure!(snapshot.len() <= budget, "snapshot budget exceeded");
        }
        self.opened = Some(Opened {
            mode,
            snapshot,
            boundaries,
        });
        Ok(meta)
    }
    pub fn read(&self, fs: &mut impl FileSystem, offset: u64, count: usize) -> Result<Vec<u8>> {
        self.metadata(fs)?; // A deleted window invalidates its fids, including snapshots.
        let open = self
            .opened
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("fid is not open"))?;
        ensure!(open.mode == 0, "fid is not open for reading");
        if let Some(ends) = &open.boundaries {
            let start = usize::try_from(offset)?;
            ensure!(
                ends.binary_search(&start).is_ok(),
                "invalid directory offset"
            );
            let end = *ends
                .iter()
                .rev()
                .find(|&&end| end >= start && end - start <= count)
                .unwrap();
            ensure!(
                end > start || start == open.snapshot.len() || count == 0,
                "read buffer cannot hold a directory entry"
            );
            Ok(open.snapshot[start..end].to_vec())
        } else {
            let start = offset.min(open.snapshot.len() as u64) as usize;
            let end = start.saturating_add(count).min(open.snapshot.len());
            Ok(open.snapshot[start..end].to_vec())
        }
    }
    pub fn write(&self, fs: &mut impl FileSystem, offset: u64, data: &[u8]) -> Result<()> {
        self.metadata(fs)?;
        let open = self
            .opened
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("fid is not open"))?;
        ensure!(open.mode == 1, "fid is not open for writing");
        ensure!(offset == 0, "command writes require offset zero");
        fs.write(&self.path, std::str::from_utf8(data)?)
    }
}
