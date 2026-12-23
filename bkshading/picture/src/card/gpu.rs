//! The program's Vulkan device: one queue that copies and one that encodes.

use anyhow::{anyhow, bail, Context, Result};
use card_encode::vulkan::Requirements;
use card_share::vulkan::ash::{self, vk};
use card_share::vulkan::{CardDevice, REQUIRED_EXTENSIONS};

/// The first card of the machine that encodes, one of its own before one inside the processor: the
/// switcher draws on such a card, and a share is only read on the card it is on.
///
/// It is never destroyed: the crates that use it ask that it outlives everything made with it, and
/// the program ends with it.
pub struct Gpu {
    pub(super) instance: ash::Instance,
    pub(super) physical: vk::PhysicalDevice,
    pub(super) device: ash::Device,
    /// The family of the queue that copies; its queue 0 is the program's.
    pub(super) family: u32,
    pub(super) name: String,
    _entry: ash::Entry,
}

impl Gpu {
    /// Fails with every card's reason when none can be used.
    pub fn open() -> Result<Self> {
        // SAFETY: the system's Vulkan loader, nothing else is loaded under that name.
        let entry = unsafe { ash::Entry::load() }
            .context("the graphics card cannot be used: no Vulkan (libvulkan.so.1)")?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_2);
        let info = vk::InstanceCreateInfo::default().application_info(&app);
        // SAFETY: `info` lives through the call.
        let instance = unsafe { entry.create_instance(&info, None) }
            .context("the graphics card cannot be used: no Vulkan driver")?;
        // SAFETY: a live instance.
        let mut cards = unsafe { instance.enumerate_physical_devices() }
            .context("the graphics card cannot be used: the driver lists none")?;
        // SAFETY: the cards belong to the instance.
        let kind = |card| unsafe { instance.get_physical_device_properties(card) }.device_type;
        cards.sort_by_key(|&card| kind(card) != vk::PhysicalDeviceType::DISCRETE_GPU);
        let mut reasons = Vec::new();
        for physical in cards {
            // SAFETY: the card belongs to the instance.
            let properties = unsafe { instance.get_physical_device_properties(physical) };
            let name = properties
                .device_name_as_c_str()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            // SAFETY: as above; the instance is of the system's loader.
            let needs = unsafe { Requirements::of(&instance, physical) };
            let made = needs
                .map_err(|e| anyhow!("{e}"))
                .and_then(|needs| make(&instance, physical, &needs));
            match made {
                Ok((device, family)) => {
                    return Ok(Self {
                        instance,
                        physical,
                        device,
                        family,
                        name,
                        _entry: entry,
                    });
                }
                Err(e) => reasons.push(format!("{name}: {e:#}")),
            }
        }
        bail!(
            "the graphics card cannot be used: {}",
            if reasons.is_empty() {
                "the machine has none".into()
            } else {
                reasons.join("; ")
            }
        )
    }

    pub(super) fn card(&self) -> Result<CardDevice> {
        // SAFETY: made in `make` with what it asks for, and never destroyed.
        unsafe { CardDevice::new(&self.instance, self.physical, &self.device) }
            .map_err(|e| anyhow!("the graphics card cannot share pictures: {e}"))
    }
}

fn make(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    needs: &Requirements,
) -> Result<(ash::Device, u32)> {
    if needs.copy_family == needs.encode_family {
        bail!("its encoder has no queue of its own");
    }
    let queue = |family| {
        vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family)
            .queue_priorities(&[1.0])
    };
    let queues = [queue(needs.copy_family), queue(needs.encode_family)];
    let extensions: Vec<_> = needs
        .extensions
        .iter()
        .chain(&REQUIRED_EXTENSIONS)
        .map(|e| e.as_ptr())
        .collect();
    let mut timeline =
        vk::PhysicalDeviceTimelineSemaphoreFeatures::default().timeline_semaphore(true);
    let mut sync = vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true);
    let mut ycbcr =
        vk::PhysicalDeviceSamplerYcbcrConversionFeatures::default().sampler_ycbcr_conversion(true);
    let mut full =
        vk::PhysicalDeviceYcbcr2Plane444FormatsFeaturesEXT::default().ycbcr2plane444_formats(true);
    let info = vk::DeviceCreateInfo::default()
        .queue_create_infos(&queues)
        .enabled_extension_names(&extensions)
        .push_next(&mut timeline)
        .push_next(&mut sync)
        .push_next(&mut ycbcr)
        .push_next(&mut full);
    // SAFETY: the card belongs to the instance, and `info` lives through the call.
    let device =
        unsafe { instance.create_device(physical, &info, None) }.context("vkCreateDevice")?;
    Ok((device, needs.copy_family))
}
