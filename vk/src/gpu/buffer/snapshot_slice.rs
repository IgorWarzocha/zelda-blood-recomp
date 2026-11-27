//! Separate buffer handles bound to shared, nonoverlapping physical ranges.
use super::*;
use snapshot_arena::Kind;

impl Buffer {
    pub(in crate::gpu) fn snapshot_in(
        arena: &mut snapshot_arena::Arena,
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self, Error> {
        if size > snapshot_arena::MAX_SLICE {
            return Self::snapshot(device, props, size, usage);
        }
        Self::mapped_slice_in(arena, device, props, size, usage, Kind::Snapshot)
    }

    pub(in crate::gpu) fn upload_staging_in(
        arena: &mut snapshot_arena::Arena,
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: u64,
    ) -> Result<Self, Error> {
        Self::mapped_slice_in(
            arena,
            device,
            props,
            size,
            vk::BufferUsageFlags::TRANSFER_SRC,
            Kind::Upload,
        )
    }

    pub(in crate::gpu) fn cached_copy_source_in(
        arena: &mut snapshot_arena::Arena,
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: u64,
    ) -> Result<Self, Error> {
        Self::mapped_slice_in(
            arena,
            device,
            props,
            size,
            vk::BufferUsageFlags::TRANSFER_SRC,
            Kind::CachedCopySource,
        )
    }

    pub(in crate::gpu) fn descriptor_heap_in(
        arena: &mut snapshot_arena::Arena,
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self, Error> {
        if size > snapshot_arena::MAX_SLICE {
            return Self::snapshot(device, props, size, usage);
        }
        Self::mapped_slice_in(arena, device, props, size, usage, Kind::DescriptorHeap)
    }

    pub(in crate::gpu) fn readback_in(
        arena: &mut snapshot_arena::Arena,
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: u64,
    ) -> Result<Self, Error> {
        if size > snapshot_arena::MAX_SLICE {
            return Self::readback(device, props, size);
        }
        Self::mapped_slice_in(
            arena,
            device,
            props,
            size,
            vk::BufferUsageFlags::TRANSFER_DST,
            Kind::Readback,
        )
    }

    fn mapped_slice_in(
        arena: &mut snapshot_arena::Arena,
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        size: u64,
        usage: vk::BufferUsageFlags,
        kind: Kind,
    ) -> Result<Self, Error> {
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buffer = unsafe { device.create_buffer(&info, None) }.map_err(buffer_err)?;
        let mut dedicated = vk::MemoryDedicatedRequirements::default();
        let mut requirements = vk::MemoryRequirements2::default().push_next(&mut dedicated);
        unsafe {
            device.get_buffer_memory_requirements2(
                &vk::BufferMemoryRequirementsInfo2::default().buffer(buffer),
                &mut requirements,
            );
        }
        let requirements = requirements.memory_requirements;
        if dedicated.requires_dedicated_allocation != 0 {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!("vk mapped arena: driver requires dedicated allocation; preserving dedicated buffer binding"));
        }
        let dedicated_buffer = (dedicated.requires_dedicated_allocation != 0).then_some(buffer);
        let allocation = arena.allocate(
            device,
            props,
            requirements,
            usage.contains(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS),
            dedicated_buffer,
            kind,
        );
        let lease = match allocation {
            Ok(lease) => lease,
            Err(error) => {
                unsafe { device.destroy_buffer(buffer, None) };
                return Err(error);
            }
        };
        if let Err(error) =
            unsafe { device.bind_buffer_memory(buffer, lease.memory(), lease.offset) }
        {
            unsafe { device.destroy_buffer(buffer, None) };
            eprintln!("vk mapped arena bind: {error:?}");
            return Err(Error::Memory);
        }
        Ok(Self {
            identity: crate::gpu::resource_identity::Identity::new(),
            recorded_use: None,
            buffer,
            device_address: std::sync::OnceLock::new(),
            memory: lease.memory(),
            size,
            capacity: size,
            allocation_size: requirements.size,
            host_access: true,
            host_mapping: Some(lease.pointer()),
            snapshot: matches!(kind, Kind::Snapshot | Kind::DescriptorHeap),
            cached_copy_source: kind == Kind::CachedCopySource,
            shared_snapshot: std::mem::ManuallyDrop::new(Some(lease)),
            imported: None,
            sparse: None,
            accounting: accounting::Allocation::new(kind.role(), 0),
        }
        .track_address(device, usage))
    }
}
