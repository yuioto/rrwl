use super::{
    fid::{Fid, MAX_SNAPSHOT},
    wire::{self, MAX_MESSAGE, NOFID, Request},
};
use crate::vfs::FileSystem;
use anyhow::{Result, ensure};
use std::collections::HashMap;

pub(super) struct Session {
    pub msize: usize,
    negotiated: bool,
    fids: HashMap<u32, Fid>,
}
impl Default for Session {
    fn default() -> Self {
        Self {
            msize: MAX_MESSAGE,
            negotiated: false,
            fids: HashMap::new(),
        }
    }
}
impl Session {
    pub fn handle(&mut self, fs: &mut impl FileSystem, frame: &[u8]) -> Vec<u8> {
        let tag = u16::from_le_bytes([frame[5], frame[6]]);
        let result = Request::decode(frame[4], &frame[7..])
            .and_then(|request| self.dispatch(fs, tag, request));
        match result {
            Ok((kind, body)) => wire::response(kind, tag, body),
            Err(error) => {
                let message = error.to_string();
                let mut end = message.len().min(self.msize - 9);
                while !message.is_char_boundary(end) {
                    end -= 1;
                }
                let mut body = Vec::new();
                wire::string(&mut body, &message[..end]);
                wire::response(107, tag, body)
            }
        }
    }
    fn dispatch(
        &mut self,
        fs: &mut impl FileSystem,
        tag: u16,
        request: Request,
    ) -> Result<(u8, Vec<u8>)> {
        let mut body = Vec::new();
        if let Request::Version(msize, version) = request {
            ensure!(tag == u16::MAX, "Tversion requires NOTAG");
            ensure!(msize >= 256, "msize must be at least 256");
            self.fids.clear();
            self.msize = (msize as usize).min(MAX_MESSAGE);
            self.negotiated = version == "9P2000";
            body.extend_from_slice(&(self.msize as u32).to_le_bytes());
            wire::string(
                &mut body,
                if self.negotiated { "9P2000" } else { "unknown" },
            );
            return Ok((101, body));
        }
        ensure!(self.negotiated, "negotiate 9P2000 first");
        ensure!(tag != u16::MAX, "NOTAG is reserved for Tversion");
        let kind = match request {
            Request::Attach(fid, afid, _user, tree) => {
                ensure!(
                    afid == NOFID && (tree.is_empty() || tree == "/"),
                    "authentication and alternate trees are unsupported"
                );
                self.reserve(fid)?;
                let meta = fs.stat("/")?;
                wire::qid(&mut body, &meta);
                self.fids.insert(
                    fid,
                    Fid {
                        path: "/".into(),
                        id: meta.id,
                        opened: None,
                    },
                );
                105
            }
            Request::Flush(_oldtag) => 109, // Requests complete synchronously, in wire order.
            Request::Walk(fid, newfid, names) => {
                if newfid != fid {
                    self.reserve(newfid)?;
                }
                let old = self.fid(fid)?;
                ensure!(old.opened.is_none(), "cannot walk an open fid");
                let mut path = old.path.clone();
                let mut meta = old.metadata(fs)?;
                let mut qids = Vec::new();
                let mut walked = 0u16;
                for name in &names {
                    let step = (|| -> Result<_> {
                        ensure!(meta.directory, "not a directory");
                        ensure!(
                            !name.is_empty() && !name.contains('/') && !name.contains('\0'),
                            "invalid walk element"
                        );
                        let candidate = match name.as_str() {
                            "." => path.clone(),
                            ".." => path
                                .rsplit_once('/')
                                .filter(|(p, _)| !p.is_empty())
                                .map(|(p, _)| p.to_owned())
                                .unwrap_or_else(|| "/".into()),
                            _ => format!("{}/{}", path.trim_end_matches('/'), name),
                        };
                        Ok((fs.stat(&candidate)?, candidate))
                    })();
                    match step {
                        Ok((next, candidate)) => {
                            meta = next;
                            path = candidate;
                            wire::qid(&mut qids, &meta);
                            walked += 1;
                        }
                        Err(e) if walked == 0 => return Err(e),
                        Err(_) => break,
                    }
                }
                // A partial walk returns qids but does not bind or alter newfid.
                if walked as usize == names.len() {
                    self.fids.insert(
                        newfid,
                        Fid {
                            path,
                            id: meta.id,
                            opened: None,
                        },
                    );
                }
                body.extend_from_slice(&walked.to_le_bytes());
                body.extend(qids);
                111
            }
            Request::Open(fid, mode) => {
                let used: usize = self
                    .fids
                    .values()
                    .filter_map(|f| f.opened.as_ref())
                    .map(|o| o.snapshot.len())
                    .sum();
                let meta = self
                    .fids
                    .get_mut(&fid)
                    .ok_or_else(|| anyhow::anyhow!("unknown fid"))?
                    .open(fs, mode, MAX_SNAPSHOT - used)?;
                wire::qid(&mut body, &meta);
                body.extend_from_slice(&((self.msize - 24) as u32).to_le_bytes());
                113
            }
            Request::Read(fid, offset, count) => {
                let data =
                    self.fid(fid)?
                        .read(fs, offset, (count as usize).min(self.msize - 11))?;
                body.extend_from_slice(&(data.len() as u32).to_le_bytes());
                body.extend(data);
                117
            }
            Request::Write(fid, offset, data) => {
                self.fid(fid)?.write(fs, offset, &data)?;
                body.extend_from_slice(&(data.len() as u32).to_le_bytes());
                119
            }
            Request::Clunk(fid) => {
                ensure!(self.fids.remove(&fid).is_some(), "unknown fid");
                121
            }
            Request::Stat(fid) => {
                let fid = self.fid(fid)?;
                let meta = fid.metadata(fs)?;
                let stat = wire::stat(&fid.path, &meta);
                ensure!(stat.len() + 9 <= self.msize, "stat exceeds msize");
                body.extend_from_slice(&(stat.len() as u16).to_le_bytes());
                body.extend(stat);
                125
            }
            Request::Truncate(fid) => {
                let meta = self.fid(fid)?.metadata(fs)?;
                ensure!(meta.writable && !meta.directory, "permission denied");
                // Command files store no contents, just as with OWRITE|OTRUNC.
                127
            }
            Request::Version(..) => unreachable!(),
        };
        Ok((kind, body))
    }
    fn reserve(&self, fid: u32) -> Result<()> {
        ensure!(fid != NOFID, "NOFID is reserved");
        ensure!(!self.fids.contains_key(&fid), "fid already exists");
        ensure!(self.fids.len() < 128, "too many fids");
        Ok(())
    }
    fn fid(&self, fid: u32) -> Result<&Fid> {
        self.fids
            .get(&fid)
            .ok_or_else(|| anyhow::anyhow!("unknown fid"))
    }
}
