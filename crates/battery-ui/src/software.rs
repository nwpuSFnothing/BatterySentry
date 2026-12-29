//! One software drawing path shared by the native preview and the offscreen checks.
use crate::panel::Panel;
use egui::{Context, FontData, FontDefinitions, FontFamily, RawInput, Rect, ViewportId};
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

pub struct SoftwareUi {
    pub context: Context,
    renderer: EguiSoftwareRender,
    pub page: Panel,
    pub close: bool,
}

fn install_fonts(ctx: &Context, dir: &Path) -> bool {
    let mut fonts = FontDefinitions::default();
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    let segoe = fs::read(dir.join("segoeui.ttf")).ok();
    let cjk = ["msyh.ttc", "simhei.ttf", "simsun.ttc"]
        .into_iter()
        .find_map(|name| fs::read(dir.join(name)).ok());
    let chinese = cjk.is_some();
    if segoe.is_none() && cjk.is_none() {
        return false;
    }
    // Use the installed Windows font without bundling it in the portable ZIP.
    if let Some(bytes) = segoe {
        fonts
            .font_data
            .insert("segoe".into(), FontData::from_owned(bytes).into());
        proportional.insert(0, "segoe".into());
    }
    if let Some(bytes) = cjk {
        fonts
            .font_data
            .insert("cjk".into(), FontData::from_owned(bytes).into());
        proportional.push("cjk".into());
    }
    ctx.set_fonts(fonts);
    chinese
}

impl SoftwareUi {
    pub fn new() -> Self {
        let fonts = std::env::var_os("SystemRoot").map(|root| PathBuf::from(root).join("Fonts"));
        Self::with_system_fonts(fonts.as_deref())
    }

    fn with_system_fonts(dir: Option<&Path>) -> Self {
        let context = Context::default();
        crate::fluent::install(&context);
        let page = Panel::new(dir.is_some_and(|dir| install_fonts(&context, dir)));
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
    fn without_system_fonts_renders_an_english_panel() {
        let mut ui = SoftwareUi::with_system_fonts(None);
        ui.context.enable_accesskit();
        let mut pixels = vec![0; 460 * 540];
        let out = ui.draw(input(1.0), &mut pixels, 460, 540);
        assert!(pixels.iter().any(|pixel| *pixel != pixels[0]));
        let labels: Vec<String> = out
            .platform_output
            .accesskit_update
            .expect("accessibility tree")
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label().map(str::to_owned))
            .collect();
        assert!(labels.iter().any(|label| label.contains("Settings")));
    }

    #[test]
    fn fluent_frame_follows_theme_and_exposes_status_labels() {
        let mut ui = SoftwareUi::with_system_fonts(None);
        ui.context.enable_accesskit();
        let (width, height) = (360, 280);
        let mut pixels = vec![0; width * height];
        let frame = |theme| RawInput {
            system_theme: Some(theme),
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width as f32, height as f32),
            )),
            ..Default::default()
        };
        let out = ui.draw(frame(egui::Theme::Light), &mut pixels, width, height);
        let light = pixels[0];
        assert_ne!(light & 0x00FF_FFFF, 0, "light canvas must be rendered");
        let tree = out
            .platform_output
            .accesskit_update
            .expect("accessibility tree");
        for status in ["Change sample", "Charging · 36%", "Cached · 65%", "Expired"] {
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some(status) || node.value() == Some(status)),
                "missing label: {status}"
            );
        }
        ui.draw(frame(egui::Theme::Dark), &mut pixels, width, height);
        assert_eq!(ui.context.theme(), egui::Theme::Dark);
        assert_ne!(
            pixels[0], light,
            "canvas should change with the system theme"
        );
        ui.draw(frame(egui::Theme::Light), &mut pixels, width, height);
        assert_eq!(pixels[0], light);
    }

    #[test]
    #[ignore = "requires one of the supported Windows CJK fonts"]
    fn system_chinese_font_covers_mixed_ui_text() {
        let mut ui = SoftwareUi::new();
        let mut pixels = vec![0; 460 * 540];
        ui.draw(input(1.0), &mut pixels, 460, 540);
        let missing = ui.context.fonts_mut(|fonts| {
            let font = egui::FontId::proportional(16.0);
            "退出 BatterySentry（停止监控） · 充电中 36% · 正在读取设置…"
                .chars()
                .filter(|&ch| !fonts.has_glyph(&font, ch))
                .collect::<String>()
        });
        assert!(missing.is_empty(), "missing glyphs: {missing}");
    }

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
                    .is_zero(),
                "unexpected idle repaint at {scale}x: {:?}",
                ui.context.repaint_causes()
            );
        }
    }
}
