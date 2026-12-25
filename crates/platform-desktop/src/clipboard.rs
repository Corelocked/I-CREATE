//! Pictures on the Windows clipboard. All of it happens on a thread of its own, one after the
//! other: other programs can keep the clipboard to themselves for a while, and may take their
//! time to hand over what they promised.

use crate::dib;
use app_shell::{Clipping, NOTHING_TO_PASTE, Pasted, to_png};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP};
use windows_sys::Win32::UI::Shell::DragQueryFileW;
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

const TRIES: u32 = 15;
const PAUSE: Duration = Duration::from_millis(20);
const MAX_BYTES: usize = 300 << 20;
const BUSY: &str = "another program is using the clipboard. Try again";
const PICTURES: [&str; 5] = ["png", "jpg", "jpeg", "jfif", "webp"];

type Job = Box<dyn FnOnce() + Send>;

/// Do something with the clipboard once everything before it is done. Returns at once.
pub fn later(job: impl FnOnce() + Send + 'static) {
    static JOBS: OnceLock<Sender<Job>> = OnceLock::new();
    let jobs = JOBS.get_or_init(|| {
        let (sender, jobs) = channel::<Job>();
        let started = std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || jobs.into_iter().for_each(|job| job()));
        if let Err(e) = started {
            log::error!("could not start the thread for the clipboard: {e}");
        }
        sender
    });
    if jobs.send(Box::new(job)).is_err() {
        log::error!("the thread for the clipboard is gone");
    }
}

/// The clipboard, for as long as this exists.
struct Clipboard {
    /// One that nobody sees. Whatever is copied has to belong to a window.
    window: HWND,
}

impl Clipboard {
    fn open() -> Result<Self, String> {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: the name of the class ends with a zero, and everything else may be empty.
        let window = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null(),
            )
        };
        if window.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        for i in 0..TRIES {
            if i > 0 {
                std::thread::sleep(PAUSE);
            }
            // SAFETY: the window was made above by this thread.
            if unsafe { OpenClipboard(window) } != 0 {
                return Ok(Self { window });
            }
        }
        log::warn!(
            "could not open the clipboard: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: as above, and nobody uses it any more.
        unsafe { DestroyWindow(window) };
        Err(BUSY.into())
    }

    /// The formats that are there, best first as their program sees it. Those that Windows can
    /// make from others come last.
    fn formats(&self) -> Vec<u32> {
        let mut formats = Vec::new();
        let mut last = 0;
        loop {
            // SAFETY: the clipboard is open.
            last = unsafe { EnumClipboardFormats(last) };
            if last == 0 {
                return formats;
            }
            formats.push(last);
        }
    }

    /// A copy of what is there in this format.
    fn get(&self, format: u32) -> Option<Vec<u8>> {
        // SAFETY: the clipboard is open.
        let memory = unsafe { GetClipboardData(format) };
        if memory.is_null() {
            return None;
        }
        // SAFETY: these formats are always handles of global memory, which belong to the
        // clipboard and stay valid while it is open.
        let size = unsafe { GlobalSize(memory) };
        if size == 0 || size > MAX_BYTES {
            return None;
        }
        // SAFETY: as above.
        let start = unsafe { GlobalLock(memory) }.cast::<u8>();
        if start.is_null() {
            return None;
        }
        // SAFETY: it is locked, and that large.
        let bytes = unsafe { std::slice::from_raw_parts(start, size) }.to_vec();
        // SAFETY: it was locked above.
        unsafe { GlobalUnlock(memory) };
        Some(bytes)
    }

    fn files(&self) -> Vec<PathBuf> {
        // SAFETY: the clipboard is open.
        let drop = unsafe { GetClipboardData(CF_HDROP as u32) };
        if drop.is_null() {
            return Vec::new();
        }
        // SAFETY: this format is a list of files. Without a buffer, this only counts them.
        let count = unsafe { DragQueryFileW(drop, u32::MAX, null_mut(), 0) };
        let name = |i| {
            // SAFETY: as above. This asks how long the name is.
            let length = unsafe { DragQueryFileW(drop, i, null_mut(), 0) };
            let mut name = vec![0u16; length as usize + 1];
            // SAFETY: the buffer is as long as it says.
            let length = unsafe { DragQueryFileW(drop, i, name.as_mut_ptr(), name.len() as u32) };
            name.truncate(length as usize);
            PathBuf::from(OsString::from_wide(&name))
        };
        (0..count.min(1000)).map(name).collect()
    }

    /// Put something there, which `write` fills in.
    fn set(&self, format: u32, size: usize, write: impl FnOnce(&mut [u8])) -> Result<(), String> {
        let failed = || Err(std::io::Error::last_os_error().to_string());
        // SAFETY: there are no conditions.
        let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, size) };
        if memory.is_null() {
            return failed();
        }
        // SAFETY: it was reserved above.
        let start = unsafe { GlobalLock(memory) }.cast::<u8>();
        if start.is_null() {
            // SAFETY: nobody else has it.
            unsafe { GlobalFree(memory) };
            return failed();
        }
        // SAFETY: it is locked and that large, and nobody else has it. It may not be empty yet,
        // so that is done first.
        let bytes = unsafe {
            start.write_bytes(0, size);
            std::slice::from_raw_parts_mut(start, size)
        };
        write(bytes);
        // SAFETY: it was locked above, and `bytes` is not used any more.
        unsafe { GlobalUnlock(memory) };
        // SAFETY: the clipboard is open. It owns the memory if this works.
        let owned: HANDLE = unsafe { SetClipboardData(format, memory) };
        if owned.is_null() {
            let error = failed();
            // SAFETY: it is still ours.
            unsafe { GlobalFree(memory) };
            return error;
        }
        Ok(())
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: it was opened by this thread, which also made the window.
        unsafe {
            CloseClipboard();
            DestroyWindow(self.window);
        }
    }
}

/// What browsers and most painting programs use, as only this keeps transparency for sure.
fn png_format() -> u32 {
    let name: Vec<u16> = "PNG\0".encode_utf16().collect();
    // SAFETY: the name ends with a zero.
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

pub fn copy(clipping: &Clipping) -> Result<(), String> {
    let clipboard = Clipboard::open()?;
    // SAFETY: it is open.
    if unsafe { EmptyClipboard() } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let png = &clipping.png;
    let format = png_format();
    let first = if format == 0 {
        Err("this format is not available".into())
    } else {
        clipboard.set(format, png.len(), |out| out.copy_from_slice(png))
    };
    let (width, height) = (clipping.width, clipping.height);
    let size = dib::length(width, height);
    let second = clipboard.set(CF_DIBV5 as u32, size, |out| {
        dib::write(width, height, &clipping.rgba, out);
    });
    // Either is good enough.
    first.or(second)
}

pub fn paste() -> Result<Pasted, String> {
    let clipboard = Clipboard::open()?;
    let formats = clipboard.formats();
    let has = |format: u32| formats.contains(&format);
    if has(png_format())
        && let Some(png) = clipboard.get(png_format())
    {
        return Ok(Pasted::Png(Arc::new(png)));
    }
    if has(CF_HDROP as u32)
        && let Some(path) = clipboard.files().into_iter().find(|path| is_picture(path))
    {
        return Ok(Pasted::File(path));
    }
    // The first is the real one. Windows makes the other from it, without transparency.
    let plain = [CF_DIB as u32, CF_DIBV5 as u32];
    let format = formats.iter().find(|format| plain.contains(format));
    let Some(bytes) = format.and_then(|format| clipboard.get(*format)) else {
        return Err(NOTHING_TO_PASTE.into());
    };
    // Others may want it in the meantime.
    drop(clipboard);
    let picture = dib::read(&bytes).ok_or("This kind of picture cannot be pasted")?;
    drop(bytes);
    let png = to_png(picture.width, picture.height, &picture.rgba)?;
    Ok(Pasted::Png(Arc::new(png)))
}

/// Whether it is one, or at least says so.
fn is_picture(path: &Path) -> bool {
    let extension = path.extension().unwrap_or_default();
    PICTURES.iter().any(|e| extension.eq_ignore_ascii_case(e)) && path.is_file()
}
