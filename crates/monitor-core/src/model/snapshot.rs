//! 采集快照与降级模型 (DESIGN.md §5、§6)。

use serde::Serialize;
use std::time::SystemTime;

use super::ids::ProcessIdentity;

#[derive(Debug, Clone, Serialize)]
pub struct HardwareSnapshot {
    pub system: Option<SystemInfo>,
    pub host: Option<HostMetrics>,
    /// 事件时间戳 (仅展示;一切时长判定用单调时钟)。
    pub timestamp: SystemTime,
    /// 全局 CPU 使用率;`None` = 首采尚未生效 (不伪造 0，配 Degradation)。
    pub cpu_usage_percent: Option<f32>,
    pub per_core_usage: Vec<Option<f32>>,
    pub memory_total_bytes: u64,
    pub memory_used_bytes: u64,
    pub disks: Vec<DiskUsage>,
    pub networks: Vec<NetIo>,
    /// 空 Vec + 对应 Degradation 表示平台无温度数据。
    pub temperatures: Vec<Temperature>,
    /// 深度硬件采集的风扇转速。未启用 `collect-deep-hardware` 时为空。
    pub fans: Vec<FanSpeed>,
    /// 深度硬件采集的电压。Linux 为 hwmon 驱动上报的芯片引脚电压。
    pub voltages: Vec<Voltage>,
    pub degradations: Vec<Degradation>,
}

/// 风扇传感器。停止转动的实测 0 RPM 是有效读数，读取失败为 None。
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct FanSpeed {
    pub label: String,
    pub rpm: Option<f32>,
}

/// 电压传感器，以伏为单位，不推断主板电阻分压比例。
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct Voltage {
    pub label: String,
    pub volts: Option<f32>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeepSensorKind {
    Fan,
    Voltage,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorUnavailableReason {
    Unsupported,
    NoSensors,
    PermissionDenied,
    Io,
    InvalidData,
    Disabled,
    Fault,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct DiskUsage {
    pub file_system: Option<String>,
    pub read_only: Option<bool>,
    #[serde(default)]
    pub read_bytes_per_sec: Option<f64>,
    #[serde(default)]
    pub write_bytes_per_sec: Option<f64>,
    pub name: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct NetIo {
    pub mtu: Option<u64>,
    pub rx_packets_total: Option<u64>,
    pub tx_packets_total: Option<u64>,
    pub rx_errors_total: Option<u64>,
    pub tx_errors_total: Option<u64>,
    #[serde(default)]
    pub rx_bytes_per_sec: Option<f64>,
    #[serde(default)]
    pub tx_bytes_per_sec: Option<f64>,
    #[serde(default)]
    pub ips: Vec<std::net::IpAddr>,
    pub name: String,
    pub received_bytes: u64,
    pub transmitted_bytes: u64,
}

impl HardwareSnapshot {
    pub fn node_ips(&self) -> Vec<std::net::IpAddr> {
        let mut ips: Vec<_> = self
            .networks
            .iter()
            .flat_map(|net| &net.ips)
            .copied()
            .map(|ip| ip.to_canonical())
            .filter(|ip| {
                !ip.is_loopback()
                    && !ip.is_unspecified()
                    && !ip.is_multicast()
                    && !matches!(ip, std::net::IpAddr::V4(v4) if v4.is_broadcast())
            })
            .collect();
        ips.sort_unstable();
        ips.dedup();
        ips
    }
}

/// 单个温度传感器读数;`None` = 该传感器本次不可用 (不伪造)。
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct Temperature {
    pub label: String,
    pub celsius: Option<f32>,
}

/// 进程级快照 (部分刷新协议产出，DESIGN.md §6.2)。
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct ProcessSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<ProcessResources>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uptime_secs: Option<u64>,
    /// Direct Windows command-shell children for display and alert-only diagnostics.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ProcessSnapshot>,
    pub identity: ProcessIdentity,
    /// `None` = 本轮未刷新到该进程 (可能已死亡，死亡判定见 §6.2)。
    pub cpu_usage_percent: Option<f32>,
    pub memory_bytes: Option<u64>,
    pub status: Option<String>,
}

/// 机读降级枚举 (非自由文本，DESIGN.md §5)。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", content = "detail")]
pub enum Degradation {
    LoadUnavailable,
    UptimeUnavailable,
    DiskIoUnavailable,
    DisksUnavailable,
    NetworksUnavailable,
    TemperatureUnavailable {
        platform: &'static str,
    },
    TemperatureImplausible {
        label: String,
        raw: f32,
    },
    CpuFirstSample {
        note: &'static str,
    },
    CollectorInit {
        source: String,
    },
    DeepHardwareUnavailable {
        platform: &'static str,
        sensor: DeepSensorKind,
        reason: SensorUnavailableReason,
    },
    SensorRead {
        label: String,
        sensor: DeepSensorKind,
        reason: SensorUnavailableReason,
    },
}

impl Degradation {
    /// 日志/告警用短标识 (结构化字段 `degraded`)。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::LoadUnavailable => "load_unavailable",
            Self::UptimeUnavailable => "uptime_unavailable",
            Self::DiskIoUnavailable => "disk_io_unavailable",
            Self::DisksUnavailable => "disks_unavailable",
            Self::NetworksUnavailable => "networks_unavailable",
            Self::TemperatureUnavailable { .. } => "temperature_unavailable",
            Self::TemperatureImplausible { .. } => "temperature_implausible",
            Self::CpuFirstSample { .. } => "cpu_first_sample",
            Self::CollectorInit { .. } => "collector_init",
            Self::DeepHardwareUnavailable { .. } => "deep_hardware_unavailable",
            Self::SensorRead { .. } => "sensor_read",
        }
    }
}

/// Fixed-size projection for history and signed push. No device names or addresses.
#[derive(Debug, Clone, Default, Serialize, serde::Deserialize)]
#[serde(default)]
pub struct HostMetrics {
    pub net_rx_errors_total: Option<u64>,
    pub net_tx_errors_total: Option<u64>,
    pub sampled_at: Option<SystemTime>,
    pub uptime_secs: Option<u64>,
    pub load_average: Option<[f64; 3]>,
    pub cpu_percent: Option<f32>,
    pub memory_total_bytes: Option<u64>,
    pub memory_used_bytes: Option<u64>,
    pub memory_available_bytes: Option<u64>,
    pub swap_total_bytes: Option<u64>,
    pub swap_used_bytes: Option<u64>,
    pub disk_max_used_percent: Option<f64>,
    pub disk_max_read_bytes_per_sec: Option<f64>,
    pub disk_max_write_bytes_per_sec: Option<f64>,
    pub net_rx_bytes_per_sec: Option<f64>,
    pub net_tx_bytes_per_sec: Option<f64>,
    pub max_temperature_celsius: Option<f32>,
}

/// Stable machine characteristics. Never includes hostname, usernames or paths.
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct SystemInfo {
    pub os: String,
    pub os_version: Option<String>,
    pub kernel: Option<String>,
    pub arch: String,
    pub cpu_model: Option<String>,
    pub logical_cpus: usize,
    pub physical_cores: Option<usize>,
}

#[derive(Debug, Clone, Copy, Serialize, serde::Deserialize)]
pub struct ProcessResources {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_bytes: Option<u64>,
    pub virtual_memory_bytes: Option<u64>,
    pub read_bytes_total: Option<u64>,
    pub written_bytes_total: Option<u64>,
}
