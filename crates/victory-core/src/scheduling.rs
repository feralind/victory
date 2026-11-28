//! Opt-in Windows QoS and CPU-set policy for the title and host workers.

use std::io;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::SystemInformation::{
    CpuSetInformation, GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    ProcessPowerThrottling, SetProcessInformation, SetThreadInformation, SetThreadSelectedCpuSets,
    THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
    THREAD_POWER_THROTTLING_STATE, ThreadPowerThrottling,
};

pub struct CpuSet {
    pub id: u32,
    pub group: u16,
    pub logical_processor: u8,
    pub core: u8,
    pub efficiency_class: u8,
    pub available: bool,
}

/// Enumerates CPU sets using their actual record size, skipping unknown types.
pub fn cpu_sets() -> io::Result<Vec<CpuSet>> {
    let mut bytes = 0;
    // SAFETY: a size query with a valid length pointer.
    unsafe {
        GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut bytes, GetCurrentProcess(), 0)
    };
    if bytes == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(size_of::<u64>())];
    // SAFETY: the buffer is aligned and has room for `bytes` bytes.
    let ok = unsafe {
        GetSystemCpuSetInformation(
            buffer.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
            GetCurrentProcess(),
            0,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call initialized the returned byte count.
    let mut records =
        unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), bytes as usize) };
    let mut sets = Vec::new();
    while let Some(header) = records.first_chunk::<8>() {
        let size = u32::from_ne_bytes(header[..4].try_into().unwrap()) as usize;
        let kind = i32::from_ne_bytes(header[4..].try_into().unwrap());
        if size < header.len() || size > records.len() {
            break;
        }
        if kind == CpuSetInformation && size >= size_of::<SYSTEM_CPU_SET_INFORMATION>() {
            // SAFETY: this record contains a complete CpuSet payload. Its
            // alignment can depend on the size of the preceding records.
            let set = unsafe {
                records
                    .as_ptr()
                    .cast::<SYSTEM_CPU_SET_INFORMATION>()
                    .read_unaligned()
                    .Anonymous
                    .CpuSet
            };
            // SAFETY: AllFlags is the byte containing the Win32 flags.
            let flags = unsafe { set.Anonymous1.AllFlags };
            const ALLOCATED: u8 = 1 << 1;
            const ALLOCATED_TO_THIS_PROCESS: u8 = 1 << 2;
            sets.push(CpuSet {
                id: set.Id,
                group: set.Group,
                logical_processor: set.LogicalProcessorIndex,
                core: set.CoreIndex,
                efficiency_class: set.EfficiencyClass,
                available: flags & ALLOCATED == 0 || flags & ALLOCATED_TO_THIS_PROCESS != 0,
            });
        }
        records = &records[size..];
    }
    Ok(sets)
}

struct HybridSets {
    performance: Vec<u32>,
    efficiency: Vec<u32>,
}

fn classify(sets: &[CpuSet]) -> Option<HybridSets> {
    let available = || sets.iter().filter(|set| set.available);
    let fastest = available().map(|set| set.efficiency_class).max()?;
    let (performance, efficiency) =
        available().partition::<Vec<_>, _>(|set| set.efficiency_class == fastest);
    if efficiency.is_empty() {
        return None;
    }
    Some(HybridSets {
        performance: performance.into_iter().map(|set| set.id).collect(),
        efficiency: efficiency.into_iter().map(|set| set.id).collect(),
    })
}

struct Policy {
    no_ecoqos: bool,
    hybrid: io::Result<Option<HybridSets>>,
    cpu_sets_requested: bool,
}

static POLICY: OnceLock<Policy> = OnceLock::new();

fn policy() -> &'static Policy {
    POLICY.get_or_init(|| {
        // VICTORY_NO_ECOQOS=1 opts the process and latency-critical threads
        // into HighQoS. VICTORY_CPU_SETS=1 selects CPU sets by efficiency
        // class for named workers and title threads. Both default off.
        let enabled = |name| std::env::var_os(name).is_some_and(|v| v == "1");
        let cpu_sets_requested = enabled("VICTORY_CPU_SETS");
        Policy {
            no_ecoqos: enabled("VICTORY_NO_ECOQOS"),
            hybrid: if cpu_sets_requested {
                cpu_sets().map(|sets| classify(&sets))
            } else {
                Ok(None)
            },
            cpu_sets_requested,
        }
    })
}

fn hybrid(policy: &Policy) -> Option<&HybridSets> {
    policy.hybrid.as_ref().ok()?.as_ref()
}

/// Applies the process policy before loading the title and reports the
/// result and the CPU sets available for the per-thread policy.
pub fn initialize() {
    let policy = policy();
    let process = if policy.no_ecoqos {
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        // SAFETY: the current process and the matching Win32 structure.
        let ok = unsafe {
            SetProcessInformation(
                GetCurrentProcess(),
                ProcessPowerThrottling,
                (&raw const state).cast(),
                size_of_val(&state) as u32,
            )
        };
        if ok != 0 {
            "HighQoS".into()
        } else {
            io::Error::last_os_error().to_string()
        }
    } else {
        "off".into()
    };
    let cpu_sets = match &policy.hybrid {
        Ok(Some(sets)) => format!(
            "{} performance / {} efficiency",
            sets.performance.len(),
            sets.efficiency.len()
        ),
        Ok(None) if policy.cpu_sets_requested => "no usable hybrid topology".into(),
        Ok(None) => "off".into(),
        Err(error) => error.to_string(),
    };
    tracing::info!(process_qos = %process, thread_high_qos = policy.no_ecoqos, cpu_sets = %cpu_sets, "Windows scheduling (VICTORY_NO_ECOQOS, VICTORY_CPU_SETS)");
}

/// Whether the hybrid policy supersedes the GPU's legacy CPU-set policy.
pub fn hybrid_active() -> bool {
    hybrid(policy()).is_some()
}

fn set_high_qos(thread: HANDLE) -> bool {
    let state = THREAD_POWER_THROTTLING_STATE {
        Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    // SAFETY: the kernel validates the handle; the structure matches the class.
    unsafe {
        SetThreadInformation(
            thread,
            ThreadPowerThrottling,
            (&raw const state).cast(),
            size_of_val(&state) as u32,
        ) != 0
    }
}

fn select(thread: HANDLE, ids: &[u32]) -> bool {
    // SAFETY: the kernel validates the handle; the slice contains system CPU-set IDs.
    unsafe { SetThreadSelectedCpuSets(thread, ids.as_ptr(), ids.len() as u32) != 0 }
}

/// Applies the opted-in policy to a title thread. Safe to call from the
/// loader's TLS callback: it only reads an initialized policy and calls
/// the Win32 setters, without logging or allocating.
pub fn title_thread(thread: HANDLE) {
    if let Some(policy) = POLICY.get() {
        if policy.no_ecoqos {
            set_high_qos(thread);
        }
        if let Some(sets) = hybrid(policy) {
            select(thread, &sets.performance);
        }
    }
}

/// Whether title thread setup can do anything. Does not initialize policy
/// under the loader lock.
pub fn title_thread_policy_active() -> bool {
    POLICY
        .get()
        .is_some_and(|policy| policy.no_ecoqos || hybrid(policy).is_some())
}

pub fn latency_sensitive() {
    high_qos();
    performance_worker();
}

pub fn high_qos() {
    // SAFETY: obtains the current thread's pseudo handle.
    if policy().no_ecoqos && !set_high_qos(unsafe { GetCurrentThread() }) {
        tracing::debug!(error = %io::Error::last_os_error(), "thread HighQoS request failed");
    }
}

fn select_current(ids: &[u32]) {
    // SAFETY: obtains the current thread's pseudo handle.
    if !select(unsafe { GetCurrentThread() }, ids) {
        tracing::debug!(error = %io::Error::last_os_error(), "thread CPU-set request failed");
    }
}

pub fn performance_worker() {
    if let Some(sets) = hybrid(policy()) {
        select_current(&sets.performance);
    }
}

pub fn background_worker() {
    if let Some(sets) = hybrid(policy()) {
        select_current(&sets.efficiency);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_sets_are_split_by_efficiency_class() {
        // IDs and logical processor numbers can be interleaved. Include two
        // SMT siblings and a fast-class set reserved by another process.
        let set = |id, logical_processor, core, efficiency_class, available| CpuSet {
            id,
            group: 0,
            logical_processor,
            core,
            efficiency_class,
            available,
        };
        let topology = [
            set(405, 1, 1, 0, true),
            set(279, 0, 0, 1, true),
            set(711, 2, 0, 1, true),
            set(305, 3, 3, 0, true),
            set(155, 4, 4, 2, false),
        ];
        let split = classify(&topology).unwrap();
        assert_eq!(split.performance, [279, 711]);
        assert_eq!(split.efficiency, [405, 305]);
        assert!(classify(&topology[1..3]).is_none());
        assert!(classify(&topology[4..]).is_none());
        assert!(classify(&[]).is_none());
    }
}
