//! Buffers and images with their own memory. The renderer makes few of
//! them (a buffer for each frame in flight, an image for each texture and
//! target), so each gets a dedicated allocation rather than a share of a
//! bigger one.

use std::io;

use ash::vk;

use super::vk_error;

/// The GPU's memory types, to choose from.
pub struct MemoryTypes(vk::PhysicalDeviceMemoryProperties);

impl MemoryTypes {
    pub fn new(instance: &ash::Instance, physical: vk::PhysicalDevice) -> MemoryTypes {
        // SAFETY: a plain query of a device from this instance.
        MemoryTypes(unsafe { instance.get_physical_device_memory_properties(physical) })
    }

    /// Allocates memory for `requirements` with `flags`.
    fn allocate(
        &self,
        device: &ash::Device,
        requirements: vk::MemoryRequirements,
        flags: vk::MemoryPropertyFlags,
    ) -> io::Result<vk::DeviceMemory> {
        let types = &self.0.memory_types[..self.0.memory_type_count as usize];
        let index = (0u32..)
            .zip(types)
            .find(|&(i, kind)| {
                requirements.memory_type_bits & (1 << i) != 0 && kind.property_flags.contains(flags)
            })
            .map(|(i, _)| i)
            .ok_or_else(|| io::Error::other(format!("the GPU has no {flags:?} memory for this")))?;
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(index);
        // SAFETY: a plain allocation.
        unsafe { device.allocate_memory(&info, None) }.map_err(vk_error("allocating GPU memory"))
    }
}

/// A buffer the CPU writes and the GPU reads, mapped for good.
pub struct Buffer {
    pub buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    mapped: *mut u8,
    pub size: u64,
}

impl Buffer {
    pub fn new(
        device: &ash::Device,
        types: &MemoryTypes,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> io::Result<Buffer> {
        let info = vk::BufferCreateInfo::default().size(size).usage(usage);
        // SAFETY: plain creations; on an error, what was made is destroyed.
        unsafe {
            let buffer = device
                .create_buffer(&info, None)
                .map_err(vk_error("creating a buffer"))?;
            let requirements = device.get_buffer_memory_requirements(buffer);
            let flags =
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let memory = match types.allocate(device, requirements, flags) {
                Ok(memory) => memory,
                Err(err) => {
                    device.destroy_buffer(buffer, None);
                    return Err(err);
                }
            };
            let mapped = device.bind_buffer_memory(buffer, memory, 0).and_then(|()| {
                device.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
            });
            match mapped {
                Ok(mapped) => Ok(Buffer {
                    buffer,
                    memory,
                    mapped: mapped.cast(),
                    size,
                }),
                Err(err) => {
                    device.destroy_buffer(buffer, None);
                    device.free_memory(memory, None);
                    Err(vk_error("mapping a buffer")(err))
                }
            }
        }
    }

    /// The bytes `offset..offset + len`, to write.
    ///
    /// # Safety
    /// The GPU must not be reading them.
    pub unsafe fn slice(&mut self, offset: u64, len: usize) -> &mut [u8] {
        assert!(offset + len as u64 <= self.size);
        // SAFETY: inside the mapping, which is coherent; the rest is as the
        // caller promises.
        unsafe { std::slice::from_raw_parts_mut(self.mapped.add(offset as usize), len) }
    }

    /// # Safety
    /// The GPU must be done with the buffer.
    pub unsafe fn destroy(&self, device: &ash::Device) {
        // SAFETY: as the caller promises; freeing the memory unmaps it.
        unsafe {
            device.destroy_buffer(self.buffer, None);
            device.free_memory(self.memory, None);
        }
    }
}

/// The only depth format images are made in: depth and stencil, for the
/// GPU's 24-bit depth (fixed-point or float) with 8 bits of stencil. Every
/// desktop GPU can draw into it and sample it.
pub const DEPTH_FORMAT: vk::Format = vk::Format::D32_SFLOAT_S8_UINT;

/// All of an image of `format`, with the aspects its format has.
pub fn whole_range(format: vk::Format) -> vk::ImageSubresourceRange {
    let aspect_mask = match format == DEPTH_FORMAT {
        true => vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL,
        false => vk::ImageAspectFlags::COLOR,
    };
    vk::ImageSubresourceRange {
        aspect_mask,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}

/// A 2D image in the GPU's own memory, with a view of it (of depth and
/// stencil both, for [`DEPTH_FORMAT`], as attachments need).
pub struct Image {
    pub image: vk::Image,
    memory: vk::DeviceMemory,
    pub view: vk::ImageView,
    pub extent: vk::Extent2D,
}

impl Image {
    pub fn new(
        device: &ash::Device,
        types: &MemoryTypes,
        format: vk::Format,
        extent: vk::Extent2D,
        usage: vk::ImageUsageFlags,
        components: vk::ComponentMapping,
    ) -> io::Result<Image> {
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(extent.into())
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        // SAFETY: plain creations; on an error, what was made is destroyed.
        unsafe {
            let image = device
                .create_image(&info, None)
                .map_err(vk_error("creating an image"))?;
            let requirements = device.get_image_memory_requirements(image);
            let memory =
                match types.allocate(device, requirements, vk::MemoryPropertyFlags::DEVICE_LOCAL) {
                    Ok(memory) => memory,
                    Err(err) => {
                        device.destroy_image(image, None);
                        return Err(err);
                    }
                };
            let view_info = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format)
                .components(components)
                .subresource_range(whole_range(format));
            let view = device
                .bind_image_memory(image, memory, 0)
                .and_then(|()| device.create_image_view(&view_info, None));
            match view {
                Ok(view) => Ok(Image {
                    image,
                    memory,
                    view,
                    extent,
                }),
                Err(err) => {
                    device.destroy_image(image, None);
                    device.free_memory(memory, None);
                    Err(vk_error("making an image's view")(err))
                }
            }
        }
    }

    /// # Safety
    /// The GPU must be done with the image.
    pub unsafe fn destroy(&self, device: &ash::Device) {
        // SAFETY: as the caller promises.
        unsafe {
            device.destroy_image_view(self.view, None);
            device.destroy_image(self.image, None);
            device.free_memory(self.memory, None);
        }
    }
}
