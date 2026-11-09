//! Integration across the kernel boundary, not a second mock address space.

use crate::{
    CoreGate, Fault, Kernel, KernelError, PreemptMode, Registers, TLR_HANDLE, TLR_THREAD_OBJECT,
};
use memory::{AddressSpace, GuestAddr, MODULE_WINDOW_BASE, PAGE_SIZE, Range};
use std::sync::{Arc, Mutex};

fn memory_fault(addr: u64, size: u64, write: bool) -> KernelError {
    KernelError::Fatal(Fault::Memory { addr, size, write })
}

fn get_info(kernel: &mut Kernel, thread: crate::ThreadId, id: u32) -> u64 {
    let mut regs = Registers::default();
    regs.x[1] = u64::from(id);
    kernel.call_svc(thread, 0x29, &mut regs).unwrap();
    assert_eq!(regs.x[0], 0);
    regs.x[1]
}

#[test]
fn shared_map_drives_threads_svc_words_and_allocations() {
    // One fixture owns the fixed windows throughout this test. Other tests use
    // unreserved maps, so parallel tests cannot contend for these addresses.
    let mut map = AddressSpace::unreserved();
    map.reserve(
        &[Range {
            base: MODULE_WINDOW_BASE,
            size: PAGE_SIZE,
        }],
        None,
        0,
    )
    .unwrap();
    let layout = map.layout().unwrap();
    let existing = map.kernel_alloc(0x8000, 0x1000).unwrap().get();
    let space = Arc::new(Mutex::new(map));
    let mut kernel = Kernel::with_memory(space.clone());
    kernel.set_core_gate(CoreGate::OneThreadPerCore);
    kernel.set_preempt_mode(PreemptMode::InheritOnly);
    let main = kernel
        .spawn_main(layout.stack.base.get(), layout.stack.size)
        .unwrap();
    let thread = kernel.thread(main).unwrap();
    let (tlr, tls, handle) = (thread.tlr, thread.tls, thread.handle.raw());
    assert!(
        tlr >= existing + 0x8000,
        "kernel must not restart the map allocator"
    );
    assert_ne!(tls, tlr);
    let mut bytes = [0; 4];
    space
        .lock()
        .unwrap()
        .read(GuestAddr::new(tlr + TLR_HANDLE), &mut bytes)
        .unwrap();
    assert_eq!(u32::from_le_bytes(bytes), handle);
    assert_eq!(
        kernel.read_u64(tlr + TLR_THREAD_OBJECT).unwrap(),
        tlr + crate::TLR_BYTES
    );
    assert_eq!(kernel.read_u64(tls).unwrap(), 0);

    // A direct guest/host write to the real TLR changes the scheduler's decision.
    space
        .lock()
        .unwrap()
        .write(GuestAddr::new(tlr + crate::TLR_DISABLE_COUNT), &[1, 0])
        .unwrap();
    assert!(kernel.preemption_disabled(main).unwrap());

    // CreateThread uses the public six-core contract, then puts its TLR in this map too.
    let child = super::create(&mut kernel, main, 0x100, 44, 5);
    let child_thread = kernel.thread(child).unwrap();
    assert_eq!(child_thread.ideal_core, 5);
    assert_eq!(child_thread.affinity.bits(), 1 << 5);
    space
        .lock()
        .unwrap()
        .read(GuestAddr::new(child_thread.tlr + TLR_HANDLE), &mut bytes)
        .unwrap();
    assert_eq!(u32::from_le_bytes(bytes), child_thread.handle.raw());

    // Address-arbiter CAS sees the value written by the map and publishes back to it.
    let word = space.lock().unwrap().kernel_alloc(8, 8).unwrap().get();
    space
        .lock()
        .unwrap()
        .write(GuestAddr::new(word), &7u32.to_le_bytes())
        .unwrap();
    let mut signal = Registers::default();
    signal.x[0] = word;
    signal.x[1] = 1;
    signal.x[2] = 7;
    kernel.call_svc(main, 0x35, &mut signal).unwrap();
    assert_eq!(signal.x[0], 0);
    space
        .lock()
        .unwrap()
        .read(GuestAddr::new(word), &mut bytes)
        .unwrap();
    assert_eq!(u32::from_le_bytes(bytes), 8);

    let mut info = Registers::default();
    info.x[1] = 20;
    kernel.call_svc(main, 0x29, &mut info).unwrap();
    let exception = info.x[1];
    assert_eq!(exception % PAGE_SIZE, 0);
    kernel.write_u64(exception, 0xfeed_face).unwrap();
    let later = space
        .lock()
        .unwrap()
        .kernel_alloc(PAGE_SIZE, PAGE_SIZE)
        .unwrap()
        .get();
    assert!(later >= exception + PAGE_SIZE);
    let mut wide = [0; 8];
    space
        .lock()
        .unwrap()
        .read(GuestAddr::new(exception), &mut wide)
        .unwrap();
    assert_eq!(u64::from_le_bytes(wide), 0xfeed_face);

    // Concurrent kernels cannot lose an update between CAS read and write.
    kernel.write_u32(word, 0).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            let space = space.clone();
            scope.spawn(move || {
                let mut kernel = Kernel::with_memory(space);
                for _ in 0..100 {
                    let mut expected = kernel.read_u32(word).unwrap();
                    loop {
                        let next = expected + 1;
                        if kernel.words.cas_u32(word, &mut expected, next).unwrap() {
                            break;
                        }
                    }
                }
            });
        }
    });
    assert_eq!(kernel.read_u32(word).unwrap(), 400);

    // Readability comes from the live map, and permission changes are not shadowed.
    // An obsolete entry snapshot must not override live heap/accounting values.
    kernel.set_layout(crate::LayoutInfo::default());
    let before = get_info(&mut kernel, main, memory::info_id::USED_MEMORY_SIZE);
    assert_eq!(
        get_info(&mut kernel, main, memory::info_id::HEAP_REGION_ADDRESS),
        layout.heap.base.get()
    );
    let system_used = space
        .lock()
        .unwrap()
        .info(memory::info_id::SYSTEM_RESOURCE_SIZE_USED)
        .unwrap()
        .unwrap();
    assert_ne!(system_used, 0);
    assert_eq!(
        get_info(
            &mut kernel,
            main,
            memory::info_id::SYSTEM_RESOURCE_SIZE_USED
        ),
        system_used
    );
    let heap = space.lock().unwrap().set_heap_size(2 << 20).unwrap();
    for id in [
        memory::info_id::USED_MEMORY_SIZE,
        memory::info_id::USED_NON_SYSTEM_MEMORY_SIZE,
    ] {
        assert_eq!(get_info(&mut kernel, main, id), before + (2 << 20));
    }
    assert!(kernel.words.readable(heap.get(), 8).unwrap());
    kernel.write_u64(heap.get(), 123).unwrap();
    space.lock().unwrap().freeze(heap).unwrap();
    assert_eq!(
        kernel.write_u64(heap.get(), 456),
        Err(memory_fault(heap.get(), 8, true))
    );
    assert_eq!(kernel.read_u64(heap.get()).unwrap(), 123);

    // Invalid guest pointers fail at the SVC boundary, never read synthetic zero.
    let mut wait = Registers::default();
    wait.x[0] = 0x1000;
    wait.x[1] = 2;
    wait.x[3] = u64::MAX;
    assert_eq!(
        kernel.call_svc(main, 0x34, &mut wait),
        Err(memory_fault(0x1000, 4, false))
    );
}

#[test]
fn mapped_memory_never_falls_back_to_the_model() {
    let space = Arc::new(Mutex::new(AddressSpace::unreserved()));
    let mut kernel = Kernel::with_memory(space);
    assert_eq!(
        kernel.words.info(memory::info_id::USED_MEMORY_SIZE),
        Err(KernelError::Fatal(Fault::MemoryInfo {
            id: memory::info_id::USED_MEMORY_SIZE,
            source: memory::Error::Unreserved,
        }))
    );
    assert_eq!(kernel.read_u32(0x1000), Err(memory_fault(0x1000, 4, false)));
    assert_eq!(
        kernel.read_u64(u64::MAX - 3),
        Err(memory_fault(u64::MAX - 3, 8, false))
    );
    assert_eq!(
        kernel.write_u32(0x1000, 1),
        Err(memory_fault(0x1000, 4, true))
    );
    assert_eq!(
        kernel.write_bytes(0x1000, b"bad"),
        Err(memory_fault(0x1000, 3, true))
    );
    assert_eq!(
        kernel.mark_readable(0x1000, 4),
        Err(memory_fault(0x1000, 4, false))
    );
    let mut expected = 0;
    assert_eq!(
        kernel.words.cas_u32(0x1000, &mut expected, 1),
        Err(memory_fault(0x1000, 4, false))
    );
    assert_eq!(
        kernel.spawn_main(0x8000_0000, 4 << 20),
        Err(KernelError::Fatal(Fault::MemoryAllocation {
            size: crate::TLR_BYTES + crate::THREAD_OBJECT_BYTES,
            align: crate::TLR_BYTES,
            source: memory::Error::Unreserved,
        }))
    );
    assert!(kernel.threads.threads.is_empty());
}

#[test]
fn poisoned_map_is_reported_not_recovered() {
    let space = Arc::new(Mutex::new(AddressSpace::unreserved()));
    let _ = std::panic::catch_unwind(|| {
        let _guard = space.lock().unwrap();
        panic!("poison the shared memory authority");
    });
    let mut kernel = Kernel::with_memory(space);
    assert_eq!(
        kernel.words.info(memory::info_id::USED_MEMORY_SIZE),
        Err(KernelError::Fatal(Fault::MemoryPoisoned))
    );
    let poison = Err(KernelError::Fatal(Fault::MemoryPoisoned));
    assert_eq!(kernel.read_u32(0x1000), poison);
    assert_eq!(
        kernel.write_u32(0x1000, 1),
        Err(KernelError::Fatal(Fault::MemoryPoisoned))
    );
    assert_eq!(
        kernel.kalloc(8, 8),
        Err(KernelError::Fatal(Fault::MemoryPoisoned))
    );
}
