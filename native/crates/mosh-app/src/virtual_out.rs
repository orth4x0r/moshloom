//! Live virtual output: **Spout2** DX11 shared GPU texture (`ilanaVisual`) + zero-lock Windows
//! shared-memory fallback (`Local\ilanaVisual_Output`).
//!
//! Spout2 lets OBS (`obs-spout2`), Resolume, TouchDesigner, and VDMX receive live stage frames
//! natively by selecting sender `"ilanaVisual"`. The named shared-memory ring (`magic = b"ILAN"`)
//! stays active alongside Spout2 for custom scripts and tests.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering, fence};

pub const SHM_NAME: &str = "Local\\ilanaVisual_Output";
pub const SPOUT_SENDER_NAME: &str = "ilanaVisual";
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

/// Virtual output publisher: publishes to Spout2 (D3D11 shared texture) when available AND to
/// the zero-lock Windows shared-memory surface (`Local\ilanaVisual_Output`).
pub struct VirtualOutput {
    mapping: isize,
    view: *mut u8,
    capacity: usize,
    width: u32,
    height: u32,
    seq: u64,
    #[cfg(windows)]
    spout: Option<spout2::SpoutSender>,
}

// The mapping handle, mapped view, and D3D11 immediate context belong exclusively to the render
// thread once created.
unsafe impl Send for VirtualOutput {}

impl VirtualOutput {
    /// Open or create the virtual output surface for `width` x `height` RGBA8 frames.
    /// Attempts to register a Spout2 sender (`"ilanaVisual"`) automatically when `name == SHM_NAME`.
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
        #[cfg(windows)]
        let spout = if name == SHM_NAME {
            spout2::SpoutSender::new(SPOUT_SENDER_NAME, width, height).ok()
        } else {
            None
        };
        let mut out = VirtualOutput {
            mapping,
            view,
            capacity,
            width,
            height,
            seq: 0,
            #[cfg(windows)]
            spout,
        };
        out.init_header();
        Ok(out)
    }

    /// True when the native Spout2 DX11 shared-texture sender (`"ilanaVisual"`) is active.
    pub fn spout_active(&self) -> bool {
        #[cfg(windows)]
        {
            self.spout.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Number of completed frames published so far (`seq / 2`).
    pub fn frames_published(&self) -> u64 {
        self.seq / 2
    }

    /// Publish one tightly packed RGBA8 frame (`w` x `h`) to Spout2 + shared memory.
    pub fn publish_rgba(&mut self, w: u32, h: u32, rgba: &[u8]) {
        if w != self.width || h != self.height {
            return;
        }
        let need = (w as usize) * (h as usize) * 4;
        if rgba.len() < need || HEADER_BYTES + need > self.capacity {
            return;
        }
        #[cfg(windows)]
        if let Some(spout) = self.spout.as_mut() {
            spout.publish_rgba(w, h, &rgba[..need]);
        }
        // Begin SHM seqlock write.
        let writing_seq = self.seq.wrapping_add(1);
        self.store_seq(writing_seq);
        fence(Ordering::Release);
        unsafe {
            ptr::copy_nonoverlapping(rgba.as_ptr(), self.view.add(HEADER_BYTES), need);
        }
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
        let seq_ptr = unsafe { self.view.add(16).cast::<AtomicU64>() };
        unsafe { (*seq_ptr).store(seq, Ordering::Release) };
    }
}

impl Drop for VirtualOutput {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            self.spout = None;
        }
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

#[cfg(windows)]
mod spout2 {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_RESOURCE_MISC_SHARED, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::IDXGIResource;
    use windows::Win32::System::Threading::{
        CreateMutexW, INFINITE, ReleaseMutex, WaitForSingleObject,
    };
    use windows::core::{HSTRING, Interface};

    use super::{
        CreateFileMappingW, FILE_MAP_ALL_ACCESS, INVALID_HANDLE_VALUE, MapViewOfFile,
        PAGE_READWRITE, UnmapViewOfFile,
    };

    const SPOUT_MAX_SENDERS: usize = 64;
    const SPOUT_NAME_LEN: usize = 256;
    const SPOUT_NAMES_MAP: &str = "SpoutSenderNames";
    const SPOUT_NAMES_MUTEX: &str = "SpoutSenderNames_mutex";
    const SPOUT_ACTIVE_MAP: &str = "ActiveSenderName";

    /// Spout2 `SharedTextureInfo` layout (280 bytes, identical to SpoutSDK 2.007).
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SharedTextureInfo {
        share_handle: u32,
        width: u32,
        height: u32,
        format: u32,
        usage: u32,
        description: [u8; 256],
        partner_id: u32,
    }

    struct NamedMap {
        mapping: isize,
        view: *mut u8,
    }

    impl NamedMap {
        fn open(name: &str, bytes: usize) -> Result<Self, String> {
            let wide: Vec<u16> = OsStr::new(name)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mapping = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    ptr::null(),
                    PAGE_READWRITE,
                    (bytes as u64 >> 32) as u32,
                    bytes as u32,
                    wide.as_ptr(),
                )
            };
            if mapping == 0 {
                return Err(format!("CreateFileMappingW({name}) failed"));
            }
            let view = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, bytes) };
            if view.is_null() {
                unsafe {
                    super::CloseHandle(mapping);
                }
                return Err(format!("MapViewOfFile({name}) failed"));
            }
            Ok(Self { mapping, view })
        }
    }

    impl Drop for NamedMap {
        fn drop(&mut self) {
            unsafe {
                if !self.view.is_null() {
                    UnmapViewOfFile(self.view);
                }
                if self.mapping != 0 {
                    super::CloseHandle(self.mapping);
                }
            }
        }
    }

    pub(super) struct SpoutSender {
        sender_name: String,
        _device: ID3D11Device,
        context: ID3D11DeviceContext,
        texture: ID3D11Texture2D,
        _info_map: NamedMap,
        names_map: NamedMap,
        active_map: NamedMap,
        mutex: HANDLE,
        width: u32,
        height: u32,
    }

    impl SpoutSender {
        pub(super) fn new(name: &str, width: u32, height: u32) -> Result<Self, String> {
            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    windows::Win32::Foundation::HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
            }
            .map_err(|e| format!("D3D11CreateDevice: {e}"))?;

            let device = device.ok_or_else(|| "D3D11 device null".to_string())?;
            let context = context.ok_or_else(|| "D3D11 context null".to_string())?;

            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
            };
            let mut texture: Option<ID3D11Texture2D> = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
                .map_err(|e| format!("CreateTexture2D(shared): {e}"))?;
            let texture = texture.ok_or_else(|| "D3D11 texture null".to_string())?;

            let dxgi_res: IDXGIResource = texture
                .cast()
                .map_err(|e| format!("cast IDXGIResource: {e}"))?;
            let share_handle = unsafe { dxgi_res.GetSharedHandle() }
                .map_err(|e| format!("GetSharedHandle: {e}"))?;

            // Per-sender SharedTextureInfo map (named identically to sender_name).
            let info_map = NamedMap::open(name, std::mem::size_of::<SharedTextureInfo>())?;
            let mut description = [0u8; 256];
            let desc_bytes = b"ilanaVisual Stage";
            description[..desc_bytes.len()].copy_from_slice(desc_bytes);
            let info = SharedTextureInfo {
                share_handle: share_handle.0 as usize as u32,
                width,
                height,
                format: DXGI_FORMAT_R8G8B8A8_UNORM.0 as u32,
                usage: 0,
                description,
                partner_id: 0,
            };
            unsafe {
                ptr::write(info_map.view.cast::<SharedTextureInfo>(), info);
            }

            let names_map = NamedMap::open(SPOUT_NAMES_MAP, SPOUT_MAX_SENDERS * SPOUT_NAME_LEN)?;
            let active_map = NamedMap::open(SPOUT_ACTIVE_MAP, SPOUT_NAME_LEN)?;
            let mutex = unsafe { CreateMutexW(None, false, &HSTRING::from(SPOUT_NAMES_MUTEX)) }
                .map_err(|e| format!("CreateMutexW: {e}"))?;

            let sender = SpoutSender {
                sender_name: name.to_string(),
                _device: device,
                context,
                texture,
                _info_map: info_map,
                names_map,
                active_map,
                mutex,
                width,
                height,
            };
            sender.register_name();
            Ok(sender)
        }

        pub(super) fn publish_rgba(&mut self, w: u32, h: u32, rgba: &[u8]) {
            if w != self.width || h != self.height {
                return;
            }
            unsafe {
                self.context.UpdateSubresource(
                    &self.texture,
                    0,
                    None,
                    rgba.as_ptr().cast(),
                    w * 4,
                    0,
                );
                self.context.Flush();
            }
        }

        fn register_name(&self) {
            unsafe {
                WaitForSingleObject(self.mutex, INFINITE);
                let buf = std::slice::from_raw_parts_mut(
                    self.names_map.view,
                    SPOUT_MAX_SENDERS * SPOUT_NAME_LEN,
                );
                let name_bytes = self.sender_name.as_bytes();
                let copy_len = name_bytes.len().min(SPOUT_NAME_LEN - 1);
                let mut empty_slot = None;
                let mut already = false;
                for slot in 0..SPOUT_MAX_SENDERS {
                    let off = slot * SPOUT_NAME_LEN;
                    let slice = &buf[off..off + SPOUT_NAME_LEN];
                    let nul = slice.iter().position(|&b| b == 0).unwrap_or(SPOUT_NAME_LEN);
                    if nul == 0 {
                        if empty_slot.is_none() {
                            empty_slot = Some(off);
                        }
                    } else if slice[..nul] == name_bytes[..copy_len] {
                        already = true;
                        break;
                    }
                }
                if !already && let Some(off) = empty_slot {
                    buf[off..off + SPOUT_NAME_LEN].fill(0);
                    buf[off..off + copy_len].copy_from_slice(&name_bytes[..copy_len]);
                }
                // Set ActiveSenderName if currently empty.
                let active = std::slice::from_raw_parts_mut(self.active_map.view, SPOUT_NAME_LEN);
                if active[0] == 0 {
                    active.fill(0);
                    active[..copy_len].copy_from_slice(&name_bytes[..copy_len]);
                }
                let _ = ReleaseMutex(self.mutex);
            }
        }

        fn unregister_name(&self) {
            unsafe {
                WaitForSingleObject(self.mutex, INFINITE);
                let buf = std::slice::from_raw_parts_mut(
                    self.names_map.view,
                    SPOUT_MAX_SENDERS * SPOUT_NAME_LEN,
                );
                let name_bytes = self.sender_name.as_bytes();
                let copy_len = name_bytes.len().min(SPOUT_NAME_LEN - 1);
                for slot in 0..SPOUT_MAX_SENDERS {
                    let off = slot * SPOUT_NAME_LEN;
                    let slice = &mut buf[off..off + SPOUT_NAME_LEN];
                    let nul = slice.iter().position(|&b| b == 0).unwrap_or(SPOUT_NAME_LEN);
                    if nul == copy_len && slice[..nul] == name_bytes[..copy_len] {
                        slice.fill(0);
                    }
                }
                let active = std::slice::from_raw_parts_mut(self.active_map.view, SPOUT_NAME_LEN);
                let nul = active.iter().position(|&b| b == 0).unwrap_or(SPOUT_NAME_LEN);
                if nul == copy_len && active[..nul] == name_bytes[..copy_len] {
                    active.fill(0);
                }
                let _ = ReleaseMutex(self.mutex);
            }
        }
    }

    impl Drop for SpoutSender {
        fn drop(&mut self) {
            self.unregister_name();
            unsafe {
                let _ = CloseHandle(self.mutex);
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
        let seq = unsafe { (*out.view.add(16).cast::<AtomicU64>()).load(Ordering::Acquire) };
        assert_eq!(seq, 2);
        assert_eq!(seq % 2, 0);
        let first_px = unsafe { std::slice::from_raw_parts(out.view.add(HEADER_BYTES), 4) };
        assert_eq!(first_px, &[0xAB, 0xAB, 0xAB, 0xAB]);
    }
}
