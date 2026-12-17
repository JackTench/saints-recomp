//! The GPU the renderer draws with, and its logical device: one queue, from
//! a family that both draws and presents to the window's surface.

use std::io;

use ash::vk;

use super::instance::version_string;
use super::{API_VERSION, layout, vk_error};

/// A GPU that can run the renderer.
pub struct Gpu {
    pub physical: vk::PhysicalDevice,
    pub name: String,
    kind: vk::PhysicalDeviceType,
    api_version: u32,
    /// The queue family that draws and presents.
    pub queue_family: u32,
}

impl Gpu {
    /// What it is, for the startup line: `discrete GPU, Vulkan 1.4.357`.
    pub fn describe(&self) -> String {
        let kind = match self.kind {
            vk::PhysicalDeviceType::DISCRETE_GPU => "discrete GPU",
            vk::PhysicalDeviceType::INTEGRATED_GPU => "integrated GPU",
            vk::PhysicalDeviceType::VIRTUAL_GPU => "virtual GPU",
            vk::PhysicalDeviceType::CPU => "software renderer",
            _ => "GPU",
        };
        format!("{kind}, Vulkan {}", version_string(self.api_version))
    }
}

/// Picks the GPU to draw to `surface` with: the first usable one whose name
/// contains `wanted` (case ignored), if not empty, else the best usable one
/// (discrete first, then integrated, virtual, software).
pub fn choose(
    instance: &ash::Instance,
    surface_fn: &ash::khr::surface::Instance,
    surface: vk::SurfaceKHR,
    wanted: &str,
) -> io::Result<Gpu> {
    // SAFETY: a plain query.
    let physicals =
        unsafe { instance.enumerate_physical_devices() }.map_err(vk_error("listing the GPUs"))?;
    let mut usable = Vec::new();
    let mut unusable = Vec::new();
    for physical in physicals {
        // SAFETY: `physical` was just listed.
        let properties = unsafe { instance.get_physical_device_properties(physical) };
        let name = properties
            .device_name_as_c_str()
            .map_or("an unnamed GPU".into(), |name| {
                name.to_string_lossy().into_owned()
            });
        match check(instance, surface_fn, surface, physical, &properties) {
            Ok(queue_family) => usable.push(Gpu {
                physical,
                name,
                kind: properties.device_type,
                api_version: properties.api_version,
                queue_family,
            }),
            Err(why) => unusable.push(format!("{name}: {why}")),
        }
    }
    if usable.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            if unusable.is_empty() {
                "Vulkan found no GPU".to_owned()
            } else {
                format!("no GPU can run the renderer: {}", unusable.join("; "))
            },
        ));
    }
    // Stable: GPUs of a kind stay in Vulkan's order.
    usable.sort_by_key(|gpu| match gpu.kind {
        vk::PhysicalDeviceType::DISCRETE_GPU => 0,
        vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
        vk::PhysicalDeviceType::VIRTUAL_GPU => 2,
        vk::PhysicalDeviceType::CPU => 3,
        _ => 4,
    });
    if !wanted.is_empty() {
        let wanted_lower = wanted.to_lowercase();
        if let Some(at) = usable
            .iter()
            .position(|gpu| gpu.name.to_lowercase().contains(&wanted_lower))
        {
            return Ok(usable.swap_remove(at));
        }
        // A GPU that was swapped out should not stop the game.
        eprintln!(
            "warning: config: no usable GPU's name has \"{wanted}\" in it (gpu in config.yaml); \
             using {}. Usable: {}",
            usable[0].name,
            usable
                .iter()
                .map(|gpu| gpu.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(usable.swap_remove(0))
}

/// The queue family a GPU would draw and present with, or why it cannot run
/// the renderer.
fn check(
    instance: &ash::Instance,
    surface_fn: &ash::khr::surface::Instance,
    surface: vk::SurfaceKHR,
    physical: vk::PhysicalDevice,
    properties: &vk::PhysicalDeviceProperties,
) -> Result<u32, String> {
    if properties.api_version < API_VERSION {
        return Err(format!(
            "it has Vulkan {}, and the renderer needs {}",
            version_string(properties.api_version),
            version_string(API_VERSION)
        ));
    }
    // SAFETY: plain queries on a listed GPU.
    let extensions = unsafe { instance.enumerate_device_extension_properties(physical) }
        .map_err(|err| format!("listing its extensions: {err}"))?;
    if !extensions
        .iter()
        .any(|ext| ext.extension_name_as_c_str() == Ok(ash::khr::swapchain::NAME))
    {
        return Err("it cannot present (no VK_KHR_swapchain)".into());
    }
    let mut features13 = vk::PhysicalDeviceVulkan13Features::default();
    let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut features13);
    // SAFETY: as above.
    unsafe { instance.get_physical_device_features2(physical, &mut features) };
    let bc = features.features.texture_compression_bc;
    if features13.dynamic_rendering == vk::FALSE || features13.synchronization2 == vk::FALSE {
        return Err("no dynamic rendering or synchronization2".into());
    }
    if bc == vk::FALSE {
        return Err("no BC texture compression (the game's DXT textures)".into());
    }
    layout::check_limits(&properties.limits)?;

    // SAFETY: as above.
    let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
    for (index, family) in (0u32..).zip(&families) {
        if !family.queue_flags.contains(vk::QueueFlags::GRAPHICS) {
            continue;
        }
        // SAFETY: as above, for a family it has.
        let presents =
            unsafe { surface_fn.get_physical_device_surface_support(physical, index, surface) }
                .map_err(|err| format!("asking whether it can present: {err}"))?;
        if presents {
            return Ok(index);
        }
    }
    Err("no queue that both draws and presents to the window".into())
}

/// The logical device and its one queue.
pub struct Device {
    pub gpu: Gpu,
    pub device: ash::Device,
    pub queue: vk::Queue,
}

impl Device {
    pub fn new(instance: &ash::Instance, gpu: Gpu) -> io::Result<Device> {
        let priorities = [1.0];
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(gpu.queue_family)
            .queue_priorities(&priorities)];
        let extensions = [ash::khr::swapchain::NAME.as_ptr()];
        // Dynamic rendering: render targets change from draw to draw, as D3D
        // sets them, without a render pass and framebuffer object for each
        // combination. The shaders need no optional features (they use only
        // the Shader and ImageQuery capabilities). BC compression is for the
        // game's DXT textures, uploaded as they are.
        let mut features13 = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(true)
            .synchronization2(true);
        let features = vk::PhysicalDeviceFeatures::default().texture_compression_bc(true);
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&extensions)
            .enabled_features(&features)
            .push_next(&mut features13);
        // SAFETY: `gpu` was checked to support everything asked for, and
        // `info` lives until the call returns.
        let device = unsafe { instance.create_device(gpu.physical, &info, None) }
            .map_err(vk_error("creating the Vulkan device"))?;
        // SAFETY: the device was created with one queue of this family.
        let queue = unsafe { device.get_device_queue(gpu.queue_family, 0) };
        Ok(Device { gpu, device, queue })
    }
}
