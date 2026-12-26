//! Cross-build spike: eframe on wgpu plus vendored Lua 5.4. A Lua
//! snippet decides the window title.

use eframe::egui;
use mlua::Lua;

const SNIPPET: &str = r#"
    visub = { title = "visub exe spike (" .. _VERSION .. ")" }
    return visub.title
"#;

fn main() -> eframe::Result {
    let lua = Lua::new();
    let title: String = lua
        .load(SNIPPET)
        .eval()
        .unwrap_or_else(|e| format!("lua error: {e}"));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(&title)
            .with_inner_size([640.0, 360.0]),
        ..Default::default()
    };
    eframe::run_native(
        "visub-spike-exe",
        options,
        Box::new(move |_cc| Ok(Box::new(Spike { title }))),
    )
}

struct Spike {
    title: String,
}

impl eframe::App for Spike {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.heading(&self.title);
    }
}
