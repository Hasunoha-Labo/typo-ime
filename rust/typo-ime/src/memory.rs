//! The process's memory as the kernel's ledger counts it. iOS ends an extension whose
//! phys_footprint passes its limit; clean pages of a mapped file are resident but stay out of it.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Footprint {
    pub phys_footprint: u64,
    /// The highest phys_footprint since the process started.
    pub peak: u64,
    pub resident: u64,
    /// Anonymous memory: heap, stacks, dirty private pages.
    pub internal: u64,
    /// Pages backed by files, a mapped lexicon among them.
    pub external: u64,
    /// How far the process is from its memory limit; 0 where the kernel sets none.
    pub limit_remaining: u64,
    /// Memory the kernel tags as graphics (Metal buffers among it) or neural (the Neural
    /// Engine's), counted in phys_footprint or kept out of it.
    pub graphics: u64,
    pub graphics_nofootprint: u64,
    pub neural: u64,
    pub neural_nofootprint: u64,
}

#[cfg(target_vendor = "apple")]
mod mach {
    use std::mem::{offset_of, size_of};

    use super::Footprint;

    const TASK_VM_INFO: u32 = 22;

    // libSystem's, declared here rather than through libc, which deprecates its Mach calls.
    unsafe extern "C" {
        static mach_task_self_: u32;
        fn task_info(task: u32, flavor: u32, info: *mut i32, count: *mut u32) -> i32;
    }

    /// task_vm_info from <mach/task_info.h> up to limit_bytes_remaining (revision 4), packed to 4
    /// bytes as the header declares it.
    #[repr(C, packed(4))]
    #[derive(Default)]
    struct TaskVmInfo {
        virtual_size: u64,
        region_count: i32,
        page_size: i32,
        resident_size: u64,
        resident_size_peak: u64,
        device: u64,
        device_peak: u64,
        internal: u64,
        internal_peak: u64,
        external: u64,
        external_peak: u64,
        reusable: u64,
        reusable_peak: u64,
        purgeable_volatile_pmap: u64,
        purgeable_volatile_resident: u64,
        purgeable_volatile_virtual: u64,
        compressed: u64,
        compressed_peak: u64,
        compressed_lifetime: u64,
        phys_footprint: u64,
        min_address: u64,
        max_address: u64,
        ledger_phys_footprint_peak: i64,
        ledgers: [i64; 12],
        ledger_tag_graphics_footprint: i64,
        ledger_tag_graphics_footprint_compressed: i64,
        ledger_tag_graphics_nofootprint: i64,
        ledger_tag_graphics_nofootprint_compressed: i64,
        ledger_tag_neural_footprint: i64,
        ledger_tag_neural_footprint_compressed: i64,
        ledger_tag_neural_nofootprint: i64,
        ledger_tag_neural_nofootprint_compressed: i64,
        limit_bytes_remaining: u64,
    }

    pub fn footprint() -> Option<Footprint> {
        let mut info = TaskVmInfo::default();
        let mut count = (size_of::<TaskVmInfo>() / 4) as u32;
        // SAFETY: info is as long as count says, and the kernel writes at most count words.
        let status = unsafe {
            task_info(
                mach_task_self_,
                TASK_VM_INFO,
                &mut info as *mut _ as *mut i32,
                &mut count,
            )
        };
        let filled = 4 * count as usize;
        // An older kernel fills fewer words: without phys_footprint the numbers mean nothing.
        if status != 0 || filled < offset_of!(TaskVmInfo, min_address) {
            return None;
        }
        let ledger = |v: i64| {
            if filled >= offset_of!(TaskVmInfo, limit_bytes_remaining) {
                v.max(0) as u64
            } else {
                0
            }
        };
        Some(Footprint {
            phys_footprint: info.phys_footprint,
            peak: ledger(info.ledger_phys_footprint_peak),
            resident: info.resident_size,
            internal: info.internal,
            external: info.external,
            limit_remaining: if filled == size_of::<TaskVmInfo>() {
                info.limit_bytes_remaining
            } else {
                0
            },
            graphics: ledger(info.ledger_tag_graphics_footprint),
            graphics_nofootprint: ledger(info.ledger_tag_graphics_nofootprint),
            neural: ledger(info.ledger_tag_neural_footprint),
            neural_nofootprint: ledger(info.ledger_tag_neural_nofootprint),
        })
    }
}

/// None off Apple platforms, or when the kernel predates phys_footprint.
#[cfg(target_vendor = "apple")]
pub fn footprint() -> Option<Footprint> {
    mach::footprint()
}

#[cfg(not(target_vendor = "apple"))]
pub fn footprint() -> Option<Footprint> {
    None
}
