//! macOS readings: `sysinfo`, `libproc`, Mach host statistics, the IOKit registry and the SMC.

use std::collections::HashMap;
use std::ffi::{CStr, OsStr, c_char, c_void};
use std::mem;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef, CFMutableDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use sysinfo::{CpuRefreshKind, DiskRefreshKind, Disks, System};

use super::smc::Smc;
use super::*;

/// Free space and the set of drives change slowly and are costly to look up.
const DRIVES_EVERY: Duration = Duration::from_secs(30);
/// Memory and disk figures of an idle process are still checked every so many readings.
const IDLE_EVERY: u32 = 10;

pub struct Mac {
    sys: System,
    host: libc::mach_port_t,
    page: u64,
    /// Mach time units to nanoseconds.
    timebase: (u64, u64),
    uid: u32,
    users: HashMap<u32, Arc<str>>,
    /// Names and paths do not change, so keep them for each process.
    known: HashMap<ProcKey, Known>,
    space: Option<Space>,
    drives: Vec<Service>,
    gpu_clients: GpuClients,
    drives_at: Option<Instant>,
    ticks: u32,
    smc: Option<Smc>,
}

#[derive(Clone)]
struct Known {
    name: Arc<str>,
    /// CPU ticks when `usage` was read.
    ticks: u64,
    usage: Option<libc::rusage_info_v4>,
    bundle: Option<Arc<str>>,
}

impl Mac {
    #[allow(deprecated)] // libc points to the mach2 crate, which is not worth adding for two calls.
    pub fn new() -> Result<Self, String> {
        let mut timebase = libc::mach_timebase_info { numer: 1, denom: 1 };
        let (host, page, uid) = unsafe {
            libc::mach_timebase_info(&mut timebase);
            (
                libc::mach_host_self(),
                libc::sysconf(libc::_SC_PAGESIZE) as u64,
                libc::getuid(),
            )
        };
        Ok(Self {
            sys: System::new().map_err(|e| format!("sysinfo: {e:?}"))?,
            host,
            page,
            timebase: (timebase.numer.into(), timebase.denom.into()),
            uid,
            users: HashMap::new(),
            known: HashMap::new(),
            space: None,
            drives: Vec::new(),
            gpu_clients: GpuClients::default(),
            drives_at: None,
            ticks: 0,
            smc: Smc::open(),
        })
    }

    fn system(&mut self) -> RawSystem {
        self.sys
            .refresh_cpu_specifics(CpuRefreshKind::nothing().with_usage());
        if self.drives_at.is_none_or(|at| at.elapsed() > DRIVES_EVERY) {
            self.space = free_space();
            self.drives = internal_drives();
            self.drives_at = Some(Instant::now());
        }
        let cores: Vec<f32> = self.sys.cpus().iter().map(|c| c.usage()).collect();
        RawSystem {
            cpu: (!cores.is_empty()).then(|| self.sys.global_cpu_usage()),
            cores,
            memory: self.memory(),
            swap_used: sysctl::<libc::xsw_usage>(c"vm.swapusage").map(|s| s.xsu_used),
            pressure: sysctl::<i32>(c"kern.memorystatus_vm_pressure_level")
                .and_then(|level| Pressure::from_level(level.into())),
            gpu: gpu(),
            disk_total: disk_bytes(&self.drives),
            space: self.space,
            sensors: self.smc.as_ref().map(Smc::read).unwrap_or_default(),
        }
    }

    fn memory(&self) -> Option<Memory> {
        let total = sysctl::<u64>(c"hw.memsize")?;
        let stats = unsafe {
            let mut stats: libc::vm_statistics64 = mem::zeroed();
            let mut count = (mem::size_of_val(&stats) / mem::size_of::<libc::integer_t>())
                as libc::mach_msg_type_number_t;
            let result = libc::host_statistics64(
                self.host,
                libc::HOST_VM_INFO64,
                (&raw mut stats).cast(),
                &mut count,
            );
            (result == libc::KERN_SUCCESS).then_some(stats)?
        };
        let pages = |n: u32| u64::from(n) * self.page;
        let wired = pages(stats.wire_count);
        let compressed = pages(stats.compressor_page_count);
        // Activity Monitor's "Memory Used": app memory, wired and compressed.
        let app = pages(
            stats
                .internal_page_count
                .saturating_sub(stats.purgeable_count),
        );
        Some(Memory {
            total,
            used: app + wired + compressed,
            wired,
            compressed,
        })
    }

    /// Lists processes directly, because going through `sysinfo` costs ten times as much.
    fn processes(&mut self) -> Vec<RawProc> {
        self.ticks = self.ticks.wrapping_add(1);
        let gpu_time = self.gpu_clients.time_by_pid();
        let infos: HashMap<i32, Info> = list().into_iter().map(|i| (i.pid, i)).collect();
        let mut seen = HashMap::with_capacity(infos.len());
        let mut out = Vec::with_capacity(infos.len());
        for (&pid, info) in &infos {
            let key = ProcKey {
                pid: pid as u32,
                start: info.start,
            };
            let old = self.known.remove(&key);
            let mut known = old.unwrap_or_else(|| {
                let exe = exe_path(pid);
                Known {
                    ticks: 0,
                    usage: None,
                    name: name_of(info, exe.as_deref()),
                    bundle: exe.as_deref().and_then(outer_bundle),
                }
            });

            let user = self.users.entry(info.uid);
            let mine = info.uid == self.uid;
            // macOS refuses these for other users, so only root should ask.
            let task = (mine || self.uid == 0).then(|| task_info(pid)).flatten();
            let ticks = task.map(|t| t.pti_total_user + t.pti_total_system);
            match ticks {
                // Without using the CPU, a process cannot allocate memory or touch the
                // disk. Most are idle in any one second, and this is the costliest call.
                Some(ticks) => {
                    let idle = known.usage.is_some() && known.ticks == ticks;
                    if !idle || (self.ticks + key.pid).is_multiple_of(IDLE_EVERY) {
                        known.usage = rusage(pid);
                        known.ticks = ticks;
                    }
                }
                None => known.usage = None,
            }
            let usage = known.usage;
            seen.insert(key, known.clone());
            let (numer, denom) = self.timebase;
            out.push(RawProc {
                key,
                ppid: Some(info.ppid as u32),
                session_shell: is_session_shell(&known.name, pid, || {
                    infos.get(&info.ppid).is_some_and(|p| p.comm == "login")
                }),
                name: known.name,
                bundle: known.bundle,
                user: user.or_insert_with_key(|&uid| user_name(uid)).clone(),
                mine,
                cpu_ns: ticks
                    .map(|t| (u128::from(t) * u128::from(numer) / u128::from(denom)) as u64),
                footprint: usage.map(|u| u.ri_phys_footprint),
                rss: task.map(|t| t.pti_resident_size),
                read_total: usage.map(|u| u.ri_diskio_bytesread),
                write_total: usage.map(|u| u.ri_diskio_byteswritten),
                gpu_ns: gpu_time.get(&key.pid).copied(),
                threads: task.map(|t| t.pti_threadnum as u32),
            });
        }
        self.known = seen;
        // Hash order changes every second; a fixed order keeps ties in the list still.
        out.sort_unstable_by_key(|p| p.key);
        out
    }
}

impl Platform for Mac {
    fn read(&mut self) -> Reading {
        // This thread has no run loop, so Foundation temporaries need a pool to be freed.
        objc2::rc::autoreleasepool(|_| Reading {
            system: self.system(),
            procs: self.processes(),
        })
    }
}

/// The parts of `struct kinfo_proc` used here. `libc` does not define it for macOS.
struct Info {
    pid: i32,
    ppid: i32,
    uid: u32,
    start: u64,
    /// The command name, cut to 16 characters.
    comm: String,
}

/// Every process, including those owned by other users. `ps` reads the same table.
/// `proc_listallpids` with `PROC_PIDTBSDINFO` would leave out everything run by root.
fn list() -> Vec<Info> {
    // Offsets into the 64-bit `struct kinfo_proc` from <sys/sysctl.h>.
    const SIZE: usize = 648;
    const START: usize = 0;
    const STAT: usize = 36;
    const PID: usize = 40;
    const COMM: std::ops::Range<usize> = 243..260;
    const UID: usize = 420;
    const PPID: usize = 560;

    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_ALL];
    let mut table = Vec::<u8>::new();
    let mut length = 0;
    unsafe {
        let null = std::ptr::null_mut();
        if libc::sysctl(mib.as_mut_ptr(), 3, null, &mut length, null, 0) != 0 {
            return Vec::new();
        }
        // Room for processes that start between the two calls.
        length += 64 * SIZE;
        table.resize(length, 0);
        let buffer = table.as_mut_ptr().cast();
        if libc::sysctl(mib.as_mut_ptr(), 3, buffer, &mut length, null, 0) != 0 {
            return Vec::new();
        }
    }
    table.truncate(length);
    let int = |row: &[u8], at: usize| i32::from_ne_bytes(row[at..at + 4].try_into().unwrap());
    table
        .as_chunks::<SIZE>()
        .0
        .iter()
        .filter(|row| u32::from(row[STAT]) != libc::SZOMB)
        .map(|row| Info {
            pid: int(row, PID),
            ppid: int(row, PPID),
            uid: int(row, UID) as u32,
            start: u64::from_ne_bytes(row[START..START + 8].try_into().unwrap()),
            comm: CStr::from_bytes_until_nul(&row[COMM])
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        })
        .collect()
}

fn task_info(pid: i32) -> Option<libc::proc_taskinfo> {
    pid_info(pid, libc::PROC_PIDTASKINFO)
}

/// `T` must be the struct that `flavor` fills in; the size is checked.
fn pid_info<T: Copy>(pid: i32, flavor: i32) -> Option<T> {
    unsafe {
        let mut info: T = mem::zeroed();
        let size = mem::size_of::<T>() as i32;
        let read = libc::proc_pidinfo(pid, flavor, 0, (&raw mut info).cast(), size);
        (read == size).then_some(info)
    }
}

fn exe_path(pid: i32) -> Option<PathBuf> {
    let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let length =
        unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    let path = buffer.get(..usize::try_from(length).ok()?)?;
    (!path.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(path)))
}

fn name_of(info: &Info, exe: Option<&Path>) -> Arc<str> {
    const CUT: usize = 15;
    match exe.and_then(Path::file_name) {
        Some(file) if info.comm.is_empty() || info.comm.len() >= CUT => {
            file.to_string_lossy().into()
        }
        _ if info.comm.is_empty() => format!("pid {}", info.pid).into(),
        _ => info.comm.as_str().into(),
    }
}

/// `/Applications/A.app/Contents/Frameworks/B.app/...` belongs to `/Applications/A.app`.
fn outer_bundle(exe: &Path) -> Option<Arc<str>> {
    let mut path = PathBuf::new();
    for part in exe.components() {
        path.push(part);
        if Path::new(part.as_os_str())
            .extension()
            .is_some_and(|ext| ext == "app")
        {
            return Some(path.to_string_lossy().into());
        }
    }
    None
}

/// Terminals start a shell either as a session leader or through `login`.
fn is_session_shell(name: &str, pid: i32, parent_is_login: impl FnOnce() -> bool) -> bool {
    matches!(
        name.trim_start_matches('-'),
        "zsh" | "bash" | "fish" | "sh" | "nu"
    ) && (unsafe { libc::getsid(pid) } == pid || parent_is_login())
}

fn user_name(uid: u32) -> Arc<str> {
    unsafe {
        let entry = libc::getpwuid(uid);
        if entry.is_null() || (*entry).pw_name.is_null() {
            return uid.to_string().into();
        }
        CStr::from_ptr((*entry).pw_name).to_string_lossy().into()
    }
}

/// Fails for processes owned by other users unless run as root.
fn rusage(pid: i32) -> Option<libc::rusage_info_v4> {
    unsafe {
        let mut info: libc::rusage_info_v4 = mem::zeroed();
        let result = libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut info).cast());
        (result == 0).then_some(info)
    }
}

/// `T` must be the plain C type the named value holds; the size is checked.
fn sysctl<T: Copy>(name: &CStr) -> Option<T> {
    unsafe {
        let mut value: T = mem::zeroed();
        let mut size = mem::size_of::<T>();
        let result = libc::sysctlbyname(
            name.as_ptr(),
            (&raw mut value).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        );
        (result == 0 && size == mem::size_of::<T>()).then_some(value)
    }
}

fn free_space() -> Option<Space> {
    let disks = Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing().with_storage());
    let disks = disks.ok()?;
    let root = disks.iter().find(|d| d.mount_point() == Path::new("/"))?;
    Some(Space {
        free: root.available_space(),
        total: root.total_space(),
    })
}

type IoObject = libc::mach_port_t;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
    fn IOServiceGetMatchingServices(
        main_port: libc::mach_port_t,
        matching: CFDictionaryRef,
        existing: *mut IoObject,
    ) -> libc::kern_return_t;
    fn IORegistryEntryGetChildIterator(
        entry: IoObject,
        plane: *const c_char,
        iterator: *mut IoObject,
    ) -> libc::kern_return_t;
    fn IOIteratorNext(iterator: IoObject) -> IoObject;
    fn IOObjectRelease(object: IoObject) -> libc::kern_return_t;
    fn IORegistryEntryCreateCFProperty(
        entry: IoObject,
        key: CFStringRef,
        allocator: *const c_void,
        options: u32,
    ) -> *const c_void;
    fn IORegistryEntrySearchCFProperty(
        entry: IoObject,
        plane: *const c_char,
        key: CFStringRef,
        allocator: *const c_void,
        options: u32,
    ) -> *const c_void;
}

struct Service(IoObject);

impl Drop for Service {
    fn drop(&mut self) {
        unsafe { IOObjectRelease(self.0) };
    }
}

type Dict = CFDictionary<CFString, CFType>;

impl Service {
    fn all(class: &CStr) -> Vec<Self> {
        unsafe {
            let matching = IOServiceMatching(class.as_ptr());
            let mut iterator = 0;
            // This call consumes `matching`.
            if matching.is_null()
                || IOServiceGetMatchingServices(0, matching.cast_const(), &mut iterator) != 0
            {
                return Vec::new();
            }
            Self::drain(iterator)
        }
    }

    fn children(&self) -> Vec<Self> {
        unsafe {
            let mut iterator = 0;
            let plane = c"IOService".as_ptr();
            if IORegistryEntryGetChildIterator(self.0, plane, &mut iterator) != 0 {
                return Vec::new();
            }
            Self::drain(iterator)
        }
    }

    /// Takes ownership of the iterator.
    unsafe fn drain(iterator: IoObject) -> Vec<Self> {
        let iterator = Self(iterator);
        std::iter::from_fn(|| match unsafe { IOIteratorNext(iterator.0) } {
            0 => None,
            entry => Some(Self(entry)),
        })
        .collect()
    }

    fn property(&self, key: &'static str) -> Option<CFType> {
        let key = CFString::from_static_string(key);
        unsafe {
            owned(IORegistryEntryCreateCFProperty(
                self.0,
                key.as_concrete_TypeRef(),
                std::ptr::null(),
                0,
            ))
        }
    }

    fn dict(&self, key: &'static str) -> Option<Dict> {
        to_dict(self.property(key)?)
    }

    /// Looks for the property on this entry, then on its parents.
    fn inherited_dict(&self, key: &'static str) -> Option<Dict> {
        const RECURSIVE: u32 = 1;
        const PARENTS: u32 = 2;
        let key = CFString::from_static_string(key);
        unsafe {
            to_dict(owned(IORegistryEntrySearchCFProperty(
                self.0,
                c"IOService".as_ptr(),
                key.as_concrete_TypeRef(),
                std::ptr::null(),
                RECURSIVE | PARENTS,
            ))?)
        }
    }
}

/// Takes ownership of a freshly created CF object.
unsafe fn owned(object: *const c_void) -> Option<CFType> {
    (!object.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(object) })
}

fn to_dict(object: CFType) -> Option<Dict> {
    let dict = object.downcast_into::<CFDictionary>()?;
    // SAFETY: registry dictionaries always have string keys.
    Some(unsafe { Dict::wrap_under_get_rule(dict.as_concrete_TypeRef()) })
}

fn number(dict: &Dict, key: &'static str) -> Option<i64> {
    dict.find(CFString::from_static_string(key))?
        .downcast::<CFNumber>()?
        .to_i64()
}

/// Apple does not document these keys, so a missing one means "unavailable".
fn gpu() -> Option<Gpu> {
    Service::all(c"IOAccelerator").iter().find_map(|service| {
        let stats = service.dict("PerformanceStatistics")?;
        Some(Gpu {
            percent: number(&stats, "Device Utilization %")? as f32,
            memory: number(&stats, "In use system memory").map(|v| v as u64),
        })
    })
}

/// Processes' connections to the GPU, by handle. While a handle is held, the same
/// connection keeps the same number, so its owner is looked up only once.
#[derive(Default)]
struct GpuClients(HashMap<IoObject, (Service, Option<u32>)>);

impl GpuClients {
    /// GPU time used so far by each process that has a connection to the GPU.
    ///
    /// Reads the driver's own children. Searching the whole registry gives the same
    /// answer but takes a quarter of a second.
    fn time_by_pid(&mut self) -> HashMap<u32, u64> {
        let mut known = std::mem::take(&mut self.0);
        let mut times = HashMap::new();
        for client in Service::all(c"IOAccelerator")
            .iter()
            .flat_map(Service::children)
        {
            let pid = match known.remove(&client.0) {
                Some((_, pid)) => pid,
                None => client.owner(),
            };
            if let Some(pid) = pid
                && let Some(used) = client.gpu_time()
            {
                *times.entry(pid).or_default() += used;
            }
            self.0.insert(client.0, (client, pid));
        }
        times
    }
}

impl Service {
    fn owner(&self) -> Option<u32> {
        // "pid 1042, Ollama"
        let creator = self.property("IOUserClientCreator")?;
        let creator = creator.downcast::<CFString>()?.to_string();
        creator
            .strip_prefix("pid ")?
            .split(',')
            .next()?
            .parse()
            .ok()
    }

    fn gpu_time(&self) -> Option<u64> {
        let usage = self.property("AppUsage")?.downcast_into::<CFArray>()?;
        let used: i64 = usage
            .iter()
            .filter_map(|item| {
                // SAFETY: the array holds CF objects and outlives this reference.
                let item = unsafe { CFType::wrap_under_get_rule(*item) };
                number(&to_dict(item)?, "accumulatedGPUTime")
            })
            .sum();
        Some(used as u64)
    }
}

/// Leaves out USB drives, and disk images whose traffic would count twice.
fn internal_drives() -> Vec<Service> {
    let mut drives = Service::all(c"IOBlockStorageDriver");
    drives.retain(|drive| {
        drive
            .inherited_dict("Protocol Characteristics")
            .and_then(|d| {
                d.find(CFString::from_static_string(
                    "Physical Interconnect Location",
                ))?
                .downcast::<CFString>()
            })
            .is_some_and(|location| location == "Internal")
    });
    drives
}

fn disk_bytes(drives: &[Service]) -> Option<(u64, u64)> {
    let mut total = None;
    for drive in drives {
        if let Some(stats) = drive.dict("Statistics")
            && let (Some(read), Some(write)) = (
                number(&stats, "Bytes (Read)"),
                number(&stats, "Bytes (Write)"),
            )
        {
            let (r, w) = total.unwrap_or((0, 0));
            total = Some((r + read as u64, w + write as u64));
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_is_the_outermost_app() {
        let path = "/Applications/A.app/Contents/Frameworks/B.app/Contents/MacOS/B";
        assert_eq!(
            outer_bundle(Path::new(path)).as_deref(),
            Some("/Applications/A.app")
        );
        assert_eq!(outer_bundle(Path::new("/usr/bin/zsh")), None);
    }

    #[test]
    fn reads_believable_whole_system_figures() {
        let mut mac = Mac::new().unwrap();
        mac.read();
        std::thread::sleep(Duration::from_millis(300));
        let system = mac.read().system;
        let memory = system.memory.unwrap();
        assert!(memory.used > 1 << 30 && memory.used < memory.total);
        assert!(!system.cores.is_empty());
        assert!(system.cpu.is_some_and(|v| (0.0..=100.0).contains(&v)));
        assert!(system.pressure.is_some() && system.swap_used.is_some());
        let space = system.space.unwrap();
        assert!(space.free > 0 && space.free < space.total);
        assert!(system.disk_total.is_some_and(|(r, _)| r > 0));
        let sensors = system.sensors;
        // Virtual machines, such as GitHub's runners, have no sensors to read.
        let virtual_machine = sysctl::<i32>(c"kern.hv_vmm_present") == Some(1);
        let believable = |value: Option<f32>, range: std::ops::Range<f32>| {
            value.map_or(virtual_machine, |v| range.contains(&v))
        };
        assert!(believable(sensors.watts, 0.1..500.0));
        assert!(believable(sensors.cpu_temperature, 10.0..130.0));
        assert!(
            sensors
                .fan_rpm
                .is_none_or(|rpm| (0.0..10_000.0).contains(&rpm))
        );
    }

    #[test]
    fn lists_what_ps_lists() {
        let ps = std::process::Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,uid=,stat="])
            .output()
            .unwrap();
        let ours: HashMap<i32, Info> = list().into_iter().map(|i| (i.pid, i)).collect();
        let (mut same, mut total) = (0, 0);
        for line in String::from_utf8(ps.stdout).unwrap().lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields[3].starts_with('Z') {
                continue;
            }
            let number = |i: usize| fields[i].parse::<i32>().unwrap();
            total += 1;
            same += i32::from(
                ours.get(&number(0))
                    .is_some_and(|i| i.ppid == number(1) && i.uid as i32 == number(2)),
            );
        }
        // Processes come and go between the two listings.
        assert!(total > 50 && total - same <= 15, "{same} of {total} match");
    }

    /// Guards the time unit: CPU ticks are not nanoseconds on Apple silicon.
    #[test]
    fn cpu_time_matches_the_kernels_count_for_this_process() {
        let kernel_ns = || unsafe {
            let mut usage: libc::rusage = mem::zeroed();
            libc::getrusage(libc::RUSAGE_SELF, &mut usage);
            let ns = |t: libc::timeval| t.tv_sec as f64 * 1e9 + f64::from(t.tv_usec) * 1e3;
            ns(usage.ru_utime) + ns(usage.ru_stime)
        };
        let start = kernel_ns();
        while kernel_ns() - start < 2e8 {}
        let mut mac = Mac::new().unwrap();
        let before = kernel_ns();
        let procs = mac.read().procs;
        let after = kernel_ns();
        let me = procs.iter().find(|p| p.key.pid == std::process::id());
        let ours = me.unwrap().cpu_ns.unwrap() as f64;
        let range = before * 0.95..after * 1.05;
        assert!(range.contains(&ours), "{ours} is outside {range:?}");
    }

    #[test]
    fn remembered_gpu_owners_match_a_fresh_look() {
        let mut clients = GpuClients::default();
        clients.time_by_pid();
        clients.time_by_pid();
        assert!(!clients.0.is_empty());
        for (service, pid) in clients.0.values() {
            // A connection can close between the two looks.
            assert!(service.owner().is_none_or(|owner| Some(owner) == *pid));
        }
    }

    #[test]
    fn own_process_is_fully_readable() {
        let mut mac = Mac::new().unwrap();
        let reading = mac.read();
        let me = reading
            .procs
            .iter()
            .find(|p| p.key.pid == std::process::id())
            .unwrap();
        assert!(me.mine && me.threads.is_some_and(|n| n > 0));
        assert!(me.footprint.is_some_and(|b| b > 0) && me.rss.is_some_and(|b| b > 0));
    }
}
