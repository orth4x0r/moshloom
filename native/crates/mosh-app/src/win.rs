//! The crate's Windows-specific bits, kept in one module (AGENTS.md global constraint).
//!
//! A Vulkan surface is created from the window's `HWND` on the render thread, but a
//! `RawWindowHandle` is not `Send` (its enum covers platforms whose handles are not). The window
//! thread therefore passes the Win32 handle as plain integers and the render thread rebuilds the
//! raw handle for `mosh-render::Stage`.

use winit::raw_window_handle::{RawWindowHandle, Win32WindowHandle};
use std::num::NonZeroIsize;

/// A stage window's Win32 handle, safe to move to the render thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowHandle {
    pub hwnd: isize,
    pub hinstance: Option<isize>,
}

impl WindowHandle {
    /// The Win32 handle inside a raw handle, or `None` on any other platform.
    pub fn from_raw(handle: RawWindowHandle) -> Option<WindowHandle> {
        match handle {
            RawWindowHandle::Win32(handle) => Some(WindowHandle {
                hwnd: handle.hwnd.get(),
                hinstance: handle.hinstance.map(NonZeroIsize::get),
            }),
            _ => None,
        }
    }

    /// The raw handle `mosh-render` wants, rebuilt on the render thread.
    pub fn raw(self) -> Option<RawWindowHandle> {
        let hwnd = NonZeroIsize::new(self.hwnd)?;
        let mut handle = Win32WindowHandle::new(hwnd);
        handle.hinstance = self.hinstance.and_then(NonZeroIsize::new);
        Some(RawWindowHandle::Win32(handle))
    }
}

/// `RECT` (windef.h).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// `MONITORINFOEXW` (winuser.h).
#[repr(C)]
struct RawMonitorInfo {
    size: u32,
    monitor: RawRect,
    work: RawRect,
    flags: u32,
    device: [u16; 32],
}

/// `DISPLAY_DEVICEW` (wingdi.h).
#[repr(C)]
struct RawDisplayDevice {
    size: u32,
    name: [u16; 32],
    description: [u16; 128],
    state: u32,
    id: [u16; 128],
    key: [u16; 128],
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetMonitorInfoW(monitor: isize, info: *mut RawMonitorInfo) -> i32;
    fn EnumDisplayDevicesW(
        device: *const u16,
        index: u32,
        display: *mut RawDisplayDevice,
        flags: u32,
    ) -> i32;
    fn GetForegroundWindow() -> isize;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn WindowFromPoint(point: RawPoint) -> isize;
    fn GetAncestor(hwnd: isize, flags: u32) -> isize;
    fn GetWindowRect(hwnd: isize, rect: *mut RawRect) -> i32;
    fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
    fn IsWindowEnabled(hwnd: isize) -> i32;
}

/// `POINT` (windef.h).
#[repr(C)]
#[derive(Clone, Copy)]
struct RawPoint {
    x: i32,
    y: i32,
}

/// `SYSTEM_POWER_STATUS` (winbase.h).
#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SystemPowerStatus {
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    system_status_flag: u8,
    battery_life_time: u32,
    battery_full_life_time: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
    fn SetThreadExecutionState(flags: u32) -> u32;
    fn GetLocalTime(time: *mut LocalTime);
}

/// `SYSTEMTIME` (minwinbase.h): a local wall-clock time.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millisecond: u16,
}

impl std::fmt::Display for LocalTime {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            self.second,
            self.millisecond
        )
    }
}

/// The wall-clock time where the show is.
pub fn local_time() -> LocalTime {
    let mut time = LocalTime::default();
    // `time` is a properly sized, writable SYSTEMTIME; the call cannot fail.
    unsafe { GetLocalTime(&mut time) };
    time
}

/// Windows battery / AC line status for iGPU power-budget selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PowerStatus {
    pub on_battery: bool,
    pub battery_saver: bool,
    pub percent: Option<u8>,
}

/// Query current OS AC/battery power status.
pub fn power_status() -> PowerStatus {
    #[cfg(windows)]
    {
        let mut raw = SystemPowerStatus::default();
        let ok = unsafe { GetSystemPowerStatus(&mut raw) };
        if ok != 0 {
            return PowerStatus {
                on_battery: raw.ac_line_status == 0,
                battery_saver: raw.system_status_flag != 0,
                percent: (raw.battery_life_percent <= 100).then_some(raw.battery_life_percent),
            };
        }
    }
    PowerStatus::default()
}

/// `true` when running unplugged on battery or when Windows Battery Saver is active.
pub fn is_on_battery() -> bool {
    let s = power_status();
    s.on_battery || s.battery_saver
}

/// Keep the system, and with `display` also the display, from idling to sleep until the next call.
/// Windows ties the request to the calling thread. `false` when the call failed.
pub fn keep_awake(system: bool, display: bool) -> bool {
    #[cfg(windows)]
    {
        const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
        const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;
        const ES_CONTINUOUS: u32 = 0x8000_0000;
        let mut flags = ES_CONTINUOUS;
        if system {
            flags |= ES_SYSTEM_REQUIRED;
        }
        if display {
            flags |= ES_DISPLAY_REQUIRED;
        }
        // Returns the previous state, or zero on failure.
        unsafe { SetThreadExecutionState(flags) != 0 }
    }
    #[cfg(not(windows))]
    {
        let _ = (system, display);
        true
    }
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: isize,
        attribute: u32,
        value: *const std::ffi::c_void,
        size: u32,
    ) -> i32;
}

/// Request Windows 10/11 dark title-bar chrome (`DWMWA_USE_IMMERSIVE_DARK_MODE`) so the native
/// window frame matches ilanaVisual's dark palette. Fails silently on older Windows builds.
pub fn enable_dark_titlebar(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_USE_IMMERSIVE_DARK_MODE_PRE20H1: u32 = 19;
    let enabled: u32 = 1;
    let ptr = (&enabled as *const u32).cast::<std::ffi::c_void>();
    let size = std::mem::size_of::<u32>() as u32;
    unsafe {
        let hr = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ptr, size);
        if hr != 0 {
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE_PRE20H1, ptr, size);
        }
    }
}

const AUDIO_FILES_FILTER: &str = "Songs & Ableton Warp (*.mp3;*.wav;*.flac;*.ogg;*.m4a;*.aac;*.asd)\0*.mp3;*.wav;*.flac;*.ogg;*.m4a;*.aac;*.asd\0Audio Songs (*.mp3;*.wav;*.flac;*.ogg;*.m4a;*.aac)\0*.mp3;*.wav;*.flac;*.ogg;*.m4a;*.aac\0Ableton Warp Grids (*.asd)\0*.asd\0All Files (*.*)\0*.*\0\0";

/// Open the native Windows file picker for audio songs (`.mp3`, `.wav`, `.flac`, `.ogg`, `.m4a`, `.aac`)
/// or Ableton `.asd` warp-grid files, multi-select. Never modifies working directory.
pub fn open_audio_files_dialog() -> Vec<std::path::PathBuf> {
    open_files_dialog(
        AUDIO_FILES_FILTER,
        "Add Song(s) or Ableton .asd Warp Grid — ilanaVisual\0",
        true,
    )
}

/// Open a folder in Windows Explorer (e.g. the MP4 recordings folder).
pub fn open_folder_in_explorer(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
}

/// Open the native Windows file picker for an Ableton Live Sample Analysis / Warp file (`.asd`).
/// Never modifies the process working directory (`OFN_NOCHANGEDIR`).
pub fn open_asd_file_dialog() -> Option<std::path::PathBuf> {
    open_files_dialog(
        "Ableton Warp Grid (*.asd)\0*.asd\0All Files (*.*)\0*.*\0\0",
        "Load Ableton .asd Warp Grid — ilanaVisual\0",
        false,
    )
    .into_iter()
    .next()
}

/// Open the native Windows file picker for an ilanaVisual show project (`.ron`).
pub fn open_project_file_dialog() -> Option<std::path::PathBuf> {
    open_files_dialog(
        "ilanaVisual Show (*.ron)\0*.ron\0All Files (*.*)\0*.*\0\0",
        "Open Show Project (.ron) — ilanaVisual\0",
        false,
    )
    .into_iter()
    .next()
}

/// Open the native Windows Save As dialog for an ilanaVisual show project (`.ron`).
pub fn save_project_file_dialog(default_name: &str) -> Option<std::path::PathBuf> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    const OFN_EXPLORER: u32 = 0x0008_0000;
    const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;

    #[repr(C)]
    struct SaveFileNameW {
        struct_size: u32,
        hwnd_owner: isize,
        hinstance: isize,
        filter: *const u16,
        custom_filter: *mut u16,
        max_cust_filter: u32,
        filter_index: u32,
        file: *mut u16,
        max_file: u32,
        file_title: *mut u16,
        max_file_title: u32,
        initial_dir: *const u16,
        title: *const u16,
        flags: u32,
        file_offset: u16,
        file_extension: u16,
        def_ext: *const u16,
        cust_data: isize,
        hook: usize,
        template_name: *const u16,
        pv_reserved: *mut std::ffi::c_void,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn GetSaveFileNameW(ofn: *mut SaveFileNameW) -> i32;
    }

    let filter: Vec<u16> = OsStr::new("ilanaVisual Show (*.ron)\0*.ron\0All Files (*.*)\0*.*\0\0")
        .encode_wide()
        .collect();
    let title: Vec<u16> = OsStr::new("Save Show Project (.ron) — ilanaVisual\0")
        .encode_wide()
        .collect();
    let def_ext: Vec<u16> = OsStr::new("ron\0").encode_wide().collect();
    let mut buf = vec![0u16; 4096];
    let seed: Vec<u16> = OsStr::new(default_name.trim()).encode_wide().collect();
    let n = seed.len().min(buf.len() - 1);
    buf[..n].copy_from_slice(&seed[..n]);

    let mut ofn = SaveFileNameW {
        struct_size: std::mem::size_of::<SaveFileNameW>() as u32,
        hwnd_owner: 0,
        hinstance: 0,
        filter: filter.as_ptr(),
        custom_filter: std::ptr::null_mut(),
        max_cust_filter: 0,
        filter_index: 1,
        file: buf.as_mut_ptr(),
        max_file: buf.len() as u32,
        file_title: std::ptr::null_mut(),
        max_file_title: 0,
        initial_dir: std::ptr::null(),
        title: title.as_ptr(),
        flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        file_offset: 0,
        file_extension: 0,
        def_ext: def_ext.as_ptr(),
        cust_data: 0,
        hook: 0,
        template_name: std::ptr::null(),
        pv_reserved: std::ptr::null_mut(),
        dw_reserved: 0,
        flags_ex: 0,
    };

    if unsafe { GetSaveFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
    if end == 0 {
        None
    } else {
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
    }
}

const MEDIA_FILES_FILTER: &str = "Video & Image Files (*.mp4;*.mov;*.mkv;*.avi;*.webm;*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif)\0*.mp4;*.mov;*.mkv;*.avi;*.webm;*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif\0Video Files (*.mp4;*.mov;*.mkv;*.avi;*.webm)\0*.mp4;*.mov;*.mkv;*.avi;*.webm\0Image Files (*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif)\0*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif\0All Files (*.*)\0*.*\0\0";

/// Open the native Windows file picker for a Video or Image overlay clip (`.mp4`, `.mov`, `.png`, `.jpg`, etc.).
pub fn open_video_file_dialog() -> Option<std::path::PathBuf> {
    open_files_dialog(
        MEDIA_FILES_FILTER,
        "Select Video or Image File — ilanaVisual\0",
        false,
    )
    .into_iter()
    .next()
}

fn open_files_dialog(
    filter_spec: &str,
    dialog_title: &str,
    multi_select: bool,
) -> Vec<std::path::PathBuf> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    const OFN_ALLOWMULTISELECT: u32 = 0x0000_0200;
    const OFN_EXPLORER: u32 = 0x0008_0000;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;

    #[repr(C)]
    struct OpenFileNameW {
        struct_size: u32,
        hwnd_owner: isize,
        hinstance: isize,
        filter: *const u16,
        custom_filter: *mut u16,
        max_cust_filter: u32,
        filter_index: u32,
        file: *mut u16,
        max_file: u32,
        file_title: *mut u16,
        max_file_title: u32,
        initial_dir: *const u16,
        title: *const u16,
        flags: u32,
        file_offset: u16,
        file_extension: u16,
        def_ext: *const u16,
        cust_data: isize,
        hook: usize,
        template_name: *const u16,
        pv_reserved: *mut std::ffi::c_void,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
    }

    let filter: Vec<u16> = OsStr::new(filter_spec).encode_wide().collect();
    let title: Vec<u16> = OsStr::new(dialog_title).encode_wide().collect();
    let mut buf = vec![0u16; 32_768];
    let mut flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if multi_select {
        flags |= OFN_ALLOWMULTISELECT;
    }

    let mut ofn = OpenFileNameW {
        struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        hwnd_owner: 0,
        hinstance: 0,
        filter: filter.as_ptr(),
        custom_filter: std::ptr::null_mut(),
        max_cust_filter: 0,
        filter_index: 1,
        file: buf.as_mut_ptr(),
        max_file: buf.len() as u32,
        file_title: std::ptr::null_mut(),
        max_file_title: 0,
        initial_dir: std::ptr::null(),
        title: title.as_ptr(),
        flags,
        file_offset: 0,
        file_extension: 0,
        def_ext: std::ptr::null(),
        cust_data: 0,
        hook: 0,
        template_name: std::ptr::null(),
        pv_reserved: std::ptr::null_mut(),
        dw_reserved: 0,
        flags_ex: 0,
    };

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return Vec::new();
    }

    // Parse double-NUL terminated list: either [full_path, ""] (single) or [dir, f1, f2, ""] (multi).
    let mut parts = Vec::new();
    let mut start = 0usize;
    while start < buf.len() {
        let end = buf[start..].iter().position(|&c| c == 0).unwrap_or(0) + start;
        if end == start {
            break;
        }
        parts.push(String::from_utf16_lossy(&buf[start..end]));
        start = end + 1;
    }
    match parts.len() {
        0 => Vec::new(),
        1 => vec![PathBuf::from(&parts[0])],
        _ => {
            let dir = PathBuf::from(&parts[0]);
            parts[1..].iter().map(|name| dir.join(name)).collect()
        }
    }
}

/// What the system says about one display, all of it from the same moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display {
    /// The output's name (`\\.\DISPLAY2`).
    pub name: String,
    /// The computer's own screen, the one with the desktop's origin.
    pub primary: bool,
    /// Its place on the desktop.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// The desktop without the taskbar as `(x, y, width, height)`, relative to the display's own
    /// top-left corner. A window placed against the whole display ends up under the taskbar.
    pub work: (i32, i32, u32, u32),
}

/// Look a display up by its handle, or `None` when it is gone.
///
/// One call answers for everything. winit asks the system again for each property and panics when
/// the display was unplugged in between, which closed the app in the middle of a show.
pub fn display(hmonitor: isize) -> Option<Display> {
    const MONITORINFOF_PRIMARY: u32 = 1;
    let mut info = RawMonitorInfo {
        size: std::mem::size_of::<RawMonitorInfo>() as u32,
        monitor: RawRect::default(),
        work: RawRect::default(),
        flags: 0,
        device: [0; 32],
    };
    // `info` is a properly sized, writable MONITORINFOEXW; a stale handle makes the call fail,
    // which is the `None` below.
    let ok = unsafe { GetMonitorInfoW(hmonitor, &mut info) };
    if ok == 0 {
        return None;
    }
    let screen = (info.monitor.left, info.monitor.top, info.monitor.right, info.monitor.bottom);
    let work = work_in_monitor(
        screen,
        (info.work.left, info.work.top, info.work.right, info.work.bottom),
    )?;
    let end = info.device.iter().position(|&c| c == 0).unwrap_or(info.device.len());
    Some(Display {
        name: String::from_utf16_lossy(&info.device[..end]),
        primary: info.flags & MONITORINFOF_PRIMARY != 0,
        x: screen.0,
        y: screen.1,
        width: u32::try_from(screen.2 - screen.0).ok()?,
        height: u32::try_from(screen.3 - screen.1).ok()?,
        work,
    })
}

/// The device interface path of the monitor on an output (`\\.\DISPLAY2`), or `None` when the
/// system gives none.
///
/// The output's own name is handed to whichever monitor turns up there next. The path names the
/// monitor's model and the connector it is on, so it is the same after a replug.
pub fn monitor_device_path(output: &str) -> Option<String> {
    const EDD_GET_DEVICE_INTERFACE_NAME: u32 = 1;
    let output: Vec<u16> = output.encode_utf16().chain([0]).collect();
    let mut display = RawDisplayDevice {
        size: std::mem::size_of::<RawDisplayDevice>() as u32,
        name: [0; 32],
        description: [0; 128],
        state: 0,
        id: [0; 128],
        key: [0; 128],
    };
    // `output` is NUL-terminated and `display` a properly sized, writable DISPLAY_DEVICEW.
    let ok = unsafe {
        EnumDisplayDevicesW(output.as_ptr(), 0, &mut display, EDD_GET_DEVICE_INTERFACE_NAME)
    };
    let end = display.id.iter().position(|&c| c == 0).unwrap_or(display.id.len());
    (ok != 0 && end > 0).then(|| String::from_utf16_lossy(&display.id[..end]))
}

/// The window that has the keyboard, in any program (0 when none does).
pub fn foreground_window() -> isize {
    unsafe { GetForegroundWindow() }
}

/// Whether other windows hide all of `hwnd`: Live maximised over the controls, say.
///
/// Windows has no message for this (winit's `Occluded` never comes), so it asks which window is at
/// a grid of points. When in doubt the answer is no: a window that may be see-through hides
/// nothing.
pub fn is_covered(hwnd: isize) -> bool {
    const GA_ROOT: u32 = 2;
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_LAYERED: i32 = 0x0008_0000;
    let mut rect = RawRect::default();
    // `rect` is writable, and every call takes a stale handle and says so in its result. A
    // disabled window (behind its own dialog) is one `WindowFromPoint` does not report.
    if unsafe { GetWindowRect(hwnd, &mut rect) == 0 || IsWindowEnabled(hwnd) == 0 } {
        return false;
    }
    grid_points((rect.left, rect.top, rect.right, rect.bottom)).all(|(x, y)| {
        let at = unsafe { GetAncestor(WindowFromPoint(RawPoint { x, y }), GA_ROOT) };
        // Nothing there: that part of the window is off the screens.
        at != hwnd && (at == 0 || unsafe { GetWindowLongW(at, GWL_EXSTYLE) } & WS_EX_LAYERED == 0)
    })
}

/// Points over a rectangle, close enough together that a strip of it left in view has one: 12 x 8,
/// starting 12 pixels inside the edges (a maximised window's edges are off the screen).
fn grid_points(rect: (i32, i32, i32, i32)) -> impl Iterator<Item = (i32, i32)> {
    const INSET: i32 = 12;
    const COLUMNS: i32 = 12;
    const ROWS: i32 = 8;
    let (left, top) = (rect.0 + INSET, rect.1 + INSET);
    let width = (rect.2 - rect.0 - 2 * INSET).max(0);
    let height = (rect.3 - rect.1 - 2 * INSET).max(0);
    (0..COLUMNS * ROWS).map(move |i| {
        let (column, row) = (i % COLUMNS, i / COLUMNS);
        (left + width * column / (COLUMNS - 1), top + height * row / (ROWS - 1))
    })
}

/// Give the keyboard back to a window that had it before one of ours took it.
pub fn restore_foreground(hwnd: isize) {
    if hwnd != 0 && hwnd != foreground_window() {
        // A window that is gone by now is refused by the system.
        unsafe { SetForegroundWindow(hwnd) };
    }
}

/// A work rectangle in desktop coordinates, made relative to its monitor's corner.
fn work_in_monitor(
    monitor: (i32, i32, i32, i32),
    work: (i32, i32, i32, i32),
) -> Option<(i32, i32, u32, u32)> {
    let width = work.2.checked_sub(work.0)?;
    let height = work.3.checked_sub(work.1)?;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some((work.0 - monitor.0, work.1 - monitor.1, width as u32, height as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_points_reach_every_side_of_a_window_and_stay_inside() {
        let points: Vec<_> = grid_points((-8, -8, 1928, 1048)).collect();
        assert_eq!(points.len(), 96);
        assert_eq!((points[0], points[95]), ((4, 4), (1916, 1036)));
        // Too small to have an inside: still points, never a panic.
        assert!(grid_points((0, 0, 10, 10)).all(|point| point == (12, 12)));
    }

    #[test]
    fn a_window_that_is_gone_is_not_covered() {
        assert!(!is_covered(0));
    }

    #[test]
    fn a_win32_handle_survives_the_trip_to_the_render_thread() {
        let hwnd = NonZeroIsize::new(0x1234).unwrap();
        let mut raw = Win32WindowHandle::new(hwnd);
        raw.hinstance = NonZeroIsize::new(0x42);
        let handle = WindowHandle::from_raw(RawWindowHandle::Win32(raw)).expect("win32");
        assert_eq!(handle.hwnd, 0x1234);
        assert_eq!(handle.hinstance, Some(0x42));
        let rebuilt = handle.raw().expect("win32");
        match rebuilt {
            RawWindowHandle::Win32(rebuilt) => {
                assert_eq!(rebuilt.hwnd, hwnd);
                assert_eq!(rebuilt.hinstance, NonZeroIsize::new(0x42));
            }
            _ => panic!("rebuilt handle is not Win32"),
        }
        // `WindowHandle` is what crosses the thread boundary.
        fn assert_send<T: Send>() {}
        assert_send::<WindowHandle>();
    }

    #[test]
    fn a_work_area_is_relative_to_its_monitor() {
        // The laptop panel with the taskbar at the bottom.
        assert_eq!(
            work_in_monitor((0, 0, 2560, 1600), (0, 0, 2560, 1516)),
            Some((0, 0, 2560, 1516))
        );
        // A second monitor to the right, taskbar on its left edge.
        assert_eq!(
            work_in_monitor((2560, 0, 4480, 1080), (2632, 0, 4480, 1080)),
            Some((72, 0, 1848, 1080))
        );
        // A monitor to the left of the primary has negative desktop coordinates.
        assert_eq!(
            work_in_monitor((-1920, 0, 0, 1080), (-1920, 0, 0, 1040)),
            Some((0, 0, 1920, 1040))
        );
        assert_eq!(work_in_monitor((0, 0, 1920, 1080), (0, 0, 0, 0)), None);
        // A handle that is not a monitor is refused by the system, not trusted.
        assert_eq!(display(0), None);
    }

    #[test]
    fn an_output_that_does_not_exist_has_no_device_path() {
        // The size user32 knows the structure by.
        assert_eq!(std::mem::size_of::<RawDisplayDevice>(), 840);
        assert_eq!(monitor_device_path(r"\\.\DISPLAY9999"), None);
    }

    #[test]
    fn audio_files_filter_includes_aac_and_double_nul() {
        assert!(AUDIO_FILES_FILTER.contains("*.aac"));
        assert!(AUDIO_FILES_FILTER.ends_with("\0\0"));
    }

    #[test]
    fn media_files_filter_includes_video_image_and_double_nul() {
        for ext in ["*.mp4", "*.mov", "*.png", "*.jpg", "*.webp", "*.gif"] {
            assert!(MEDIA_FILES_FILTER.contains(ext), "missing {ext}");
        }
        assert!(MEDIA_FILES_FILTER.ends_with("\0\0"));
    }

    #[test]
    fn windows_accepts_and_releases_a_keep_awake_request() {
        let held = keep_awake(true, true);
        let released = keep_awake(false, false);
        assert!(held && released);
    }

    #[test]
    fn power_status_returns_valid_percentage() {
        let status = power_status();
        assert!(status.percent.is_none_or(|p| p <= 100));
    }
}
