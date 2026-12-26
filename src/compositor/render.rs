use super::App;
use anyhow::Result;
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, ExportMem, Frame, Offscreen, Renderer,
            element::{
                Kind,
                surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
                utils::CropRenderElement,
            },
            pixman::PixmanRenderer,
            utils::draw_render_elements,
        },
    },
    utils::{Rectangle, Transform},
};

impl App {
    pub(super) fn screenshot(
        &mut self,
        crop: Option<Rectangle<i32, smithay::utils::Logical>>,
        raw: bool,
    ) -> Result<Vec<u8>> {
        let size = self.size.into();
        let mut image = self.renderer.create_buffer(Fourcc::Argb8888, size)?;
        let mut target = self.renderer.bind(&mut image)?;
        let elements = self
            .windows
            .iter()
            .rev()
            .filter(|w| w.mapped)
            .flat_map(|w| {
                let elements: Vec<WaylandSurfaceRenderElement<PixmanRenderer>> =
                    render_elements_from_surface_tree(
                        &mut self.renderer,
                        w.surface.wl_surface(),
                        w.origin().to_physical_precise_round(1.0),
                        1.0,
                        1.0,
                        Kind::Unspecified,
                    );
                elements.into_iter().filter_map(|e| {
                    CropRenderElement::from_element(e, 1.0, w.rect.to_physical_precise_round(1.0))
                })
            })
            .collect::<Vec<_>>();
        let damage = Rectangle::from_size(self.size.into());
        let mut frame = self
            .renderer
            .render(&mut target, self.size.into(), Transform::Normal)?;
        frame.clear(Color32F::new(0.08, 0.08, 0.08, 1.0), &[damage])?;
        draw_render_elements(&mut frame, 1.0, &elements, &[damage])?;
        frame.finish()?.wait()?;
        let region = crop
            .map(|r| Rectangle::new((r.loc.x, r.loc.y).into(), (r.size.w, r.size.h).into()))
            .unwrap_or(Rectangle::from_size(size));
        let mapping = self
            .renderer
            .copy_framebuffer(&target, region, Fourcc::Abgr8888)?;
        let bytes = self.renderer.map_texture(&mapping)?;
        if raw {
            let rgba = bytes.to_vec();
            #[cfg(target_endian = "big")]
            let mut rgba = rgba;
            #[cfg(target_endian = "big")]
            for pixel in rgba.chunks_exact_mut(4) {
                pixel.reverse();
            }
            debug_assert_eq!(rgba.len(), (region.size.w * region.size.h * 4) as usize);
            return Ok(rgba);
        }
        let mut ppm = format!("P6\n{} {}\n255\n", region.size.w, region.size.h).into_bytes();
        for pixel in bytes.as_chunks::<4>().0 {
            #[cfg(target_endian = "little")]
            ppm.extend_from_slice(&pixel[..3]);
            #[cfg(target_endian = "big")]
            ppm.extend_from_slice(&[pixel[3], pixel[2], pixel[1]]);
        }
        Ok(ppm)
    }
}
