use gpui::{App, ClipboardItem};
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::{Mutex, PoisonError};
use windows_sys::Win32::Foundation::{GlobalFree, POINT};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_HDROP;
use windows_sys::Win32::UI::Shell::{DROPFILES, DragQueryFileW};

pub(super) type RemoteToken = String;

pub(super) struct Backend {
    system: bool,
    copied: Mutex<Vec<PathBuf>>,
}

impl Backend {
    pub(super) fn general() -> Self {
        Self {
            system: true,
            copied: Mutex::default(),
        }
    }

    /// A clipboard of its own, which nothing else reads.
    #[cfg(test)]
    pub(super) fn unique() -> Self {
        Self {
            system: false,
            copied: Mutex::default(),
        }
    }

    /// Replaces what's on the clipboard with these files.
    pub(super) fn write_files(&self, paths: &[PathBuf], _cx: &App) {
        if self.system {
            put(paths);
        } else {
            *self.copied.lock().unwrap_or_else(PoisonError::into_inner) = paths.to_vec();
        }
    }

    pub(super) fn write_remote_text(&self, text: &str, cx: &App) -> RemoteToken {
        self.copied
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        text.to_owned()
    }

    pub(super) fn remote_still_current(&self, token: &RemoteToken, cx: &App) -> bool {
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref()
            == Some(token.as_str())
    }

    /// The files on the clipboard, whichever app put them there.
    pub(super) fn files(&self, _cx: &App) -> Vec<PathBuf> {
        if self.system {
            dropped()
        } else {
            self.copied
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }
}

/// Puts `paths` on the clipboard as a `DROPFILES` followed by each path in
/// UTF-16, each ending in a NUL and the list in another.
fn put(paths: &[PathBuf]) {
    let mut list: Vec<u16> = paths
        .iter()
        .flat_map(|path| path.as_os_str().encode_wide().chain([0]))
        .collect();
    list.extend([0, 0]);
    let header = size_of::<DROPFILES>();
    let dropfiles = DROPFILES {
        pFiles: header as u32,
        pt: POINT { x: 0, y: 0 },
        fNC: 0,
        fWide: 1,
    };
    // SAFETY: the memory holds the header and the list, written only while
    // it's locked; the clipboard owns it once it takes it, and it's freed
    // here otherwise.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, header + list.len() * 2);
        if memory.is_null() {
            return;
        }
        let at = GlobalLock(memory).cast::<u8>();
        if at.is_null() {
            GlobalFree(memory);
            return;
        }
        at.cast::<DROPFILES>().write_unaligned(dropfiles);
        std::ptr::copy_nonoverlapping(list.as_ptr().cast::<u8>(), at.add(header), list.len() * 2);
        GlobalUnlock(memory);
        let taken = OpenClipboard(null_mut()) != 0 && {
            EmptyClipboard();
            let taken = !SetClipboardData(u32::from(CF_HDROP), memory).is_null();
            CloseClipboard();
            taken
        };
        if !taken {
            GlobalFree(memory);
        }
    }
}

/// The files on the clipboard as `CF_HDROP`, as Explorer copies them.
fn dropped() -> Vec<PathBuf> {
    let format = u32::from(CF_HDROP);
    // SAFETY: the clipboard's data is read only while it's open, through
    // DragQueryFileW, which bounds each name by the length it reports.
    unsafe {
        if IsClipboardFormatAvailable(format) == 0 || OpenClipboard(null_mut()) == 0 {
            return Vec::new();
        }
        let drop = GetClipboardData(format);
        let mut paths = Vec::new();
        if !drop.is_null() {
            let count = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
            for index in 0..count {
                let len = DragQueryFileW(drop, index, null_mut(), 0);
                let mut name = vec![0u16; len as usize + 1];
                let got = DragQueryFileW(drop, index, name.as_mut_ptr(), len + 1);
                name.truncate(got as usize);
                paths.push(PathBuf::from(OsString::from_wide(&name)));
            }
        }
        CloseClipboard();
        paths
    }
}
