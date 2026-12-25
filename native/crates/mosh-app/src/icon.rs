//! The program's embedded pictures: the window icon (64x64 RGBA) of the control and stage windows,
//! and the name in the top bar. `native/scripts/make_brand.py` draws both from `assets/brand`.

const ICON_SIZE: u32 = 64;
const ICON_RGBA: &[u8] = include_bytes!("../../../assets/icon_64.rgba");

/// The logo without its tile: the pads and the name, for a dark ground.
const WORDMARK_SIZE: [usize; 2] = [338, 48];
const WORDMARK_RGBA: &[u8] = include_bytes!("../../../assets/wordmark.rgba");

/// The picture of the name in the top bar.
pub fn wordmark() -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied(WORDMARK_SIZE, WORDMARK_RGBA)
}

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

    #[test]
    fn embedded_wordmark_fills_its_size() {
        assert_eq!(WORDMARK_RGBA.len(), WORDMARK_SIZE[0] * WORDMARK_SIZE[1] * 4);
        assert_eq!(wordmark().size, WORDMARK_SIZE);
    }
}
