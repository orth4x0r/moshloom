//! Embedded runtime window icon (64x64 RGBA) for both the control window and stage window.

const ICON_SIZE: u32 = 64;
const ICON_RGBA: &[u8] = include_bytes!("../../../assets/icon_64.rgba");

/// Build the `winit` window icon from the embedded 64x64 RGBA asset.
pub fn window_icon() -> Option<winit::window::Icon> {
    winit::window::Icon::from_rgba(ICON_RGBA.to_vec(), ICON_SIZE, ICON_SIZE).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_window_icon_is_valid_64x64_rgba() {
        assert_eq!(ICON_RGBA.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        assert!(window_icon().is_some());
    }
}
