use super::*;
use smithay::backend::allocator::dmabuf::DmabufFlags;

fn layout(size: (i32, i32), offset: u32, stride: u32, planes: u32, inverted: bool) -> Dmabuf {
    let flags = if inverted {
        DmabufFlags::Y_INVERT
    } else {
        DmabufFlags::empty()
    };
    let mut builder = Dmabuf::builder(size, Fourcc::Xrgb8888, Modifier::Linear, flags);
    for index in 0..planes {
        assert!(builder.add_plane(tempfile::tempfile().unwrap().into(), index, offset, stride));
    }
    builder.build().unwrap()
}

#[test]
fn only_accept_linear_packed_colors() {
    let mut format = Format {
        code: Fourcc::Argb8888,
        modifier: Modifier::Linear,
    };
    assert!(supported(&format));
    format.modifier = Modifier::Invalid;
    assert!(!supported(&format));
    format.modifier = Modifier::Linear;
    format.code = Fourcc::Nv12;
    assert!(!supported(&format));
}

#[test]
fn reject_ambiguous_or_unbounded_layouts_before_mapping() {
    let size = (1280, 720);
    assert!(valid_layout(&layout(size, 0, 5120, 1, false)));
    assert!(valid_layout(&layout(size, 0, 5376, 1, false)));
    for invalid in [
        layout(size, 4, 5120, 1, false),
        layout(size, 0, 5120, 2, false),
        layout(size, 0, 5120, 1, true),
        layout(size, 0, 5116, 1, false),
        layout(size, 0, 5121, 1, false),
        layout(size, 0, 16388, 1, false),
        layout((1280, 4097), 0, 5120, 1, false),
    ] {
        assert!(!valid_layout(&invalid));
    }
}
