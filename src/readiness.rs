//! Owned readiness registrations for the single-threaded compositor loop.
use anyhow::Result;
use smithay::reexports::calloop::{
    Dispatcher, Interest, LoopHandle, Mode, PostAction, RegistrationToken, generic::Generic,
};
use std::os::fd::AsFd;

pub(crate) struct Watch {
    handle: LoopHandle<'static, bool>,
    token: RegistrationToken,
    writable: bool,
    source: Dispatcher<'static, Generic<std::os::fd::OwnedFd>, bool>,
}
impl Watch {
    pub(crate) fn new(fd: &impl AsFd, handle: &LoopHandle<'static, bool>) -> Result<Self> {
        let source = Dispatcher::new(
            Generic::new(
                fd.as_fd().try_clone_to_owned()?,
                Interest::READ,
                Mode::Level,
            ),
            |_, _, _| Ok(PostAction::Continue),
        );
        let token = handle.register_dispatcher(source.clone())?;
        Ok(Self {
            handle: handle.clone(),
            token,
            writable: false,
            source,
        })
    }
    pub(crate) fn writable(&mut self, writable: bool) -> Result<()> {
        if self.writable != writable {
            self.source.as_source_mut().interest = if writable {
                Interest::WRITE
            } else {
                Interest::READ
            };
            self.handle.update(&self.token)?;
            self.writable = writable;
        }
        Ok(())
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        self.handle.remove(self.token);
    }
}

pub(crate) struct Shutdown {
    registrations: Vec<signal_hook::SigId>,
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    _watch: Watch,
}
impl Shutdown {
    pub(crate) fn new(handle: &LoopHandle<'static, bool>) -> Result<Self> {
        let (read, write) = std::os::unix::net::UnixStream::pair()?;
        let mut shutdown = Self {
            registrations: Vec::new(),
            flag: Default::default(),
            _watch: Watch::new(&read, handle)?,
        };
        for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
            shutdown
                .registrations
                .push(signal_hook::flag::register(signal, shutdown.flag.clone())?);
            shutdown
                .registrations
                .push(signal_hook::low_level::pipe::register(
                    signal,
                    write.try_clone()?,
                )?);
        }
        Ok(shutdown)
    }
    pub(crate) fn interrupted(&self) -> bool {
        self.flag.load(std::sync::atomic::Ordering::Relaxed)
    }
}
impl Drop for Shutdown {
    fn drop(&mut self) {
        for id in self.registrations.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}
