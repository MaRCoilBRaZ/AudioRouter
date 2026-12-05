//! Battery level of audio output devices (for example Bluetooth headphones).
//!
//! Windows publishes the Bluetooth battery level as the device property
//! `DEVPKEY_Bluetooth_BatteryLevel` = `{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2` (a byte,
//! 0..=100). It is not in the public SDK headers. It sits on one of the device's PnP nodes
//! (on Sony WH-CH720N, the "Hands-Free AG" node), not on the audio endpoint itself, so we
//! go through the physical device's container: endpoint -> `DEVPKEY_Device_ContainerId` ->
//! the present node with the same container that carries the battery property.

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_PropertyW, CM_Get_Device_ID_List_SizeW,
    CM_Get_Device_ID_ListW, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CR_SUCCESS,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID, DEVPROPTYPE,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows_core::{GUID, HSTRING, PCWSTR};

/// `DEVPKEY_Bluetooth_BatteryLevel` (undocumented in the SDK, used by Windows Settings).
const DEVPKEY_BLUETOOTH_BATTERY_LEVEL: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 2,
};

/// Container ID GUID of every device that has no real physical container.
const NULL_CONTAINER: GUID = GUID::from_u128(0x00000000_0000_0000_ffff_ffffffffffff);

/// PnP instance ID of an MMDevice audio endpoint ID.
fn endpoint_instance_id(endpoint_id: &str) -> String {
    format!("SWD\\MMDEVAPI\\{endpoint_id}")
}

fn locate(instance_id: &str) -> Option<u32> {
    let w = HSTRING::from(instance_id);
    let mut devinst = 0u32;
    // SAFETY: `w` outlives the call and `devinst` is a valid out pointer.
    let cr = unsafe { CM_Locate_DevNodeW(&mut devinst, PCWSTR(w.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) };
    (cr == CR_SUCCESS).then_some(devinst)
}

/// Reads a fixed-size property into `buf`; returns its type and size on success.
fn read_prop(devinst: u32, key: &DEVPROPKEY, buf: &mut [u8]) -> Option<(DEVPROPTYPE, usize)> {
    let mut ty = DEVPROPTYPE(0);
    let mut size = buf.len() as u32;
    // SAFETY: `buf` is valid for `size` bytes; out pointers are valid locals.
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(devinst, key, &mut ty, Some(buf.as_mut_ptr()), &mut size, 0)
    };
    (cr == CR_SUCCESS).then_some((ty, size as usize))
}

fn container_of(devinst: u32) -> Option<GUID> {
    let mut buf = [0u8; 16];
    match read_prop(devinst, &DEVPKEY_Device_ContainerId, &mut buf)? {
        (ty, 16) if ty == DEVPROP_TYPE_GUID => {
            // GUID memory layout: u32 LE, u16 LE, u16 LE, then 8 raw bytes.
            let d1 = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            let d2 = u16::from_le_bytes([buf[4], buf[5]]);
            let d3 = u16::from_le_bytes([buf[6], buf[7]]);
            let mut d4 = [0u8; 8];
            d4.copy_from_slice(&buf[8..16]);
            Some(GUID::from_values(d1, d2, d3, d4))
        }
        _ => None,
    }
}

/// Battery level of a PnP node, if it carries the Bluetooth battery property.
fn battery_of(devinst: u32) -> Option<u8> {
    let mut buf = [0u8; 1];
    match read_prop(devinst, &DEVPKEY_BLUETOOTH_BATTERY_LEVEL, &mut buf)? {
        (ty, 1) if ty == DEVPROP_TYPE_BYTE && buf[0] <= 100 => Some(buf[0]),
        _ => None,
    }
}

fn present_instance_ids() -> Vec<String> {
    let mut len = 0u32;
    // SAFETY: `len` is a valid out pointer; a null filter is allowed.
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, PCWSTR::null(), CM_GETIDLIST_FILTER_PRESENT) }
        != CR_SUCCESS
        || len == 0
    {
        return Vec::new();
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` holds `len` UTF-16 units as reported by the size call.
    if unsafe { CM_Get_Device_ID_ListW(PCWSTR::null(), &mut buf, CM_GETIDLIST_FILTER_PRESENT) }
        != CR_SUCCESS
    {
        return Vec::new();
    }
    split_multi_sz(&buf)
}

/// Splits a REG_MULTI_SZ style buffer (strings separated by NUL, ending with two NULs).
fn split_multi_sz(buf: &[u16]) -> Vec<String> {
    buf.split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// Finds the PnP node (instance ID) that reports the battery of the physical device behind
/// an audio endpoint. `None` when the device has no reported battery.
pub fn find_battery_node(endpoint_id: &str) -> Option<String> {
    let ep = locate(&endpoint_instance_id(endpoint_id))?;
    let container = container_of(ep)?;
    if container == NULL_CONTAINER {
        return None;
    }
    present_instance_ids().into_iter().find(|id| {
        locate(id).is_some_and(|inst| {
            container_of(inst) == Some(container) && battery_of(inst).is_some()
        })
    })
}

/// Reads the battery level (0..=100) from a node found by [`find_battery_node`].
pub fn read_battery(node_instance_id: &str) -> Option<u8> {
    battery_of(locate(node_instance_id)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_sz_split() {
        let raw: Vec<u16> = "A\\1\0B\\2\0\0".encode_utf16().collect();
        assert_eq!(split_multi_sz(&raw), vec!["A\\1".to_string(), "B\\2".to_string()]);
        assert!(split_multi_sz(&[0, 0]).is_empty());
    }

    /// Real-hardware probe: `cargo test -p ar-router battery::tests::probe_real -- --ignored --nocapture`.
    /// Set AR_BATTERY_PROBE to a ';'-separated list of endpoint IDs.
    #[test]
    #[ignore]
    fn probe_real() {
        let ids = std::env::var("AR_BATTERY_PROBE").unwrap_or_default();
        for id in ids.split(';').filter(|s| !s.is_empty()) {
            let t = std::time::Instant::now();
            let node = find_battery_node(id);
            let find_ms = t.elapsed().as_secs_f64() * 1000.0;
            let t = std::time::Instant::now();
            let pct = node.as_deref().and_then(read_battery);
            let read_ms = t.elapsed().as_secs_f64() * 1000.0;
            println!("{id}: node={node:?} battery={pct:?} find={find_ms:.1}ms read={read_ms:.2}ms");
        }
    }

    #[test]
    fn endpoint_id_maps_to_swd_instance() {
        assert_eq!(
            endpoint_instance_id("{0.0.0.00000000}.{abc}"),
            "SWD\\MMDEVAPI\\{0.0.0.00000000}.{abc}"
        );
    }
}
