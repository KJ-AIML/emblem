//! Windows Share UI (W4 wires `IDataTransferManagerInterop::ShowShareUIForWindow`).

/// Anchor rectangle in screen points (mirrors `emblem-sys-mac::share::ScreenRect`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub fn screen_rect(_window: &gpui::Window, _x: f32, _y: f32) -> Option<ScreenRect> {
    None
}

pub fn show(_on: &gpui::Window, _url: &str, _anchor: ScreenRect) -> bool {
    false
}
