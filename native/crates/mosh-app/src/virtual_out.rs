//! Zero-lock Windows shared-memory virtual output (`Local\ilanaVisual_Output`).
//!
//! Publishes the composited stage frame as RGBA8 into a named Windows file mapping with a 32-byte
//! header so external tools (OBS bridges, Python/TouchDesigner scripts, local Spout relays) can
//! read live frames without stalling the 60 fps Vulkan render loop:
//!
//! ```text
//! offset  0..4   magic   = b"ILAN"
//! offset  4..8   version = 1u32 (LE)
//! offset  8..12  width   (u32 LE)
//! offset 12..16  height  (u32 LE)
//! offset 16..24  seq     (AtomicU64 LE seqlock: odd while pixels are being written, even when stable)
//! offset 24..32  reserved (0)
//! offset 32..    width * height * 4 bytes of top-down RGBA8 pixels
//! ```
//!
//! External readers read `s1 = seq (Acquire)` (retry if odd), copy pixels, read `s2 = seq (Acquire)`,
//! and accept the frame iff `s1 == s2`, guaranteeing zero frame tearing with zero OS mutexes.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering, fence};

pub const SHM_NAME: &str = "Local\\ilanaVisual_Output";
pub const HEADER_BYTES: usize = 32;
pub const MAGIC: &[u8; 4] = b"ILAN";

const INVALID_HANDLE_VALUE: isize = -1;
const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileMappingW(
        file: isize,
        attrs: *const std::ffi::c_void,
        protect: u32,
        max_size_high: u32,
        max_size_low: u32,
        name: *const u16,
    ) -> isize;
    fn MapViewOfFile(
        mapping: isize,
        access: u32,
        offset_high: u32,
        offset_low: u32,
        bytes: usize,
    ) -> *mut u8;
    fn UnmapViewOfFile(base: *const u8) -> i32;
    fn CloseHandle(handle: isize) -> i32;
}

/// Shared-memory virtual output publisher.
pub struct VirtualOutput {
    mapping: isize,
    view: *mut u8,
    capacity: usize,
    width: u32,
    height: u32,
    seq: u64,
}

// The mapping handle and mapped view belong exclusively to the render thread once created.
unsafe impl Send for VirtualOutput {}

impl VirtualOutput {
    /// Open or create the named shared-memory frame surface for `width` x `height` RGBA8 frames.
    pub fn open(name: &str, width: u32, height: u32) -> Result<Self, String> {
        let width = width.max(16);
        let height = height.max(16);
        let payload = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "virtual output frame size overflow".to_string())?;
        let capacity = HEADER_BYTES + payload;
        let wide: Vec<u16> = OsStr::new(name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mapping = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                ptr::null(),
                PAGE_READWRITE,
                (capacity as u64 >> 32) as u32,
                capacity as u32,
                wide.as_ptr(),
            )
        };
        if mapping == 0 {
            return Err(format!("CreateFileMappingW({name}) failed"));
        }
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, capacity) };
        if view.is_null() {
            unsafe {
                CloseHandle(mapping);
            }
            return Err(format!("MapViewOfFile({name}) failed"));
        }
        let mut out = VirtualOutput {
            mapping,
            view,
            capacity,
            width,
            height,
            seq: 0,
        };
        out.init_header();
        Ok(out)
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Number of completed frames published so far (`seq / 2`).
    pub fn frames_published(&self) -> u64 {
        self.seq / 2
    }

    /// Publish one tightly packed RGBA8 frame (`w` x `h`) under a lock-free seqlock:
    /// `seq` becomes odd before the pixel copy and even once the copy completes.
    pub fn publish_rgba(&mut self, w: u32, h: u32, rgba: &[u8]) {
        if w != self.width || h != self.height {
            return;
        }
        let need = (w as usize) * (h as usize) * 4;
        if rgba.len() < need || HEADER_BYTES + need > self.capacity {
            return;
        }
        // Begin write: publish odd sequence number so readers know a copy is in flight.
        let writing_seq = self.seq.wrapping_add(1);
        self.store_seq(writing_seq);
        fence(Ordering::Release);
        unsafe {
            ptr::copy_nonoverlapping(rgba.as_ptr(), self.view.add(HEADER_BYTES), need);
        }
        // End write: publish even sequence number after all pixels are visible.
        let done_seq = writing_seq.wrapping_add(1);
        fence(Ordering::Release);
        self.store_seq(done_seq);
        self.seq = done_seq;
    }

    fn init_header(&mut self) {
        let mut hdr = [0u8; HEADER_BYTES];
        hdr[0..4].copy_from_slice(MAGIC);
        hdr[4..8].copy_from_slice(&1u32.to_le_bytes());
        hdr[8..12].copy_from_slice(&self.width.to_le_bytes());
        hdr[12..16].copy_from_slice(&self.height.to_le_bytes());
        unsafe {
            ptr::copy_nonoverlapping(hdr.as_ptr(), self.view, HEADER_BYTES);
        }
        self.store_seq(0);
    }

    fn store_seq(&self, seq: u64) {
        // `MapViewOfFile` returns a page-aligned base pointer, so offset +16 is 8-byte aligned.
        let seq_ptr = unsafe { self.view.add(16).cast::<AtomicU64>() };
        unsafe { (*seq_ptr).store(seq, Ordering::Release) };
    }
}

impl Drop for VirtualOutput {
    fn drop(&mut self) {
        unsafe {
            if !self.view.is_null() {
                UnmapViewOfFile(self.view);
            }
            if self.mapping != 0 {
                CloseHandle(self.mapping);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_header_and_rgba_pixels_to_named_shared_memory() {
        let name = format!("Local\\ilanaVisual_Test_{}", std::process::id());
        let mut out = VirtualOutput::open(&name, 32, 18).expect("open shm");
        let rgba = vec![0xABu8; 32 * 18 * 4];
        out.publish_rgba(32, 18, &rgba);
        assert_eq!(out.frames_published(), 1);
        let hdr = unsafe { std::slice::from_raw_parts(out.view, HEADER_BYTES) };
        assert_eq!(&hdr[0..4], MAGIC);
        assert_eq!(u32::from_le_bytes(hdr[8..12].try_into().unwrap()), 32);
        assert_eq!(u32::from_le_bytes(hdr[12..16].try_into().unwrap()), 18);
        // Seqlock counter is even when quiescent (2 after 1 frame, 4 after 2 frames).
        let seq = unsafe { (*out.view.add(16).cast::<AtomicU64>()).load(Ordering::Acquire) };
        assert_eq!(seq, 2);
        assert_eq!(seq % 2, 0);
        let first_px = unsafe { std::slice::from_raw_parts(out.view.add(HEADER_BYTES), 4) };
        assert_eq!(first_px, &[0xAB, 0xAB, 0xAB, 0xAB]);
    }
}
