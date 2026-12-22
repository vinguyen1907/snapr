//! Reads system load, memory, temperature, network, disk and battery. No admin rights.
//!
//! Temperatures come from the HID event system, which Apple does not document. If it goes
//! away the reading is simply missing.

use std::collections::HashMap;
use std::ffi::{c_void, CStr, CString};
use std::ptr::{self, NonNull};
use std::sync::mpsc;
use std::time::Instant;

use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use snapr_core::notch::stats::{self, Battery, Pressure, Stats, Ticks};

const HID_TEMPERATURE: i64 = 15;
const HID_VENDOR_PAGE: i32 = 0xff00;
const HID_TEMPERATURE_USAGE: i32 = 5;

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOServiceMatching(name: *const i8) -> *mut c_void;
    /// Consumes `matching`.
    fn IOServiceGetMatchingService(port: u32, matching: *mut c_void) -> u32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: *const CFString,
        allocator: *const c_void,
        options: u32,
    ) -> *mut CFType;
    fn IOObjectRelease(object: u32) -> i32;

    fn IOHIDEventSystemClientCreate(allocator: *const c_void) -> *mut CFType;
    fn IOHIDEventSystemClientSetMatching(client: *const CFType, matching: *const c_void) -> i32;
    fn IOHIDEventSystemClientCopyServices(client: *const CFType) -> *mut CFType;
    fn IOHIDServiceClientCopyProperty(service: *const CFType, key: *const CFString) -> *mut CFType;
    fn IOHIDServiceClientCopyEvent(
        service: *const CFType,
        kind: i64,
        options: i32,
        timestamp: i64,
    ) -> *mut CFType;
    fn IOHIDEventGetFloatValue(event: *const CFType, field: i32) -> f64;
}

extern "C" {
    static mach_task_self_: u32;
}

/// Takes ownership of a +1 reference returned by a Create or Copy function.
fn owned(p: *mut CFType) -> Option<CFRetained<CFType>> {
    // SAFETY: callers pass null or a valid CF object they own one reference to.
    NonNull::new(p).map(|p| unsafe { CFRetained::from_raw(p) })
}

/// CPU load. Cheap enough for the main thread, also while the panel is closed.
#[derive(Default)]
pub struct Cpu {
    ticks: Vec<Ticks>,
}

/// Runs a [`Sampler`] on its own thread: the temperature sensors take about 20 ms to read,
/// which would make the panel's animation stutter. The thread ends when this is dropped.
pub struct Reader(mpsc::Sender<()>);

impl Reader {
    /// `deliver` is called on the reader thread with each finished reading.
    pub fn spawn(deliver: impl Fn(Stats) + Send + 'static) -> Reader {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut sampler = Sampler::default();
            while rx.recv().is_ok() {
                let mut s = Stats::default();
                sampler.read(&mut s);
                deliver(s);
            }
        });
        Reader(tx)
    }

    pub fn request(&self) {
        let _ = self.0.send(());
    }
}

/// Everything but the CPU load. Keeps the previous counters, since throughput is a
/// difference.
#[derive(Default)]
struct Sampler {
    net: HashMap<String, (u32, u32)>,
    net_at: Option<Instant>,
    hid: Option<Hid>,
    fixed: Option<(String, u64)>,
}

impl Cpu {
    /// False until there are two readings to compare.
    pub fn read(&mut self, s: &mut Stats) -> bool {
        let new = core_ticks();
        let usage = stats::cpu_usage(&self.ticks, &new);
        self.ticks = new;
        if let Some((all, cores)) = usage {
            s.cpu = all;
            s.cores = cores;
            return true;
        }
        false
    }
}

impl Sampler {
    fn read(&mut self, s: &mut Stats) {
        let (chip, total) = self.fixed.get_or_insert_with(|| {
            let chip = sysctl_string("machdep.cpu.brand_string").unwrap_or_default();
            (chip, sysctl_number("hw.memsize").unwrap_or(0))
        });
        s.chip.clone_from(chip);
        s.mem_total = *total;
        s.mem_used = memory_used().unwrap_or(0).min(*total);
        s.pressure = match sysctl_number("kern.memorystatus_vm_pressure_level") {
            Some(2) => Pressure::Warning,
            Some(4) => Pressure::Critical,
            _ => Pressure::Normal,
        };
        s.gpu = gpu();
        s.temp = self.hid.get_or_insert_with(Hid::open).hottest();
        s.disk_free = disk_free().unwrap_or(0);
        s.battery = battery();
        (s.net_down, s.net_up) = self.network();
    }

    /// Bytes per second received and sent since the last call.
    fn network(&mut self) -> (f64, f64) {
        let new = interface_bytes();
        let at = Instant::now();
        let secs = self.net_at.replace(at).map_or(0.0, |t| (at - t).as_secs_f64());
        let old = std::mem::replace(&mut self.net, new);
        // After a pause the average since then says nothing about now.
        if secs <= 0.0 || secs > 10.0 {
            return (0.0, 0.0);
        }
        let (mut down, mut up) = (0.0, 0.0);
        for (name, (rx, tx)) in &self.net {
            if let Some((old_rx, old_tx)) = old.get(name) {
                down += f64::from(rx.wrapping_sub(*old_rx));
                up += f64::from(tx.wrapping_sub(*old_tx));
            }
        }
        (down / secs, up / secs)
    }
}

fn core_ticks() -> Vec<Ticks> {
    let (mut cores, mut info, mut len) = (0u32, ptr::null_mut::<i32>(), 0u32);
    // SAFETY: valid out pointers; on success `info` holds `len` integers, four per core.
    unsafe {
        #[allow(deprecated)]
        let host = libc::mach_host_self();
        let kind = libc::PROCESSOR_CPU_LOAD_INFO;
        if libc::host_processor_info(host, kind, &mut cores, &mut info, &mut len) != 0 || info.is_null() {
            return Vec::new();
        }
        let out = std::slice::from_raw_parts(info, len as usize)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| {
                // User, system, idle, nice.
                let c = [c[0] as u32, c[1] as u32, c[2] as u32, c[3] as u32];
                let busy = c[0].wrapping_add(c[1]).wrapping_add(c[3]);
                Ticks { busy, total: busy.wrapping_add(c[2]) }
            })
            .collect();
        libc::vm_deallocate(mach_task_self_, info as usize, len as usize * 4);
        out
    }
}

/// What Activity Monitor calls "Memory Used": app, wired and compressed memory.
fn memory_used() -> Option<u64> {
    // SAFETY: a zeroed plain struct filled by the call, whose size is passed along.
    unsafe {
        let mut vm: libc::vm_statistics64 = std::mem::zeroed();
        let mut count = (std::mem::size_of::<libc::vm_statistics64>() / 4) as u32;
        #[allow(deprecated)]
        let host = libc::mach_host_self();
        let st = libc::host_statistics64(host, libc::HOST_VM_INFO64, (&raw mut vm).cast(), &mut count);
        if st != 0 {
            return None;
        }
        let pages = u64::from(vm.internal_page_count).saturating_sub(vm.purgeable_count.into())
            + u64::from(vm.wire_count)
            + u64::from(vm.compressor_page_count);
        Some(pages * libc::sysconf(libc::_SC_PAGESIZE) as u64)
    }
}

fn sysctl(name: &str, buf: &mut [u8]) -> Option<usize> {
    let name = CString::new(name).ok()?;
    let mut len = buf.len();
    // SAFETY: a valid buffer with its length.
    let st = unsafe {
        libc::sysctlbyname(name.as_ptr(), buf.as_mut_ptr().cast(), &mut len, ptr::null_mut(), 0)
    };
    (st == 0).then_some(len)
}

fn sysctl_string(name: &str) -> Option<String> {
    let mut buf = [0u8; 128];
    sysctl(name, &mut buf)?;
    Some(CStr::from_bytes_until_nul(&buf).ok()?.to_string_lossy().into_owned())
}

fn sysctl_number(name: &str) -> Option<u64> {
    let mut buf = [0u8; 8];
    // Little endian: a 32-bit value leaves the upper half zero.
    sysctl(name, &mut buf)?;
    Some(u64::from_le_bytes(buf))
}

/// Byte counters of the physical (`en*`) interfaces. VPN traffic passes through them too.
fn interface_bytes() -> HashMap<String, (u32, u32)> {
    let mut out = HashMap::new();
    let mut list = ptr::null_mut();
    // SAFETY: `list` is a linked list owned by us until freeifaddrs; link-level entries
    // carry an `if_data`.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut p = list;
        while let Some(i) = p.as_ref() {
            p = i.ifa_next;
            if i.ifa_addr.is_null() || i.ifa_data.is_null() {
                continue;
            }
            let name = CStr::from_ptr(i.ifa_name).to_string_lossy();
            if i32::from((*i.ifa_addr).sa_family) == libc::AF_LINK && name.starts_with("en") {
                let d = &*i.ifa_data.cast::<libc::if_data>();
                out.insert(name.into_owned(), (d.ifi_ibytes, d.ifi_obytes));
            }
        }
        libc::freeifaddrs(list);
    }
    out
}

fn disk_free() -> Option<u64> {
    // SAFETY: a zeroed plain struct filled by the call.
    unsafe {
        let mut fs: libc::statfs = std::mem::zeroed();
        (libc::statfs(c"/".as_ptr(), &mut fs) == 0).then(|| fs.f_bavail * u64::from(fs.f_bsize))
    }
}

/// The first I/O Registry service of a class, released on drop.
struct Service(u32);

impl Service {
    fn find(class: &CStr) -> Option<Service> {
        // SAFETY: the matching dictionary is consumed by the lookup.
        let s = unsafe { IOServiceGetMatchingService(0, IOServiceMatching(class.as_ptr())) };
        (s != 0).then_some(Service(s))
    }

    fn property(&self, key: &str) -> Option<CFRetained<CFType>> {
        // SAFETY: a valid entry and key; the result is owned by the caller.
        owned(unsafe {
            IORegistryEntryCreateCFProperty(self.0, &*CFString::from_str(key), ptr::null(), 0)
        })
    }

    fn number(&self, key: &str) -> Option<f64> {
        self.property(key)?.downcast_ref::<CFNumber>()?.as_f64()
    }

    fn flag(&self, key: &str) -> bool {
        self.property(key).is_some_and(|v| v.downcast_ref::<CFBoolean>().is_some_and(CFBoolean::as_bool))
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: we own one reference to the service.
        unsafe { IOObjectRelease(self.0) };
    }
}

fn gpu() -> Option<f32> {
    let all = Service::find(c"IOAccelerator")?.property("PerformanceStatistics")?;
    let dict = all.downcast_ref::<CFDictionary>()?;
    let key = CFString::from_str("Device Utilization %");
    // SAFETY: CFString keys; the value is borrowed from `dict`, which outlives its use.
    let percent = unsafe {
        let v = dict.value((&*key as *const CFString).cast()).cast::<CFType>();
        v.as_ref()?.downcast_ref::<CFNumber>()?.as_f64()?
    };
    Some((percent / 100.0).clamp(0.0, 1.0) as f32)
}

fn battery() -> Option<Battery> {
    let s = Service::find(c"AppleSmartBattery")?;
    let max = s.number("MaxCapacity").filter(|m| *m > 0.0)?;
    Some(Battery {
        percent: (s.number("CurrentCapacity")? / max * 100.0).clamp(0.0, 100.0) as f32,
        charging: s.flag("IsCharging"),
        plugged_in: s.flag("ExternalConnected"),
    })
}

/// The chip's temperature sensors.
struct Hid {
    /// Services stay valid as long as their client.
    _client: Option<CFRetained<CFType>>,
    sensors: Vec<CFRetained<CFType>>,
}

impl Hid {
    fn open() -> Hid {
        let mut hid = Hid { _client: None, sensors: Vec::new() };
        // SAFETY: the default allocator; the result is owned by the caller.
        let Some(client) = owned(unsafe { IOHIDEventSystemClientCreate(ptr::null()) }) else {
            return hid;
        };
        let keys = [CFString::from_static_str("PrimaryUsagePage"), CFString::from_static_str("PrimaryUsage")];
        let values = [CFNumber::new_i32(HID_VENDOR_PAGE), CFNumber::new_i32(HID_TEMPERATURE_USAGE)];
        let matching = CFDictionary::from_slices(&[&*keys[0], &*keys[1]], &[&*values[0], &*values[1]]);
        // SAFETY: a valid client and dictionary; the copied array is owned by the caller.
        let services = unsafe {
            IOHIDEventSystemClientSetMatching(&*client, CFRetained::as_ptr(&matching).as_ptr().cast());
            owned(IOHIDEventSystemClientCopyServices(&*client))
        };
        if let Some(array) = services.as_ref().and_then(|s| s.downcast_ref::<CFArray>()) {
            // SAFETY: the array holds CF objects (HID service clients).
            let array = unsafe { array.cast_unchecked::<CFType>() };
            hid.sensors = array.iter().filter(is_die_sensor).collect();
        }
        hid._client = Some(client);
        hid
    }

    fn hottest(&self) -> Option<f32> {
        self.sensors
            .iter()
            .filter_map(|s| {
                // SAFETY: a valid service; the event is owned by the caller.
                let e = owned(unsafe { IOHIDServiceClientCopyEvent(&**s, HID_TEMPERATURE, 0, 0) })?;
                // SAFETY: a temperature event; the field is its level.
                Some(unsafe { IOHIDEventGetFloatValue(&*e, (HID_TEMPERATURE as i32) << 16) })
            })
            .filter(|c| stats::plausible_temp(*c))
            .reduce(f64::max)
            .map(|c| c as f32)
    }
}

/// `PMU tdie*` sensors sit on the chip; others are the battery, storage or calibration.
fn is_die_sensor(service: &CFRetained<CFType>) -> bool {
    let key = CFString::from_static_str("Product");
    // SAFETY: a valid service and key; the result is owned by the caller.
    owned(unsafe { IOHIDServiceClientCopyProperty(&**service, &*key) })
        .and_then(|n| n.downcast_ref::<CFString>().map(ToString::to_string))
        .is_some_and(|n| n.contains("tdie"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_mac_reports_sane_values() {
        let (mut cpu, mut s) = (Cpu::default(), Stats::default());
        assert!(!cpu.read(&mut s), "one reading is not enough");
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(cpu.read(&mut s));
        Sampler::default().read(&mut s);
        assert_eq!(s.cores.len(), sysctl_number("hw.logicalcpu").unwrap() as usize);
        assert!((0.0..=1.0).contains(&s.cpu));
        assert!(s.mem_used > 1 << 29 && s.mem_used <= s.mem_total, "{s:?}");
        assert!(s.disk_free > 0 && !s.chip.is_empty());
        assert!(s.temp.is_none_or(|t| (1.0..130.0).contains(&t)), "{:?}", s.temp);
        assert!(s.battery.is_none_or(|b| (0.0..=100.0).contains(&b.percent)));
    }
}
