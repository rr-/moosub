//! IME go/no-go spike: can egui take Japanese input through an input
//! method (fcitx5 on Linux, the Microsoft IME on Windows) well enough
//! for a subtitle editor? Type into both fields; the right-hand log
//! shows every IME event egui receives, so a broken composition is
//! visible even when the text field hides it.

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("moosub IME spike")
            .with_inner_size([900.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native(
        "moosub-spike-ime",
        options,
        Box::new(|cc| {
            install_cjk_font(&cc.egui_ctx);
            Ok(Box::<Spike>::default())
        }),
    )
}

/// egui's bundled fonts have no kana or kanji; borrow a system CJK font
/// so composed text renders instead of tofu.
fn install_cjk_font(ctx: &egui::Context) {
    const CANDIDATES: &[&str] = &[
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto/NotoSansJP-Regular.otf",
        "/usr/share/fonts/TTF/ipag.ttf",
        "C:\\Windows\\Fonts\\YuGothR.ttc",
        "C:\\Windows\\Fonts\\msgothic.ttc",
    ];
    let Some(bytes) = CANDIDATES.iter().find_map(|path| std::fs::read(path).ok()) else {
        eprintln!("no CJK font found; Japanese will render as boxes");
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("cjk".into(), egui::FontData::from_owned(bytes).into());
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("cjk".into());
    }
    ctx.set_fonts(fonts);
}

#[derive(Default)]
struct Spike {
    line: String,
    multiline: String,
    log: Vec<String>,
}

impl eframe::App for Spike {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.ctx().input(|input| {
            for event in &input.events {
                if let egui::Event::Ime(ime) = event {
                    let entry = format!("{ime:?}");
                    // Mirrored to stderr so a scripted run can be checked
                    // without screenshots.
                    eprintln!("ime: {entry}");
                    self.log.push(entry);
                }
            }
        });
        if self.log.len() > 500 {
            self.log.drain(..self.log.len() - 500);
        }

        egui::Panel::right("log").min_size(380.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("IME events");
                if ui.button("clear").clicked() {
                    self.log.clear();
                }
            });
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for entry in &self.log {
                        ui.monospace(entry);
                    }
                });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            ui.label("Single line (like the grid's inline editor):");
            ui.add(egui::TextEdit::singleline(&mut self.line).desired_width(f32::INFINITY));
            ui.add_space(12.0);
            ui.label("Multi-line (like the field editor):");
            ui.add(
                egui::TextEdit::multiline(&mut self.multiline)
                    .desired_width(f32::INFINITY)
                    .desired_rows(8),
            );
            ui.add_space(12.0);
            ui.monospace(format!("line = {:?}", self.line));
            ui.monospace(format!("multiline = {:?}", self.multiline));
            ui.add_space(12.0);
            ui.label("Check: preedit shows inline, the candidate window sits at the caret,");
            ui.label("commit inserts at the caret, Backspace during preedit edits the preedit,");
            ui.label("Escape cancels it, and switching fields mid-composition loses nothing.");
        });
    }
}
