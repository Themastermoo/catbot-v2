//! Shared GPU VRAM lease contract (`gpu.lease/v1`) and deterministic in-memory coordinator.
//!
//! Coordinates heterogeneous multi-GPU hardware (for example, 16 GB AMD + 8 GB NVIDIA)
//! across local LLMs, VLMs, and out-of-process Studio expansions such as ComfyUI.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub const CONTRACT: &str = "gpu.lease/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GpuVendor {
    Amd,
    Nvidia,
    Intel,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuDevice {
    pub id: String,
    pub vendor: GpuVendor,
    pub name: String,
    pub total_vram_mb: u64,
    /// Safety headroom never allocated to leases.
    pub reserved_headroom_mb: u64,
}

impl GpuDevice {
    pub fn allocatable_vram_mb(&self) -> u64 {
        self.total_vram_mb.saturating_sub(self.reserved_headroom_mb)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseRequest {
    pub holder: String,
    pub purpose: String,
    pub preferred_gpu_id: Option<String>,
    pub vram_mb: u64,
    pub exclusive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseGrant {
    pub lease_id: Uuid,
    pub gpu_id: String,
    pub holder: String,
    pub vram_mb: u64,
    pub exclusive: bool,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum GpuLeaseError {
    #[error("requested GPU '{0}' was not found")]
    UnknownGpu(String),
    #[error("insufficient free VRAM for {requested_mb} MB request")]
    InsufficientVram { requested_mb: u64 },
    #[error("unknown lease id: {0}")]
    UnknownLease(Uuid),
}

pub trait GpuLeasePort: Send + Sync {
    fn devices(&self) -> Vec<GpuDevice>;
    fn acquire(&self, req: LeaseRequest) -> Result<LeaseGrant, GpuLeaseError>;
    fn release(&self, lease_id: Uuid) -> Result<(), GpuLeaseError>;
    fn active_leases(&self) -> Vec<LeaseGrant>;
}

/// Thread-safe VRAM lease scheduler that prevents silent OOM/RAM spill across GPUs.
pub struct InMemoryGpuBroker {
    devices: BTreeMap<String, GpuDevice>,
    leases: Mutex<BTreeMap<Uuid, LeaseGrant>>,
}

impl InMemoryGpuBroker {
    pub fn new(devices: Vec<GpuDevice>) -> Self {
        let map = devices.into_iter().map(|d| (d.id.clone(), d)).collect();
        Self {
            devices: map,
            leases: Mutex::new(BTreeMap::new()),
        }
    }

    fn used_on(&self, leases: &BTreeMap<Uuid, LeaseGrant>, gpu_id: &str) -> (u64, bool) {
        let mut used = 0u64;
        let mut has_exclusive = false;
        for l in leases.values().filter(|l| l.gpu_id == gpu_id) {
            used = used.saturating_add(l.vram_mb);
            if l.exclusive {
                has_exclusive = true;
            }
        }
        (used, has_exclusive)
    }
}

impl GpuLeasePort for InMemoryGpuBroker {
    fn devices(&self) -> Vec<GpuDevice> {
        self.devices.values().cloned().collect()
    }

    fn acquire(&self, req: LeaseRequest) -> Result<LeaseGrant, GpuLeaseError> {
        let mut leases = self.leases.lock().unwrap();
        let candidates: Vec<&GpuDevice> = if let Some(ref gpu_id) = req.preferred_gpu_id {
            let dev = self
                .devices
                .get(gpu_id)
                .ok_or_else(|| GpuLeaseError::UnknownGpu(gpu_id.clone()))?;
            vec![dev]
        } else {
            // Prefer the smallest card that cleanly fits the request, preserving large VRAM for heavy jobs.
            let mut devs: Vec<&GpuDevice> = self.devices.values().collect();
            devs.sort_by_key(|d| d.allocatable_vram_mb());
            devs
        };

        for dev in candidates {
            let (used, has_exclusive) = self.used_on(&leases, &dev.id);
            if has_exclusive || (req.exclusive && used > 0) {
                continue;
            }
            let free = dev.allocatable_vram_mb().saturating_sub(used);
            if free >= req.vram_mb {
                let grant = LeaseGrant {
                    lease_id: Uuid::new_v4(),
                    gpu_id: dev.id.clone(),
                    holder: req.holder,
                    vram_mb: req.vram_mb,
                    exclusive: req.exclusive,
                };
                leases.insert(grant.lease_id, grant.clone());
                return Ok(grant);
            }
        }

        Err(GpuLeaseError::InsufficientVram {
            requested_mb: req.vram_mb,
        })
    }

    fn release(&self, lease_id: Uuid) -> Result<(), GpuLeaseError> {
        let mut leases = self.leases.lock().unwrap();
        leases
            .remove(&lease_id)
            .map(|_| ())
            .ok_or(GpuLeaseError::UnknownLease(lease_id))
    }

    fn active_leases(&self) -> Vec<LeaseGrant> {
        self.leases.lock().unwrap().values().cloned().collect()
    }
}

/// Discovers local AMD (Linux sysfs DRM) and NVIDIA (`nvidia-smi`) GPUs with conservative VRAM headroom.
pub fn discover_local_gpus() -> Vec<GpuDevice> {
    let mut devices = Vec::new();

    // 1. NVIDIA cards via `nvidia-smi` (if installed).
    if let Ok(out) = std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=uuid,name,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        for (idx, line) in text.lines().enumerate() {
            let parts: Vec<&str> = line.split(',').map(str::trim).collect();
            if parts.len() >= 3
                && let Ok(total_mb) = parts[2].parse::<u64>()
                && total_mb > 0
            {
                let headroom = (total_mb / 10).max(512).min(total_mb);
                devices.push(GpuDevice {
                    id: format!("nvidia-{idx}"),
                    vendor: GpuVendor::Nvidia,
                    name: parts[1].to_string(),
                    total_vram_mb: total_mb,
                    reserved_headroom_mb: headroom,
                });
            }
        }
    }

    // 2. AMD cards on Linux via `/sys/class/drm/card*/device`.
    #[cfg(target_os = "linux")]
    if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
        let mut cards: Vec<std::path::PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("card") && !n.contains('-'))
            })
            .collect();
        cards.sort();

        let mut amd_idx = 0usize;
        for card in cards {
            let dev_dir = card.join("device");
            let vendor = std::fs::read_to_string(dev_dir.join("vendor"))
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            if vendor != "0x1002" {
                continue;
            }
            let bytes = std::fs::read_to_string(dev_dir.join("mem_info_vram_total"))
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);
            if bytes == 0 {
                continue;
            }
            let total_mb = bytes / (1024 * 1024);
            let headroom = (total_mb / 10).max(512).min(total_mb);
            let label = card
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("amd");
            devices.push(GpuDevice {
                id: format!("amd-{amd_idx}"),
                vendor: GpuVendor::Amd,
                name: format!("AMD GPU ({label})"),
                total_vram_mb: total_mb,
                reserved_headroom_mb: headroom,
            });
            amd_idx += 1;
        }
    }

    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_gpu_choreography_pins_vlm_on_8gb_and_comfy_on_16gb() {
        let broker = InMemoryGpuBroker::new(vec![
            GpuDevice {
                id: "amd-0".into(),
                vendor: GpuVendor::Amd,
                name: "AMD GPU 16GB".into(),
                total_vram_mb: 16384,
                reserved_headroom_mb: 1024,
            },
            GpuDevice {
                id: "nvidia-0".into(),
                vendor: GpuVendor::Nvidia,
                name: "NVIDIA GPU 8GB".into(),
                total_vram_mb: 8192,
                reserved_headroom_mb: 768,
            },
        ]);

        // Small 4B VLM fits cleanly on the 8 GB card automatically.
        let vlm = broker
            .acquire(LeaseRequest {
                holder: "visual-critic".into(),
                purpose: "4b-vlm".into(),
                preferred_gpu_id: None,
                vram_mb: 4096,
                exclusive: false,
            })
            .unwrap();
        assert_eq!(vlm.gpu_id, "nvidia-0");

        // ComfyUI gets exclusive lease on the 16 GB card while VLM stays resident on 8 GB.
        let comfy = broker
            .acquire(LeaseRequest {
                holder: "catbot-studio".into(),
                purpose: "comfyui-render".into(),
                preferred_gpu_id: Some("amd-0".into()),
                vram_mb: 12288,
                exclusive: true,
            })
            .unwrap();
        assert_eq!(comfy.gpu_id, "amd-0");

        // A second job cannot collide on the exclusively leased 16 GB card.
        let collision = broker.acquire(LeaseRequest {
            holder: "local-coder".into(),
            purpose: "qwen-14b".into(),
            preferred_gpu_id: Some("amd-0".into()),
            vram_mb: 2048,
            exclusive: false,
        });
        assert!(matches!(collision, Err(GpuLeaseError::InsufficientVram { .. })));

        // Releasing ComfyUI frees the 16 GB card immediately.
        broker.release(comfy.lease_id).unwrap();
        let coder = broker
            .acquire(LeaseRequest {
                holder: "local-coder".into(),
                purpose: "qwen-14b".into(),
                preferred_gpu_id: Some("amd-0".into()),
                vram_mb: 10240,
                exclusive: false,
            })
            .unwrap();
        assert_eq!(coder.gpu_id, "amd-0");
    }
}
