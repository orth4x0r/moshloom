//! Static image decoding (PNG, JPEG, WebP, BMP, GIF, TIFF, ICO) via Windows Imaging Component (WIC).
//!
//! Decodes once on open into a single top-down BGRA pixel buffer matching [`crate::VideoFrame::bgra`]
//! while preserving straight alpha (`0..255`) for transparent PNG/WebP overlays.

use std::path::Path;

use windows::Win32::Foundation::{GENERIC_READ, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::core::{HSTRING, Interface};

use crate::{VideoError, VideoInfo};

const MAX_IMAGE_DIM: u32 = 16_384;
/// The longest side a picture is kept at. A 48-megapixel phone photo is 195 MB as pixels, and as
/// much three times over on the GPU, for a stage that shows two of them.
const MAX_KEPT_DIM: u32 = 3_840;

/// The size a `w` x `h` picture is kept at: the same shape, no side longer than [`MAX_KEPT_DIM`].
fn kept_size(w: u32, h: u32) -> (u32, u32) {
    let longest = w.max(h);
    if longest <= MAX_KEPT_DIM {
        return (w, h);
    }
    let scale = |side: u32| {
        let scaled = u64::from(side) * u64::from(MAX_KEPT_DIM) + u64::from(longest) / 2;
        ((scaled / u64::from(longest)) as u32).max(1)
    };
    (scale(w), scale(h))
}

const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff", "ico",
];

/// Returns `true` when `path` has a supported static image extension.
pub(crate) fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| IMAGE_EXTS.iter().any(|k| ext.eq_ignore_ascii_case(k)))
}

struct ComGuard(bool);

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// Decodes a static image file into top-down tightly packed BGRA (`w * h * 4` bytes).
pub(crate) fn load_image_bgra(path: &Path) -> Result<(VideoInfo, Vec<u8>), VideoError> {
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        return Err(VideoError::Backend(format!("WIC CoInitializeEx: {hr:?}")));
    }
    let _com = ComGuard(hr == S_OK || hr == S_FALSE);

    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| VideoError::Backend(format!("WIC factory: {e}")))?;

    let decoder = unsafe {
        factory.CreateDecoderFromFilename(
            &HSTRING::from(path.as_os_str()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnLoad,
        )
    }
    .map_err(|e| VideoError::Unsupported(format!("{}: {e}", path.display())))?;

    let frame = unsafe { decoder.GetFrame(0) }
        .map_err(|e| VideoError::Decode(format!("{}: GetFrame: {e}", path.display())))?;
    let source: IWICBitmapSource = frame
        .cast()
        .map_err(|e| VideoError::Decode(format!("{}: IWICBitmapSource: {e}", path.display())))?;

    let converter = unsafe { factory.CreateFormatConverter() }
        .map_err(|e| VideoError::Backend(format!("WIC format converter: {e}")))?;
    unsafe {
        converter.Initialize(
            &source,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
    }
    .map_err(|e| VideoError::Decode(format!("{}: convert to BGRA: {e}", path.display())))?;

    let mut w = 0u32;
    let mut h = 0u32;
    unsafe { converter.GetSize(&mut w, &mut h) }
        .map_err(|e| VideoError::Decode(format!("{}: GetSize: {e}", path.display())))?;
    if w == 0 || h == 0 || w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
        return Err(VideoError::Unsupported(format!(
            "{}: unsupported image dimensions {w}x{h}",
            path.display()
        )));
    }

    // Scaled down after the conversion, so that every format goes through the same path.
    let (kept_w, kept_h) = kept_size(w, h);
    let mut pixels: IWICBitmapSource = converter
        .cast()
        .map_err(|e| VideoError::Decode(format!("{}: IWICBitmapSource: {e}", path.display())))?;
    if (kept_w, kept_h) != (w, h) {
        let scaler = unsafe { factory.CreateBitmapScaler() }
            .map_err(|e| VideoError::Backend(format!("WIC scaler: {e}")))?;
        unsafe { scaler.Initialize(&pixels, kept_w, kept_h, WICBitmapInterpolationModeFant) }
            .map_err(|e| VideoError::Decode(format!("{}: scale down: {e}", path.display())))?;
        pixels = scaler
            .cast()
            .map_err(|e| VideoError::Decode(format!("{}: IWICBitmapSource: {e}", path.display())))?;
        (w, h) = (kept_w, kept_h);
    }

    let stride = w
        .checked_mul(4)
        .ok_or_else(|| VideoError::Unsupported("image stride overflow".into()))?;
    let total = (stride as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| VideoError::Unsupported("image size overflow".into()))?;
    let mut bgra = vec![0u8; total];
    unsafe { pixels.CopyPixels(std::ptr::null(), stride, &mut bgra) }
        .map_err(|e| VideoError::Decode(format!("{}: CopyPixels: {e}", path.display())))?;

    Ok((
        VideoInfo {
            w,
            h,
            fps: 1.0,
            duration_s: 1.0,
        },
        bgra,
    ))
}

#[cfg(test)]
mod tests {
    use super::{is_image_path, kept_size};
    use crate::VideoSource;
    use std::path::Path;

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn adler32(bytes: &[u8]) -> u32 {
        let mut a = 1u32;
        let mut b = 0u32;
        for &byte in bytes {
            a = (a + u32::from(byte)) % 65_521;
            b = (b + a) % 65_521;
        }
        (b << 16) | a
    }

    fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(tag);
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    }

    fn encode_rgba_png_2x2(rows: &[[u8; 8]; 2]) -> Vec<u8> {
        let mut raw = Vec::with_capacity(18);
        for row in rows {
            raw.push(0); // Filter type 0 (None)
            raw.extend_from_slice(row);
        }
        let len = raw.len() as u16;
        let mut zlib = Vec::with_capacity(2 + 5 + raw.len() + 4);
        zlib.extend_from_slice(&[0x78, 0x01, 0x01]);
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&raw);
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&2u32.to_be_bytes());
        ihdr.extend_from_slice(&2u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        push_png_chunk(&mut png, b"IHDR", &ihdr);
        push_png_chunk(&mut png, b"IDAT", &zlib);
        push_png_chunk(&mut png, b"IEND", &[]);
        png
    }

    #[test]
    fn only_pictures_larger_than_4k_are_scaled_down_and_keep_their_shape() {
        assert_eq!(kept_size(1920, 1080), (1920, 1080));
        assert_eq!(kept_size(3840, 2160), (3840, 2160));
        assert_eq!(kept_size(8064, 6048), (3840, 2880));
        assert_eq!(kept_size(6048, 8064), (2880, 3840));
        assert_eq!(kept_size(16_384, 1), (3840, 1));
    }

    #[test]
    fn recognizes_image_extensions_case_insensitively() {
        for name in [
            "a.png", "B.JPG", "c.jpeg", "d.WeBp", "e.bmp", "f.gif", "g.tiff",
        ] {
            assert!(is_image_path(Path::new(name)), "{name} should match");
        }
        assert!(!is_image_path(Path::new("clip.mp4")));
        assert!(!is_image_path(Path::new("clip.mov")));
    }

    #[test]
    fn decodes_png_preserving_alpha_via_wic_and_video_source() {
        let path = std::env::temp_dir().join(format!(
            "ilana_wic_alpha_test_{}.png",
            std::process::id()
        ));
        // Top row: opaque red, transparent green; bottom row: semi blue, opaque white.
        let png = encode_rgba_png_2x2(&[
            [255, 0, 0, 255, 0, 255, 0, 0],
            [0, 0, 255, 128, 255, 255, 255, 255],
        ]);
        std::fs::write(&path, png).expect("write test png");

        let mut src = VideoSource::open(&path).expect("open static png via VideoSource");
        let info = src.info();
        assert_eq!((info.w, info.h), (2, 2));
        assert!(!src.is_hap());

        let frame0 = src.frame_at(0.0).expect("frame at 0s").clone();
        let frame5 = src.frame_at(5.0).expect("frame at 5s").clone();
        assert_eq!(frame0.bgra, frame5.bgra);
        assert_eq!(frame0.bgra.len(), 16);
        // Top-left: opaque red -> BGRA [0, 0, 255, 255]
        assert_eq!(&frame0.bgra[0..4], &[0, 0, 255, 255]);
        // Top-right: transparent -> alpha 0
        assert_eq!(frame0.bgra[7], 0);
        // Bottom-left: blue with alpha 128 -> BGRA [255, 0, 0, 128]
        assert_eq!(&frame0.bgra[8..12], &[255, 0, 0, 128]);
        // Bottom-right: opaque white -> BGRA [255, 255, 255, 255]
        assert_eq!(&frame0.bgra[12..16], &[255, 255, 255, 255]);

        let _ = std::fs::remove_file(&path);
    }
}
