//! Phones and cameras on Windows, through Windows Portable Devices, the COM
//! API Explorer lists them with. Everything on a device is an object with an
//! id of its own, so a path is found by walking the names down from the
//! device, and what's found is remembered while the device is open.

use super::{Device, Devices, Files, Item, id_of};
use crate::remote::RemoteError;
use crate::volumes::VolumeKind;
use chrono::{Local, NaiveDate, TimeDelta, TimeZone};
use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::sync::{Mutex, OnceLock, PoisonError};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_0,
    CM_NOTIFY_FILTER_0_0, CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CM_Register_Notification,
    CM_Unregister_Notification, CR_SUCCESS, HCMNOTIFICATION,
};
use windows::Win32::Devices::PortableDevices::{
    GUID_DEVINTERFACE_WPD, IPortableDevice, IPortableDeviceContent, IPortableDeviceKeyCollection,
    IPortableDeviceManager, IPortableDeviceProperties, IPortableDeviceValues, PortableDeviceFTM,
    PortableDeviceKeyCollection, PortableDeviceManager, PortableDeviceValues,
    WPD_CLIENT_DESIRED_ACCESS, WPD_CLIENT_NAME, WPD_CONTENT_TYPE_FOLDER,
    WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT, WPD_DEVICE_OBJECT_ID, WPD_DEVICE_TYPE,
    WPD_DEVICE_TYPE_CAMERA, WPD_FUNCTIONAL_CATEGORY_STORAGE, WPD_FUNCTIONAL_OBJECT_CATEGORY,
    WPD_OBJECT_CONTENT_TYPE, WPD_OBJECT_DATE_MODIFIED, WPD_OBJECT_NAME,
    WPD_OBJECT_ORIGINAL_FILE_NAME, WPD_OBJECT_SIZE, WPD_RESOURCE_DEFAULT,
};
use windows::Win32::Foundation::{GENERIC_READ, PROPERTYKEY};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage, CoTaskMemFree, IStream, STGM_READ,
    STREAM_SEEK_SET,
};
use windows::Win32::System::Variant::VT_DATE;
use windows::core::{GUID, HSTRING, Interface, PCWSTR, PWSTR, Result};

/// How many ids one step of a folder's listing asks for.
const BATCH: usize = 128;
/// What a read asks for when the device names no size it likes.
const CHUNK: usize = 256 << 10;

pub(super) struct System;

impl Devices for System {
    fn list(&self) -> Vec<Device> {
        let mut devices: Vec<Device> = plugged_in()
            .unwrap_or_default()
            .iter()
            .map(|pnp| describe(pnp))
            .collect();
        devices.sort_by(|a, b| a.name.cmp(&b.name));
        devices
    }

    fn open(&self, id: &str) -> std::result::Result<Box<dyn Files>, RemoteError> {
        let found = plugged_in()
            .unwrap_or_default()
            .into_iter()
            .find(|pnp| describe(pnp).id == id);
        let Some(pnp) = found else {
            return Err(RemoteError::UnknownSource(id.into()));
        };
        let name = describe(&pnp).name;
        let open = Open::new(&pnp).map_err(|e| RemoteError::Failed(format!("{name}: {e}")))?;
        // A phone that's locked, or that only charges, has no storage yet.
        if open.list("/")?.is_empty() {
            return Err(RemoteError::Locked(name));
        }
        Ok(Box::new(open))
    }
}

/// Makes a COM object, on whichever thread asks.
fn create<T: Interface>(class: &GUID) -> Result<T> {
    // Keeps the process's multithreaded apartment alive, so a thread that
    // never entered one is in it.
    static APARTMENT: OnceLock<()> = OnceLock::new();
    APARTMENT.get_or_init(|| {
        // SAFETY: it has no preconditions, and is never undone.
        let _ = unsafe { CoIncrementMTAUsage() };
    });
    // SAFETY: COM is ready on this thread, and `class` is a valid pointer.
    unsafe { CoCreateInstance(class, None, CLSCTX_INPROC_SERVER) }
}

/// A string COM allocated for the caller to free.
fn taken(text: PWSTR) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: COM hands over a NUL-terminated string from its allocator.
    unsafe {
        let owned = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        owned
    }
}

/// The devices' Plug and Play paths, but not those Windows makes for drives,
/// which have letters.
fn plugged_in() -> Result<Vec<String>> {
    let manager: IPortableDeviceManager = create(&PortableDeviceManager)?;
    // SAFETY: the first call only counts, and the second fills at most that
    // many strings.
    let ids = unsafe {
        let mut count = 0;
        manager.GetDevices(std::ptr::null_mut(), &mut count)?;
        let mut ids = vec![PWSTR::null(); count as usize];
        manager.GetDevices(ids.as_mut_ptr(), &mut count)?;
        ids.truncate(count as usize);
        ids
    };
    Ok(ids
        .into_iter()
        .map(taken)
        .filter(|pnp| !pnp.to_ascii_lowercase().contains("wpdbusenum"))
        .collect())
}

/// The device at `pnp`, remembered once telling a camera from a phone, which
/// opens it, has worked.
fn describe(pnp: &str) -> Device {
    static KNOWN: Mutex<Option<HashMap<String, Device>>> = Mutex::new(None);
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(device) = known().as_ref().and_then(|known| known.get(pnp)) {
        return device.clone();
    }
    let kind = kind_of(pnp, || is_camera(pnp));
    let device = Device {
        id: id_of(&pnp.to_ascii_lowercase()),
        name: name_of(pnp).unwrap_or_else(|| "USB device".into()),
        kind: *kind.as_ref().unwrap_or(&VolumeKind::Android),
    };
    if kind.is_ok() {
        known()
            .get_or_insert_default()
            .insert(pnp.to_owned(), device.clone());
    }
    device
}

/// By its USB vendor, and past Apple and Google by whether it says it's a
/// camera.
fn kind_of(pnp: &str, camera: impl FnOnce() -> Result<bool>) -> Result<VolumeKind> {
    let pnp = pnp.to_ascii_lowercase();
    Ok(if pnp.contains("vid_05ac") {
        VolumeKind::Apple
    } else if pnp.contains("vid_18d1") {
        VolumeKind::Pixel
    } else if camera()? {
        VolumeKind::Camera
    } else {
        VolumeKind::Android
    })
}

fn is_camera(pnp: &str) -> Result<bool> {
    let open = Open::new(pnp)?;
    let kind = open.values(WPD_DEVICE_OBJECT_ID, &[WPD_DEVICE_TYPE])?;
    // SAFETY: the key outlives the call.
    let kind = unsafe { kind.GetUnsignedIntegerValue(&WPD_DEVICE_TYPE) }?;
    Ok(kind == WPD_DEVICE_TYPE_CAMERA.0 as u32)
}

/// What the device calls itself, or else its model.
fn name_of(pnp: &str) -> Option<String> {
    let manager: IPortableDeviceManager = create(&PortableDeviceManager).ok()?;
    let pnp = HSTRING::from(pnp);
    let read = |friendly: bool| {
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        let to = PWSTR(name.as_mut_ptr());
        // SAFETY: `to` has room for `len` characters.
        let read = unsafe {
            if friendly {
                manager.GetDeviceFriendlyName(&pnp, to, &mut len)
            } else {
                manager.GetDeviceDescription(&pnp, to, &mut len)
            }
        };
        read.ok()?;
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let name = String::from_utf16_lossy(&name[..end]).trim().to_owned();
        (!name.is_empty()).then_some(name)
    };
    read(true).or_else(|| read(false))
}

struct Open {
    device: IPortableDevice,
    content: IPortableDeviceContent,
    properties: IPortableDeviceProperties,
    /// The object at each path seen so far.
    found: Mutex<HashMap<String, String>>,
}

// SAFETY: `PortableDeviceFTM` and what it hands out are free-threaded: any
// thread may call them, several at once.
unsafe impl Send for Open {}
// SAFETY: as above.
unsafe impl Sync for Open {}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: the device is open, and nothing uses it after this.
        let _ = unsafe { self.device.Close() };
    }
}

impl Open {
    fn new(pnp: &str) -> Result<Self> {
        let client: IPortableDeviceValues = create(&PortableDeviceValues)?;
        let device: IPortableDevice = create(&PortableDeviceFTM)?;
        // SAFETY: the keys and strings outlive the calls.
        unsafe {
            client.SetStringValue(&WPD_CLIENT_NAME, &HSTRING::from("Monodrive"))?;
            client.SetUnsignedIntegerValue(&WPD_CLIENT_DESIRED_ACCESS, GENERIC_READ.0)?;
            device.Open(&HSTRING::from(pnp), &client)?;
            let content = device.Content()?;
            Ok(Self {
                properties: content.Properties()?,
                content,
                device,
                found: Mutex::default(),
            })
        }
    }

    fn values(
        &self,
        object: impl windows::core::Param<PCWSTR>,
        keys: &[PROPERTYKEY],
    ) -> Result<IPortableDeviceValues> {
        let wanted: IPortableDeviceKeyCollection = create(&PortableDeviceKeyCollection)?;
        // SAFETY: the keys outlive the calls.
        unsafe {
            for key in keys {
                wanted.Add(key)?;
            }
            self.properties.GetValues(object, &wanted)
        }
    }

    /// The object's name and the rest, or `None` for one that's no file,
    /// folder or storage, such as a phone's list of contacts.
    fn item(&self, object: &str, in_device: bool) -> Result<Option<Item>> {
        let values = self.values(
            &HSTRING::from(object),
            &[
                WPD_OBJECT_NAME,
                WPD_OBJECT_ORIGINAL_FILE_NAME,
                WPD_OBJECT_CONTENT_TYPE,
                WPD_OBJECT_SIZE,
                WPD_OBJECT_DATE_MODIFIED,
                WPD_FUNCTIONAL_OBJECT_CATEGORY,
            ],
        )?;
        // SAFETY: the keys outlive the calls. A value the device doesn't have
        // is an error, taken as none.
        unsafe {
            let text = |key| {
                let text = values.GetStringValue(key).map(taken).unwrap_or_default();
                (!text.is_empty()).then_some(text)
            };
            let kind = values.GetGuidValue(&WPD_OBJECT_CONTENT_TYPE)?;
            let storage = kind == WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT
                && values.GetGuidValue(&WPD_FUNCTIONAL_OBJECT_CATEGORY)
                    == Ok(WPD_FUNCTIONAL_CATEGORY_STORAGE);
            if in_device != storage {
                return Ok(None);
            }
            let name = if storage {
                text(&WPD_OBJECT_NAME)
            } else {
                text(&WPD_OBJECT_ORIGINAL_FILE_NAME).or_else(|| text(&WPD_OBJECT_NAME))
            };
            let folder = storage || kind == WPD_CONTENT_TYPE_FOLDER;
            Ok(name.map(|name| Item {
                name,
                folder,
                size: if folder {
                    0
                } else {
                    values
                        .GetUnsignedLargeIntegerValue(&WPD_OBJECT_SIZE)
                        .unwrap_or(0)
                },
                modified: values
                    .GetValue(&WPD_OBJECT_DATE_MODIFIED)
                    .ok()
                    .filter(|value| value.vt() == VT_DATE)
                    .and_then(|value| unix_seconds(value.Anonymous.Anonymous.Anonymous.date))
                    .unwrap_or(0),
            }))
        }
    }

    /// Each item in `folder`, whose object is `parent`, with its own object.
    fn children(&self, folder: &str, parent: &str) -> Result<Vec<(String, Item)>> {
        let mut children = Vec::new();
        // SAFETY: `batch` has room for what each step is asked to fill.
        unsafe {
            let ids = self.content.EnumObjects(0, &HSTRING::from(parent), None)?;
            loop {
                let mut batch = [PWSTR::null(); BATCH];
                let mut got = 0;
                ids.Next(&mut batch, &mut got).ok()?;
                if got == 0 {
                    break;
                }
                for id in batch[..got as usize].iter().map(|id| taken(*id)) {
                    if let Some(item) = self.item(&id, folder == "/")? {
                        children.push((id, item));
                    }
                }
            }
        }
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        found.retain(|path, _| path.rsplit_once('/').map(|(up, _)| up) != Some(up_to(folder)));
        for (id, item) in &children {
            // The first of two with one name is the one the path means.
            found
                .entry(format!("{}/{}", up_to(folder), item.name))
                .or_insert_with(|| id.clone());
        }
        Ok(children)
    }

    /// The object at `path`, found by its folder's names unless it's known.
    fn object(&self, path: &str) -> std::result::Result<String, RemoteError> {
        if path == "/" {
            // SAFETY: a constant, NUL-terminated string.
            return Ok(unsafe { WPD_DEVICE_OBJECT_ID.to_string() }.unwrap_or_default());
        }
        let known = || {
            let found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
            found.get(path).cloned()
        };
        if let Some(object) = known() {
            return Ok(object);
        }
        let (folder, _) = path.rsplit_once('/').unwrap_or_default();
        let folder = if folder.is_empty() { "/" } else { folder };
        let parent = self.object(folder)?;
        self.children(folder, &parent).map_err(|e| self.why(&e))?;
        known().ok_or_else(|| RemoteError::NotFound("no such file or folder.".into()))
    }

    /// What `e` means: any failure once it's unplugged is that it was.
    fn why(&self, e: &windows::core::Error) -> RemoteError {
        if self.alive() {
            RemoteError::Failed(e.message())
        } else {
            RemoteError::Disconnected("the device was unplugged.".into())
        }
    }
}

/// `folder` without the slash that ends the device's own path.
fn up_to(folder: &str) -> &str {
    folder.trim_end_matches('/')
}

/// A date as COM counts it: days since 30 December 1899, in local time.
fn unix_seconds(date: f64) -> Option<u64> {
    let start = NaiveDate::from_ymd_opt(1899, 12, 30)?.and_hms_opt(0, 0, 0)?;
    let since = TimeDelta::try_seconds((date * 86_400.).round() as i64)?;
    let local = Local
        .from_local_datetime(&start.checked_add_signed(since)?)
        .earliest()?;
    u64::try_from(local.timestamp()).ok()
}

impl Files for Open {
    fn find(&self, path: &str) -> std::result::Result<Item, RemoteError> {
        if path == "/" {
            return Ok(Item {
                name: String::new(),
                folder: true,
                size: 0,
                modified: 0,
            });
        }
        let object = self.object(path)?;
        let storage = path.rfind('/') == Some(0);
        self.item(&object, storage)
            .map_err(|e| self.why(&e))?
            .ok_or_else(|| RemoteError::NotFound("no such file or folder.".into()))
    }

    fn list(&self, folder: &str) -> std::result::Result<Vec<Item>, RemoteError> {
        let object = self.object(folder)?;
        let children = self.children(folder, &object).map_err(|e| self.why(&e))?;
        Ok(children.into_iter().map(|(_, item)| item).collect())
    }

    fn read(
        &self,
        path: &str,
        offset: u64,
        take: &mut dyn FnMut(&[u8]) -> std::result::Result<bool, RemoteError>,
    ) -> std::result::Result<(), RemoteError> {
        let object = HSTRING::from(self.object(path)?);
        let why = |e: windows::core::Error| self.why(&e);
        let mut likes = 0;
        let mut stream: Option<IStream> = None;
        // SAFETY: the pointers outlive the calls.
        let stream = unsafe {
            let resources = self.content.Transfer().map_err(why)?;
            resources
                .GetStream(
                    &object,
                    &WPD_RESOURCE_DEFAULT,
                    STGM_READ.0,
                    &mut likes,
                    &mut stream,
                )
                .map_err(why)?;
            stream.ok_or_else(|| RemoteError::Failed("the device sent nothing.".into()))?
        };
        // Not every device can start partway: then what's before is read past.
        // SAFETY: the stream is open.
        let sought = offset == 0
            || unsafe { stream.Seek(offset.cast_signed(), STREAM_SEEK_SET, None) }.is_ok();
        let mut before = if sought { 0 } else { offset };
        let mut buffer = vec![0u8; (likes as usize).clamp(CHUNK, 4 << 20)];
        loop {
            let mut got = 0;
            // SAFETY: the buffer has room for as much as is asked for.
            let read = unsafe {
                stream.Read(
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    Some(&mut got),
                )
            };
            read.ok().map_err(why)?;
            if got == 0 {
                return Ok(());
            }
            let past = before.min(got.into());
            before -= past;
            let data = &buffer[past as usize..got as usize];
            if !data.is_empty() && !take(data)? {
                return Ok(());
            }
        }
    }

    fn alive(&self) -> bool {
        // A device unplugged and back has the same path but needs opening again,
        // so only one that still answers is alive.
        self.values(WPD_DEVICE_OBJECT_ID, &[WPD_DEVICE_TYPE])
            .is_ok()
    }
}

type Changed = Box<dyn Fn() + Send + Sync>;

/// Calls `changed` on a thread of Windows' each time a device is plugged in or
/// unplugged. Dropping it stops the calls.
pub struct Watch {
    notification: HCMNOTIFICATION,
    /// Windows holds the pointer until the notification ends.
    changed: *mut Changed,
}

// SAFETY: the handle and the box, which is `Send` and `Sync`, are only used to
// end the calls.
unsafe impl Send for Watch {}

pub fn watch(changed: impl Fn() + Send + Sync + 'static) -> io::Result<Watch> {
    unsafe extern "system" fn heard(
        _: HCMNOTIFICATION,
        changed: *const c_void,
        _: CM_NOTIFY_ACTION,
        _: *const CM_NOTIFY_EVENT_DATA,
        _: u32,
    ) -> u32 {
        // SAFETY: `watch` passed this box, which outlives the notification.
        unsafe { (*changed.cast::<Changed>())() };
        0
    }
    let filter = CM_NOTIFY_FILTER {
        cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
        FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
        u: CM_NOTIFY_FILTER_0 {
            DeviceInterface: CM_NOTIFY_FILTER_0_0 {
                ClassGuid: GUID_DEVINTERFACE_WPD,
            },
        },
        ..CM_NOTIFY_FILTER::default()
    };
    let changed = Box::into_raw(Box::new(Box::new(changed) as Changed));
    let mut notification = HCMNOTIFICATION::default();
    // SAFETY: the filter outlives the call, and the box the notification.
    let registered = unsafe {
        CM_Register_Notification(
            &filter,
            Some(changed.cast_const().cast()),
            Some(heard),
            &mut notification,
        )
    };
    if registered != CR_SUCCESS {
        // SAFETY: Windows took no hold of it.
        drop(unsafe { Box::from_raw(changed) });
        return Err(io::Error::other(format!(
            "Windows won't say when devices come and go ({}).",
            registered.0
        )));
    }
    Ok(Watch {
        notification,
        changed,
    })
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: once the notification has ended, which waits for a call on
        // its way, nothing else has the box.
        unsafe {
            let _ = CM_Unregister_Notification(self.notification);
            drop(Box::from_raw(self.changed));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_is_known_by_its_maker_then_by_what_it_says_it_is() {
        let pnp = |vendor| format!(r"\\?\usb#VID_{vendor}&PID_4EE1#R5CT#{{6ac27878}}");
        for (vendor, camera, kind) in [
            ("05AC", true, VolumeKind::Apple),
            ("18D1", false, VolumeKind::Pixel),
            ("04E8", false, VolumeKind::Android),
            ("04A9", true, VolumeKind::Camera),
        ] {
            assert_eq!(kind_of(&pnp(vendor), || Ok(camera)), Ok(kind));
        }
    }

    #[test]
    fn a_com_date_is_local_time() {
        let noon = Local.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).unwrap();
        // 1 July 2026 is day 46204.
        assert_eq!(unix_seconds(46204.5), u64::try_from(noon.timestamp()).ok());
    }
}
