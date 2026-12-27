//! One software drawing path shared by the native preview and the offscreen checks.
use crate::panel::Panel;
use egui::{Context, FontData, FontDefinitions, FontFamily, RawInput, Rect, ViewportId};
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
use std::{fs, path::PathBuf, time::Instant};

pub struct SoftwareUi {
    pub context: Context,
    renderer: EguiSoftwareRender,
    pub page: Panel,
    pub close: bool,
}

fn install_font(ctx: &Context) -> bool {
    let Some(windows) = std::env::var_os("SystemRoot") else {
        return false;
    };
    let dir = PathBuf::from(windows).join("Fonts");
    let Some(bytes) = ["msyh.ttc", "simhei.ttf", "simsun.ttc"]
        .into_iter()
        .find_map(|name| fs::read(dir.join(name)).ok())
    else {
        return false;
    };
    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert("cjk".into(), FontData::from_owned(bytes).into());
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .push("cjk".into());
    ctx.set_fonts(fonts);
    true
}

impl SoftwareUi {
    pub fn new() -> Self {
        let context = Context::default();
        context.set_visuals(egui::Visuals::light());
        let page = Panel::new(install_font(&context));
        Self {
            context,
            page,
            renderer: EguiSoftwareRender::new(ColorFieldOrder::Bgra),
            close: false,
        }
    }

    pub fn draw(
        &mut self,
        input: RawInput,
        pixels: &mut [u32],
        width: usize,
        height: usize,
    ) -> egui::FullOutput {
        let mut out = self.context.run_ui(input, |ui| {
            self.close |= self.page.show(ui);
        });
        let meshes = self
            .context
            .tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
        pixels.fill(0);
        self.renderer.render(
            &mut BufferMutRef::new(bytemuck::cast_slice_mut(pixels), width, height),
            &meshes,
            &out.textures_delta,
            out.pixels_per_point,
        );
        out
    }
}

fn input(scale: f32) -> RawInput {
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(460.0, 540.0),
        )),
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&ViewportId::ROOT)
        .expect("root viewport")
        .native_pixels_per_point = Some(scale);
    input
}

pub fn benchmark() -> crate::Result<()> {
    for scale in [1.0, 1.5, 2.0] {
        let (w, h) = ((460.0 * scale) as usize, (540.0 * scale) as usize);
        let mut pixels = vec![0; w * h];
        let start = Instant::now();
        let mut ui = SoftwareUi::new();
        ui.draw(input(scale), &mut pixels, w, h);
        let first = start.elapsed();
        let cjk = ui
            .context
            .fonts_mut(|f| f.has_glyphs(&egui::FontId::proportional(16.0), "设备电量充电缓存"));
        let mut samples = Vec::with_capacity(40);
        for _ in 0..40 {
            ui.page.next_sample();
            let start = Instant::now();
            ui.draw(input(scale), &mut pixels, w, h);
            samples.push(start.elapsed());
        }
        samples.sort_unstable();
        println!(
            "{w}x{h} CJK={cjk} first={first:?} redraw_p50={:?} redraw_p95={:?} buffer_bytes={}",
            samples[19],
            samples[37],
            pixels.len() * 4
        );
        if pixels.iter().all(|p| *p == pixels[0]) {
            return Err("Blank software frame".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_frame_updates_survive_dpi_changes_and_idle() {
        let mut ui = SoftwareUi::new();
        for scale in [1.0, 1.5, 2.0, 1.0] {
            let (w, h) = ((460.0 * scale) as usize, (540.0 * scale) as usize);
            let mut pixels = vec![0; w * h];
            for _ in 0..3 {
                let out = ui.draw(input(scale), &mut pixels, w, h);
                assert_eq!(out.pixels_per_point, scale);
            }
            let old = pixels.clone();
            assert!(old.iter().any(|p| *p != old[0]));
            ui.page.next_sample();
            ui.draw(input(scale), &mut pixels, w, h);
            assert!(
                old != pixels,
                "sample change must update the rendered frame"
            );
            let out = ui.draw(input(scale), &mut pixels, w, h);
            assert!(
                !out.viewport_output[&ViewportId::ROOT]
                    .repaint_delay
                    .is_zero()
            );
        }
    }
}
