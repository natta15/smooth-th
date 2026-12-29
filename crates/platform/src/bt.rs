//! Connect and disconnect paired Bluetooth devices on Windows.
//!
//! Audio devices (headphones, speakers — including Intel Smart Sound Technology
//! `intcbttoporender` endpoints as well as standard `bthenum` endpoints) use the
//! native `KSPROPERTYSETID_BtAudio` one-shot reconnect/disconnect IOCTL through
//! their `IDeviceTopology` endpoint. Non-audio Classic Bluetooth devices fall
//! back to `IOCTL_BTH_DISCONNECT_DEVICE` (disconnect) and
//! `BluetoothSetServiceState` (connect) via `bthprops.cpl`, while BLE devices
//! trigger a fresh WinRT lookup.
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null_mut, NonNull};
use std::sync::OnceLock;
use windows::core::*;
use windows::Devices::Bluetooth::*;
use windows::Win32::Devices::Properties::DEVPKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, PROPERTYKEY};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::{IKsControl, KSIDENTIFIER};
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::IO::DeviceIoControl;

const KSPROPERTYSETID_BTAUDIO: GUID = GUID::from_u128(0x7fa06c40_b8f6_4c7e_8556_e8c33a12e54d);
const KSPROPERTY_ONESHOT_RECONNECT: u32 = 1;
const KSPROPERTY_ONESHOT_DISCONNECT: u32 = 2;
const KSPROPERTY_TYPE_GET: u32 = 1;
const IOCTL_BTH_DISCONNECT_DEVICE: u32 = 0x0041_000C;

const AUDIO_SINK_UUID: GUID = GUID::from_u128(0x0000110b_0000_1000_8000_00805f9b34fb);
const HANDSFREE_UUID: GUID = GUID::from_u128(0x0000111e_0000_1000_8000_00805f9b34fb);
const BLUETOOTH_SERVICE_ENABLE: u32 = 0x01;

#[repr(C)]
struct KsProperty {
    set: GUID,
    id: u32,
    flags: u32,
}

#[repr(C)]
struct BluetoothFindRadioParams {
    dw_size: u32,
}

#[repr(C)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[repr(C)]
struct BluetoothDeviceInfo {
    dw_size: u32,
    address: u64,
    ul_class_of_device: u32,
    f_connected: i32,
    f_remembered: i32,
    f_authenticated: i32,
    st_last_seen: SystemTime,
    st_last_used: SystemTime,
    sz_name: [u16; 248],
}

type FindFirstRadioFn = unsafe extern "system" fn(*const BluetoothFindRadioParams, *mut HANDLE) -> *mut c_void;
type FindRadioCloseFn = unsafe extern "system" fn(*mut c_void) -> i32;
type SetServiceStateFn = unsafe extern "system" fn(HANDLE, *const BluetoothDeviceInfo, *const GUID, u32) -> u32;

struct BthProps {
    find_first_radio: FindFirstRadioFn,
    find_radio_close: FindRadioCloseFn,
    set_service_state: Option<SetServiceStateFn>,
}

fn bth_props() -> Option<&'static BthProps> {
    static API: OnceLock<Option<BthProps>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let lib: HMODULE = LoadLibraryExW(w!("bthprops.cpl"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let p1 = GetProcAddress(lib, s!("BluetoothFindFirstRadio"))?;
        let p2 = GetProcAddress(lib, s!("BluetoothFindRadioClose"))?;
        let p3 = GetProcAddress(lib, s!("BluetoothSetServiceState"));
        Some(BthProps {
            find_first_radio: std::mem::transmute::<unsafe extern "system" fn() -> isize, FindFirstRadioFn>(p1),
            find_radio_close: std::mem::transmute::<unsafe extern "system" fn() -> isize, FindRadioCloseFn>(p2),
            set_service_state: p3.map(|p| std::mem::transmute::<unsafe extern "system" fn() -> isize, SetServiceStateFn>(p)),
        })
    })
    .as_ref()
}

/// Parse a Bluetooth MAC address string such as `"aa:bb:cc:dd:ee:ff"` into a `BTH_ADDR` (`u64`).
pub fn parse_address(raw: &str) -> u64 {
    let hex: String = raw.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 12 {
        return 0;
    }
    u64::from_str_radix(&hex, 16).unwrap_or(0)
}

/// Connect a paired Bluetooth device. Returns `true` if a connection request was dispatched.
pub fn connect(address: u64, name: &str, le: bool) -> bool {
    if audio_oneshot(address, name, true) {
        return true;
    }
    if address == 0 {
        return false;
    }
    if le {
        return BluetoothLEDevice::FromBluetoothAddressAsync(address).and_then(|a| a.join()).is_ok();
    }
    enable_audio_services(address) || BluetoothDevice::FromBluetoothAddressAsync(address).and_then(|a| a.join()).is_ok()
}

/// Disconnect a connected Bluetooth device. Returns `true` if a disconnect request was dispatched.
pub fn disconnect(address: u64, name: &str) -> bool {
    if audio_oneshot(address, name, false) {
        return true;
    }
    address != 0 && acl_disconnect(address)
}

fn audio_oneshot(address: u64, name: &str, reconnect: bool) -> bool {
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let res = audio_oneshot_inner(address, name, reconnect);
        if com_ok {
            CoUninitialize();
        }
        res
    }
}

unsafe fn audio_oneshot_inner(address: u64, name: &str, reconnect: bool) -> bool {
    let Ok(en): Result<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
        return false;
    };
    let prop = KsProperty { set: KSPROPERTYSETID_BTAUDIO, id: if reconnect { KSPROPERTY_ONESHOT_RECONNECT } else { KSPROPERTY_ONESHOT_DISCONNECT }, flags: KSPROPERTY_TYPE_GET };
    if reconnect {
        // Trigger ONE clean stereo A2DP reconnect on `bthenum` (never spam Hands-Free HFP/capture endpoints, which degrades audio to mono).
        try_endpoints(&en, eRender, DEVICE_STATE_UNPLUGGED, address, name, &prop, true, true, true)
            || try_endpoints(&en, eRender, DEVICE_STATE_UNPLUGGED, address, name, &prop, false, true, true)
            || try_endpoints(&en, eRender, DEVICE_STATE_NOTPRESENT, address, name, &prop, true, true, true)
            || try_endpoints(&en, eAll, DEVICE_STATE_UNPLUGGED, address, name, &prop, false, false, true)
    } else {
        // Disconnect active endpoints cleanly so the A2DP endpoint returns to UNPLUGGED ready for the next reconnect.
        try_endpoints(&en, eAll, DEVICE_STATE_ACTIVE, address, name, &prop, false, false, false) || try_endpoints(&en, eRender, DEVICE_STATE_UNPLUGGED, address, name, &prop, true, false, false)
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn try_endpoints(
    en: &IMMDeviceEnumerator,
    flow: EDataFlow,
    state: DEVICE_STATE,
    address: u64,
    name: &str,
    prop: &KsProperty,
    bthenum_only: bool,
    skip_handsfree: bool,
    stop_on_first: bool,
) -> bool {
    let Ok(list) = en.EnumAudioEndpoints(flow, state) else {
        return false;
    };
    let count = list.GetCount().unwrap_or(0);
    let mac = if address != 0 { Some(format!("{address:012x}")) } else { None };
    let name_low = name.to_lowercase();
    let mut hit = false;

    for i in 0..count {
        let Ok(dev) = list.Item(i) else { continue };
        let ep_name = endpoint_name(&dev).map(|n| n.to_lowercase());
        if skip_handsfree && ep_name.as_deref().is_some_and(|n| n.contains("hands-free") || n.contains("aux jack")) {
            continue;
        }
        let Ok(topo) = dev.Activate::<IDeviceTopology>(CLSCTX_ALL, None) else { continue };
        let Ok(conn) = topo.GetConnector(0) else { continue };
        let Ok(dev_id) = conn.GetDeviceIdConnectedTo() else { continue };
        let dev_id_low = dev_id.to_string().unwrap_or_default().to_lowercase();
        let is_bt = if bthenum_only { dev_id_low.contains("bthenum") } else { dev_id_low.contains("bth") || dev_id_low.contains("intcbt") };
        let mac_match = is_bt && mac.as_ref().is_some_and(|m| dev_id_low.contains(m));
        let name_match = is_bt && !name_low.is_empty() && ep_name.as_deref().is_some_and(|n| n.contains(&name_low));

        if mac_match || name_match {
            if let Ok(bt_dev) = en.GetDevice(PCWSTR(dev_id.0)) {
                if let Ok(ks) = bt_dev.Activate::<IKsControl>(CLSCTX_ALL, None) {
                    let mut bytes = 0u32;
                    if ks.KsProperty(std::ptr::from_ref(prop).cast::<KSIDENTIFIER>(), size_of::<KsProperty>() as u32, null_mut(), 0, &mut bytes).is_ok() {
                        hit = true;
                        if stop_on_first {
                            CoTaskMemFree(Some(dev_id.0.cast()));
                            return true;
                        }
                    }
                }
            }
        }
        CoTaskMemFree(Some(dev_id.0.cast()));
    }
    hit
}

unsafe fn endpoint_name(dev: &IMMDevice) -> Option<String> {
    let store = dev.OpenPropertyStore(STGM_READ).ok()?;
    let key = PROPERTYKEY { fmtid: DEVPKEY_Device_FriendlyName.fmtid, pid: DEVPKEY_Device_FriendlyName.pid };
    let val = store.GetValue(&key).ok()?;
    let s = val.to_string();
    (!s.is_empty()).then_some(s)
}

fn enable_audio_services(address: u64) -> bool {
    let Some(api) = bth_props() else { return false };
    let Some(set_state) = api.set_service_state else { return false };
    unsafe {
        let params = BluetoothFindRadioParams { dw_size: size_of::<BluetoothFindRadioParams>() as u32 };
        let mut radio = HANDLE::default();
        let Some(find) = NonNull::new((api.find_first_radio)(&params, &mut radio)) else {
            return false;
        };
        let mut info: BluetoothDeviceInfo = std::mem::zeroed();
        info.dw_size = size_of::<BluetoothDeviceInfo>() as u32;
        info.address = address;
        let a2dp = set_state(radio, &info, &AUDIO_SINK_UUID, BLUETOOTH_SERVICE_ENABLE) == 0;
        let hfp = set_state(radio, &info, &HANDSFREE_UUID, BLUETOOTH_SERVICE_ENABLE) == 0;
        let _ = CloseHandle(radio);
        (api.find_radio_close)(find.as_ptr());
        a2dp || hfp
    }
}

fn acl_disconnect(address: u64) -> bool {
    let Some(api) = bth_props() else { return false };
    unsafe {
        let params = BluetoothFindRadioParams { dw_size: size_of::<BluetoothFindRadioParams>() as u32 };
        let mut radio = HANDLE::default();
        let Some(find) = NonNull::new((api.find_first_radio)(&params, &mut radio)) else {
            return false;
        };
        let mut bytes = 0u32;
        let ok = DeviceIoControl(radio, IOCTL_BTH_DISCONNECT_DEVICE, Some(std::ptr::from_ref(&address).cast()), size_of::<u64>() as u32, None, 0, Some(&mut bytes), None).is_ok();
        let _ = CloseHandle(radio);
        (api.find_radio_close)(find.as_ptr());
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bluetooth_mac_addresses() {
        assert_eq!(parse_address("aa:bb:cc:dd:ee:ff"), 0xaabbccddeeff);
        assert_eq!(parse_address("10-20-30-40-50-60"), 0x102030405060);
        assert_eq!(parse_address("not-a-mac"), 0);
        assert_eq!(parse_address(""), 0);
    }
}
