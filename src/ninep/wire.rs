//! 9P2000 framing and checked little-endian decoding.
use crate::vfs::Metadata;
use anyhow::{Result, bail, ensure};

pub(super) const MAX_MESSAGE: usize = 65_536;
pub(super) const NOFID: u32 = u32::MAX;
pub(super) enum Request {
    Version(u32, String),
    Attach(u32, u32, String, String),
    Flush(u16),
    Walk(u32, u32, Vec<String>),
    Open(u32, u8),
    Read(u32, u64, u32),
    Write(u32, u64, Vec<u8>),
    Clunk(u32),
    Stat(u32),
    Truncate(u32),
}
struct Decoder<'a>(&'a [u8]);
impl<'a> Decoder<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(n <= self.0.len(), "truncated message");
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn short(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    fn word(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn long(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    fn string(&mut self) -> Result<String> {
        let n = self.short()? as usize;
        Ok(std::str::from_utf8(self.take(n)?)?.to_owned())
    }
}
impl Request {
    pub(super) fn decode(kind: u8, data: &[u8]) -> Result<Self> {
        let mut d = Decoder(data);
        let request = match kind {
            100 => Self::Version(d.word()?, d.string()?),
            104 => Self::Attach(d.word()?, d.word()?, d.string()?, d.string()?),
            108 => Self::Flush(d.short()?),
            110 => {
                let fid = d.word()?;
                let newfid = d.word()?;
                let count = d.short()?;
                ensure!(count <= 16, "walk exceeds 16 elements");
                let names = (0..count).map(|_| d.string()).collect::<Result<_>>()?;
                Self::Walk(fid, newfid, names)
            }
            112 => Self::Open(d.word()?, d.byte()?),
            116 => Self::Read(d.word()?, d.long()?, d.word()?),
            118 => {
                let fid = d.word()?;
                let offset = d.long()?;
                let n = d.word()? as usize;
                Self::Write(fid, offset, d.take(n)?.to_vec())
            }
            120 => Self::Clunk(d.word()?),
            124 => Self::Stat(d.word()?),
            126 => {
                let fid = d.word()?;
                let size = d.short()? as usize;
                let mut stat = Decoder(d.take(size)?);
                ensure!(stat.short()? as usize == size - 2, "invalid stat size");
                // Only length may change: type, dev, qid, mode and times use sentinels.
                ensure!(
                    stat.take(31)?.iter().all(|&b| b == 255),
                    "metadata changes are unsupported"
                );
                ensure!(
                    stat.long()? == 0,
                    "only zero-length truncation is supported"
                );
                for _ in 0..4 {
                    ensure!(
                        stat.string()?.is_empty(),
                        "metadata changes are unsupported"
                    );
                }
                ensure!(stat.0.is_empty(), "trailing stat data");
                Self::Truncate(fid)
            }
            _ => bail!("unsupported 9P operation"),
        };
        ensure!(d.0.is_empty(), "trailing message data");
        Ok(request)
    }
}
pub(super) fn string(out: &mut Vec<u8>, value: &str) {
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
}
pub(super) fn qid(out: &mut Vec<u8>, meta: &Metadata) {
    out.push(if meta.directory { 0x80 } else { 0 });
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&meta.id.to_le_bytes());
}
pub(super) fn stat(path: &str, meta: &Metadata) -> Vec<u8> {
    let mut out = vec![0; 2];
    out.extend_from_slice(&0u16.to_le_bytes()); // type
    out.extend_from_slice(&0u32.to_le_bytes()); // dev
    qid(&mut out, meta);
    let mode: u32 = if meta.directory {
        0x8000_0140
    } else if meta.writable {
        0o200
    } else {
        0o400
    };
    out.extend_from_slice(&mode.to_le_bytes());
    out.extend_from_slice(&[0; 8]); // atime, mtime
    out.extend_from_slice(&meta.length.to_le_bytes());
    string(
        &mut out,
        if path == "/" {
            "/"
        } else {
            path.rsplit('/').next().unwrap()
        },
    );
    for _ in 0..3 {
        string(&mut out, "rrwl");
    }
    let size = (out.len() - 2) as u16;
    out[..2].copy_from_slice(&size.to_le_bytes());
    out
}
pub(super) fn response(kind: u8, tag: u16, body: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 7);
    out.extend_from_slice(&((body.len() + 7) as u32).to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend(body);
    out
}
