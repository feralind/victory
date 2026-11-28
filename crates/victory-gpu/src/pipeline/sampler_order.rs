//! Replay the driver's static-sampler registrations before making real root signatures.
//! Based on fxceless/victory-fork 9e90746 and elaboratecl/VIctory-AMD-4K 0b75d2d.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

const FILE: &str = "static-samplers.txt";
const LIMIT: usize = 1024;
type Key = [u32; 13];

/// VICTORY_SAMPLER_ORDER=1 replays the registration order from disk. Default off.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SAMPLER_ORDER").is_some_and(|s| s == "1"))
}

static NEW: AtomicU64 = AtomicU64::new(0);

pub(super) fn new_count() -> u64 {
    NEW.load(Ordering::Relaxed)
}

fn key(s: &D3D12_STATIC_SAMPLER_DESC) -> Key {
    [
        s.Filter.0 as u32,
        s.AddressU.0 as u32,
        s.AddressV.0 as u32,
        s.AddressW.0 as u32,
        s.MipLODBias.to_bits(),
        s.MaxAnisotropy,
        s.ComparisonFunc.0 as u32,
        s.BorderColor.0 as u32,
        s.MinLOD.to_bits(),
        s.MaxLOD.to_bits(),
        s.ShaderRegister,
        s.RegisterSpace,
        s.ShaderVisibility.0 as u32,
    ]
}

fn description(k: Key) -> D3D12_STATIC_SAMPLER_DESC {
    D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER(k[0] as i32),
        AddressU: D3D12_TEXTURE_ADDRESS_MODE(k[1] as i32),
        AddressV: D3D12_TEXTURE_ADDRESS_MODE(k[2] as i32),
        AddressW: D3D12_TEXTURE_ADDRESS_MODE(k[3] as i32),
        MipLODBias: f32::from_bits(k[4]),
        MaxAnisotropy: k[5],
        ComparisonFunc: D3D12_COMPARISON_FUNC(k[6] as i32),
        BorderColor: D3D12_STATIC_BORDER_COLOR(k[7] as i32),
        MinLOD: f32::from_bits(k[8]),
        MaxLOD: f32::from_bits(k[9]),
        ShaderRegister: k[10],
        RegisterSpace: k[11],
        ShaderVisibility: D3D12_SHADER_VISIBILITY(k[12] as i32),
    }
}

fn line(key: &Key) -> String {
    key.iter()
        .map(|n| format!("{n:x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse(line: &str) -> Option<Key> {
    let mut words = line.split_ascii_whitespace();
    let mut key = [0; 13];
    for n in &mut key {
        *n = u32::from_str_radix(words.next()?, 16).ok()?;
    }
    words.next().is_none().then_some(key)
}

fn single_root(device: &ID3D12Device, key: Key) -> windows::core::Result<ID3D12RootSignature> {
    let sampler = description(key);
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumStaticSamplers: 1,
                pStaticSamplers: &sampler,
                ..Default::default()
            },
        },
    };
    // SAFETY: the descriptor points to the live sampler. The resulting
    // byte slice is used with its blob still alive.
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None)?;
        let blob = blob.ok_or_else(windows::core::Error::empty)?;
        let bytes =
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes)
    }
}

struct Registrations {
    // Keep the device pointer used as the map key valid for this process.
    _device: ID3D12Device,
    roots: Vec<ID3D12RootSignature>,
    next: usize,
}

// SAFETY: D3D12 root signatures are free-threaded, and the mutex owns them.
unsafe impl Send for Registrations {}

struct Order {
    keys: Vec<Key>,
    known: HashSet<Key>,
    devices: HashMap<usize, Registrations>,
    file: Option<PathBuf>,
    warned_limit: bool,
}

fn read_order(text: &str) -> (Vec<Key>, HashSet<Key>) {
    let mut known = HashSet::new();
    let keys = text
        .lines()
        .filter_map(parse)
        .filter(|key| known.insert(*key))
        .take(LIMIT)
        .collect();
    (keys, known)
}

impl Order {
    fn open() -> Self {
        let file = super::library::folder().map(|dir| super::library::host_folder(&dir).join(FILE));
        let text =
            file.as_deref()
                .map_or_else(String::new, |path| match std::fs::read_to_string(path) {
                    Ok(text) => text,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                    Err(e) => {
                        tracing::warn!(error = %e, "static sampler order could not be read");
                        String::new()
                    }
                });
        let (keys, known) = read_order(&text);
        Self {
            keys,
            known,
            devices: HashMap::new(),
            file,
            warned_limit: false,
        }
    }

    fn register(&mut self, device: &ID3D12Device, samplers: &[D3D12_STATIC_SAMPLER_DESC]) {
        let first_on_device = !self.devices.contains_key(&(device.as_raw() as usize));
        let registration = self
            .devices
            .entry(device.as_raw() as usize)
            .or_insert_with(|| Registrations {
                _device: device.clone(),
                roots: Vec::new(),
                next: 0,
            });
        if first_on_device || registration.next < self.keys.len() {
            let began = std::time::Instant::now();
            let pending = &self.keys[registration.next..];
            let refused = pending
                .iter()
                .filter(|&&key| !keep(device, registration, key))
                .count();
            registration.next = self.keys.len();
            tracing::info!(
                listed = pending.len(),
                refused,
                ms = began.elapsed().as_secs_f64() * 1e3,
                "static sampler order replayed"
            );
        }
        let first = self.keys.len();
        for key in samplers.iter().map(key) {
            if self.known.contains(&key) {
                continue;
            }
            if self.keys.len() >= LIMIT {
                if !self.warned_limit {
                    self.warned_limit = true;
                    tracing::warn!(LIMIT, "static sampler order list is full");
                }
                break;
            }
            if keep(device, registration, key) {
                self.known.insert(key);
                self.keys.push(key);
            }
        }
        registration.next = self.keys.len();
        let added = &self.keys[first..];
        if !added.is_empty() {
            NEW.fetch_add(added.len() as u64, Ordering::Relaxed);
            if let Some(file) = &self.file
                && let Err(e) = append(file, added)
            {
                tracing::warn!(error = %e, "static sampler order could not be saved");
            }
        }
    }
}

fn keep(device: &ID3D12Device, registration: &mut Registrations, key: Key) -> bool {
    match single_root(device, key) {
        Ok(root) => {
            registration.roots.push(root);
            true
        }
        Err(e) => {
            tracing::warn!(error = %e, sampler = %line(&key), "static sampler registration refused");
            false
        }
    }
}

fn append(path: &Path, keys: &[Key]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Start with a newline so a torn last record cannot absorb this batch.
    let mut text = String::from("\n");
    for key in keys {
        text.push_str(&line(key));
        text.push('\n');
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(text.as_bytes())
}

pub(crate) fn before(device: &ID3D12Device, samplers: &[D3D12_STATIC_SAMPLER_DESC]) {
    if samplers.is_empty() || !on() {
        return;
    }
    static ORDER: Mutex<Option<Order>> = Mutex::new(None);
    ORDER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Order::open)
        .register(device, samplers);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_order_registers_a_single_sampler_on_warp() {
        let Some(device) = crate::inplace::tests::warp() else {
            return;
        };
        let key = [0x15, 3, 3, 1, 0, 16, 4, 0, 0, f32::MAX.to_bits(), 2, 3, 5];
        assert!(single_root(&device, key).is_ok());
    }

    #[test]
    fn sampler_order_round_trips_and_keeps_first_occurrence() {
        let a = [
            0x15,
            3,
            3,
            3,
            0.5f32.to_bits(),
            8,
            4,
            0,
            0,
            f32::MAX.to_bits(),
            3,
            2,
            0,
        ];
        let mut b = a;
        b[10] = 4;
        let text = format!("{}\ninvalid\n{}\n{}\n1 2\n", line(&b), line(&a), line(&b));
        let (keys, known) = read_order(&text);
        assert_eq!(keys, [b, a]);
        assert_eq!(known.len(), 2);
        assert_eq!(key(&description(a)), a);
    }
}
