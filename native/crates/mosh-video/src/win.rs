//! Media Foundation: the only file in `mosh-video` that talks to Windows.
//!
//! A source reader is opened with hardware transforms enabled, so an H.264/HEVC decoder MFT can
//! run on the GPU; the reader's video processor then converts whatever the decoder emits into
//! top-down or bottom-up RGB32, which is BGRA in memory on little-endian Windows.
//!
//! Both halves run on the GPU when a Direct3D 11 device can be had: converting 1080p to RGB32 on
//! the CPU costs three times what decoding it does. A reader that fails there, at open or in the
//! middle of a clip (a driver reset), carries on in software.
//!
//! Frame rate and size are read from the negotiated media types, not guessed from samples, so a
//! variable-frame-rate clip still gets a usable `fps` (the nominal rate, used only to decide which
//! frame covers a timestamp).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Multithread,
};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer2, MF2DBuffer_LockFlags_Read, IMFAttributes, IMFDXGIDeviceManager, IMFMediaType, IMFSample, IMFSourceReader, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_RATE_RANGE_MAX, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_PD_DURATION, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_D3D_MANAGER,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_VERSION, MFCreateAttributes,
    MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Video, MFSTARTUP_FULL, MFStartup,
    MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantToUInt64,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Variant::VT_I8;
use windows::core::{GUID, HSTRING, Interface};

use crate::{VideoError, VideoInfo};

/// No picture appeared for this many reads in a row: the reader is stuck rather than ticking.
const MAX_EMPTY_READS: usize = 16;

/// 8K RGBA: a real frame never needs more, so a bad media type cannot ask for a huge allocation.
const MAX_FRAME_BYTES: usize = 7680 * 4320 * 4;

/// A decoded picture, in GPU memory when the reader decodes there.
pub(crate) type Sample = IMFSample;

/// The decoder for one file. Owned by [`crate::VideoSource`]; not `Send`, because Media Foundation
/// source readers are used from the thread that created them (COM apartment).
pub(crate) struct WinReader {
    reader: IMFSourceReader,
    w: usize,
    h: usize,
    /// Byte distance between rows in the negotiated RGB32 buffer. Not always `w * 4`: Media
    /// Foundation pads frames (this fixture is 160x90, the RGB32 buffer is 160x96 at pitch 640).
    pitch: usize,
    /// RGB32 from the reader is normally bottom-up: `MF_MT_DEFAULT_STRIDE` is negative, meaning
    /// that the first byte of the buffer is the bottom row of the picture.
    flip: bool,
    /// The file, while decoding on the GPU: what a fall back to software reopens.
    on_gpu: Option<PathBuf>,
    /// Where the reader is: the last picture's time, or the last seek's target before one.
    at: At,
}

#[derive(Clone, Copy)]
enum At {
    Seek(f64),
    Picture(f64),
}

impl WinReader {
    pub(crate) fn open(path: &Path) -> Result<(Self, VideoInfo), VideoError> {
        Self::open_on(path, true).or_else(|_| Self::open_on(path, false))
    }

    fn open_on(path: &Path, gpu: bool) -> Result<(Self, VideoInfo), VideoError> {
        ensure_media_foundation()?;
        let url = file_url(path)?;

        let mut raw_attributes: Option<IMFAttributes> = None;
        unsafe { MFCreateAttributes(&mut raw_attributes, 4) }
            .map_err(|e| VideoError::Backend(format!("MFCreateAttributes: {}", describe(&e))))?;
        let attributes = raw_attributes
            .ok_or_else(|| VideoError::Backend("MFCreateAttributes returned null".into()))?;
        // Task 1.11: allow the reader to bind a hardware decoder MFT (DXVA), and to insert the
        // video processor MFT that produces the RGB32 output type asked for below.
        unsafe { attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, u32::from(gpu)) }
            .map_err(|e| VideoError::Backend(format!("hardware transforms: {}", describe(&e))))?;
        let processing = if gpu {
            let manager = d3d_manager()
                .map_err(|e| VideoError::Backend(format!("Direct3D 11: {}", describe(&e))))?;
            unsafe { attributes.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &manager) }
                .map_err(|e| VideoError::Backend(format!("D3D manager: {}", describe(&e))))?;
            &MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING
        } else {
            &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING
        };
        unsafe { attributes.SetUINT32(processing, 1) }
            .map_err(|e| VideoError::Backend(format!("video processing: {}", describe(&e))))?;

        let reader = unsafe { MFCreateSourceReaderFromURL(&url, &attributes) }.map_err(|e| {
            VideoError::Backend(format!("MFCreateSourceReaderFromURL: {}", describe(&e)))
        })?;

        let stream = stream_index();
        unsafe { reader.SetStreamSelection(all_streams_index(), false) }
            .map_err(|e| VideoError::Backend(format!("SetStreamSelection: {}", describe(&e))))?;
        unsafe { reader.SetStreamSelection(stream, true) }
            .map_err(|e| VideoError::Backend(format!("SetStreamSelection: {}", describe(&e))))?;

        let native = unsafe { reader.GetNativeMediaType(stream, 0) }.map_err(|e| {
            VideoError::Unsupported(format!(
                "no video stream in {}: {}",
                path.display(),
                describe(&e)
            ))
        })?;
        let frame_size = unsafe { native.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
        if frame_size == 0 {
            return Err(VideoError::Unsupported(format!(
                "{} has no frame size",
                path.display()
            )));
        }
        let fps = nominal_fps(&native);

        let output = unsafe { MFCreateMediaType() }
            .map_err(|e| VideoError::Backend(format!("MFCreateMediaType: {}", describe(&e))))?;
        unsafe { output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video) }
            .map_err(|e| VideoError::Backend(format!("output major type: {}", describe(&e))))?;
        unsafe { output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32) }
            .map_err(|e| VideoError::Backend(format!("output subtype: {}", describe(&e))))?;
        unsafe { output.SetUINT64(&MF_MT_FRAME_SIZE, frame_size) }
            .map_err(|e| VideoError::Backend(format!("output frame size: {}", describe(&e))))?;
        unsafe { output.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32) }
            .map_err(|e| VideoError::Backend(format!("output interlace mode: {}", describe(&e))))?;
        if let Ok(rate) = unsafe { native.GetUINT64(&MF_MT_FRAME_RATE_RANGE_MAX) } {
            let _ = unsafe { output.SetUINT64(&MF_MT_FRAME_RATE, rate) };
        }
        unsafe { reader.SetCurrentMediaType(stream, None, &output) }.map_err(|e| {
            VideoError::Unsupported(format!(
                "{} cannot be converted to RGB32 (H.264/HEVC only in v1): {}",
                path.display(),
                describe(&e)
            ))
        })?;

        let current = unsafe { reader.GetCurrentMediaType(stream) }.ok();
        let (w, h) = current
            .as_ref()
            .and_then(|t| unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) }.ok())
            .map(|fs| ((fs >> 32) as u32, fs as u32))
            .filter(|(w, h)| *w > 0 && *h > 0)
            .unwrap_or(((frame_size >> 32) as u32, frame_size as u32));
        // The row stride and the row order are both the negotiator's to decide; a missing stride
        // means the tight top-down layout, which is what an RGB32 output type asks for.
        let (pitch, flip) = current
            .as_ref()
            .and_then(|t| unsafe { t.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.ok())
            .map(|stride| {
                let stride = stride as i32;
                (stride.unsigned_abs() as usize, stride < 0)
            })
            .unwrap_or((w as usize * 4, false));
        let pitch = pitch.max(w as usize * 4);

        let duration = unsafe {
            reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
        }
        .ok()
        .and_then(|pv| unsafe { PropVariantToUInt64(&pv) }.ok())
        .map(|hundred_ns| hundred_ns as f64 / 1e7)
        .unwrap_or(0.0);
        if !duration.is_finite() || duration <= 0.0 {
            return Err(VideoError::Unsupported(format!(
                "{} reports no duration",
                path.display()
            )));
        }

        let info = VideoInfo {
            w,
            h,
            fps,
            duration_s: duration,
        };
        Ok((
            Self {
                reader,
                w: w as usize,
                h: h as usize,
                pitch,
                flip,
                on_gpu: gpu.then(|| path.to_path_buf()),
                at: At::Seek(0.0),
            },
            info,
        ))
    }

    /// Moves the reader to the keyframe at or before `t_s`; the next read starts from there.
    pub(crate) fn seek(&mut self, t_s: f64) -> Result<(), VideoError> {
        self.at = At::Seek(t_s);
        match self.set_position(t_s) {
            Err(error) if self.on_gpu.is_some() => self.fall_back(error),
            result => result,
        }
    }

    /// Carry on in software from the same place, after `error` on the GPU.
    fn fall_back(&mut self, error: VideoError) -> Result<(), VideoError> {
        let Some(path) = self.on_gpu.take() else {
            return Err(error);
        };
        let at = self.at;
        *self = Self::open_on(&path, false)?.0;
        self.at = at;
        match at {
            At::Seek(t_s) => self.set_position(t_s),
            At::Picture(pts_s) => {
                self.set_position(pts_s)?;
                // Up to and including the picture already handed over.
                while self.next_sample()?.is_some_and(|(pts, _)| pts + 1e-4 < pts_s) {}
                Ok(())
            }
        }
    }

    fn set_position(&self, t_s: f64) -> Result<(), VideoError> {
        let position = (t_s.max(0.0) * 1e7).round().clamp(0.0, i64::MAX as f64) as i64;
        let value = propvariant_i64(position);
        unsafe { self.reader.SetCurrentPosition(&GUID::from_u128(0), &value) }
            .map_err(|e| VideoError::Backend(format!("SetCurrentPosition: {}", describe(&e))))
    }

    /// Decodes the next picture into `dst` and returns its presentation time, or `None` at the end
    /// of the stream. `dst` keeps its allocation between calls.
    pub(crate) fn read_frame(&mut self, dst: &mut Vec<u8>) -> Result<Option<f64>, VideoError> {
        match self.step()? {
            Some((pts_s, sample)) => self.fetch(&sample, dst).map(|()| Some(pts_s)),
            None => Ok(None),
        }
    }

    /// Decodes the next picture and leaves it where it is; [`Self::fetch`] copies it out.
    pub(crate) fn step(&mut self) -> Result<Option<(f64, Sample)>, VideoError> {
        let next = match self.next_sample() {
            Err(error) if self.on_gpu.is_some() => {
                self.fall_back(error)?;
                self.next_sample()?
            }
            next => next?,
        };
        if let Some((pts_s, _)) = &next {
            self.at = At::Picture(*pts_s);
        }
        Ok(next)
    }

    /// Copies a decoded picture out. A GPU that cannot do it is given up; the picture is lost.
    pub(crate) fn fetch(&mut self, sample: &Sample, dst: &mut Vec<u8>) -> Result<(), VideoError> {
        let result = blit(dst, sample, self.w, self.h, self.pitch, self.flip);
        if result.is_err() && self.on_gpu.is_some() {
            self.fall_back(VideoError::Decode("the GPU picture cannot be read".into()))?;
        }
        result
    }

    /// The reader's next picture and its presentation time.
    ///
    /// The geometry fixed at `open` is the reader's output type, which the video processor
    /// negotiates once. `MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED` is therefore ignored: what the
    /// reader reports mid-stream is the decoder's own padded frame size (90 rows become 96 for
    /// H.264), not the RGB32 output requested here, and following it resized the frame buffer to
    /// the wrong geometry.
    fn next_sample(&self) -> Result<Option<(f64, Sample)>, VideoError> {
        let stream = stream_index();
        let mut empty_reads = 0;
        loop {
            let mut flags = 0u32;
            let mut timestamp = 0i64;
            let mut sample: Option<IMFSample> = None;
            unsafe {
                self.reader.ReadSample(
                    stream,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )
            }
            .map_err(|e| VideoError::Backend(format!("ReadSample: {}", describe(&e))))?;

            if flags & (MF_SOURCE_READERF_ERROR.0 as u32) != 0 {
                return Err(VideoError::Decode("source reader reported an error".into()));
            }
            if let Some(sample) = sample {
                return Ok(Some((timestamp as f64 / 1e7, sample)));
            }
            if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                return Ok(None);
            }

            // A stream tick or a hole in the file: no picture yet, ask again.
            empty_reads += 1;
            if empty_reads >= MAX_EMPTY_READS {
                return Err(VideoError::Decode(format!(
                    "no picture after {MAX_EMPTY_READS} reads"
                )));
            }
        }
    }
}

/// Copies one decoded sample into `dst` as tightly packed BGRA. One contiguous buffer, no
/// allocation once `dst` is the right size.
fn blit(
    dst: &mut Vec<u8>,
    sample: &IMFSample,
    w: usize,
    h: usize,
    pitch: usize,
    flip: bool,
) -> Result<(), VideoError> {
    let row = w * 4;
    let need = row * h;
    if need == 0 {
        return Err(VideoError::Decode("frame has no pixels".into()));
    }
    if need > MAX_FRAME_BYTES {
        return Err(VideoError::Decode(format!(
            "frame of {w}x{h} is larger than 8K; refusing to allocate {need} bytes"
        )));
    }
    if dst.len() != need {
        dst.clear();
        dst.resize(need, 0);
    }

    let buffer = unsafe { sample.ConvertToContiguousBuffer() }
        .map_err(|e| VideoError::Backend(format!("ConvertToContiguousBuffer: {}", describe(&e))))?;

    // The preferred path: a 2D buffer knows its own signed stride and gives us visual row 0 in
    // `scanline` (`pbScanline0`). For bottom-up RGB32 (`buffer_pitch < 0`), `scanline` points to
    // the highest row in memory and subsequent visual rows sit at negative offsets from it.
    // Locked for reading only, or a GPU picture would be copied back on unlock.
    if let Ok(image) = buffer.cast::<IMF2DBuffer2>() {
        let mut scanline: *mut u8 = std::ptr::null_mut();
        let mut start: *mut u8 = std::ptr::null_mut();
        let (mut buffer_pitch, mut len) = (0i32, 0u32);
        let locked = unsafe {
            image.Lock2DSize(
                MF2DBuffer_LockFlags_Read,
                &mut scanline,
                &mut buffer_pitch,
                &mut start,
                &mut len,
            )
        };
        if locked.is_ok() {
            let abs_pitch = buffer_pitch.unsigned_abs() as usize;
            // The rows run up from `scanline`, or down from it when bottom-up: a picture smaller
            // than the size negotiated at open must not be read past its buffer.
            let rows = (h - 1) * abs_pitch;
            let offset = (scanline as usize).wrapping_sub(start as usize);
            let fits = offset <= len as usize
                && if buffer_pitch < 0 {
                    offset >= rows && offset + row <= len as usize
                } else {
                    offset + rows + row <= len as usize
                };
            let copied = !scanline.is_null() && abs_pitch >= row && fits;
            if copied {
                copy_rows(dst, need, row, h, scanline, buffer_pitch as isize);
            }
            let _ = unsafe { image.Unlock2D() };
            if copied {
                return Ok(());
            }
        }
    }

    // Otherwise one contiguous allocation: the stride is the negotiated one from the media type,
    // never the buffer length divided by the height, because the buffer can carry padded rows
    // (160x90 is delivered as 160x96, which made that division come out as 682 instead of 640).
    let mut scanline: *mut u8 = std::ptr::null_mut();
    unsafe { buffer.Lock(&mut scanline, None, None) }
        .map_err(|e| VideoError::Backend(format!("IMFMediaBuffer::Lock: {}", describe(&e))))?;
    let available = unsafe { buffer.GetCurrentLength() }.unwrap_or(0) as usize;
    let stride = pitch.max(row);
    let required = (h - 1) * stride + row;
    let result = if scanline.is_null() {
        Err(VideoError::Decode(
            "decoded sample has a null buffer".into(),
        ))
    } else if required > available || stride > isize::MAX as usize {
        // A media type that lies about its stride would otherwise read past the buffer.
        Err(VideoError::Decode(format!(
            "sample holds {available} bytes, {w}x{h} at stride {stride} needs {required}"
        )))
    } else {
        let (scanline0, signed_pitch) = contiguous_scanline0(scanline, h, stride, flip);
        copy_rows(dst, need, row, h, scanline0, signed_pitch);
        Ok(())
    };
    let _ = unsafe { buffer.Unlock() };
    result
}

/// Converts an `IMFMediaBuffer::Lock` base pointer (lowest address in memory), unsigned stride,
/// and bottom-up `flip` flag into `(scanline0, signed_pitch)` matching `Lock2D` row order.
fn contiguous_scanline0(base: *const u8, h: usize, stride: usize, flip: bool) -> (*const u8, isize) {
    if flip {
        // SAFETY: callers checked `(h - 1) * stride + row <= available` and `stride <= isize::MAX`.
        let top = unsafe { base.add((h - 1) * stride) };
        (top, -(stride as isize))
    } else {
        (base, stride as isize)
    }
}

/// Row-wise copy from a locked Media Foundation buffer into top-down BGRA rows using signed
/// `isize` pointer arithmetic from `scanline0` (`pbScanline0`).
fn copy_rows(
    dst: &mut [u8],
    need: usize,
    row: usize,
    h: usize,
    scanline0: *const u8,
    pitch: isize,
) {
    let dst = &mut dst[..need];
    for y in 0..h {
        // SAFETY: `scanline0` points to visual row 0 and each subsequent row sits at `y * pitch`
        // bytes (negative when bottom-up in memory), with at least `row` readable bytes per row.
        let src_row = unsafe { std::slice::from_raw_parts(scanline0.offset(y as isize * pitch), row) };
        let dst_row = &mut dst[y * row..(y + 1) * row];
        dst_row.copy_from_slice(src_row);
        // Media Foundation's `MFVideoFormat_RGB32` delivers BGRX where byte 3 may be 0; force
        // opaque alpha so `overlay_video.wgsl` can preserve real alpha on PNG/WebP images.
        for px in dst_row.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
}

fn stream_index() -> u32 {
    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32
}

fn all_streams_index() -> u32 {
    MF_SOURCE_READER_ALL_STREAMS.0 as u32
}

/// `MF_MT_FRAME_RATE` packed as `(numerator << 32) | denominator`, falling back to the nominal
/// maximum rate, then to 30 fps for files that do not declare one.
fn nominal_fps(type_: &IMFMediaType) -> f64 {
    unsafe { type_.GetUINT64(&MF_MT_FRAME_RATE) }
        .ok()
        .and_then(unpack_ratio)
        .or_else(|| {
            unsafe { type_.GetUINT64(&MF_MT_FRAME_RATE_RANGE_MAX) }
                .ok()
                .and_then(unpack_ratio)
        })
        .unwrap_or(30.0)
}

fn unpack_ratio(packed: u64) -> Option<f64> {
    let numerator = (packed >> 32) as u32;
    let denominator = packed as u32;
    if numerator == 0 || denominator == 0 {
        return None;
    }
    Some(f64::from(numerator) / f64::from(denominator))
}

/// A `VT_I8` propvariant holding a 100 ns position, which is what `SetCurrentPosition` wants with
/// a null time-format GUID.
fn propvariant_i64(value: i64) -> PROPVARIANT {
    PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_I8,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 { hVal: value },
            }),
        },
    }
}

/// Media Foundation needs `MFStartup` once per process, and COM once per thread. Every call is
/// cheap after the first, so `open` just runs both.
/// A Direct3D 11 device of its own for one reader, on the default adapter.
fn d3d_manager() -> windows::core::Result<IMFDXGIDeviceManager> {
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }?;
    let device = device.ok_or_else(windows::core::Error::empty)?;
    // Media Foundation's worker threads and this one share the device.
    let _ = unsafe { device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true) };
    let (mut token, mut manager) = (0, None);
    unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager) }?;
    let manager: IMFDXGIDeviceManager = manager.ok_or_else(windows::core::Error::empty)?;
    unsafe { manager.ResetDevice(&device, token) }?;
    Ok(manager)
}

fn ensure_media_foundation() -> Result<(), VideoError> {
    // SAFETY: no reserved pointer; MTA is what a decode thread wants. A thread that is already in
    // an apartment gets RPC_E_CHANGED_MODE, which is fine: Media Foundation works in both.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };

    static START: OnceLock<Result<(), String>> = OnceLock::new();
    START
        .get_or_init(|| match unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
            Ok(()) => Ok(()),
            Err(e) => Err(describe(&e)),
        })
        .clone()
        .map_err(VideoError::Backend)
}

/// A local path as the wide string the source reader accepts. `MFCreateSourceReaderFromURL` takes
/// a URL, and for a file on disk a plain Win32 path works; the `\\?\` prefix canonicalize adds is
/// stripped because Media Foundation's scheme handlers reject it.
fn file_url(path: &Path) -> Result<HSTRING, VideoError> {
    use std::os::windows::ffi::OsStrExt;

    if !path.is_file() {
        return Err(VideoError::NotFound(path.to_path_buf()));
    }
    let absolute =
        std::fs::canonicalize(path).map_err(|_| VideoError::NotFound(path.to_path_buf()))?;
    let text = absolute.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let wide: Vec<u16> = std::ffi::OsStr::new(text).encode_wide().collect();
    Ok(HSTRING::from_wide(&wide))
}

fn describe(error: &windows::core::Error) -> String {
    format!(
        "{} (0x{:08X})",
        error.message().trim_end_matches('\0'),
        error.code().0 as u32
    )
}

#[cfg(test)]
mod tests {
    use super::{WinReader, contiguous_scanline0, copy_rows};
    use crate::record::VideoRecorder;
    use std::time::Duration;

    #[test]
    fn copy_rows_handles_positive_and_negative_pitch_with_padding() {
        let w = 2usize;
        let h = 3usize;
        let row = w * 4;
        let stride = row + 4; // 12 bytes per row (4 bytes padding per row)
        let need = row * h;
        let mut dst = vec![0u8; need];

        // Layout A: top-down (`Lock2D` positive pitch) with visual rows 0=R, 1=G, 2=B.
        let mut top_down = vec![0xEEu8; stride * h];
        for (y, px) in [(0, [0, 0, 255, 255]), (1, [0, 255, 0, 255]), (2, [255, 0, 0, 255])] {
            top_down[y * stride..y * stride + 4].copy_from_slice(&px);
            top_down[y * stride + 4..y * stride + 8].copy_from_slice(&px);
        }
        copy_rows(&mut dst, need, row, h, top_down.as_ptr(), stride as isize);
        assert_eq!(&dst[0..4], &[0, 0, 255, 255]);
        assert_eq!(&dst[row..row + 4], &[0, 255, 0, 255]);
        assert_eq!(&dst[2 * row..2 * row + 4], &[255, 0, 0, 255]);

        // Layout B: bottom-up (`Lock2D` negative pitch). Memory order lowest->highest is 2=B, 1=G, 0=R,
        // and `pbScanline0` points to highest row (row 0 = red), with zero trailing slack past EOF.
        let mut bottom_up = vec![0xEEu8; stride * h];
        for (mem_row, px) in [(0, [255, 0, 0, 255]), (1, [0, 255, 0, 255]), (2, [0, 0, 255, 255])]
        {
            bottom_up[mem_row * stride..mem_row * stride + 4].copy_from_slice(&px);
            bottom_up[mem_row * stride + 4..mem_row * stride + 8].copy_from_slice(&px);
        }
        let scanline0 = unsafe { bottom_up.as_ptr().add((h - 1) * stride) };
        dst.fill(0);
        copy_rows(&mut dst, need, row, h, scanline0, -(stride as isize));
        assert_eq!(&dst[0..4], &[0, 0, 255, 255]);
        assert_eq!(&dst[row..row + 4], &[0, 255, 0, 255]);
        assert_eq!(&dst[2 * row..2 * row + 4], &[255, 0, 0, 255]);

        // Layout C: 1D `Lock` fallback helper with `flip = true` from base pointer.
        let (base_scanline0, signed_pitch) =
            contiguous_scanline0(bottom_up.as_ptr(), h, stride, true);
        dst.fill(0);
        copy_rows(&mut dst, need, row, h, base_scanline0, signed_pitch);
        assert_eq!(&dst[0..4], &[0, 0, 255, 255]);
        assert_eq!(&dst[row..row + 4], &[0, 255, 0, 255]);
        assert_eq!(&dst[2 * row..2 * row + 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn a_reader_that_loses_the_gpu_carries_on_in_software_from_the_same_picture() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/clip.mp4");
        let Ok((mut gpu, _)) = WinReader::open_on(&path, true) else {
            eprintln!("no Direct3D 11 video device here: software only");
            return;
        };
        let (mut soft, _) = WinReader::open_on(&path, false).expect("software reader");
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for frame in 0..20 {
            if frame == 10 {
                gpu.fall_back(crate::VideoError::Decode("device lost".into())).expect("fall back");
                assert!(gpu.on_gpu.is_none());
            }
            let pts = gpu.read_frame(&mut a).expect("gpu").expect("a picture");
            // The two round to 100 ns differently.
            let expected = soft.read_frame(&mut b).expect("software").expect("a picture");
            assert!((pts - expected).abs() < 1e-5, "{pts} instead of {expected}");
            assert_eq!(a.len(), b.len());
        }
    }

    #[test]
    fn roundtrip_recorded_mp4_preserves_vertical_orientation() {
        let dir = std::env::temp_dir().join("ilana_video_orientation_test");
        let path = dir.join("orient.mp4");
        let _ = std::fs::remove_file(&path);
        let (w, h) = (160usize, 90usize);
        let mut rgba = vec![0u8; w * h * 4];
        for y in 0..h {
            // Top half red RGBA, bottom half blue RGBA.
            let px = if y < h / 2 {
                [255u8, 0, 0, 255]
            } else {
                [0u8, 0, 255, 255]
            };
            for x in 0..w {
                let idx = (y * w + x) * 4;
                rgba[idx..idx + 4].copy_from_slice(&px);
            }
        }

        let mut rec = VideoRecorder::start(&path, w as u32, h as u32, 30).expect("open recorder");
        for _ in 0..5 {
            rec.push_rgba(w as u32, h as u32, &rgba);
            std::thread::sleep(Duration::from_millis(20));
        }
        let stats = rec.finish().expect("finalize orientation mp4");
        assert!(stats.frames_written >= 1);

        // The GPU converts colours like the CPU does (this clip carries no colour tags).
        if let Ok((mut gpu, _)) = WinReader::open_on(&path, true) {
            let (mut soft, _) = WinReader::open_on(&path, false).expect("software reader");
            let (mut a, mut b) = (Vec::new(), Vec::new());
            gpu.read_frame(&mut a).expect("gpu").expect("a picture");
            soft.read_frame(&mut b).expect("software").expect("a picture");
            let off: u64 = a.iter().zip(&b).map(|(x, y)| u64::from(x.abs_diff(*y))).sum();
            let mean = off as f64 / a.len() as f64;
            assert!(mean < 3.0, "mean difference {mean} of 255");
        }

        let (mut reader, info) = WinReader::open(&path).expect("open recorded mp4");
        assert_eq!((info.w as usize, info.h as usize), (w, h));
        let mut decoded = Vec::new();
        let pts = reader.read_frame(&mut decoded).expect("read decoded frame");
        assert!(pts.is_some(), "expected at least one decoded frame");
        assert_eq!(decoded.len(), w * h * 4);

        // Decoded output is BGRA: top row must be red ([0]=B, [2]=R) and bottom row blue.
        let top_idx = (10 * w + w / 2) * 4;
        let bot_idx = ((h - 10) * w + w / 2) * 4;
        let top_px = &decoded[top_idx..top_idx + 4];
        let bot_px = &decoded[bot_idx..bot_idx + 4];
        assert!(
            top_px[2] > 180 && top_px[0] < 60,
            "top half must remain red (not vertically flipped): {top_px:?}"
        );
        assert!(
            bot_px[0] > 180 && bot_px[2] < 60,
            "bottom half must remain blue (not vertically flipped): {bot_px:?}"
        );
        let _ = std::fs::remove_file(&path);
    }
}
