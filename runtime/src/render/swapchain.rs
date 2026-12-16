//! The window's swapchain: the images frames are drawn into and shown from.
//! Made again whenever the window's size changes; a minimised window, whose
//! surface has no size, has none.

use std::io;

use ash::vk;

use super::vk_error;

pub struct Swapchain {
    pub handle: vk::SwapchainKHR,
    pub format: vk::Format,
    pub extent: vk::Extent2D,
    pub present_mode: vk::PresentModeKHR,
    /// What its images can be used for: copies to them need TRANSFER_DST,
    /// which not every surface offers.
    pub usage: vk::ImageUsageFlags,
    pub images: Vec<vk::Image>,
    pub views: Vec<vk::ImageView>,
    /// One per image, signalled when its frame is drawn, for its present to
    /// wait on. Per image rather than per frame in flight: the presentation
    /// engine may hold the semaphore until that image is acquired again.
    pub rendered: Vec<vk::Semaphore>,
}

/// What a swapchain is made from.
pub struct Target<'a> {
    pub device: &'a ash::Device,
    pub physical: vk::PhysicalDevice,
    pub surface_fn: &'a ash::khr::surface::Instance,
    pub swapchain_fn: &'a ash::khr::swapchain::Device,
    pub surface: vk::SurfaceKHR,
    /// The window's size in pixels, for surfaces whose size the swapchain
    /// sets (Wayland).
    pub window_size: (u32, u32),
    pub vsync: bool,
}

impl Swapchain {
    /// Makes a swapchain for the surface as it is now, retiring `old` (which
    /// the caller then destroys). None if the surface has no size.
    pub fn new(target: &Target, old: vk::SwapchainKHR) -> io::Result<Option<Swapchain>> {
        let Target {
            device,
            physical,
            surface_fn,
            swapchain_fn,
            surface,
            ..
        } = *target;
        // SAFETY: plain queries on the surface the GPU was chosen for.
        let (capabilities, formats, modes) = unsafe {
            (
                surface_fn.get_physical_device_surface_capabilities(physical, surface),
                surface_fn.get_physical_device_surface_formats(physical, surface),
                surface_fn.get_physical_device_surface_present_modes(physical, surface),
            )
        };
        let capabilities = capabilities.map_err(vk_error("asking for the surface's size"))?;
        let formats = formats.map_err(vk_error("asking for the surface's formats"))?;
        let modes = modes.map_err(vk_error("asking for the surface's present modes"))?;

        // u32::MAX: the surface takes the swapchain's size.
        let extent = if capabilities.current_extent.width != u32::MAX {
            capabilities.current_extent
        } else {
            let (min, max) = (capabilities.min_image_extent, capabilities.max_image_extent);
            vk::Extent2D {
                width: target.window_size.0.clamp(min.width, max.width),
                height: target.window_size.1.clamp(min.height, max.height),
            }
        };
        if extent.width == 0 || extent.height == 0 {
            return Ok(None);
        }

        let format = choose_format(&formats).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "the window's surface has no formats",
            )
        })?;
        let present_mode = choose_present_mode(&modes, target.vsync);
        // One more than the least, so the CPU need not wait for the display
        // to release an image before drawing the next frame.
        let mut image_count = capabilities.min_image_count + 1;
        if capabilities.max_image_count != 0 {
            image_count = image_count.min(capabilities.max_image_count);
        }
        // Drawn to, or copied to: the renderer's target is scaled into it.
        let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
            | (capabilities.supported_usage_flags & vk::ImageUsageFlags::TRANSFER_DST);
        let supported_alpha = capabilities.supported_composite_alpha;
        let composite_alpha = if supported_alpha.contains(vk::CompositeAlphaFlagsKHR::OPAQUE) {
            vk::CompositeAlphaFlagsKHR::OPAQUE
        } else {
            // Its lowest bit: some compositors offer only inherit.
            vk::CompositeAlphaFlagsKHR::from_raw(
                supported_alpha.as_raw() & supported_alpha.as_raw().wrapping_neg(),
            )
        };

        let info = vk::SwapchainCreateInfoKHR::default()
            .surface(surface)
            .min_image_count(image_count)
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(usage)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(capabilities.current_transform)
            .composite_alpha(composite_alpha)
            .present_mode(present_mode)
            .clipped(true)
            .old_swapchain(old);
        // SAFETY: `info` is filled from the surface's own capabilities.
        let handle = unsafe { swapchain_fn.create_swapchain(&info, None) }
            .map_err(vk_error("creating the swapchain"))?;
        let mut swapchain = Swapchain {
            handle,
            format: format.format,
            extent,
            present_mode,
            usage,
            images: Vec::new(),
            views: Vec::new(),
            rendered: Vec::new(),
        };
        // On an error past here, what was made is destroyed with it.
        if let Err(err) = swapchain.make_views(device, swapchain_fn) {
            // SAFETY: nothing has used the swapchain yet.
            unsafe { swapchain.destroy(device, swapchain_fn) };
            return Err(err);
        }
        Ok(Some(swapchain))
    }

    fn make_views(
        &mut self,
        device: &ash::Device,
        swapchain_fn: &ash::khr::swapchain::Device,
    ) -> io::Result<()> {
        // SAFETY: the swapchain was just made.
        self.images = unsafe { swapchain_fn.get_swapchain_images(self.handle) }
            .map_err(vk_error("getting the swapchain's images"))?;
        for &image in &self.images {
            let info = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(self.format)
                .subresource_range(COLOR_RANGE);
            // SAFETY: a view of a swapchain image, in its own format.
            let view = unsafe { device.create_image_view(&info, None) }
                .map_err(vk_error("creating a swapchain image view"))?;
            self.views.push(view);
            // SAFETY: a plain creation.
            let semaphore =
                unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }
                    .map_err(vk_error("creating a semaphore"))?;
            self.rendered.push(semaphore);
        }
        Ok(())
    }

    /// # Safety
    /// The GPU must be done with the swapchain (the device idle).
    pub unsafe fn destroy(&self, device: &ash::Device, swapchain_fn: &ash::khr::swapchain::Device) {
        // SAFETY: as the caller promises.
        unsafe {
            for &semaphore in &self.rendered {
                device.destroy_semaphore(semaphore, None);
            }
            for &view in &self.views {
                device.destroy_image_view(view, None);
            }
            swapchain_fn.destroy_swapchain(self.handle, None);
        }
    }
}

/// The whole of a colour image with one level and layer.
pub const COLOR_RANGE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

/// 8-bit BGRA or RGBA, UNORM rather than SRGB: the game writes colours
/// already gamma-encoded, as the console's display shows them, so they are
/// shown as they are, not encoded again. Else whatever the surface offers
/// first.
fn choose_format(formats: &[vk::SurfaceFormatKHR]) -> Option<vk::SurfaceFormatKHR> {
    formats
        .iter()
        .find(|f| {
            matches!(
                f.format,
                vk::Format::B8G8R8A8_UNORM | vk::Format::R8G8B8A8_UNORM
            ) && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
        })
        .or(formats.first())
        .copied()
}

/// FIFO (every surface has it) to wait for the display's refresh; without
/// vsync, mailbox (no tearing, no waiting) or else immediate.
fn choose_present_mode(modes: &[vk::PresentModeKHR], vsync: bool) -> vk::PresentModeKHR {
    if vsync {
        return vk::PresentModeKHR::FIFO;
    }
    [vk::PresentModeKHR::MAILBOX, vk::PresentModeKHR::IMMEDIATE]
        .into_iter()
        .find(|mode| modes.contains(mode))
        .unwrap_or(vk::PresentModeKHR::FIFO)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn present_modes() {
        use vk::PresentModeKHR as M;
        assert_eq!(choose_present_mode(&[M::MAILBOX, M::FIFO], true), M::FIFO);
        assert_eq!(
            choose_present_mode(&[M::IMMEDIATE, M::MAILBOX, M::FIFO], false),
            M::MAILBOX
        );
        assert_eq!(
            choose_present_mode(&[M::IMMEDIATE, M::FIFO], false),
            M::IMMEDIATE
        );
        assert_eq!(choose_present_mode(&[M::FIFO], false), M::FIFO);
    }

    #[test]
    fn formats() {
        let format = |format, color_space| vk::SurfaceFormatKHR {
            format,
            color_space,
        };
        let srgb = vk::ColorSpaceKHR::SRGB_NONLINEAR;
        let chosen = choose_format(&[
            format(vk::Format::B8G8R8A8_SRGB, srgb),
            format(vk::Format::B8G8R8A8_UNORM, srgb),
        ]);
        assert_eq!(chosen.unwrap().format, vk::Format::B8G8R8A8_UNORM);
        let only = format(vk::Format::A2B10G10R10_UNORM_PACK32, srgb);
        assert_eq!(choose_format(&[only]).unwrap().format, only.format);
        assert!(choose_format(&[]).is_none());
    }
}
