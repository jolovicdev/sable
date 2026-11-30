//! Vulkan physical device enumeration through the system loader.

use sable_core::config::GpuSelector;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuInfo {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub device_type: String,
    pub driver_version: String,
    pub api_version: String,
    /// `domain:bus:device.function`, when the driver exposes `VK_EXT_pci_bus_info`.
    pub pci_bus: Option<String>,
    pub device_uuid: String,
    pub vram_bytes: u64,
}

impl GpuInfo {
    pub fn selector(&self) -> GpuSelector {
        GpuSelector {
            vendor_id: self.vendor_id,
            device_id: self.device_id,
            pci_bus: self.pci_bus.clone(),
            device_uuid: Some(self.device_uuid.clone()),
            name: Some(self.name.clone()),
        }
    }

    pub fn matches(&self, sel: &GpuSelector) -> bool {
        if let Some(uuid) = &sel.device_uuid {
            return uuid.eq_ignore_ascii_case(&self.device_uuid);
        }
        if let (Some(a), Some(b)) = (&sel.pci_bus, &self.pci_bus) {
            return a == b;
        }
        sel.vendor_id == self.vendor_id && sel.device_id == self.device_id
    }
}

fn version_string(v: u32) -> String {
    format!(
        "{}.{}.{}",
        ash::vk::api_version_major(v),
        ash::vk::api_version_minor(v),
        ash::vk::api_version_patch(v)
    )
}

/// NVIDIA packs its driver version differently from the Vulkan API version.
fn driver_string(vendor: u32, v: u32) -> String {
    if vendor == 0x10de {
        format!(
            "{}.{}.{}",
            (v >> 22) & 0x3ff,
            (v >> 14) & 0xff,
            (v >> 6) & 0xff
        )
    } else {
        version_string(v)
    }
}

/// Every Vulkan device the loader reports. Returns an empty list when no loader is installed.
pub fn enumerate() -> Result<Vec<GpuInfo>, String> {
    // SAFETY: loading libvulkan has no preconditions; failures are reported as errors.
    let entry = match unsafe { ash::Entry::load() } {
        Ok(entry) => entry,
        Err(err) => return Err(format!("Vulkan loader unavailable: {err}")),
    };
    let app = ash::vk::ApplicationInfo::default()
        .application_name(c"sable")
        .api_version(ash::vk::API_VERSION_1_1);
    let info = ash::vk::InstanceCreateInfo::default().application_info(&app);
    // SAFETY: the create info and application info outlive the call.
    let instance = unsafe { entry.create_instance(&info, None) }
        .map_err(|e| format!("cannot create Vulkan instance: {e}"))?;
    let result = (|| {
        // SAFETY: `instance` is a valid instance for the duration of this closure.
        let devices = unsafe { instance.enumerate_physical_devices() }
            .map_err(|e| format!("cannot enumerate devices: {e}"))?;
        let mut out = Vec::new();
        for device in devices {
            // SAFETY: `device` came from this instance.
            let extensions = unsafe { instance.enumerate_device_extension_properties(device) }
                .unwrap_or_default();
            let has_pci = extensions.iter().any(|e| {
                e.extension_name_as_c_str()
                    .is_ok_and(|n| n == ash::ext::pci_bus_info::NAME)
            });
            let mut id_props = ash::vk::PhysicalDeviceIDProperties::default();
            let mut pci_props = ash::vk::PhysicalDevicePCIBusInfoPropertiesEXT::default();
            let mut props2 = ash::vk::PhysicalDeviceProperties2::default().push_next(&mut id_props);
            if has_pci {
                props2 = props2.push_next(&mut pci_props);
            }
            // SAFETY: the chained structures live until the call returns.
            unsafe { instance.get_physical_device_properties2(device, &mut props2) };
            let props = props2.properties;
            // SAFETY: `device` came from this instance.
            let memory = unsafe { instance.get_physical_device_memory_properties(device) };
            let vram_bytes = memory
                .memory_heaps_as_slice()
                .iter()
                .filter(|h| h.flags.contains(ash::vk::MemoryHeapFlags::DEVICE_LOCAL))
                .map(|h| h.size)
                .max()
                .unwrap_or(0);
            let name = props
                .device_name_as_c_str()
                .unwrap_or(c"unknown")
                .to_string_lossy()
                .into_owned();
            let uuid: String = id_props
                .device_uuid
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            out.push(GpuInfo {
                name,
                vendor_id: props.vendor_id,
                device_id: props.device_id,
                device_type: format!("{:?}", props.device_type),
                driver_version: driver_string(props.vendor_id, props.driver_version),
                api_version: version_string(props.api_version),
                pci_bus: has_pci.then(|| {
                    format!(
                        "{:04x}:{:02x}:{:02x}.{:x}",
                        pci_props.pci_domain,
                        pci_props.pci_bus,
                        pci_props.pci_device,
                        pci_props.pci_function
                    )
                }),
                device_uuid: uuid,
                vram_bytes,
            });
        }
        Ok(out)
    })();
    // SAFETY: no objects created from the instance outlive it.
    unsafe { instance.destroy_instance(None) };
    result
}

/// Environment that steers Mesa, NVIDIA PRIME and DXVK towards the selected GPU.
pub fn selection_env(gpu: &GpuInfo) -> Vec<(String, String)> {
    let mut env = vec![(
        "MESA_VK_DEVICE_SELECT".to_string(),
        format!("{:x}:{:x}", gpu.vendor_id, gpu.device_id),
    )];
    if let Some(bus) = &gpu.pci_bus {
        env.push((
            "DRI_PRIME".into(),
            format!("pci-{}", bus.replace([':', '.'], "_")),
        ));
    }
    if gpu.vendor_id == 0x10de {
        env.push(("__NV_PRIME_RENDER_OFFLOAD".into(), "1".into()));
        env.push(("__GLX_VENDOR_LIBRARY_NAME".into(), "nvidia".into()));
        env.push(("__VK_LAYER_NV_optimus".into(), "NVIDIA_only".into()));
    }
    env.push(("DXVK_FILTER_DEVICE_NAME".into(), gpu.name.clone()));
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumeration_reports_devices_or_a_clear_error() {
        match enumerate() {
            Ok(gpus) => {
                for gpu in &gpus {
                    assert!(!gpu.name.is_empty());
                    assert_eq!(gpu.device_uuid.len(), 32);
                    assert!(gpu.matches(&gpu.selector()));
                }
            }
            Err(message) => assert!(!message.is_empty()),
        }
    }

    #[test]
    fn nvidia_selection_sets_prime_variables() {
        let gpu = GpuInfo {
            name: "NVIDIA GeForce RTX 5070 Ti".into(),
            vendor_id: 0x10de,
            device_id: 0x2c05,
            device_type: "DISCRETE_GPU".into(),
            driver_version: "580.0.0".into(),
            api_version: "1.4.0".into(),
            pci_bus: Some("0000:01:00.0".into()),
            device_uuid: "0".repeat(32),
            vram_bytes: 16 << 30,
        };
        let env: std::collections::BTreeMap<_, _> = selection_env(&gpu).into_iter().collect();
        assert_eq!(env["MESA_VK_DEVICE_SELECT"], "10de:2c05");
        assert_eq!(env["DRI_PRIME"], "pci-0000_01_00_0");
        assert_eq!(env["__NV_PRIME_RENDER_OFFLOAD"], "1");
    }
}
