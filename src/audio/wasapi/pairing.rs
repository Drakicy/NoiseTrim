use anyhow::Result;
use windows::Win32::{
    Devices::{
        DeviceAndDriverInstallation::{
            CM_Get_DevNode_PropertyW, CM_Get_Device_IDW, CM_Get_Device_Interface_PropertyW,
            CM_Get_Parent, CM_LOCATE_DEVNODE_PHANTOM, CM_Locate_DevNodeW, CR_SUCCESS,
            GUID_DEVCLASS_MEDIA, MAX_DEVICE_ID_LEN,
        },
        FunctionDiscovery::PKEY_Device_InstanceId,
        Properties::{
            DEVPKEY_Device_ClassGuid, DEVPKEY_Device_InstanceId, DEVPROP_TYPE_GUID,
            DEVPROP_TYPE_STRING, DEVPROPTYPE,
        },
    },
    Media::Audio::{
        DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_DISABLED, DEVICE_STATE_UNPLUGGED,
        IDeviceTopology, IMMDevice, IMMDeviceEnumerator, eCapture, eRender,
    },
    System::Com::{
        CLSCTX_ALL, CoTaskMemFree, STGM_READ,
        StructuredStorage::{PropVariantClear, PropVariantToString},
    },
};
use windows_core::{GUID, HSTRING, PCWSTR};

use crate::audio::listener_pair::{Endpoint, find};

pub(super) fn find_recording_endpoint(
    enumerator: &IMMDeviceEnumerator,
    output: &str,
    input: &str,
) -> Result<Option<String>> {
    let playback = unsafe { enumerator.GetDevice(&HSTRING::from(output))? };
    let Some(adapter) = software_adapter(&playback) else {
        return Ok(None);
    };
    let states =
        DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_DISABLED.0 | DEVICE_STATE_UNPLUGGED.0);
    let mut endpoints = Vec::new();
    for (flow, recording) in [(eRender, false), (eCapture, true)] {
        let devices = unsafe { enumerator.EnumAudioEndpoints(flow, states)? };
        for index in 0..unsafe { devices.GetCount()? } {
            let device = unsafe { devices.Item(index)? };
            if software_adapter(&device) != Some(adapter) {
                continue;
            }
            let raw = unsafe { device.GetId()? };
            let id = unsafe { raw.to_string() };
            unsafe { CoTaskMemFree(Some(raw.0.cast())) };
            endpoints.push(Endpoint {
                id: id?,
                adapter,
                recording,
                active: unsafe { device.GetState()? } == DEVICE_STATE_ACTIVE,
            });
        }
    }
    Ok(find(&endpoints, output, input).map(str::to_owned))
}

fn software_adapter(device: &IMMDevice) -> Option<u32> {
    let from_property = endpoint_instance_id(device).and_then(software_adapter_for_instance);
    from_property.or_else(|| topology_instance_id(device).and_then(software_adapter_for_instance))
}

fn endpoint_instance_id(device: &IMMDevice) -> Option<[u16; MAX_DEVICE_ID_LEN as usize]> {
    let store = unsafe { device.OpenPropertyStore(STGM_READ).ok()? };
    let mut value = unsafe { store.GetValue(&PKEY_Device_InstanceId).ok()? };
    let mut id = [0; MAX_DEVICE_ID_LEN as usize];
    let copied = unsafe { PropVariantToString(&value, &mut id) };
    let _ = unsafe { PropVariantClear(&mut value) };
    copied.ok()?;
    Some(id)
}

fn topology_instance_id(device: &IMMDevice) -> Option<[u16; MAX_DEVICE_ID_LEN as usize]> {
    let topology: IDeviceTopology = unsafe { device.Activate(CLSCTX_ALL, None).ok()? };
    let connector = unsafe { topology.GetConnector(0).ok()? };
    let interface = unsafe { connector.GetDeviceIdConnectedTo().ok()? };
    let mut id = [0u16; MAX_DEVICE_ID_LEN as usize];
    let mut bytes = size_of_val(&id) as u32;
    let mut kind = DEVPROPTYPE::default();
    let result = unsafe {
        let result = CM_Get_Device_Interface_PropertyW(
            PCWSTR(interface.0),
            &DEVPKEY_Device_InstanceId,
            &mut kind,
            Some(id.as_mut_ptr().cast()),
            &mut bytes,
            0,
        );
        CoTaskMemFree(Some(interface.0.cast()));
        result
    };
    (result == CR_SUCCESS && kind == DEVPROP_TYPE_STRING).then_some(id)
}

fn software_adapter_for_instance(id: [u16; MAX_DEVICE_ID_LEN as usize]) -> Option<u32> {
    if id[0] == 0 {
        return None;
    }
    let mut node = 0;
    if unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_PHANTOM) }
        != CR_SUCCESS
    {
        return None;
    }
    if is_software_audio_adapter(node) {
        return Some(node);
    }
    // MMDevice endpoints are software devnodes themselves. Classify their
    // owning adapter, never the endpoint's SWD\MMDEVAPI instance ID.
    let mut parent = 0;
    (unsafe { CM_Get_Parent(&mut parent, node, 0) } == CR_SUCCESS
        && is_software_audio_adapter(parent))
    .then_some(parent)
}

fn is_software_audio_adapter(node: u32) -> bool {
    let mut class = GUID::zeroed();
    let mut kind = DEVPROPTYPE::default();
    let mut bytes = size_of::<GUID>() as u32;
    let status = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_ClassGuid,
            &mut kind,
            Some((&mut class as *mut GUID).cast()),
            &mut bytes,
            0,
        )
    };
    if status != CR_SUCCESS || kind != DEVPROP_TYPE_GUID || class != GUID_DEVCLASS_MEDIA {
        return false;
    }
    let mut id = [0u16; MAX_DEVICE_ID_LEN as usize];
    if unsafe { CM_Get_Device_IDW(node, &mut id, 0) } != CR_SUCCESS {
        return false;
    }
    let id = String::from_utf16_lossy(&id);
    let enumerator = id.split('\\').next().unwrap_or_default();
    enumerator.eq_ignore_ascii_case("ROOT") || enumerator.eq_ignore_ascii_case("SWD")
}
