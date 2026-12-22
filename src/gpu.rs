//! NVIDIA GPU querying through nvidia-smi (same source as the Python version).

use crate::config::Config;
use serde::{Deserialize, Serialize};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct GpuStats {
    pub total_mib: f64,
    pub used_mib: f64,
    pub free_mib: f64,
    pub utilization_pct: Option<f32>,
    pub temperature_c: Option<f32>,
    pub power_w: Option<f32>,
}

impl GpuStats {
    pub fn total_gib(&self) -> f64 { self.total_mib / 1024.0 }
    pub fn used_gib(&self) -> f64 { self.used_mib / 1024.0 }
    pub fn free_gib(&self) -> f64 { self.free_mib / 1024.0 }
}

pub fn query_gpu(cfg: &Config) -> Option<GpuStats> {
    let exe = cfg.resolve_nvidia_smi();
    let mut cmd = std::process::Command::new(&exe);
    cmd.args([
        "--query-gpu=memory.total,memory.used,memory.free,utilization.gpu,temperature.gpu,power.draw",
        "--format=csv,noheader,nounits",
    ]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let first = text.lines().find(|l| !l.trim().is_empty())?;
    parse_nvidia_line(first)
}

pub fn parse_nvidia_line(line: &str) -> Option<GpuStats> {
    let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
    if parts.len() < 4 { return None; }
    let parse = |s: &str| -> Option<f32> {
        s.parse::<f32>().ok().filter(|v| v.is_finite())
    };
    let total = parse(parts[0])?;
    let used = parse(parts[1])?;
    let free = parse(parts[2])?;
    Some(GpuStats {
        total_mib: total as f64,
        used_mib: used as f64,
        free_mib: free as f64,
        utilization_pct: parse(parts[3]),
        temperature_c: parts.get(4).and_then(|s| parse(s)),
        power_w: parts.get(5).and_then(|s| parse(s)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_normal_output() {
        let g = parse_nvidia_line("16376, 4031, 12345, 12, 41, 36.54").unwrap();
        assert_eq!(g.total_mib, 16376.0);
        assert_eq!(g.utilization_pct, Some(12.0));
        assert_eq!(g.temperature_c, Some(41.0));
    }

    #[test]
    fn tolerates_na_power() {
        let g = parse_nvidia_line("16376, 4031, 12345, 12, 41, [N/A]").unwrap();
        assert_eq!(g.power_w, None);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_nvidia_line("hello").is_none());
    }
}
