use super::{session::Session, wire};
use crate::vfs::{FileSystem, Metadata};
use anyhow::{Result, bail};

struct Files {
    data: String,
    alive: bool,
}
impl FileSystem for Files {
    fn stat(&mut self, path: &str) -> Result<Metadata> {
        let (id, directory, writable) = match path {
            "/" => (0, true, false),
            "/data" if self.alive => (1, false, false),
            "/ctl" => (2, false, true),
            _ => bail!("not found"),
        };
        Ok(Metadata {
            id,
            directory,
            readable: !writable,
            writable,
            length: if path == "/data" {
                self.data.len() as u64
            } else {
                0
            },
        })
    }
    fn list(&self, _: &str) -> Result<Vec<String>> {
        Ok(vec!["data".into(), "ctl".into()])
    }
    fn read(&mut self, _: &str) -> Result<Vec<u8>> {
        Ok(self.data.as_bytes().to_vec())
    }
    fn write(&mut self, _: &str, data: &str) -> Result<()> {
        self.data = data.into();
        Ok(())
    }
}
fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}
fn call(session: &mut Session, fs: &mut Files, kind: u8, body: Vec<u8>) -> Vec<u8> {
    session.handle(
        fs,
        &wire::response(kind, if kind == 100 { u16::MAX } else { 1 }, body),
    )
}
fn walk(session: &mut Session, fs: &mut Files, fid: u32, names: &[&str]) -> Vec<u8> {
    let mut body = words(&[0, fid]);
    body.extend_from_slice(&(names.len() as u16).to_le_bytes());
    for name in names {
        wire::string(&mut body, name);
    }
    call(session, fs, 110, body)
}
fn open(session: &mut Session, fs: &mut Files, fid: u32, mode: u8) -> Vec<u8> {
    let mut body = words(&[fid]);
    body.push(mode);
    call(session, fs, 112, body)
}
fn read(session: &mut Session, fs: &mut Files, fid: u32, offset: u64, count: u32) -> Vec<u8> {
    let mut body = words(&[fid]);
    body.extend_from_slice(&offset.to_le_bytes());
    body.extend(words(&[count]));
    call(session, fs, 116, body)
}
fn fixture() -> (Session, Files) {
    let mut s = Session::default();
    let mut fs = Files {
        data: "original".into(),
        alive: true,
    };
    let mut body = words(&[8192]);
    wire::string(&mut body, "9P2000");
    assert_eq!(call(&mut s, &mut fs, 100, body)[4], 101);
    let mut body = words(&[0, u32::MAX]);
    wire::string(&mut body, "user");
    wire::string(&mut body, "");
    assert_eq!(call(&mut s, &mut fs, 104, body)[4], 105);
    (s, fs)
}
#[test]
fn snapshot_is_stable_and_deleted_files_invalidate_fids() {
    let (mut s, mut fs) = fixture();
    assert_eq!(walk(&mut s, &mut fs, 1, &["data"])[4], 111);
    assert_eq!(open(&mut s, &mut fs, 1, 0)[4], 113);
    fs.data = "changed".into();
    assert_eq!(&read(&mut s, &mut fs, 1, 0, 3)[11..], b"ori");
    assert_eq!(&read(&mut s, &mut fs, 1, 3, 100)[11..], b"ginal");
    assert_eq!(read(&mut s, &mut fs, 1, u64::MAX, 100).len(), 11);
    fs.alive = false;
    assert_eq!(read(&mut s, &mut fs, 1, 0, 1)[4], 107);
    assert_eq!(call(&mut s, &mut fs, 120, words(&[1]))[4], 121);
}
#[test]
fn permissions_command_writes_and_partial_walks() {
    let (mut s, mut fs) = fixture();
    let partial = walk(&mut s, &mut fs, 1, &["data", "missing"]);
    assert_eq!(partial[4], 111);
    assert_eq!(&partial[7..9], &1u16.to_le_bytes());
    assert_eq!(open(&mut s, &mut fs, 1, 0)[4], 107);
    assert_eq!(walk(&mut s, &mut fs, 1, &["ctl"])[4], 111);
    assert_eq!(open(&mut s, &mut fs, 1, 0)[4], 107);
    assert_eq!(open(&mut s, &mut fs, 1, 17)[4], 113);
    let mut body = words(&[1]);
    body.extend_from_slice(&0u64.to_le_bytes());
    body.extend(words(&[3]));
    body.extend(b"new");
    assert_eq!(call(&mut s, &mut fs, 118, body.clone())[4], 119);
    assert_eq!(fs.data, "new");
    body[4] = 1;
    assert_eq!(call(&mut s, &mut fs, 118, body)[4], 107);
    assert_eq!(read(&mut s, &mut fs, 1, 0, 1)[4], 107);
    assert_eq!(walk(&mut s, &mut fs, 2, &["data"])[4], 111);
    assert_eq!(open(&mut s, &mut fs, 2, 1)[4], 107);
}
#[test]
fn directory_offsets_are_entry_boundaries_and_frames_are_checked() {
    let (mut s, mut fs) = fixture();
    assert_eq!(open(&mut s, &mut fs, 0, 0)[4], 113);
    let full = read(&mut s, &mut fs, 0, 0, 8192);
    assert_eq!(full[4], 117);
    let first = u16::from_le_bytes([full[11], full[12]]) as u32 + 2;
    assert_eq!(
        read(&mut s, &mut fs, 0, 0, first).len(),
        first as usize + 11
    );
    assert_eq!(
        read(&mut s, &mut fs, 0, first as u64, 8192).len() + first as usize,
        full.len()
    );
    assert_eq!(read(&mut s, &mut fs, 0, 1, 8192)[4], 107);
    assert_eq!(read(&mut s, &mut fs, 0, 0, 1)[4], 107);
    assert_eq!(call(&mut s, &mut fs, 124, vec![0])[4], 107);
    assert_eq!(call(&mut s, &mut fs, 102, vec![])[4], 107);
    assert_eq!(
        call(&mut s, &mut fs, 108, 7u16.to_le_bytes().to_vec())[4],
        109
    );
    let mut body = words(&[256]);
    wire::string(&mut body, "9P2000.L");
    assert_eq!(call(&mut s, &mut fs, 100, body)[4], 101);
    assert_eq!(read(&mut s, &mut fs, 0, 0, 1)[4], 107);
}

#[test]
fn version_reset_and_fid_limits_release_session_resources() {
    let (mut s, mut fs) = fixture();
    for fid in 1..128 {
        assert_eq!(walk(&mut s, &mut fs, fid, &[])[4], 111);
    }
    assert_eq!(walk(&mut s, &mut fs, 128, &[])[4], 107);
    assert_eq!(walk(&mut s, &mut fs, 1, &[])[4], 107);
    let mut version = words(&[256]);
    wire::string(&mut version, "9P2000");
    assert_eq!(call(&mut s, &mut fs, 100, version)[4], 101);
    assert_eq!(call(&mut s, &mut fs, 124, words(&[0]))[4], 107);
    let mut attach = words(&[0, u32::MAX]);
    wire::string(&mut attach, "rrwl");
    wire::string(&mut attach, "");
    assert_eq!(call(&mut s, &mut fs, 104, attach)[4], 105);
    assert_eq!(walk(&mut s, &mut fs, 1, &["data"])[4], 111);
    assert_eq!(open(&mut s, &mut fs, 1, 0)[4], 113);
    fs.data = "x".repeat(1000);
    assert!(read(&mut s, &mut fs, 1, 0, u32::MAX).len() <= 256);
}

#[test]
fn wstat_only_truncates_command_files_without_changing_metadata() {
    let (mut session, mut fs) = fixture();
    walk(&mut session, &mut fs, 1, &["ctl"]);
    walk(&mut session, &mut fs, 2, &["data"]);
    let body = |fid| {
        let mut data = words(&[fid]);
        data.extend_from_slice(&49u16.to_le_bytes());
        data.extend_from_slice(&47u16.to_le_bytes());
        data.extend_from_slice(&[255; 31]);
        data.extend_from_slice(&[0; 16]); // Zero length and four empty strings.
        data
    };
    assert_eq!(call(&mut session, &mut fs, 126, body(1))[4], 127);
    assert_eq!(fs.data, "original");
    for fid in [0, 2, 99] {
        assert_eq!(call(&mut session, &mut fs, 126, body(fid))[4], 107);
    }
    for offset in [6, 8, 14, 27, 31, 35, 39, 47] {
        let mut invalid = body(1);
        invalid[offset] ^= 1;
        assert_eq!(call(&mut session, &mut fs, 126, invalid)[4], 107);
    }
    for length in 0..body(1).len() {
        assert_eq!(
            call(&mut session, &mut fs, 126, body(1)[..length].to_vec())[4],
            107
        );
    }
    let mut trailing = body(1);
    trailing.push(0);
    assert_eq!(call(&mut session, &mut fs, 126, trailing)[4], 107);
}
