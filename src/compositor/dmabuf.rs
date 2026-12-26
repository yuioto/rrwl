//! Optional Linux GPU clients. Composition and readback remain on Pixman.
use super::App;
use anyhow::{Context, Result, ensure};
use smithay::{
    backend::{
        allocator::{Buffer, Format, Fourcc, Modifier, dmabuf::Dmabuf},
        renderer::{ImportDma, Renderer, pixman::PixmanRenderer},
    },
    delegate_dmabuf,
    reexports::wayland_server::DisplayHandle,
    wayland::dmabuf::{
        DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier,
    },
};
use std::os::unix::fs::{FileTypeExt, MetadataExt};

fn supported(format: &Format) -> bool {
    format.modifier == Modifier::Linear
        && matches!(
            format.code,
            Fourcc::Argb8888 | Fourcc::Xrgb8888 | Fourcc::Abgr8888 | Fourcc::Xbgr8888
        )
}

pub(super) fn initialize(dh: &DisplayHandle, renderer: &PixmanRenderer) -> Result<DmabufState> {
    let mut state = DmabufState::new();
    if let Some(node) = std::env::var_os("RRWL_RENDER_NODE") {
        let meta = std::fs::metadata(&node).context("invalid RRWL_RENDER_NODE")?;
        let device = meta.rdev();
        ensure!(
            meta.file_type().is_char_device()
                && rustix::fs::major(device) == 226
                && (128..192).contains(&rustix::fs::minor(device)),
            "RRWL_RENDER_NODE must point to a DRM render node"
        );
        let formats = renderer.dmabuf_formats();
        let feedback =
            DmabufFeedbackBuilder::new(device, formats.iter().copied().filter(supported))
                .build()?;
        state.create_global_with_default_feedback::<App>(dh, &feedback);
    }
    Ok(state)
}

fn valid_layout(buffer: &Dmabuf) -> bool {
    let stride = buffer.strides().next().unwrap_or(0);
    supported(&buffer.format())
        && !buffer.y_inverted()
        && buffer.num_planes() == 1
        && buffer.offsets().next() == Some(0)
        && (1..=4096).contains(&buffer.width())
        && (1..=4096).contains(&buffer.height())
        && stride.is_multiple_of(4)
        && (buffer.width() * 4..=16384).contains(&stride)
}

impl DmabufHandler for App {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(&mut self, _: &DmabufGlobal, buffer: Dmabuf, reply: ImportNotifier) {
        // A headless session may go a long time without a screenshot.
        let _ = self.renderer.cleanup_texture_cache();
        if !valid_layout(&buffer) {
            eprintln!(
                "rrwl: unsupported DMA-BUF {:?} {:?}, planes {}, offset {:?}, stride {:?}, inverted {}",
                buffer.format(),
                buffer.size(),
                buffer.num_planes(),
                buffer.offsets().next(),
                buffer.strides().next(),
                buffer.y_inverted()
            );
            reply.failed();
        } else if let Err(err) = self.renderer.import_dmabuf(&buffer, None) {
            eprintln!("rrwl: DMA-BUF import failed: {err}");
            reply.failed();
        } else {
            let _ = reply.successful::<Self>();
        }
    }
}

delegate_dmabuf!(App);

#[cfg(test)]
mod tests;
