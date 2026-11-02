//! Independent wire client for socket-level 9P regressions.
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::Duration,
};

pub(crate) struct Ninep {
    stream: UnixStream,
    next: u32,
}
fn string(out: &mut Vec<u8>, value: &str) {
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
}
impl Ninep {
    pub fn connect(runtime: &Path) -> Self {
        let stream = UnixStream::connect(runtime.join("rrwl/fs.sock")).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut client = Self { stream, next: 1 };
        let mut body = 8192u32.to_le_bytes().to_vec();
        string(&mut body, "9P2000");
        client.call(100, body).unwrap();
        let mut body = 0u32.to_le_bytes().to_vec();
        body.extend_from_slice(&u32::MAX.to_le_bytes());
        string(&mut body, "rrwl");
        string(&mut body, "");
        client.call(104, body).unwrap();
        client
    }
    fn call(&mut self, kind: u8, body: Vec<u8>) -> io::Result<Vec<u8>> {
        let tag = if kind == 100 { u16::MAX } else { 1 };
        let mut frame = ((body.len() + 7) as u32).to_le_bytes().to_vec();
        frame.push(kind);
        frame.extend_from_slice(&tag.to_le_bytes());
        frame.extend(body);
        // Split the length prefix to exercise short reads in the server.
        self.stream.write_all(&frame[..2])?;
        self.stream.write_all(&frame[2..])?;
        let mut size = [0; 4];
        self.stream.read_exact(&mut size)?;
        let size = u32::from_le_bytes(size) as usize;
        assert!((7..=8192).contains(&size));
        let mut response = vec![0; size - 4];
        self.stream.read_exact(&mut response)?;
        assert_eq!(&response[1..3], &tag.to_le_bytes());
        if response[0] == 107 {
            return Err(io::Error::other(
                String::from_utf8_lossy(&response[5..]).to_string(),
            ));
        }
        assert_eq!(response[0], kind + 1);
        Ok(response[3..].to_vec())
    }
    pub fn open(&mut self, path: &str, mode: u8) -> io::Result<u32> {
        let fid = self.next;
        self.next += 1;
        let mut body = 0u32.to_le_bytes().to_vec();
        body.extend_from_slice(&fid.to_le_bytes());
        let names: Vec<_> = path.split('/').filter(|name| !name.is_empty()).collect();
        body.extend_from_slice(&(names.len() as u16).to_le_bytes());
        for name in &names {
            string(&mut body, name);
        }
        let walked = self.call(110, body)?;
        if u16::from_le_bytes(walked[..2].try_into().unwrap()) as usize != names.len() {
            return Err(io::Error::other("partial walk"));
        }
        let mut body = fid.to_le_bytes().to_vec();
        body.push(mode);
        if let Err(error) = self.call(112, body) {
            self.clunk(fid)?;
            return Err(error);
        }
        Ok(fid)
    }
    pub fn read(&mut self, fid: u32, offset: u64, count: u32) -> io::Result<Vec<u8>> {
        let mut body = fid.to_le_bytes().to_vec();
        body.extend_from_slice(&offset.to_le_bytes());
        body.extend_from_slice(&count.to_le_bytes());
        let data = self.call(116, body)?;
        assert_eq!(
            u32::from_le_bytes(data[..4].try_into().unwrap()) as usize,
            data.len() - 4
        );
        Ok(data[4..].to_vec())
    }
    pub fn clunk(&mut self, fid: u32) -> io::Result<()> {
        self.call(120, fid.to_le_bytes().to_vec()).map(|_| ())
    }
    pub fn write(&mut self, path: &str, data: &str) -> io::Result<()> {
        let fid = self.open(path, 17)?;
        let mut body = fid.to_le_bytes().to_vec();
        body.extend_from_slice(&0u64.to_le_bytes());
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(data.as_bytes());
        let result = self.call(118, body);
        self.clunk(fid)?;
        let response = result?;
        assert_eq!(response, (data.len() as u32).to_le_bytes());
        Ok(())
    }
}
