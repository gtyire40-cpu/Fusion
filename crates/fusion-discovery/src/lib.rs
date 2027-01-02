pub mod mdns;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    net::{IpAddr, SocketAddr, UdpSocket},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HardwareSnapshot {
    pub observed_unix_ms: i64,
    pub cpu: CpuCapabilities,
    pub memory: MemoryCapabilities,
    pub network_interfaces: Vec<NetworkInterface>,
    pub primary_local_ip: Option<String>,
    pub master_latency_ms: Option<f64>,
    /// C12: only shown; Fusion does not use them yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<Gpu>,
}

/// A graphics card as Linux lists it, read without waking it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Gpu {
    pub vendor: String,
    pub name: String,
    pub driver: Option<String>,
    pub memory_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CpuCapabilities {
    pub vendor: String,
    pub model: String,
    pub architecture: String,
    pub physical_cores: Option<u32>,
    pub logical_threads: u32,
    pub max_frequency_mhz: Option<u64>,
    pub utilization_percent: Option<f64>,
    pub temperature_celsius: Option<f64>,
    pub load_average_1: Option<f64>,
    pub load_average_5: Option<f64>,
    pub load_average_15: Option<f64>,
    /// x86-64 instruction level, "x86-64-v1" to "x86-64-v4" (C12). None on
    /// other processors and from older Workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MemoryCapabilities {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub free_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NetworkInterface {
    pub name: String,
    pub addresses: Vec<String>,
    pub connection_type: ConnectionType,
    pub speed_mbps: Option<u64>,
    pub is_up: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionType {
    Ethernet,
    Wifi,
    Loopback,
    #[default]
    Other,
}

#[derive(Clone, Debug)]
struct SystemPaths {
    proc_root: PathBuf,
    sys_root: PathBuf,
}

impl Default for SystemPaths {
    fn default() -> Self {
        Self {
            proc_root: PathBuf::from("/proc"),
            sys_root: PathBuf::from("/sys"),
        }
    }
}

#[derive(Default)]
pub struct HardwareProbe {
    paths: SystemPaths,
    previous_cpu_times: Option<(u64, u64)>,
    // shortcut: read once, so a card plugged in later shows after a restart.
    gpus: Option<Vec<Gpu>>,
}

impl HardwareProbe {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn collect(
        &mut self,
        master: Option<SocketAddr>,
        master_latency_ms: Option<f64>,
    ) -> Result<HardwareSnapshot> {
        let interfaces = collect_network_interfaces(&self.paths.sys_root)?;
        let primary_local_ip = local_ip_for_master(master);
        let mut snapshot = collect_from_sources(
            &self.paths,
            interfaces,
            primary_local_ip,
            master_latency_ms,
            &mut self.previous_cpu_times,
        )?;
        let sys_root = &self.paths.sys_root;
        snapshot.gpus = self
            .gpus
            .get_or_insert_with(|| read_gpus(sys_root, &PCI_IDS.map(Path::new)))
            .clone();
        Ok(snapshot)
    }
}

/// Every IP address assigned to this host's interfaces, loopback included,
/// sorted and without duplicates. IPv6 link-local addresses come without
/// their zone, which a certificate cannot hold anyway.
pub fn local_ip_addresses() -> Result<Vec<IpAddr>> {
    let mut addresses: Vec<IpAddr> = if_addrs::get_if_addrs()
        .with_context(|| {
            fusion_i18n::t!(
                "enumerating network interfaces",
                "enumerando las interfaces de red"
            )
        })?
        .iter()
        .map(if_addrs::Interface::ip)
        .collect();
    addresses.sort();
    addresses.dedup();
    Ok(addresses)
}

/// The host facts a job's requirements are checked against. Read fresh from
/// `/proc` with the same parsers as [`HardwareProbe`], so a Worker judges
/// requirements by the values it reports to the Master, but current ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFacts {
    pub architecture: String,
    pub logical_threads: u32,
    pub available_memory_bytes: u64,
}

impl HostFacts {
    pub fn read() -> Result<Self> {
        Self::read_from(&SystemPaths::default().proc_root)
    }

    fn read_from(proc_root: &Path) -> Result<Self> {
        let read = |name: &str| {
            let path = proc_root.join(name);
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
        };
        let cpu = parse_cpu_info(&read("cpuinfo")?)?;
        let memory = parse_memory_info(&read("meminfo")?)?;
        Ok(Self {
            architecture: cpu.architecture,
            logical_threads: cpu.logical_threads,
            available_memory_bytes: memory.available_bytes,
        })
    }
}

/// CPU architecture names, as Rust reports them (`std::env::consts::ARCH`),
/// that a job may list as compatible.
pub const KNOWN_ARCHITECTURES: &[&str] = &[
    "x86",
    "x86_64",
    "arm",
    "aarch64",
    "riscv64",
    "powerpc64",
    "s390x",
    "loongarch64",
];

/// Maps a user-supplied architecture name to the name the Worker reports,
/// accepting common aliases (`amd64`, `arm64`, `i686`...). Unknown names are
/// refused so a typo is caught when the job is submitted.
pub fn normalize_architecture(name: &str) -> Result<String> {
    let lower = name.trim().to_ascii_lowercase();
    let canonical = match lower.as_str() {
        "amd64" | "x64" | "x86-64" => "x86_64",
        "arm64" | "armv8" => "aarch64",
        "i386" | "i486" | "i586" | "i686" => "x86",
        "armv7" | "armv7l" | "armhf" => "arm",
        "ppc64" | "ppc64le" | "powerpc64le" => "powerpc64",
        other => other,
    };
    if KNOWN_ARCHITECTURES.contains(&canonical) {
        Ok(canonical.to_owned())
    } else {
        bail!(
            "{}",
            fusion_i18n::t!(
                "unknown architecture {name:?}; use one of: {}",
                "arquitectura desconocida {name:?}; usa una de estas: {}",
                KNOWN_ARCHITECTURES.join(", ")
            )
        )
    }
}

fn collect_from_sources(
    paths: &SystemPaths,
    network_interfaces: Vec<NetworkInterface>,
    primary_local_ip: Option<String>,
    master_latency_ms: Option<f64>,
    previous_cpu_times: &mut Option<(u64, u64)>,
) -> Result<HardwareSnapshot> {
    let cpu_info_path = paths.proc_root.join("cpuinfo");
    let cpu_info = fs::read_to_string(&cpu_info_path)
        .with_context(|| format!("reading {}", cpu_info_path.display()))?;
    let stat_path = paths.proc_root.join("stat");
    let stat = fs::read_to_string(&stat_path)
        .with_context(|| format!("reading {}", stat_path.display()))?;
    let meminfo_path = paths.proc_root.join("meminfo");
    let meminfo = fs::read_to_string(&meminfo_path)
        .with_context(|| format!("reading {}", meminfo_path.display()))?;

    let (total, idle) = parse_cpu_times(&stat)?;
    let utilization_percent = previous_cpu_times.and_then(|(old_total, old_idle)| {
        let total_delta = total.checked_sub(old_total)?;
        let idle_delta = idle.checked_sub(old_idle)?;
        if total_delta == 0 {
            return None;
        }
        Some((total_delta.saturating_sub(idle_delta) as f64 / total_delta as f64) * 100.0)
    });
    *previous_cpu_times = Some((total, idle));

    let mut cpu = parse_cpu_info(&cpu_info)?;
    cpu.utilization_percent = utilization_percent;
    cpu.max_frequency_mhz = read_frequency_mhz(&paths.sys_root);
    cpu.temperature_celsius = read_cpu_temperature(&paths.sys_root);
    (cpu.load_average_1, cpu.load_average_5, cpu.load_average_15) =
        read_load_average(&paths.proc_root);

    Ok(HardwareSnapshot {
        observed_unix_ms: unix_time_ms()?,
        cpu,
        memory: parse_memory_info(&meminfo)?,
        network_interfaces,
        primary_local_ip,
        master_latency_ms: master_latency_ms
            .filter(|latency| latency.is_finite() && *latency >= 0.0),
        gpus: Vec::new(),
    })
}

fn parse_cpu_info(contents: &str) -> Result<CpuCapabilities> {
    let mut vendor = None;
    let mut model = None;
    let mut flags = None;
    let mut logical_threads = 0_u32;
    let mut physical_cores = BTreeSet::new();
    let mut socket_core_counts = BTreeMap::<String, u32>::new();
    let mut fallback_core_count = None;

    for block in contents.split("\n\n") {
        let mut physical_id = None;
        let mut core_id = None;
        for line in block.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            match key {
                "processor" => logical_threads = logical_threads.saturating_add(1),
                "vendor_id" | "CPU implementer" if vendor.is_none() => {
                    vendor = Some(value.to_owned())
                }
                "model name" | "Hardware" | "Processor" if model.is_none() => {
                    model = Some(value.to_owned())
                }
                "flags" if flags.is_none() => flags = Some(value.to_owned()),
                "physical id" => physical_id = Some(value.to_owned()),
                "core id" => core_id = Some(value.to_owned()),
                "cpu cores" => {
                    if let Ok(count) = value.parse::<u32>() {
                        fallback_core_count = Some(
                            fallback_core_count.map_or(count, |current: u32| current.max(count)),
                        );
                    }
                }
                _ => {}
            }
        }
        if let (Some(socket), Some(core)) = (physical_id.as_ref(), core_id.as_ref()) {
            physical_cores.insert((socket.clone(), core.clone()));
        }
        if let Some(socket) = physical_id {
            if let Some(core_count) = fallback_core_count {
                socket_core_counts
                    .entry(socket)
                    .and_modify(|count| *count = (*count).max(core_count))
                    .or_insert(core_count);
            }
        }
    }

    if logical_threads == 0 {
        logical_threads = std::thread::available_parallelism()
            .with_context(|| {
                fusion_i18n::t!(
                    "CPU topology is unavailable",
                    "no se puede leer la topología de la CPU"
                )
            })?
            .get()
            .try_into()
            .with_context(|| {
                fusion_i18n::t!(
                    "logical CPU count exceeds supported range",
                    "el número de CPU lógicas pasa del rango admitido"
                )
            })?;
    }
    if physical_cores.is_empty() && !socket_core_counts.is_empty() {
        let count = socket_core_counts.values().copied().sum::<u32>();
        if count > 0 {
            physical_cores.insert(("fallback".to_owned(), count.to_string()));
        }
    }
    let physical_cores = if physical_cores.is_empty() {
        fallback_core_count
    } else {
        Some(physical_cores.len().try_into().with_context(|| {
            fusion_i18n::t!(
                "physical CPU core count exceeds supported range",
                "el número de núcleos físicos pasa del rango admitido"
            )
        })?)
    };

    Ok(CpuCapabilities {
        vendor: vendor.unwrap_or_else(|| "unknown".to_owned()),
        model: model.unwrap_or_else(|| "unknown".to_owned()),
        architecture: std::env::consts::ARCH.to_owned(),
        physical_cores,
        logical_threads,
        level: (std::env::consts::ARCH == "x86_64")
            .then(|| x86_level(flags.as_deref().unwrap_or_default()))
            .flatten(),
        ..CpuCapabilities::default()
    })
}

/// The x86-64 level (psABI) the flags of /proc/cpuinfo reach. None without
/// flags: nothing to say.
fn x86_level(flags: &str) -> Option<String> {
    let has: BTreeSet<&str> = flags.split_whitespace().collect();
    if has.is_empty() {
        return None;
    }
    // lahf_lm, pni (SSE3) and abm (LZCNT) are how Linux names them.
    let levels: [&[&str]; 3] = [
        &[
            "cx16", "lahf_lm", "popcnt", "pni", "sse4_1", "sse4_2", "ssse3",
        ],
        &[
            "avx", "avx2", "bmi1", "bmi2", "f16c", "fma", "abm", "movbe", "xsave",
        ],
        &["avx512f", "avx512bw", "avx512cd", "avx512dq", "avx512vl"],
    ];
    let reached = levels
        .iter()
        .take_while(|needed| needed.iter().all(|flag| has.contains(flag)))
        .count();
    Some(format!("x86-64-v{}", reached + 1))
}

/// Where distributions keep the names of PCI devices.
const PCI_IDS: [&str; 3] = [
    "/usr/share/hwdata/pci.ids",
    "/usr/share/misc/pci.ids",
    "/usr/share/pci.ids",
];

/// The graphics cards under /sys/class/drm. Only files the kernel keeps
/// itself are read (ids, driver, amdgpu's memory), never the card: one
/// asleep stays asleep.
fn read_gpus(sys_root: &Path, pci_ids: &[&Path]) -> Vec<Gpu> {
    let Ok(cards) = fs::read_dir(sys_root.join("class/drm")) else {
        return Vec::new();
    };
    let mut cards: Vec<PathBuf> = cards
        .flatten()
        .filter(|card| {
            let name = card.file_name();
            let name = name.to_string_lossy();
            name.strip_prefix("card").is_some_and(|number| {
                !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
            })
        })
        .map(|card| card.path().join("device"))
        .collect();
    cards.sort();
    let read = |path: PathBuf| {
        fs::read_to_string(path)
            .ok()
            .map(|text| text.trim().to_owned())
    };
    let names = pci_ids
        .iter()
        .find_map(|path| fs::read_to_string(path).ok());
    cards
        .into_iter()
        .filter_map(|device| {
            let vendor_id = read(device.join("vendor"))?;
            let device_id = read(device.join("device"))?;
            let (vendor_id, device_id) = (
                vendor_id.trim_start_matches("0x").to_lowercase(),
                device_id.trim_start_matches("0x").to_lowercase(),
            );
            let (vendor, name) = names
                .as_deref()
                .and_then(|names| pci_name(names, &vendor_id, &device_id))
                .unwrap_or_else(|| (vendor_id.clone(), device_id.clone()));
            Some(Gpu {
                vendor,
                name,
                driver: fs::read_link(device.join("driver"))
                    .ok()
                    .and_then(|link| Some(link.file_name()?.to_str()?.to_owned())),
                memory_bytes: read(device.join("mem_info_vram_total"))
                    .and_then(|bytes| bytes.parse().ok()),
            })
        })
        .collect()
}

/// The vendor's and the device's names in pci.ids ("1002  Advanced Micro
/// Devices…", then "\t1900  Phoenix…"). The vendor alone if the device is
/// not there.
fn pci_name(names: &str, vendor_id: &str, device_id: &str) -> Option<(String, String)> {
    let mut lines = names.lines().skip_while(|line| {
        line.starts_with('#') || line.starts_with('\t') || !line.starts_with(vendor_id)
    });
    let vendor = lines.next()?.get(vendor_id.len()..)?.trim().to_owned();
    let device = lines
        .take_while(|line| line.starts_with('\t') || line.starts_with('#') || line.is_empty())
        .filter(|line| !line.starts_with("\t\t"))
        .find_map(|line| line.strip_prefix('\t')?.strip_prefix(device_id))
        .map_or_else(|| device_id.to_owned(), |name| name.trim().to_owned());
    Some((vendor, device))
}

fn parse_cpu_times(contents: &str) -> Result<(u64, u64)> {
    let line = contents
        .lines()
        .find(|line| line.starts_with("cpu "))
        .with_context(|| {
            fusion_i18n::t!(
                "/proc/stat does not contain aggregate CPU counters",
                "/proc/stat no tiene los contadores totales de CPU"
            )
        })?;
    let counters = line
        .split_whitespace()
        .skip(1)
        .map(str::parse::<u64>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| {
            fusion_i18n::t!(
                "parsing aggregate CPU counters",
                "interpretando los contadores totales de CPU"
            )
        })?;
    if counters.len() < 4 {
        bail!(
            "{}",
            fusion_i18n::t!(
                "/proc/stat aggregate CPU counters are incomplete",
                "los contadores totales de CPU de /proc/stat están incompletos"
            )
        );
    }
    // Guest counters are already included in user/nice in /proc/stat.
    let total = counters
        .iter()
        .take(8)
        .copied()
        .fold(0_u64, u64::saturating_add);
    let idle = counters[3].saturating_add(counters.get(4).copied().unwrap_or_default());
    Ok((total, idle))
}

fn parse_memory_info(contents: &str) -> Result<MemoryCapabilities> {
    let mut values = BTreeMap::new();
    for line in contents.lines() {
        if let Some((key, value)) = line.split_once(':') {
            let kilobytes = value
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u64>().ok());
            if let Some(kilobytes) = kilobytes {
                values.insert(key, kilobytes.saturating_mul(1024));
            }
        }
    }
    let total_bytes = *values.get("MemTotal").with_context(|| {
        fusion_i18n::t!(
            "/proc/meminfo does not contain MemTotal",
            "/proc/meminfo no tiene MemTotal"
        )
    })?;
    let available_bytes = values
        .get("MemAvailable")
        .copied()
        .or_else(|| {
            let free = values.get("MemFree").copied()?;
            let buffers = values.get("Buffers").copied().unwrap_or_default();
            let cached = values.get("Cached").copied().unwrap_or_default();
            Some(free.saturating_add(buffers).saturating_add(cached))
        })
        .with_context(|| {
            fusion_i18n::t!(
                "/proc/meminfo does not contain available memory data",
                "/proc/meminfo no tiene datos de memoria disponible"
            )
        })?
        .min(total_bytes);
    let free_bytes = *values
        .get("MemFree")
        .with_context(|| {
            fusion_i18n::t!(
                "/proc/meminfo does not contain MemFree",
                "/proc/meminfo no tiene MemFree"
            )
        })?
        .min(&total_bytes);
    Ok(MemoryCapabilities {
        total_bytes,
        used_bytes: total_bytes.saturating_sub(available_bytes),
        available_bytes,
        free_bytes,
    })
}

fn read_frequency_mhz(sys_root: &Path) -> Option<u64> {
    let candidates = [
        sys_root.join("devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq"),
        sys_root.join("devices/system/cpu/cpu0/cpufreq/scaling_max_freq"),
    ];
    candidates
        .iter()
        .find_map(|path| fs::read_to_string(path).ok()?.trim().parse::<u64>().ok())
        .map(|kilohertz| kilohertz / 1000)
}

fn read_cpu_temperature(sys_root: &Path) -> Option<f64> {
    let thermal_zones = sys_root.join("class/thermal");
    if let Some(zones) = sorted_entries(&thermal_zones) {
        for zone in zones {
            let Ok(kind) = fs::read_to_string(zone.join("type")) else {
                continue;
            };
            if is_cpu_sensor(&kind) {
                if let Some(value) = read_millidegrees(&zone.join("temp")) {
                    return Some(value);
                }
            }
        }
    }

    let hwmon_root = sys_root.join("class/hwmon");
    for hwmon in sorted_entries(&hwmon_root).unwrap_or_default() {
        for label in sorted_entries(&hwmon).unwrap_or_default() {
            let Some(name) = label.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            // Only temp*: a fan labelled "cpu_fan" read 2400 RPM as 2.4 °C.
            let Some(sensor) = name
                .strip_suffix("_label")
                .filter(|sensor| sensor.starts_with("temp"))
            else {
                continue;
            };
            let Ok(label_name) = fs::read_to_string(&label) else {
                continue;
            };
            if !is_cpu_sensor(&label_name) {
                continue;
            }
            let input = hwmon.join(format!("{sensor}_input"));
            if let Some(value) = read_millidegrees(&input) {
                return Some(value);
            }
        }
    }
    None
}

fn sorted_entries(path: &Path) -> Option<Vec<PathBuf>> {
    let mut entries = fs::read_dir(path)
        .ok()?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    entries.sort();
    Some(entries)
}

fn read_millidegrees(path: &Path) -> Option<f64> {
    let milli_celsius = fs::read_to_string(path).ok()?.trim().parse::<f64>().ok()?;
    let celsius = milli_celsius / 1000.0;
    (celsius.is_finite() && (-20.0..=150.0).contains(&celsius)).then_some(celsius)
}

fn is_cpu_sensor(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["cpu", "package", "pkg", "soc", "core", "tctl", "tdie"]
        .iter()
        .any(|needle| name.contains(needle))
}

fn read_load_average(proc_root: &Path) -> (Option<f64>, Option<f64>, Option<f64>) {
    let Ok(loadavg) = fs::read_to_string(proc_root.join("loadavg")) else {
        return (None, None, None);
    };
    let mut values = loadavg
        .split_whitespace()
        .take(3)
        .map(str::parse::<f64>)
        .map(|value| value.ok().filter(|value| value.is_finite()));
    (
        values.next().flatten(),
        values.next().flatten(),
        values.next().flatten(),
    )
}

fn collect_network_interfaces(sys_root: &Path) -> Result<Vec<NetworkInterface>> {
    let interfaces_path = sys_root.join("class/net");
    let mut interfaces = BTreeMap::<String, NetworkInterface>::new();
    for interface in if_addrs::get_if_addrs().with_context(|| {
        fusion_i18n::t!(
            "enumerating network interfaces",
            "enumerando las interfaces de red"
        )
    })? {
        let entry = interfaces
            .entry(interface.name.clone())
            .or_insert_with(|| NetworkInterface {
                name: interface.name.clone(),
                connection_type: classify_interface(&interface.name, &sys_root.join("class/net")),
                is_up: read_interface_state(&sys_root.join("class/net").join(&interface.name)),
                speed_mbps: read_interface_speed(&sys_root.join("class/net").join(&interface.name)),
                ..NetworkInterface::default()
            });
        entry.addresses.push(interface.ip().to_string());
    }
    if interfaces.is_empty() && interfaces_path.exists() {
        for path in sorted_entries(&interfaces_path).unwrap_or_default() {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            interfaces.insert(
                name.to_owned(),
                NetworkInterface {
                    name: name.to_owned(),
                    connection_type: classify_interface(name, &interfaces_path),
                    is_up: read_interface_state(&path),
                    speed_mbps: read_interface_speed(&path),
                    ..NetworkInterface::default()
                },
            );
        }
    }
    for interface in interfaces.values_mut() {
        interface.addresses.sort();
        interface.addresses.dedup();
    }
    Ok(interfaces.into_values().collect())
}

fn classify_interface(name: &str, interfaces_path: &Path) -> ConnectionType {
    let path = interfaces_path.join(name);
    if name == "lo"
        || fs::read_to_string(path.join("type")).is_ok_and(|value| value.trim() == "772")
    {
        ConnectionType::Loopback
    } else if name.starts_with("wl") || path.join("wireless").exists() {
        ConnectionType::Wifi
    } else if name.starts_with("en") || name.starts_with("eth") {
        ConnectionType::Ethernet
    } else {
        ConnectionType::Other
    }
}

fn read_interface_state(path: &Path) -> bool {
    fs::read_to_string(path.join("operstate"))
        .is_ok_and(|state| matches!(state.trim(), "up" | "unknown"))
}

fn read_interface_speed(path: &Path) -> Option<u64> {
    fs::read_to_string(path.join("speed"))
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|speed| *speed > 0)
}

fn local_ip_for_master(master: Option<SocketAddr>) -> Option<String> {
    let master = master?;
    let wildcard = match master.ip() {
        IpAddr::V4(_) => "0.0.0.0:0",
        IpAddr::V6(_) => "[::]:0",
    };
    let socket = UdpSocket::bind(wildcard).ok()?;
    socket.connect(master).ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

fn unix_time_ms() -> Result<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .with_context(|| {
            fusion_i18n::t!(
                "system clock is before the Unix epoch",
                "el reloj del sistema está antes de 1970"
            )
        })?
        .as_millis()
        .try_into()
        .with_context(|| {
            fusion_i18n::t!(
                "system clock timestamp exceeds supported range",
                "la hora del sistema pasa del rango admitido"
            )
        })
}

#[cfg(test)]
mod c12_tests {
    use super::*;

    #[test]
    fn the_instruction_level_is_the_highest_whole_one() {
        assert_eq!(x86_level(""), None);
        assert_eq!(x86_level("fpu sse2").as_deref(), Some("x86-64-v1"));
        let v2 = "cx16 lahf_lm popcnt pni sse4_1 sse4_2 ssse3";
        assert_eq!(x86_level(v2).as_deref(), Some("x86-64-v2"));
        let v3 = format!("{v2} avx avx2 bmi1 bmi2 f16c fma abm movbe xsave");
        assert_eq!(x86_level(&v3).as_deref(), Some("x86-64-v3"));
        // AVX-512 without v3 is not v4.
        let odd = format!("{v2} avx512f avx512bw avx512cd avx512dq avx512vl");
        assert_eq!(x86_level(&odd).as_deref(), Some("x86-64-v2"));
        let v4 = format!("{v3} avx512f avx512bw avx512cd avx512dq avx512vl");
        assert_eq!(x86_level(&v4).as_deref(), Some("x86-64-v4"));
    }

    #[test]
    fn graphics_cards_are_named_from_pci_ids_and_left_asleep() -> Result<()> {
        let root = tempfile::tempdir()?;
        let card = |name: &str, vendor: &str, device: &str, driver: Option<&str>| -> Result<()> {
            let dir = root.path().join("class/drm").join(name).join("device");
            fs::create_dir_all(&dir)?;
            fs::write(dir.join("vendor"), format!("{vendor}\n"))?;
            fs::write(dir.join("device"), format!("{device}\n"))?;
            if let Some(driver) = driver {
                std::os::unix::fs::symlink(
                    format!("../../bus/pci/drivers/{driver}"),
                    dir.join("driver"),
                )?;
            }
            Ok(())
        };
        card("card1", "0x10de", "0x2d99", Some("nvidia"))?;
        card("card0", "0x1002", "0x1900", Some("amdgpu"))?;
        fs::write(
            root.path()
                .join("class/drm/card0/device/mem_info_vram_total"),
            "536870912\n",
        )?;
        // Connectors are not cards.
        fs::create_dir_all(root.path().join("class/drm/card0-eDP-1"))?;
        let ids = root.path().join("pci.ids");
        fs::write(
            &ids,
            "# comment\n1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\t1900  Phoenix3\n\t\t1043 1234  Some laptop\n\
             10de  NVIDIA Corporation\n\t2d98  Another\n",
        )?;
        let gpus = read_gpus(root.path(), &[Path::new("/no/such/pci.ids"), &ids]);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].vendor, "Advanced Micro Devices, Inc. [AMD/ATI]");
        assert_eq!(gpus[0].name, "Phoenix3");
        assert_eq!(gpus[0].driver.as_deref(), Some("amdgpu"));
        assert_eq!(gpus[0].memory_bytes, Some(536_870_912));
        // A device pci.ids does not know yet: its id.
        assert_eq!(
            (gpus[1].vendor.as_str(), gpus[1].name.as_str()),
            ("NVIDIA Corporation", "2d99")
        );
        assert_eq!(gpus[1].memory_bytes, None);
        // Without pci.ids, ids only.
        let bare = read_gpus(root.path(), &[]);
        assert_eq!(
            (bare[0].vendor.as_str(), bare[0].name.as_str()),
            ("1002", "1900")
        );
        assert!(read_gpus(&root.path().join("none"), &[]).is_empty());
        Ok(())
    }

    #[test]
    fn a_snapshot_from_an_older_worker_still_reads() -> Result<()> {
        let old: HardwareSnapshot = serde_json::from_str(
            r#"{"observed_unix_ms":1,"cpu":{"vendor":"v","model":"m","architecture":"x86_64","physical_cores":null,"logical_threads":4,"max_frequency_mhz":null,"utilization_percent":null,"temperature_celsius":null,"load_average_1":null,"load_average_5":null,"load_average_15":null},"memory":{"total_bytes":1,"used_bytes":0,"available_bytes":1,"free_bytes":1},"network_interfaces":[],"primary_local_ip":null,"master_latency_ms":null}"#,
        )?;
        assert!(old.gpus.is_empty() && old.cpu.level.is_none());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_facts_come_from_proc() -> Result<()> {
        let proc_root = tempfile::tempdir()?;
        fs::write(
            proc_root.path().join("cpuinfo"),
            "processor\t: 0\nmodel name\t: Test CPU\n\nprocessor\t: 1\nmodel name\t: Test CPU\n",
        )?;
        fs::write(
            proc_root.path().join("meminfo"),
            "MemTotal: 2048 kB\nMemFree: 512 kB\nMemAvailable: 1024 kB\n",
        )?;
        let facts = HostFacts::read_from(proc_root.path())?;
        assert_eq!(facts.logical_threads, 2);
        assert_eq!(facts.available_memory_bytes, 1024 * 1024);
        assert_eq!(facts.architecture, std::env::consts::ARCH);
        Ok(())
    }

    #[test]
    fn architecture_aliases_are_normalized_and_typos_refused() -> Result<()> {
        assert_eq!(normalize_architecture("x86_64")?, "x86_64");
        assert_eq!(normalize_architecture("AMD64")?, "x86_64");
        assert_eq!(normalize_architecture("arm64")?, "aarch64");
        assert!(normalize_architecture("x86_46").is_err());
        assert!(normalize_architecture("").is_err());
        assert!(KNOWN_ARCHITECTURES.contains(&std::env::consts::ARCH));
        Ok(())
    }

    #[test]
    fn parses_cpu_ram_and_optional_values_from_simulated_proc_and_sys() -> Result<()> {
        let root = tempfile::tempdir()?;
        let proc_root = root.path().join("proc");
        let sys_root = root.path().join("sys");
        fs::create_dir_all(&proc_root)?;
        fs::create_dir_all(sys_root.join("devices/system/cpu/cpu0/cpufreq"))?;
        fs::create_dir_all(sys_root.join("class/thermal/thermal_zone0"))?;
        fs::write(
            proc_root.join("cpuinfo"),
            "processor : 0\nvendor_id : GenuineIntel\nmodel name : Simulated CPU\nphysical id : 0\ncore id : 0\ncpu cores : 2\n\nprocessor : 1\nvendor_id : GenuineIntel\nmodel name : Simulated CPU\nphysical id : 0\ncore id : 1\ncpu cores : 2\n",
        )?;
        fs::write(proc_root.join("stat"), "cpu 100 0 50 850 0 0 0 0 100 100\n")?;
        fs::write(
            proc_root.join("meminfo"),
            "MemTotal: 1048576 kB\nMemFree: 262144 kB\nMemAvailable: 524288 kB\n",
        )?;
        fs::write(proc_root.join("loadavg"), "1.25 0.75 0.50 1/100 10\n")?;
        fs::write(
            sys_root.join("devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq"),
            "3200000\n",
        )?;
        fs::write(
            sys_root.join("class/thermal/thermal_zone0/type"),
            "x86_pkg_temp\n",
        )?;
        fs::write(sys_root.join("class/thermal/thermal_zone0/temp"), "45000\n")?;

        let paths = SystemPaths {
            proc_root,
            sys_root,
        };
        let mut previous = None;
        let network = vec![NetworkInterface {
            name: "eth-test".to_owned(),
            addresses: vec!["192.0.2.10".to_owned()],
            connection_type: ConnectionType::Ethernet,
            speed_mbps: Some(1000),
            is_up: true,
        }];
        let first = collect_from_sources(
            &paths,
            network.clone(),
            Some("192.0.2.10".to_owned()),
            Some(2.5),
            &mut previous,
        )?;
        assert_eq!(first.cpu.vendor, "GenuineIntel");
        assert_eq!(first.cpu.model, "Simulated CPU");
        assert_eq!(first.cpu.physical_cores, Some(2));
        assert_eq!(first.cpu.logical_threads, 2);
        assert_eq!(first.cpu.max_frequency_mhz, Some(3200));
        assert_eq!(first.cpu.utilization_percent, None);
        assert_eq!(first.cpu.temperature_celsius, Some(45.0));
        assert_eq!(first.memory.total_bytes, 1_073_741_824);
        assert_eq!(first.memory.available_bytes, 536_870_912);
        assert_eq!(first.memory.used_bytes, 536_870_912);
        assert_eq!(first.cpu.load_average_1, Some(1.25));
        assert_eq!(first.network_interfaces, network);
        assert_eq!(first.primary_local_ip.as_deref(), Some("192.0.2.10"));

        fs::write(
            paths.proc_root.join("stat"),
            "cpu 200 0 100 900 0 0 0 0 200 200\n",
        )?;
        let second = collect_from_sources(&paths, Vec::new(), None, None, &mut previous)?;
        assert_eq!(second.cpu.utilization_percent, Some(75.0));
        assert_eq!(second.cpu.temperature_celsius, Some(45.0));
        Ok(())
    }

    #[test]
    fn a_cpu_fan_is_not_read_as_the_cpu_temperature() -> Result<()> {
        // As on the ASUS: asus hwmon sorts before k10temp and labels a fan "cpu_fan".
        let sys_root = tempfile::tempdir()?;
        let fan = sys_root.path().join("class/hwmon/hwmon11");
        let k10temp = sys_root.path().join("class/hwmon/hwmon8");
        fs::create_dir_all(&fan)?;
        fs::create_dir_all(&k10temp)?;
        fs::write(fan.join("fan1_label"), "cpu_fan\n")?;
        fs::write(fan.join("fan1_input"), "2400\n")?;
        fs::write(k10temp.join("temp1_label"), "Tctl\n")?;
        fs::write(k10temp.join("temp1_input"), "38750\n")?;
        assert_eq!(read_cpu_temperature(sys_root.path()), Some(38.75));
        Ok(())
    }

    #[test]
    fn unavailable_optional_hardware_data_stays_absent() -> Result<()> {
        let root = tempfile::tempdir()?;
        let proc_root = root.path().join("proc");
        let sys_root = root.path().join("sys");
        fs::create_dir_all(&proc_root)?;
        fs::create_dir_all(&sys_root)?;
        fs::write(
            proc_root.join("cpuinfo"),
            "processor : 0\nmodel name : minimal\n",
        )?;
        fs::write(proc_root.join("stat"), "cpu 10 0 10 80\n")?;
        fs::write(
            proc_root.join("meminfo"),
            "MemTotal: 1000 kB\nMemFree: 100 kB\n",
        )?;

        let mut previous = None;
        let snapshot = collect_from_sources(
            &SystemPaths {
                proc_root,
                sys_root,
            },
            Vec::new(),
            None,
            Some(f64::NAN),
            &mut previous,
        )?;
        assert_eq!(snapshot.cpu.max_frequency_mhz, None);
        assert_eq!(snapshot.cpu.temperature_celsius, None);
        assert_eq!(snapshot.cpu.load_average_1, None);
        assert_eq!(snapshot.master_latency_ms, None);
        assert_eq!(snapshot.memory.available_bytes, snapshot.memory.free_bytes);
        Ok(())
    }
}
