//! `Stage` on a real window that is never shown.

use mosh_render::{Gpu, GpuPreference, RenderError, Stage};
use raw_window_handle::{RawWindowHandle, Win32WindowHandle};
use std::num::NonZeroIsize;

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: isize,
        menu: isize,
        instance: isize,
        param: *const std::ffi::c_void,
    ) -> isize;
    fn DestroyWindow(hwnd: isize) -> i32;
}

/// A stage that cannot be built must free what it made once, not twice. The second free corrupted
/// the heap and closed the app when Windows refused a second swapchain on the stage's window.
#[test]
fn a_stage_that_cannot_be_built_is_an_error_and_nothing_else() {
    const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            640,
            360,
            0,
            0,
            0,
            std::ptr::null(),
        )
    };
    let window = || {
        RawWindowHandle::Win32(Win32WindowHandle::new(NonZeroIsize::new(hwnd).expect("window")))
    };
    let gpu = Gpu::new(GpuPreference::Integrated)
        .or_else(|_| Gpu::new(GpuPreference::ByName(String::new())))
        .expect("a Vulkan device");

    let first = match Stage::new(&gpu, window(), None) {
        Ok(stage) => stage,
        Err(RenderError::SurfaceUnsupported) => {
            println!("skipped: this device cannot present to a window");
            return;
        }
        Err(error) => panic!("first stage: {error}"),
    };
    // One window takes one swapchain at a time. What the driver itself reports about that is not
    // this test's business; an object freed twice is.
    for _ in 0..3 {
        assert!(Stage::new(&gpu, window(), None).is_err(), "the window is taken");
    }
    let freed_twice: Vec<String> = gpu
        .validation_messages()
        .into_iter()
        .filter(|message| message.contains("vkDestroy"))
        .collect();
    assert!(freed_twice.is_empty(), "{freed_twice:#?}");

    drop(first);
    drop(Stage::new(&gpu, window(), None).expect("the window is free again"));
    drop(gpu);
    unsafe { DestroyWindow(hwnd) };
}
