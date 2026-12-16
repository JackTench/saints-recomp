//! The host renderer, on Vulkan through `ash`: what the runtime's
//! replacement for the game's Direct3D (see [`crate::d3d`]) will draw with.
//!
//! It lives on the window's thread. The game's threads never wait for it:
//! `VdSwap` leaves each frame in [`frames`], and the window thread presents
//! the latest one when it can. For now a frame is the window cleared to a
//! colour that moves with the game's frame count, which shows frames are
//! arriving; the game's own drawing comes next.
//!
//! Vulkan 1.3 is required, for dynamic rendering and synchronization2. The
//! Vulkan library is loaded at run time, by SDL; running headless loads none.

pub mod frames;

mod device;
mod instance;
mod layout;
mod shaders;
mod swapchain;

use std::io;
use std::time::{Duration, Instant};

use ash::vk;
use sdl3::video::Window;

use crate::config;
use crate::d3d;
use crate::d3d::capture::Capture;
use device::Device;
use frames::Frame;
use instance::Instance;
use layout::Layouts;
use shaders::ShaderModules;
use swapchain::{COLOR_RANGE, Swapchain, Target};

/// The Vulkan version the renderer is written for.
const API_VERSION: u32 = vk::API_VERSION_1_3;

/// Frames the CPU may record while the GPU still works on earlier ones.
const FRAMES_IN_FLIGHT: usize = 2;

/// How long to wait for a swapchain image before dropping the frame, so a
/// window the compositor stops showing (on another workspace, say) cannot
/// hold up the window's event loop for good.
const ACQUIRE_TIMEOUT: Duration = Duration::from_millis(100);

/// The clear colour's hue goes round once in this many frames: five seconds
/// at the 60 frames a second the vblank paces the game to.
const HUE_PERIOD: u64 = 300;

/// A failed Vulkan call as an `io::Error` saying what it was doing.
fn vk_error(what: &'static str) -> impl Fn(vk::Result) -> io::Error {
    move |err| io::Error::other(format!("{what}: {err} ({err:?})"))
}

/// What one frame in flight records and waits with.
struct FrameSync {
    commands: vk::CommandBuffer,
    /// Signalled when its swapchain image is acquired.
    acquired: vk::Semaphore,
    /// Signalled when the GPU has finished it, so its command buffer and
    /// semaphore can be used again.
    done: vk::Fence,
}

pub struct Renderer {
    instance: Instance,
    surface_fn: ash::khr::surface::Instance,
    surface: vk::SurfaceKHR,
    device: Device,
    swapchain_fn: ash::khr::swapchain::Device,
    /// None while the window has no size (minimised, on Windows); each frame
    /// then tries to make one.
    swapchain: Option<Swapchain>,
    /// The window changed size, or the swapchain stopped matching it: make
    /// it again before the next frame.
    swapchain_stale: bool,
    command_pool: vk::CommandPool,
    frames: Vec<FrameSync>,
    /// Which of `frames` is next.
    frame: usize,
    layouts: Layouts,
    shader_modules: ShaderModules,
    vsync: bool,
    /// Whether the first frame with captured commands has been reported.
    capture_reported: bool,
}

impl Renderer {
    /// Sets up Vulkan on `window`, which must have been made with SDL's
    /// Vulkan flag, and makes a module of every shader in the library.
    /// `validation` turns on the validation layer.
    ///
    /// On an error part way, what was made is left for the process's exit,
    /// which follows.
    pub fn new(window: &Window, validation: bool) -> io::Result<Renderer> {
        let config = config::get();
        let instance = Instance::new(window, validation)?;
        // SAFETY: the instance was made with SDL's surface extensions, and the
        // window outlives the surface (the renderer is dropped first).
        let surface = unsafe { window.vulkan_create_surface(instance.instance.handle()) }
            .map_err(|err| io::Error::other(format!("creating the window's surface: {err}")))?;
        let surface_fn = ash::khr::surface::Instance::new(&instance.entry, &instance.instance);
        let gpu = device::choose(&instance.instance, &surface_fn, surface, &config.gpu)?;
        println!(
            "Vulkan:         {} ({}){}",
            gpu.name,
            gpu.describe(),
            if validation { ", validation on" } else { "" }
        );
        let device = Device::new(&instance.instance, gpu)?;
        let swapchain_fn = ash::khr::swapchain::Device::new(&instance.instance, &device.device);

        let pool_info = vk::CommandPoolCreateInfo::default()
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
            .queue_family_index(device.gpu.queue_family);
        // SAFETY: plain creations on the device.
        let command_pool = unsafe { device.device.create_command_pool(&pool_info, None) }
            .map_err(vk_error("creating a command pool"))?;
        let allocate = vk::CommandBufferAllocateInfo::default()
            .command_pool(command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(FRAMES_IN_FLIGHT as u32);
        // SAFETY: as above.
        let command_buffers = unsafe { device.device.allocate_command_buffers(&allocate) }
            .map_err(vk_error("allocating command buffers"))?;
        let mut frames = Vec::with_capacity(FRAMES_IN_FLIGHT);
        for commands in command_buffers {
            // Signalled to start with: nothing to wait for before the first.
            let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
            // SAFETY: as above.
            let (acquired, done) = unsafe {
                (
                    device
                        .device
                        .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
                        .map_err(vk_error("creating a semaphore"))?,
                    device
                        .device
                        .create_fence(&fence_info, None)
                        .map_err(vk_error("creating a fence"))?,
                )
            };
            frames.push(FrameSync {
                commands,
                acquired,
                done,
            });
        }

        let layouts = Layouts::new(&device.device)?;
        let library = d3d::shaders::library();
        for problem in layout::check_shaders(library) {
            eprintln!("warning: vulkan: binding outside the pipeline layout: {problem}");
        }
        let started = Instant::now();
        let shader_modules = ShaderModules::new(&device.device, library);
        println!(
            "Shader modules: {} of {} made in {:.1} ms{}",
            shader_modules.len(),
            library.len(),
            started.elapsed().as_secs_f64() * 1000.0,
            match shader_modules.rejected {
                0 => String::new(),
                rejected => format!(", {rejected} rejected by the driver"),
            }
        );

        let mut renderer = Renderer {
            instance,
            surface_fn,
            surface,
            device,
            swapchain_fn,
            swapchain: None,
            swapchain_stale: true,
            command_pool,
            frames,
            frame: 0,
            layouts,
            shader_modules,
            vsync: config.vsync,
            capture_reported: false,
        };
        renderer.make_swapchain(window)?;
        match &renderer.swapchain {
            Some(swapchain) => println!(
                "Swapchain:      {}x{} {:?}, {:?}, {} images",
                swapchain.extent.width,
                swapchain.extent.height,
                swapchain.format,
                swapchain.present_mode,
                swapchain.images.len()
            ),
            None => println!("Swapchain:      none yet (the window has no size)"),
        }
        Ok(renderer)
    }

    /// The window changed size (or was restored): the swapchain is made
    /// again before the next frame.
    pub fn resized(&mut self) {
        self.swapchain_stale = true;
    }

    /// Makes the swapchain again for the window as it is, once the GPU is
    /// done with the old one.
    fn make_swapchain(&mut self, window: &Window) -> io::Result<()> {
        // Resizing is rare enough that waiting for the GPU is simpler than
        // keeping the old swapchain alive until its frames finish.
        // SAFETY: a plain wait.
        unsafe { self.device.device.device_wait_idle() }
            .map_err(vk_error("waiting for the GPU"))?;
        let old = self.swapchain.take();
        let target = Target {
            device: &self.device.device,
            physical: self.device.gpu.physical,
            surface_fn: &self.surface_fn,
            swapchain_fn: &self.swapchain_fn,
            surface: self.surface,
            window_size: window.size_in_pixels(),
            vsync: self.vsync,
        };
        let new = Swapchain::new(
            &target,
            old.as_ref()
                .map_or(vk::SwapchainKHR::null(), |old| old.handle),
        );
        if let Some(old) = old {
            // SAFETY: the device is idle, and the new swapchain (if any) has
            // retired the old one.
            unsafe { old.destroy(&self.device.device, &self.swapchain_fn) };
        }
        self.swapchain = new?;
        self.swapchain_stale = false;
        Ok(())
    }

    /// Shows `frame` in `window`. Does nothing while the window has no size,
    /// and drops the frame if no swapchain image comes in time.
    pub fn present(&mut self, frame: &Frame, window: &Window) -> io::Result<()> {
        if !self.capture_reported
            && let Some(capture) = &frame.capture
            && !capture.commands.is_empty()
        {
            self.capture_reported = true;
            report_capture(frame.number, capture);
        }
        // With none, the window had no size when last asked; try again
        // rather than wait for an event saying it has one, which not every
        // platform sends in the same order (Windows' minimise and restore).
        // While it still has none, that is a surface query a frame.
        if self.swapchain_stale || self.swapchain.is_none() {
            self.make_swapchain(window)?;
        }
        let Some(swapchain) = &self.swapchain else {
            return Ok(());
        };
        let device = &self.device.device;
        let sync = &self.frames[self.frame];

        // SAFETY: the fence is this frame in flight's own.
        unsafe { device.wait_for_fences(&[sync.done], true, u64::MAX) }
            .map_err(vk_error("waiting for an earlier frame"))?;
        // SAFETY: the semaphore is unsignalled: the frame that last used it
        // has finished waiting on it (its fence is signalled), and a failed
        // acquire signals nothing.
        let acquired = unsafe {
            self.swapchain_fn.acquire_next_image(
                swapchain.handle,
                ACQUIRE_TIMEOUT.as_nanos() as u64,
                sync.acquired,
                vk::Fence::null(),
            )
        };
        let (image, suboptimal) = match acquired {
            Ok(acquired) => acquired,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                self.swapchain_stale = true;
                return Ok(());
            }
            Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => return Ok(()),
            Err(err) => return Err(vk_error("acquiring a swapchain image")(err)),
        };
        let index = image as usize;

        // SAFETY: the GPU is done with this frame's command buffer (its
        // fence is signalled), and the image was just acquired.
        unsafe {
            device
                .reset_fences(&[sync.done])
                .map_err(vk_error("resetting a fence"))?;
            record_clear(
                device,
                sync.commands,
                swapchain.images[index],
                swapchain.views[index],
                swapchain.extent,
                frame_colour(frame.number),
            )?;
        }

        let waits = [vk::SemaphoreSubmitInfo::default()
            .semaphore(sync.acquired)
            .stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)];
        let commands = [vk::CommandBufferSubmitInfo::default().command_buffer(sync.commands)];
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(swapchain.rendered[index])
            .stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)];
        let submit = vk::SubmitInfo2::default()
            .wait_semaphore_infos(&waits)
            .command_buffer_infos(&commands)
            .signal_semaphore_infos(&signals);
        // SAFETY: the command buffer was recorded above, and everything the
        // submit names lives until the GPU signals the fence.
        unsafe { device.queue_submit2(self.device.queue, &[submit], sync.done) }
            .map_err(vk_error("submitting a frame"))?;

        let rendered = [swapchain.rendered[index]];
        let swapchains = [swapchain.handle];
        let images = [image];
        let present = vk::PresentInfoKHR::default()
            .wait_semaphores(&rendered)
            .swapchains(&swapchains)
            .image_indices(&images);
        // SAFETY: the image was acquired and its frame submitted.
        let presented = unsafe { self.swapchain_fn.queue_present(self.device.queue, &present) };
        self.frame = (self.frame + 1) % FRAMES_IN_FLIGHT;
        match presented {
            Ok(false) if !suboptimal => {}
            Ok(_) | Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => self.swapchain_stale = true,
            Err(err) => return Err(vk_error("presenting a frame")(err)),
        }
        Ok(())
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        let device = &self.device.device;
        // SAFETY: once the device is idle nothing is in use, and everything
        // is destroyed before what it was made from.
        unsafe {
            if let Err(err) = device.device_wait_idle() {
                eprintln!("warning: vulkan: waiting for the GPU to finish: {err}");
            }
            self.shader_modules.destroy(device);
            self.layouts.destroy(device);
            for sync in &self.frames {
                device.destroy_semaphore(sync.acquired, None);
                device.destroy_fence(sync.done, None);
            }
            device.destroy_command_pool(self.command_pool, None);
            if let Some(swapchain) = self.swapchain.take() {
                swapchain.destroy(device, &self.swapchain_fn);
            }
            device.destroy_device(None);
            self.surface_fn.destroy_surface(self.surface, None);
            self.instance.destroy();
        }
    }
}

/// Says what the first frame with commands holds, at startup, which shows
/// the capture is reaching the renderer.
fn report_capture(number: u64, capture: &Capture) {
    let draws: Vec<_> = capture.draws().collect();
    let with_vertices = draws.iter().filter(|draw| draw.vertices.is_some()).count();
    println!(
        "Draw capture:   frame {number}: {} commands, {} draws ({with_vertices} with their \
         vertices)",
        capture.commands.len(),
        draws.len()
    );
}

/// Records a frame that clears `image` (through `view`) to `colour` and
/// leaves it ready to present.
///
/// # Safety
/// `commands` must not be in use by the GPU, and `image` must be an
/// acquired swapchain image whose earlier contents may be discarded.
unsafe fn record_clear(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    image: vk::Image,
    view: vk::ImageView,
    extent: vk::Extent2D,
    colour: [f32; 4],
) -> io::Result<()> {
    // Waits on the acquire semaphore's stage, so the layout change comes
    // after the presentation engine has let the image go.
    let to_attachment = vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
        .src_access_mask(vk::AccessFlags2::NONE)
        .dst_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
        .dst_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
        .old_layout(vk::ImageLayout::UNDEFINED)
        .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .image(image)
        .subresource_range(COLOR_RANGE);
    let to_present = vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
        .src_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::NONE)
        .dst_access_mask(vk::AccessFlags2::NONE)
        .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .new_layout(vk::ImageLayout::PRESENT_SRC_KHR)
        .image(image)
        .subresource_range(COLOR_RANGE);
    let attachment = vk::RenderingAttachmentInfo::default()
        .image_view(view)
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue {
            color: vk::ClearColorValue { float32: colour },
        });
    let rendering = vk::RenderingInfo::default()
        .render_area(vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent,
        })
        .layer_count(1)
        .color_attachments(std::slice::from_ref(&attachment));
    let begin =
        vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
    // SAFETY: as the caller promises.
    unsafe {
        device
            .reset_command_buffer(commands, vk::CommandBufferResetFlags::empty())
            .map_err(vk_error("resetting a command buffer"))?;
        device
            .begin_command_buffer(commands, &begin)
            .map_err(vk_error("recording a frame"))?;
        device.cmd_pipeline_barrier2(
            commands,
            &vk::DependencyInfo::default().image_memory_barriers(&[to_attachment]),
        );
        device.cmd_begin_rendering(commands, &rendering);
        device.cmd_end_rendering(commands);
        device.cmd_pipeline_barrier2(
            commands,
            &vk::DependencyInfo::default().image_memory_barriers(&[to_present]),
        );
        device
            .end_command_buffer(commands)
            .map_err(vk_error("recording a frame"))?;
    }
    Ok(())
}

/// The colour frame `number` is cleared to: a hue that goes round every
/// [`HUE_PERIOD`] frames, so the window visibly changes only while the game
/// presents, and stops when it stops.
fn frame_colour(number: u64) -> [f32; 4] {
    let (saturation, value) = (0.6, 0.7);
    let hue = (number % HUE_PERIOD) as f32 / HUE_PERIOD as f32 * 6.0;
    let chroma = value * saturation;
    let x = chroma * (1.0 - (hue % 2.0 - 1.0).abs());
    let (r, g, b) = match hue as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = value - chroma;
    [r + m, g + m, b + m, 1.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_colours_go_round_smoothly() {
        let close = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01);
        // Red to start with, and again after a period.
        assert!(close(frame_colour(0), [0.7, 0.28, 0.28, 1.0]));
        assert!(close(frame_colour(HUE_PERIOD), frame_colour(0)));
        // No jumps between neighbouring frames, at sector edges included.
        for number in (0..HUE_PERIOD).step_by(97) {
            assert!(close(frame_colour(number), frame_colour(number + 1)));
        }
        assert!(close(frame_colour(HUE_PERIOD - 1), frame_colour(0)));
    }
}
