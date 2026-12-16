//! The Vulkan instance, on the Vulkan library SDL loaded for the window, with
//! the extensions SDL needs to make the window's surface; and, for
//! developers, the Khronos validation layer with a messenger that prints what
//! it finds to stderr.

use std::ffi::{CStr, CString, c_void};
use std::io;

use ash::vk;
use sdl3::video::Window;

use super::{API_VERSION, vk_error};

const VALIDATION_LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

pub struct Instance {
    pub entry: ash::Entry,
    pub instance: ash::Instance,
    messenger: Option<(ash::ext::debug_utils::Instance, vk::DebugUtilsMessengerEXT)>,
}

impl Instance {
    /// Creates the instance for `window`, which must have been made with
    /// SDL's Vulkan flag (so SDL has loaded the library). With `validation`,
    /// the validation layer is required and its messages are printed.
    pub fn new(window: &Window, validation: bool) -> io::Result<Instance> {
        // SDL loads the platform's Vulkan loader (libvulkan.so.1,
        // vulkan-1.dll) when it makes a Vulkan window; ash is handed that
        // library's entry point rather than loading a second copy, so the
        // surface SDL makes and the instance ash makes share one loader.
        let get_instance_proc_addr = window
            .subsystem()
            .vulkan_get_proc_address_function()
            .ok_or_else(|| {
                io::Error::other(format!(
                    "SDL has no Vulkan library loaded: {}",
                    sdl3::get_error()
                ))
            })?;
        // SAFETY: the loader's vkGetInstanceProcAddr, which SDL keeps loaded
        // while its video subsystem lives: longer than the renderer, which
        // the window outlives.
        let entry = unsafe {
            ash::Entry::from_static_fn(ash::StaticFn {
                get_instance_proc_addr,
            })
        };

        // SAFETY: a plain query.
        let version = unsafe { entry.try_enumerate_instance_version() }
            .map_err(vk_error("asking Vulkan for its version"))?
            .unwrap_or(vk::API_VERSION_1_0);
        // A 1.0 loader refuses an instance for any later version; 1.1 and
        // later take any, and the GPU's own version is checked later.
        if version < vk::API_VERSION_1_1 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "the Vulkan loader is version {}, and the renderer needs Vulkan {}: update the \
                     GPU driver",
                    version_string(version),
                    version_string(API_VERSION)
                ),
            ));
        }

        let mut extensions: Vec<CString> = window
            .vulkan_instance_extensions()
            .map_err(|err| {
                io::Error::other(format!("asking SDL for its Vulkan extensions: {err}"))
            })?
            .into_iter()
            .map(|name| CString::new(name).expect("SDL's extension names are C strings"))
            .collect();
        let mut layers = Vec::new();
        if validation {
            // SAFETY: a plain query.
            let available = unsafe { entry.enumerate_instance_layer_properties() }
                .map_err(vk_error("listing the Vulkan layers"))?;
            if !available
                .iter()
                .any(|layer| layer.layer_name_as_c_str() == Ok(VALIDATION_LAYER))
            {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "--vulkan-validation: the Khronos validation layer \
                     (VK_LAYER_KHRONOS_validation) is not installed; it comes with the Vulkan \
                     SDK, or a distribution's vulkan-validation-layers package",
                ));
            }
            layers.push(VALIDATION_LAYER.as_ptr());
            extensions.push(ash::ext::debug_utils::NAME.to_owned());
        }
        let extension_names: Vec<_> = extensions.iter().map(|name| name.as_ptr()).collect();

        let application = vk::ApplicationInfo::default()
            .application_name(c"saints-recomp")
            .engine_name(c"saints-recomp")
            .api_version(API_VERSION);
        // Chained into the instance's creation too, so the layer's messages
        // about creating and destroying the instance itself are printed.
        let mut messages = messenger_info();
        let mut info = vk::InstanceCreateInfo::default()
            .application_info(&application)
            .enabled_layer_names(&layers)
            .enabled_extension_names(&extension_names);
        if validation {
            info = info.push_next(&mut messages);
        }
        // SAFETY: everything `info` points to lives until the call returns.
        let instance = unsafe { entry.create_instance(&info, None) }.map_err(|err| {
            io::Error::other(format!(
                "creating the Vulkan instance (with {}): {err}",
                extensions
                    .iter()
                    .map(|name| name.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;

        let messenger = if validation {
            let debug_utils = ash::ext::debug_utils::Instance::new(&entry, &instance);
            // SAFETY: the instance was created with VK_EXT_debug_utils.
            let messenger =
                unsafe { debug_utils.create_debug_utils_messenger(&messenger_info(), None) }
                    .map_err(vk_error("creating the Vulkan debug messenger"))?;
            Some((debug_utils, messenger))
        } else {
            None
        };
        Ok(Instance {
            entry,
            instance,
            messenger,
        })
    }

    /// Destroys the instance, after everything made from it.
    ///
    /// # Safety
    /// Nothing made from the instance may be left, and it may not be used
    /// again.
    pub unsafe fn destroy(&mut self) {
        // SAFETY: as the caller promises.
        unsafe {
            if let Some((debug_utils, messenger)) = self.messenger.take() {
                debug_utils.destroy_debug_utils_messenger(messenger, None);
            }
            self.instance.destroy_instance(None);
        }
    }
}

/// Which validation messages are printed: warnings and errors, of every
/// kind. Information and verbose messages are mostly the loader's chatter.
fn messenger_info() -> vk::DebugUtilsMessengerCreateInfoEXT<'static> {
    vk::DebugUtilsMessengerCreateInfoEXT::default()
        .message_severity(
            vk::DebugUtilsMessageSeverityFlagsEXT::WARNING
                | vk::DebugUtilsMessageSeverityFlagsEXT::ERROR,
        )
        .message_type(
            vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
        )
        .pfn_user_callback(Some(print_message))
}

/// Prints a validation message to stderr, as `error: vulkan validation: ...`.
/// Never asks for the call that caused it to fail.
unsafe extern "system" fn print_message(
    severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    kinds: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    _user_data: *mut c_void,
) -> vk::Bool32 {
    let severity = if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR) {
        "error"
    } else if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::WARNING) {
        "warning"
    } else {
        "info"
    };
    let kind = if kinds.contains(vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION) {
        "validation"
    } else if kinds.contains(vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE) {
        "performance"
    } else {
        "general"
    };
    // SAFETY: Vulkan passes callback data that is valid during the call, or
    // null.
    let message = unsafe { data.as_ref().and_then(|data| data.message_as_c_str()) };
    eprintln!(
        "{severity}: vulkan {kind}: {}",
        message.map_or("(no message)".into(), CStr::to_string_lossy)
    );
    vk::FALSE
}

/// `major.minor.patch` of a Vulkan version number.
pub fn version_string(version: u32) -> String {
    format!(
        "{}.{}.{}",
        vk::api_version_major(version),
        vk::api_version_minor(version),
        vk::api_version_patch(version)
    )
}
