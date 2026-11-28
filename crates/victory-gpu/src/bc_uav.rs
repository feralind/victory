//! Companion integer UAV textures for block-compressed (BC1–BC7) UAV writes.
//!
//! Standard PC D3D12 forbids `D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS` and
//! `CreateUnorderedAccessView` on block-compressed textures (`DXGI_FORMAT_BC*`).
//! On Xbox Series hardware, titles can write compressed 4×4 blocks from compute
//! shaders via placed unordered texture views (device slot `0x238`) or BC UAVs.
//!
//! Behind `VICTORY_BC_UAV_COMPANION=1` (default off), this module implements
//! the portable D3D12 pattern:
//! - Allocate a companion `ALLOW_UNORDERED_ACCESS` `Texture2D` of
//!   `(ceil(w/4), ceil(h/4))` with `DXGI_FORMAT_R32G32_UINT` (8-byte blocks:
//!   BC1/BC4) or `DXGI_FORMAT_R32G32B32A32_UINT` (16-byte blocks: BC2/BC3/BC5/
//!   BC6H/BC7).
//! - Mirror the title's BC UAV onto the companion integer texture so compute
//!   writes land on the GPU instead of a null descriptor.
//! - After the writing dispatch and before any read (or at command-list close /
//!   next prelude), copy the written subresources from the companion into the
//!   real BC host texture via `ID3D12GraphicsCommandList::CopyTextureRegion`,
//!   creating/attaching the real BC texture lazily if its placement arrives
//!   later.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::descriptor::View;
use crate::object::This;
use crate::resource::HostTexture;

/// `DXGI_FORMAT_R32G32B32A32_UINT` (16 bytes/block: BC2, BC3, BC5, BC6H, BC7).
pub(crate) const R32G32B32A32_UINT: u32 = DXGI_FORMAT_R32G32B32A32_UINT.0 as u32;
/// `DXGI_FORMAT_R32G32_UINT` (8 bytes/block: BC1, BC4).
pub(crate) const R32G32_UINT: u32 = DXGI_FORMAT_R32G32_UINT.0 as u32;
const R32G32B32A32_TYPELESS: u32 = DXGI_FORMAT_R32G32B32A32_TYPELESS.0 as u32;
const R32G32_TYPELESS: u32 = DXGI_FORMAT_R32G32_TYPELESS.0 as u32;

/// `D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING` (0x1688 = 5768).
/// Placed `0x238` records captured from the title carry this value in `desc[2]`
/// (the SRV component-mapping word) with `MostDetailedMip` in `desc[4]`.
const SRV_DEFAULT_MAPPING: u32 = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;

/// Whether block-compressed UAV companion textures are enabled.
/// `VICTORY_BC_UAV_COMPANION=1`: allocate `(ceil(w/4), ceil(h/4))`
/// `R32G32_UINT` / `R32G32B32A32_UINT` companion UAV textures for BC1–BC7 UAVs
/// and `CopyTextureRegion` into the real BC texture after dispatches and before
/// reads. Default off.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BC_UAV_COMPANION").is_some_and(|v| v == "1"))
}

/// Runtime counters for BC UAV companion diagnostics:
/// `[companions_made, copies, still_null, still_null_zero_address]`.
pub(crate) static COUNTERS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(crate) fn stats() -> [u64; 4] {
    [
        COUNTERS[0].load(Ordering::Relaxed),
        COUNTERS[1].load(Ordering::Relaxed),
        COUNTERS[2].load(Ordering::Relaxed),
        COUNTERS[3].load(Ordering::Relaxed),
    ]
}

/// Companion integer DXGI format and bytes-per-block for a block-compressed
/// DXGI format (`BC1`..`BC7`). Returns `None` for non-BC formats.
pub(crate) fn companion_format(format: u32) -> Option<(u32, u64)> {
    match crate::resource::pc_format(format) {
        // 8-byte 4x4 blocks: BC1 (70..=72), BC4 (79..=81).
        70..=72 | 79..=81 => Some((R32G32_UINT, 8)),
        // 16-byte 4x4 blocks: BC2 (73..=75), BC3 (76..=78), BC5 (82..=84),
        // BC6H (94..=96), BC7 (97..=99).
        73..=78 | 82..=84 | 94..=99 => Some((R32G32B32A32_UINT, 16)),
        _ => None,
    }
}

/// Companion `(width, height, mip_levels)` for a BC 2D texture of
/// `(bc_width, bc_height, bc_mips)`.
///
/// D3D12 caps a texture's mip chain at `floor(log2(max(w, h))) + 1`. Because
/// the companion has dimensions `(ceil(w/4), ceil(h/4))`, its maximum valid mip
/// count is 2 fewer than a full BC chain (stopping at the 4×4 BC mip = 1×1
/// companion mip; 2×2 and 1×1 tail mips exceed `max_mips` of the companion).
pub(crate) fn companion_dims(bc_width: u64, bc_height: u32, bc_mips: u16) -> Option<(u64, u32, u16)> {
    if bc_width == 0 || bc_height == 0 {
        return None;
    }
    let comp_w = bc_width.div_ceil(4).max(1);
    let comp_h = bc_height.div_ceil(4).max(1);
    let max_bc_mips = (bc_width.max(u64::from(bc_height)).ilog2() + 1) as u16;
    let max_comp_mips = (comp_w.max(u64::from(comp_h)).ilog2() + 1) as u16;
    let req_mips = if bc_mips == 0 { max_bc_mips } else { bc_mips };
    let comp_mips = req_mips.min(max_comp_mips).max(1);
    Some((comp_w, comp_h, comp_mips))
}

/// Whether mip `mip` of a BC texture `(bc_width, bc_height)` has the exact same
/// 4×4 block grid dimensions as mip `mip` of a companion texture
/// `(comp_width, comp_height)` for `CopyTextureRegion`.
pub(crate) fn mip_dims_match(
    bc_width: u64,
    bc_height: u32,
    comp_width: u64,
    comp_height: u32,
    mip: u32,
) -> bool {
    let shift = mip.min(63);
    let bw = (bc_width >> shift).max(1);
    let bh = (bc_height >> mip.min(31)).max(1);
    let cw = (comp_width >> shift).max(1);
    let ch = (comp_height >> mip.min(31)).max(1);
    bw.div_ceil(4) == cw && bh.div_ceil(4) == ch
}

/// Why a placed BC texture UAV could not be backed by a companion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NullReason {
    /// Resource is not a block-compressed texture (let other paths handle it).
    NotBc,
    /// Placement address (`desc[10..12]`) is zero: the view's resource memory
    /// has not been bound yet.
    ZeroAddress { tail_nonzero: bool },
    /// Unsupported dimension, sample count, view format, or mip slice.
    UnsupportedShape,
}

/// Validated plan for creating/binding a BC companion UAV.
#[derive(Clone)]
pub(crate) struct BcUavPlan {
    pub(crate) address: u64,
    pub(crate) bc_width: u64,
    pub(crate) bc_height: u32,
    pub(crate) bc_layers: u16,
    pub(crate) bc_mips: u16,
    pub(crate) comp_width: u64,
    pub(crate) comp_height: u32,
    pub(crate) comp_mips: u16,
    pub(crate) comp_format: u32,
    pub(crate) block_bytes: u64,
    pub(crate) mip_slice: u32,
    pub(crate) uav_desc: D3D12_UNORDERED_ACCESS_VIEW_DESC,
}

/// Whether `view_format` is compatible with writing blocks of a BC resource
/// whose format is `res_bc_format` and companion format is `comp_format`.
fn view_format_compatible(view_format: u32, res_bc_format: u32, comp_format: u32) -> bool {
    if view_format == 0 {
        return true;
    }
    let vf = crate::resource::pc_format(view_format);
    let rf = crate::resource::pc_format(res_bc_format);
    if crate::resource::family(vf) == crate::resource::family(rf) {
        return true;
    }
    match comp_format {
        R32G32_UINT => matches!(vf, R32G32_UINT | R32G32_TYPELESS),
        R32G32B32A32_UINT => matches!(vf, R32G32B32A32_UINT | R32G32B32A32_TYPELESS),
        _ => false,
    }
}

/// Builds the companion `D3D12_UNORDERED_ACCESS_VIEW_DESC` and extracts the
/// target mip slice from the title's 10-word view description.
///
/// Accepts both standard `D3D12_UNORDERED_ACCESS_VIEW_DESC` (`desc[2] =
/// MipSlice`) and SRV-shaped records (`desc[2] == 5768`, `desc[4] =
/// MostDetailedMip`) observed in device slot `0x238` logs.
fn build_uav_desc(
    words: Option<&[u32; 10]>,
    res_bc_format: u32,
    comp_format: u32,
    comp_mips: u16,
    layers: u16,
) -> Option<(D3D12_UNORDERED_ACCESS_VIEW_DESC, u32)> {
    let Some(w) = words else {
        let mut desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT(comp_format as i32),
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        if layers > 1 {
            desc.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2DARRAY;
            desc.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_UAV {
                MipSlice: 0,
                FirstArraySlice: 0,
                ArraySize: u32::from(layers),
                PlaneSlice: 0,
            };
        }
        return Some((desc, 0));
    };

    if !view_format_compatible(w[0], res_bc_format, comp_format) {
        return None;
    }

    let srv_shaped = w[2] == SRV_DEFAULT_MAPPING;
    match w[1] {
        // D3D12_UAV_DIMENSION_TEXTURE2D == D3D12_SRV_DIMENSION_TEXTURE2D == 4
        4 => {
            let mip = if srv_shaped { w[4] } else { w[2] };
            let plane = if srv_shaped { w[6] } else { w[3] };
            if mip >= u32::from(comp_mips) || plane != 0 {
                return None;
            }
            let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT(comp_format as i32),
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_UAV {
                        MipSlice: mip,
                        PlaneSlice: 0,
                    },
                },
            };
            Some((desc, mip))
        }
        // D3D12_UAV_DIMENSION_TEXTURE2DARRAY == D3D12_SRV_DIMENSION_TEXTURE2DARRAY == 5
        5 => {
            let (mip, first_slice, raw_size, plane) = if srv_shaped {
                (w[4], w[6], w[7], w[8])
            } else {
                (w[2], w[3], w[4], w[5])
            };
            if mip >= u32::from(comp_mips) || plane != 0 || first_slice >= u32::from(layers) {
                return None;
            }
            let remaining = u32::from(layers) - first_slice;
            let array_size = if raw_size == 0 || raw_size == u32::MAX {
                remaining
            } else if raw_size <= remaining {
                raw_size
            } else {
                return None;
            };
            let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT(comp_format as i32),
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2DARRAY,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2DArray: D3D12_TEX2D_ARRAY_UAV {
                        MipSlice: mip,
                        FirstArraySlice: first_slice,
                        ArraySize: array_size,
                        PlaneSlice: 0,
                    },
                },
            };
            Some((desc, mip))
        }
        _ => None,
    }
}

/// Validates and plans a companion UAV for a placed texture UAV record
/// (`View::Placed(true, resource, desc)`).
pub(crate) fn plan_placed(resource: &[u32; 14], desc: &[u32; 16]) -> Result<BcUavPlan, NullReason> {
    const TEXTURE_2D: u32 = 3;
    let Some((comp_format, block_bytes)) = companion_format(resource[8]) else {
        return Err(NullReason::NotBc);
    };
    let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
    if address == 0 {
        let tail_nonzero = desc[12..16].iter().any(|&w| w != 0);
        return Err(NullReason::ZeroAddress { tail_nonzero });
    }
    if resource[0] != TEXTURE_2D || resource[9] > 1 {
        return Err(NullReason::UnsupportedShape);
    }
    let bc_width = u64::from(resource[4]) | u64::from(resource[5]) << 32;
    let bc_height = resource[6];
    let bc_layers = (resource[7] as u16).max(1);
    let bc_mips = (resource[7] >> 16) as u16;
    let Some((comp_width, comp_height, comp_mips)) = companion_dims(bc_width, bc_height, bc_mips)
    else {
        return Err(NullReason::UnsupportedShape);
    };
    let words: &[u32; 10] = desc[..10].try_into().unwrap();
    let Some((uav_desc, mip_slice)) =
        build_uav_desc(Some(words), resource[8], comp_format, comp_mips, bc_layers)
    else {
        return Err(NullReason::UnsupportedShape);
    };
    if !mip_dims_match(bc_width, bc_height, comp_width, comp_height, mip_slice) {
        return Err(NullReason::UnsupportedShape);
    }
    Ok(BcUavPlan {
        address,
        bc_width,
        bc_height,
        bc_layers,
        bc_mips: bc_mips.max(1),
        comp_width,
        comp_height,
        comp_mips,
        comp_format,
        block_bytes,
        mip_slice,
        uav_desc,
    })
}

/// Validates and plans a companion UAV for a non-placed BC texture resource
/// (`View::Unordered(resource, _, desc)`).
pub(crate) fn plan_object(resource: This, desc: Option<&[u32; 10]>) -> Option<(BcUavPlan, [u32; 14])> {
    const TEXTURE_2D: u32 = 3;
    let (address, words) = crate::resource::desc_and_address(resource)?;
    if words[0] != TEXTURE_2D || words[9] > 1 {
        return None;
    }
    let (comp_format, block_bytes) = companion_format(words[8])?;
    let bc_width = u64::from(words[4]) | u64::from(words[5]) << 32;
    let bc_height = words[6];
    let bc_layers = (words[7] as u16).max(1);
    let bc_mips = (words[7] >> 16) as u16;
    let (comp_width, comp_height, comp_mips) = companion_dims(bc_width, bc_height, bc_mips)?;
    let (uav_desc, mip_slice) = build_uav_desc(desc, words[8], comp_format, comp_mips, bc_layers)?;
    if !mip_dims_match(bc_width, bc_height, comp_width, comp_height, mip_slice) {
        return None;
    }
    Some((
        BcUavPlan {
            address,
            bc_width,
            bc_height,
            bc_layers,
            bc_mips: bc_mips.max(1),
            comp_width,
            comp_height,
            comp_mips,
            comp_format,
            block_bytes,
            mip_slice,
            uav_desc,
        },
        words,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum CompanionKey {
    /// Placed BC texture identified by `(title_va, bc_width, bc_height, layers, block_bytes)`.
    /// Deliberately independent of resource flags and linear-vs-sRGB format so a
    /// placed UAV and a later placed SRV at the same address share one companion.
    Placed(u64, u64, u32, u16, u64),
    /// Non-placed BC `ID3D12Resource` object pointer.
    Object(usize),
}

/// A live companion integer UAV texture paired with a block-compressed target.
pub(crate) struct BcCompanion {
    key: CompanionKey,
    pub(crate) address: u64,
    pub(crate) bc_width: u64,
    pub(crate) bc_height: u32,
    pub(crate) bc_layers: u16,
    pub(crate) block_bytes: u64,
    /// The companion `ALLOW_UNORDERED_ACCESS` host texture and its tracked state.
    pub(crate) texture: Arc<HostTexture>,
    /// Resource description from the placed UAV (used to lazily create the real
    /// BC texture if no placed SRV arrived first).
    target_desc: [u32; 14],
    /// Attached real BC title `Resource` (`This` as `usize`), or `0` until bound.
    target: AtomicUsize,
    /// Bitmask of companion mip levels written on submitted lists that have not
    /// yet been copied into `target`.
    pub(crate) dirty_mips: AtomicU32,
}

impl BcCompanion {
    pub(crate) fn target(&self) -> Option<This> {
        let ptr = self.target.load(Ordering::Acquire);
        (ptr != 0).then_some(ptr as This)
    }
}

struct Registry {
    by_key: BTreeMap<CompanionKey, Arc<BcCompanion>>,
    by_target: HashMap<usize, Arc<BcCompanion>>,
    by_address: BTreeMap<u64, Vec<Arc<BcCompanion>>>,
}

static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);

fn with_registry<R>(f: impl FnOnce(&mut Registry) -> R) -> R {
    let mut guard = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let reg = guard.get_or_insert_with(|| Registry {
        by_key: BTreeMap::new(),
        by_target: HashMap::new(),
        by_address: BTreeMap::new(),
    });
    f(reg)
}

/// Allocates a host companion `Texture2D` of `(comp_width, comp_height)` with
/// `comp_format` (`R32G32_UINT` or `R32G32B32A32_UINT`) and
/// `D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS`.
fn create_companion_texture(plan: &BcUavPlan) -> Option<Arc<HostTexture>> {
    const UNORDERED_ACCESS: u32 = D3D12_RESOURCE_STATE_UNORDERED_ACCESS.0 as u32;
    let host = crate::host::host()?;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: plan.comp_width,
        Height: plan.comp_height,
        DepthOrArraySize: plan.bc_layers,
        MipLevels: plan.comp_mips,
        Format: DXGI_FORMAT(plan.comp_format as i32),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let mut texture: Option<ID3D12Resource> = None;
    // SAFETY: plain default-heap 2D texture with ALLOW_UNORDERED_ACCESS.
    let made = unsafe {
        host.device.CreateCommittedResource(
            &heap,
            crate::host::not_resident(),
            &desc,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            None,
            &mut texture,
        )
    };
    if let Err(e) = made {
        tracing::warn!(error = %e, ?desc, "failed to create BC UAV companion texture");
        return None;
    }
    let texture = texture?;
    if let Err(e) = crate::host::resident(&host.device, &texture) {
        tracing::warn!(error = %e, ?desc, "BC UAV companion texture not resident");
        return None;
    }
    crate::host::name(&texture, || {
        format!(
            "bc uav companion {}x{} f{} (for {}x{} b{})",
            plan.comp_width, plan.comp_height, plan.comp_format, plan.bc_width, plan.bc_height, plan.block_bytes
        )
    });
    Some(Arc::new(HostTexture::new(texture, UNORDERED_ACCESS)))
}

fn get_or_create(
    plan: &BcUavPlan,
    target_desc: [u32; 14],
    object: Option<This>,
) -> Option<Arc<BcCompanion>> {
    let key = match object {
        Some(r) => CompanionKey::Object(r as usize),
        None => CompanionKey::Placed(
            plan.address,
            plan.bc_width,
            plan.bc_height,
            plan.bc_layers,
            plan.block_bytes,
        ),
    };
    if let Some(existing) = with_registry(|reg| reg.by_key.get(&key).cloned()) {
        return Some(existing);
    }

    let texture = create_companion_texture(plan)?;
    // If the real BC texture already exists at this address (or is an object),
    // attach it now; otherwise keep target=0 and attach lazily when placement arrives.
    let initial_target = object
        .or_else(|| {
            (plan.address != 0).then(|| {
                crate::resource::find_placed_bc_at(
                    plan.address,
                    plan.bc_width,
                    plan.bc_height,
                    plan.bc_layers,
                    plan.block_bytes,
                )
            })?
        })
        .map_or(0, |r| r as usize);

    let companion = Arc::new(BcCompanion {
        key,
        address: plan.address,
        bc_width: plan.bc_width,
        bc_height: plan.bc_height,
        bc_layers: plan.bc_layers,
        block_bytes: plan.block_bytes,
        texture,
        target_desc,
        target: AtomicUsize::new(initial_target),
        dirty_mips: AtomicU32::new(0),
    });

    let inserted = with_registry(|reg| {
        if let Some(existing) = reg.by_key.get(&key) {
            return (existing.clone(), false);
        }
        reg.by_key.insert(key, companion.clone());
        if initial_target != 0 {
            reg.by_target.insert(initial_target, companion.clone());
        }
        if plan.address != 0 {
            reg.by_address
                .entry(plan.address)
                .or_default()
                .push(companion.clone());
        }
        (companion, true)
    });

    if inserted.1 {
        let made = COUNTERS[0].fetch_add(1, Ordering::Relaxed) + 1;
        if made <= 8 || made.is_power_of_two() {
            tracing::info!(
                companions = made,
                address = format_args!("{:#x}", plan.address),
                bc = format_args!("{}x{}x{} mips={}", plan.bc_width, plan.bc_height, plan.bc_layers, plan.bc_mips),
                companion = format_args!("{}x{} mips={} fmt={}", plan.comp_width, plan.comp_height, plan.comp_mips, plan.comp_format),
                attached = initial_target != 0,
                "BC UAV companion texture created"
            );
        }
    }
    Some(inserted.0)
}

/// Outcome of attempting to mirror a placed texture UAV via BC companion.
pub(crate) enum PlacedUavResult {
    /// Not a BC format resource; fall through to standard placed UAV handling.
    NotBc,
    /// Mirrored onto the companion integer UAV texture.
    Mirrored(ID3D12Resource),
    /// BC resource could not be mirrored (address 0 or unsupported shape); stay null.
    StillNull,
}

/// Mirrors a placed BC texture UAV into `at` when `VICTORY_BC_UAV_COMPANION=1`.
pub(crate) fn make_placed_uav(
    device: &ID3D12Device,
    resource: &[u32; 14],
    desc: &[u32; 16],
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
) -> PlacedUavResult {
    let plan = match plan_placed(resource, desc) {
        Ok(plan) => plan,
        Err(NullReason::NotBc) => return PlacedUavResult::NotBc,
        Err(reason) => {
            let still_null = COUNTERS[2].fetch_add(1, Ordering::Relaxed) + 1;
            let zero_addr = matches!(reason, NullReason::ZeroAddress { .. });
            let zeros = if zero_addr {
                COUNTERS[3].fetch_add(1, Ordering::Relaxed) + 1
            } else {
                COUNTERS[3].load(Ordering::Relaxed)
            };
            if still_null <= 4 || still_null.is_power_of_two() {
                let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                let tail = &desc[12..16];
                let [companions, copies, _, _] = stats();
                tracing::info!(
                    address = format_args!("{address:#x}"),
                    ?reason,
                    still_null,
                    zero_addr = zeros,
                    companions,
                    copies,
                    ?resource,
                    view = ?desc,
                    ?tail,
                    "BC UAV companion skipped; view stays null"
                );
            }
            return PlacedUavResult::StillNull;
        }
    };

    let Some(companion) = get_or_create(&plan, *resource, None) else {
        COUNTERS[2].fetch_add(1, Ordering::Relaxed);
        return PlacedUavResult::StillNull;
    };
    // SAFETY: live companion texture with ALLOW_UNORDERED_ACCESS and valid UAV desc.
    unsafe {
        device.CreateUnorderedAccessView(
            &companion.texture.texture,
            None::<&ID3D12Resource>,
            Some(&plan.uav_desc),
            at,
        );
    }
    PlacedUavResult::Mirrored(companion.texture.texture.clone())
}

/// Mirrors a non-placed BC texture `View::Unordered` onto its companion UAV.
pub(crate) fn make_object_uav(
    device: &ID3D12Device,
    resource: This,
    desc: Option<&[u32; 10]>,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
) -> Option<ID3D12Resource> {
    let (plan, words) = plan_object(resource, desc)?;
    let companion = get_or_create(&plan, words, Some(resource))?;
    // SAFETY: live companion texture with ALLOW_UNORDERED_ACCESS and valid UAV desc.
    unsafe {
        device.CreateUnorderedAccessView(
            &companion.texture.texture,
            None::<&ID3D12Resource>,
            Some(&plan.uav_desc),
            at,
        );
    }
    Some(companion.texture.texture.clone())
}

/// Resolves a title UAV `View` (placed or object) to its `(BcCompanion, mip_slice)`
/// when recording a dispatch/draw in `draw.rs::readable()`.
pub(crate) fn for_uav_view(view: &View) -> Option<(Arc<BcCompanion>, u32)> {
    match view {
        View::Placed(true, resource, desc) if resource[0] != 1 => {
            let plan = plan_placed(resource, desc).ok()?;
            let companion = get_or_create(&plan, *resource, None)?;
            Some((companion, plan.mip_slice))
        }
        View::Unordered(resource, _, desc) => {
            let resource = *resource as This;
            let (plan, words) = plan_object(resource, desc.as_ref())?;
            let companion = get_or_create(&plan, words, Some(resource))?;
            Some((companion, plan.mip_slice))
        }
        _ => None,
    }
}

/// Looks up the `BcCompanion` backing `bc_resource` (a BC texture about to be
/// read via SRV or copy). If `bc_resource` is a placed BC texture whose address
/// matches an unattached or matching companion, attaches `bc_resource` lazily.
pub(crate) fn find_for_read(bc_resource: This) -> Option<Arc<BcCompanion>> {
    if bc_resource.is_null() {
        return None;
    }
    let key_ptr = bc_resource as usize;
    if let Some(found) = with_registry(|reg| reg.by_target.get(&key_ptr).cloned()) {
        return Some(found);
    }
    let (address, words) = crate::resource::desc_and_address(bc_resource)?;
    if address == 0 || words[0] != 3 {
        return None;
    }
    let (_, block_bytes) = companion_format(words[8])?;
    let width = u64::from(words[4]) | u64::from(words[5]) << 32;
    let height = words[6];
    let layers = (words[7] as u16).max(1);
    with_registry(|reg| {
        let list = reg.by_address.get(&address)?;
        let found = list
            .iter()
            .find(|c| {
                c.bc_width == width
                    && c.bc_height == height
                    && c.bc_layers == layers
                    && c.block_bytes == block_bytes
            })?
            .clone();
        // Lazily bind this real BC resource as the companion's target.
        found.target.store(key_ptr, Ordering::Release);
        reg.by_target.insert(key_ptr, found.clone());
        Some(found)
    })
}

/// Resolves (or lazily attaches) a real BC target `Resource` for `companion` at
/// command-list close so bindless/heap-indexed readers see updated BC blocks.
///
/// Only attaches an existing placed BC texture (or an already-attached target);
/// if no placed SRV has arrived at `companion.address` yet, returns `None` so
/// the real BC texture is created lazily when its placement/SRV arrives later
/// (and `companion.dirty_mips` stays set for that future prelude/read).
pub(crate) fn existing_target(companion: &Arc<BcCompanion>) -> Option<This> {
    if let Some(t) = companion.target() {
        return Some(t);
    }
    if companion.address == 0 {
        return None;
    }
    let found = crate::resource::find_placed_bc_at(
        companion.address,
        companion.bc_width,
        companion.bc_height,
        companion.bc_layers,
        companion.block_bytes,
    )?;
    let ptr = found as usize;
    companion.target.store(ptr, Ordering::Release);
    with_registry(|reg| {
        reg.by_target.insert(ptr, companion.clone());
    });
    Some(found)
}

/// Lazily creates (via `resource::texture_at`) or returns the real BC `Resource`
/// for a placed `companion` once its placement is needed.
#[allow(dead_code)]
pub(crate) fn ensure_target(companion: &Arc<BcCompanion>) -> Option<This> {
    if let Some(t) = existing_target(companion) {
        return Some(t);
    }
    if companion.address == 0 {
        return None;
    }
    let mut desc = companion.target_desc;
    // Strip ALLOW_UNORDERED_ACCESS on the placed BC resource so its key matches
    // typical SRV placement records if created without UAV flag.
    desc[12] &= !0x4;
    let created = crate::resource::texture_at(companion.address, &desc)?;
    let ptr = created as usize;
    companion.target.store(ptr, Ordering::Release);
    with_registry(|reg| {
        reg.by_target.insert(ptr, companion.clone());
    });
    Some(created)
}

/// Removes a released title `Resource` from the BC companion tables.
pub(crate) fn forget_target(resource: usize) {
    with_registry(|reg| {
        if let Some(comp) = reg.by_target.remove(&resource) {
            let _ = comp
                .target
                .compare_exchange(resource, 0, Ordering::AcqRel, Ordering::Acquire);
            if matches!(comp.key, CompanionKey::Object(r) if r == resource) {
                reg.by_key.remove(&comp.key);
                if comp.address != 0
                    && let Some(list) = reg.by_address.get_mut(&comp.address)
                {
                    list.retain(|c| !Arc::ptr_eq(c, &comp));
                    if list.is_empty() {
                        reg.by_address.remove(&comp.address);
                    }
                }
            }
        }
    });
}

/// Records `CopyTextureRegion` commands copying each dirty mip (and all array
/// layers) from `src_comp` (uncompressed `R32G32_UINT` / `R32G32B32A32_UINT` of
/// `(ceil(w/4), ceil(h/4))`) into `dst_bc` (block-compressed `(w, h)`).
///
/// Both resources must already be transitioned to `COPY_SOURCE` and `COPY_DEST`
/// respectively. Returns the number of subresource copies recorded.
pub(crate) fn record_bc_copy(
    list: &ID3D12GraphicsCommandList,
    dst_bc: &ID3D12Resource,
    src_comp: &ID3D12Resource,
    dirty_mips: u32,
) -> u32 {
    if dirty_mips == 0 {
        return 0;
    }
    // SAFETY: live host textures.
    let (dst_desc, src_desc) = unsafe { (dst_bc.GetDesc(), src_comp.GetDesc()) };
    let Some((expected_comp_fmt, _)) = companion_format(dst_desc.Format.0 as u32) else {
        return 0;
    };
    let src_fmt = src_desc.Format.0 as u32;
    let fmt_ok = match expected_comp_fmt {
        R32G32_UINT => matches!(src_fmt, R32G32_UINT | R32G32_TYPELESS),
        R32G32B32A32_UINT => matches!(src_fmt, R32G32B32A32_UINT | R32G32B32A32_TYPELESS),
        _ => false,
    };
    if !fmt_ok {
        return 0;
    }

    let mips = u32::from(src_desc.MipLevels).min(u32::from(dst_desc.MipLevels));
    let layers = u32::from(src_desc.DepthOrArraySize).min(u32::from(dst_desc.DepthOrArraySize));
    let mut copied = 0u32;

    for mip in 0..mips.min(32) {
        if dirty_mips & (1u32 << mip) == 0 {
            continue;
        }
        if !mip_dims_match(
            dst_desc.Width,
            dst_desc.Height,
            src_desc.Width,
            src_desc.Height,
            mip,
        ) {
            continue;
        }
        for layer in 0..layers {
            let src_sub = mip + layer * u32::from(src_desc.MipLevels);
            let dst_sub = mip + layer * u32::from(dst_desc.MipLevels);
            let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: borrowed pointer never released by the location struct.
                pResource: unsafe { std::mem::transmute_copy(dst_bc) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: dst_sub,
                },
            };
            let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: borrowed pointer never released by the location struct.
                pResource: unsafe { std::mem::transmute_copy(src_comp) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: src_sub,
                },
            };
            // SAFETY: an open list, both resources live and in copy states,
            // block-aligned size-compatible subresources checked above.
            unsafe {
                list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
            }
            copied += 1;
        }
    }

    if copied > 0 {
        let total = COUNTERS[1].fetch_add(u64::from(copied), Ordering::Relaxed) + u64::from(copied);
        let prev = total - u64::from(copied);
        if prev == 0 || total.is_power_of_two() || (prev.next_power_of_two() <= total) {
            let [companions, copies, still_null, zero_addr] = stats();
            tracing::info!(
                companions,
                copies,
                still_null,
                zero_addr,
                "BC UAV companion CopyTextureRegion synced blocks into BC texture"
            );
        }
    }
    copied
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn companion_format_and_dimensions_match_d3d12_block_rules() {
        // 8-byte blocks -> R32G32_UINT
        for f in [70, 71, 72, 79, 80, 81] {
            assert_eq!(companion_format(f), Some((R32G32_UINT, 8)), "format {f}");
        }
        // 16-byte blocks -> R32G32B32A32_UINT
        for f in [73, 74, 75, 76, 77, 78, 82, 83, 84, 94, 95, 96, 97, 98, 99] {
            assert_eq!(companion_format(f), Some((R32G32B32A32_UINT, 16)), "format {f}");
        }
        // Uncompressed formats -> None
        for f in [0, 2, 10, 17, 28, 42, 61] {
            assert_eq!(companion_format(f), None, "format {f}");
        }

        // Exact shapes from the session log
        assert_eq!(companion_dims(512, 512, 8), Some((128, 128, 8)));
        assert_eq!(companion_dims(1024, 1024, 9), Some((256, 256, 9)));
        assert_eq!(companion_dims(1024, 512, 8), Some((256, 128, 8)));
        assert_eq!(companion_dims(256, 64, 5), Some((64, 16, 5)));
        assert_eq!(companion_dims(4, 4, 1), Some((1, 1, 1)));
        // Full 10-mip 512x512 chain clamps companion to 8 mips (down to 4x4 BC = 1x1 block)
        assert_eq!(companion_dims(512, 512, 10), Some((128, 128, 8)));
        // Every mip of 256x64 down to 4x1 matches
        for m in 0..7u32 {
            assert!(mip_dims_match(256, 64, 64, 16, m), "mip {m}");
        }
        // Non-4-multiple odd dimension: mip 0 matches, mip 1 does not
        assert!(mip_dims_match(10, 10, 3, 3, 0));
        assert!(!mip_dims_match(10, 10, 3, 3, 1));
    }

    #[test]
    fn plan_placed_handles_zero_address_and_both_uav_and_srv_layouts() {
        // Exact logged record from Slaktarn-FG-next-20261128-032616-314.err:12633
        let bc5_res = [3, 13, 0, 0, 512, 0, 512, 524289, 83, 1, 0, 261, 3_145_728, 32766];
        let mut srv_like = [83, 4, 5768, 0, 0, 15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            plan_placed(&bc5_res, &srv_like).err(),
            Some(NullReason::ZeroAddress { tail_nonzero: false })
        );

        // Nonzero tail words are surfaced in the diagnostic reason
        srv_like[12] = 0x1234;
        assert_eq!(
            plan_placed(&bc5_res, &srv_like).err(),
            Some(NullReason::ZeroAddress { tail_nonzero: true })
        );

        // Nonzero address with SRV-shaped view words (5768 in word 2, mip 2 in word 4)
        srv_like[4] = 2;
        srv_like[10] = 0x1000_0000;
        srv_like[11] = 0x5;
        let plan = plan_placed(&bc5_res, &srv_like).expect("SRV-shaped BC5 UAV plan");
        assert_eq!(plan.address, 0x5_1000_0000);
        assert_eq!(plan.comp_format, R32G32B32A32_UINT);
        assert_eq!((plan.comp_width, plan.comp_height, plan.comp_mips), (128, 128, 8));
        assert_eq!(plan.mip_slice, 2);
        assert_eq!(plan.uav_desc.Format, DXGI_FORMAT_R32G32B32A32_UINT);

        // Standard UAV layout on BC1 with R32G32_UINT alias view format at mip 1
        let bc1_res = [3, 13, 0, 0, 1024, 0, 1024, 589825, 71, 1, 0, 261, 3_145_728, 32766];
        let mut uav_desc = [0u32; 16];
        (uav_desc[0], uav_desc[1], uav_desc[2], uav_desc[10], uav_desc[11]) =
            (R32G32_UINT, 4, 1, 0x2000_0000, 0x5);
        let plan = plan_placed(&bc1_res, &uav_desc).expect("standard UAV BC1 alias plan");
        assert_eq!(plan.comp_format, R32G32_UINT);
        assert_eq!((plan.comp_width, plan.comp_height, plan.comp_mips), (256, 256, 9));
        assert_eq!(plan.mip_slice, 1);

        // Uncompressed texture returns NotBc so VICTORY_PLACED_UAV_LATE handles it
        let mut r32_res = bc1_res;
        r32_res[8] = 42;
        assert_eq!(plan_placed(&r32_res, &uav_desc).err(), Some(NullReason::NotBc));
    }

    /// Real D3D12 GPU round-trip test (runs on WARP or the RX 9070):
    /// Dispatches a compute shader writing compressed block payloads into
    /// `(w/4, h/4)` `R32G32_UINT` (BC1, 8-byte blocks) and `R32G32B32A32_UINT`
    /// (BC5, 16-byte blocks) companion UAV textures across multiple mips, runs
    /// `record_bc_copy` (`CopyTextureRegion`) into the real `(w, h)` `BC1_UNORM`
    /// and `BC5_UNORM` textures, and reads back every block to assert bit-exact
    /// equality with zero D3D12 debug errors.
    #[test]
    fn d3d12_bc1_and_bc5_companion_uav_copy_round_trip() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let device = &host.device;

        let hlsl_bc1 = r#"
            RWTexture2D<uint2> dst0 : register(u0);
            RWTexture2D<uint2> dst1 : register(u1);
            [RootSignature("DescriptorTable(UAV(u0, numDescriptors=2))")]
            [numthreads(1, 1, 1)]
            void main(uint3 id : SV_DispatchThreadID) {
                uint lo = 0xB1000000u | (id.y << 8) | id.x;
                uint hi = 0xC1000000u ^ (id.x * 0x9E3779B1u + id.y * 0x85EBCA77u);
                dst0[id.xy] = uint2(lo, hi);
                if (id.x < 8 && id.y < 8) {
                    dst1[id.xy] = uint2(0xD1000000u | (id.y << 8) | id.x, hi ^ 0x55AA55AAu);
                }
            }
        "#;
        let hlsl_bc5 = r#"
            RWTexture2D<uint4> dst0 : register(u0);
            RWTexture2D<uint4> dst1 : register(u1);
            [RootSignature("DescriptorTable(UAV(u0, numDescriptors=2))")]
            [numthreads(1, 1, 1)]
            void main(uint3 id : SV_DispatchThreadID) {
                uint w0 = 0xB5000000u | (id.y << 8) | id.x;
                uint w1 = 0x11223344u ^ (id.x * 0x27D4EB2Du);
                uint w2 = 0x55667788u ^ (id.y * 0x165667B1u);
                uint w3 = (w0 ^ w1) + w2;
                dst0[id.xy] = uint4(w0, w1, w2, w3);
                if (id.x < 8 && id.y < 8) {
                    dst1[id.xy] = uint4(0xD5000000u | (id.y << 8) | id.x, w1 ^ 1u, w2 ^ 2u, w3 ^ 3u);
                }
            }
        "#;

        let run_case = |bc_fmt: DXGI_FORMAT, comp_fmt: DXGI_FORMAT, block_bytes: usize, hlsl: &str| {
            let code = crate::host::compile(hlsl, windows::core::s!("main"), windows::core::s!("cs_5_1"))
                .expect("compile BC companion test shader");

            let heap_default = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            };
            let heap_readback = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_READBACK,
                ..Default::default()
            };
            let bc_desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 64,
                Height: 64,
                DepthOrArraySize: 1,
                MipLevels: 2,
                Format: bc_fmt,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: D3D12_RESOURCE_FLAG_NONE,
                Alignment: 0,
            };
            let comp_desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 16,
                Height: 16,
                DepthOrArraySize: 1,
                MipLevels: 2,
                Format: comp_fmt,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                Alignment: 0,
            };

            let mut bc_tex: Option<ID3D12Resource> = None;
            let mut comp_tex: Option<ID3D12Resource> = None;
            // SAFETY: plain committed textures and compute pipeline on the host device.
            unsafe {
                device
                    .CreateCommittedResource(
                        &heap_default,
                        D3D12_HEAP_FLAG_NONE,
                        &bc_desc,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        None,
                        &mut bc_tex,
                    )
                    .expect("create BC texture");
                device
                    .CreateCommittedResource(
                        &heap_default,
                        D3D12_HEAP_FLAG_NONE,
                        &comp_desc,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        None,
                        &mut comp_tex,
                    )
                    .expect("create companion texture");
            }
            let bc_tex = bc_tex.unwrap();
            let comp_tex = comp_tex.unwrap();

            let mut footprints = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
            let mut num_rows = [0u32; 2];
            let mut row_sizes = [0u64; 2];
            let mut total_bytes = 0u64;
            // SAFETY: querying 2 subresources of `bc_desc`.
            unsafe {
                device.GetCopyableFootprints(
                    &bc_desc,
                    0,
                    2,
                    0,
                    Some(footprints.as_mut_ptr()),
                    Some(num_rows.as_mut_ptr()),
                    Some(row_sizes.as_mut_ptr()),
                    Some(&mut total_bytes),
                );
            }
            let rb_desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: total_bytes,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_NONE,
                Alignment: 0,
            };
            let mut readback: Option<ID3D12Resource> = None;
            // SAFETY: plain readback buffer creation, root sig, PSO, heap, and execution.
            unsafe {
                device
                    .CreateCommittedResource(
                        &heap_readback,
                        D3D12_HEAP_FLAG_NONE,
                        &rb_desc,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        None,
                        &mut readback,
                    )
                    .expect("create readback buffer");
                let readback = readback.unwrap();

                let desc_heap: ID3D12DescriptorHeap = device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        NumDescriptors: 2,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        NodeMask: 0,
                    })
                    .expect("create desc heap");
                let start = desc_heap.GetCPUDescriptorHandleForHeapStart();
                let step = device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
                    as usize;
                for mip in 0..2u32 {
                    let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                        Format: comp_fmt,
                        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                            Texture2D: D3D12_TEX2D_UAV {
                                MipSlice: mip,
                                PlaneSlice: 0,
                            },
                        },
                    };
                    let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                        ptr: start.ptr + mip as usize * step,
                    };
                    device.CreateUnorderedAccessView(&comp_tex, None::<&ID3D12Resource>, Some(&uav), handle);
                }

                let root: ID3D12RootSignature =
                    device.CreateRootSignature(0, &code).expect("root sig");
                let pso: ID3D12PipelineState = device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&root),
                        CS: D3D12_SHADER_BYTECODE {
                            pShaderBytecode: code.as_ptr().cast(),
                            BytecodeLength: code.len(),
                        },
                        ..Default::default()
                    })
                    .expect("compute pso");

                let list = host.new_list().expect("host list");
                list.list.SetDescriptorHeaps(&[Some(desc_heap.clone())]);
                list.list.SetComputeRootSignature(&root);
                list.list.SetPipelineState(&pso);
                list.list
                    .SetComputeRootDescriptorTable(0, desc_heap.GetGPUDescriptorHandleForHeapStart());
                list.list.Dispatch(16, 16, 1);

                // Transition companion UAV -> COPY_SOURCE, then copy both mips into real BC texture.
                let to_src = D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                            pResource: std::mem::transmute_copy(&comp_tex),
                            Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                            StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                        }),
                    },
                };
                list.list.ResourceBarrier(&[to_src]);
                let copied = record_bc_copy(&list.list, &bc_tex, &comp_tex, 0b11);
                assert_eq!(copied, 2, "must copy both dirty mips");

                // Transition BC texture COPY_DEST -> COPY_SOURCE and read back both mips.
                let bc_to_src = D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                            pResource: std::mem::transmute_copy(&bc_tex),
                            Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                            StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                            StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                        }),
                    },
                };
                list.list.ResourceBarrier(&[bc_to_src]);
                for (mip, fp) in footprints.iter().enumerate() {
                    let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(&readback),
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                            PlacedFootprint: *fp,
                        },
                    };
                    let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(&bc_tex),
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                            SubresourceIndex: mip as u32,
                        },
                    };
                    list.list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
                }
                list.close();
                host.execute(&[&list]);
                assert!(device.GetDeviceRemovedReason().is_ok(), "device alive after BC copy");
                assert_eq!(host.log_messages(), None, "no D3D12 debug errors");

                let mut mapped = std::ptr::null_mut();
                let range = D3D12_RANGE { Begin: 0, End: total_bytes as usize };
                readback.Map(0, Some(&range), Some(&mut mapped)).expect("map readback");
                let bytes = std::slice::from_raw_parts(mapped.cast::<u8>(), total_bytes as usize);

                // Verify every single block in mip 0 (16x16 blocks) and mip 1 (8x8 blocks).
                for (mip, dim) in [(0usize, 16u32), (1usize, 8u32)] {
                    let base = footprints[mip].Offset as usize;
                    let pitch = footprints[mip].Footprint.RowPitch as usize;
                    assert_eq!(num_rows[mip], dim);
                    assert_eq!(row_sizes[mip] as usize, dim as usize * block_bytes);
                    for y in 0..dim {
                        for x in 0..dim {
                            let off = base + y as usize * pitch + x as usize * block_bytes;
                            let word = |i: usize| {
                                u32::from_le_bytes(bytes[off + i * 4..off + (i + 1) * 4].try_into().unwrap())
                            };
                            if block_bytes == 8 {
                                let hi_base = 0xC100_0000u32
                                    ^ (x.wrapping_mul(0x9E37_79B1).wrapping_add(y.wrapping_mul(0x85EB_CA77)));
                                let (exp0, exp1) = if mip == 0 {
                                    (0xB100_0000u32 | (y << 8) | x, hi_base)
                                } else {
                                    (0xD100_0000u32 | (y << 8) | x, hi_base ^ 0x55AA_55AA)
                                };
                                assert_eq!((word(0), word(1)), (exp0, exp1), "BC1 mip {mip} ({x},{y})");
                            } else {
                                let w0_base = 0xB500_0000u32 | (y << 8) | x;
                                let w1 = 0x1122_3344u32 ^ x.wrapping_mul(0x27D4_EB2D);
                                let w2 = 0x5566_7788u32 ^ y.wrapping_mul(0x1656_67B1);
                                let w3 = (w0_base ^ w1).wrapping_add(w2);
                                let exp = if mip == 0 {
                                    (w0_base, w1, w2, w3)
                                } else {
                                    (0xD500_0000u32 | (y << 8) | x, w1 ^ 1, w2 ^ 2, w3 ^ 3)
                                };
                                assert_eq!(
                                    (word(0), word(1), word(2), word(3)),
                                    exp,
                                    "BC5 mip {mip} ({x},{y})"
                                );
                            }
                        }
                    }
                }
                readback.Unmap(0, None);
            }
        };

        run_case(DXGI_FORMAT_BC1_UNORM, DXGI_FORMAT_R32G32_UINT, 8, hlsl_bc1);
        run_case(DXGI_FORMAT_BC5_UNORM, DXGI_FORMAT_R32G32B32A32_UINT, 16, hlsl_bc5);
    }

    /// Exercises the full placed BC UAV companion lifecycle with lazy real BC
    /// texture attachment and counters (`companions`, `copies`, `still_null`).
    /// Run with `VICTORY_BC_UAV_COMPANION=1`.
    #[test]
    fn placed_bc_uav_companion_lazy_attachment_and_counters() {
        if !on() {
            return;
        }
        let Some(host) = crate::host::host() else {
            return;
        };
        let heap = crate::descriptor::host::HostHeap::new(false, 8)
            .expect("host descriptor heap");
        let bc1_resource = [3, 0, 0, 0, 64, 0, 64, 0x2_0001, 71, 1, 0, 0x105, 0x30_0000, 0];
        let mut slots = [0u64; 8];
        let slot0 = slots.as_mut_ptr() as u64;
        let slot1 = unsafe { slots.as_mut_ptr().add(4) } as u64;

        let before = stats();
        // 1. Address 0 stays null and bumps still_null + zero_addr.
        let mut zero_uav = [71, 4, 5768, 0, 0, 15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        crate::descriptor::create_placed_uav(std::ptr::null(), &bc1_resource, &zero_uav, slot0);
        let v0 = heap.mirror(0, slot0, true).expect("recorded view");
        assert!(for_uav_view(&v0).is_none());
        let after_zero = stats();
        assert!(after_zero[2] > before[2], "still_null must increment");
        assert!(after_zero[3] > before[3], "zero_addr must increment");

        // 2. Nonzero placement creates a companion without eagerly creating the real BC texture.
        let addr = 0x5_8765_0000u64;
        zero_uav[10] = addr as u32;
        zero_uav[11] = (addr >> 32) as u32;
        crate::descriptor::create_placed_uav(std::ptr::null(), &bc1_resource, &zero_uav, slot0);
        let v1 = heap.mirror(0, slot0, true).expect("recorded live view");
        let (comp, mip) = for_uav_view(&v1).expect("BC companion resolved");
        assert_eq!(mip, 0);
        assert!(comp.target().is_none(), "real BC texture not yet placed");
        assert_eq!(heap.kept_in(0).as_ref(), Some(&comp.texture.texture));
        let after_make = stats();
        assert!(after_make[0] > after_zero[0], "companions_made must increment");

        // 3. Dispatch in list 1 writes companion while target is still unplaced; close + execute.
        let list1 = host.new_list().expect("list 1");
        list1.bc_uav_write(comp.clone(), 0);
        list1.bc_uavs_written();
        list1.close();
        host.execute(&[&list1]);
        assert_ne!(comp.dirty_mips.load(Ordering::Acquire) & 1, 0, "mip 0 stays dirty for lazy target");

        // 4. Later, a placed SRV arrives at the same address (even sRGB 72 instead of linear 71!).
        let mut srv_res = bc1_resource;
        srv_res[8] = 72; // BC1_UNORM_SRGB
        let srv_desc = [72, 4, 5768, 0, 0, 2, 0, 0, 0, 0, addr as u32, (addr >> 32) as u32, 0, 0, 0, 0];
        crate::descriptor::create_placed_srv(std::ptr::null(), &srv_res, &srv_desc, slot1);
        let Some(View::Shader(bc_res, _)) =
            crate::descriptor::host::placed_texture(&View::Placed(false, srv_res, srv_desc))
        else {
            panic!("placed BC SRV must resolve");
        };
        let list2 = host.new_list().expect("list 2");
        assert!(list2.bc_uav_read(bc_res as This), "SRV read must attach companion");
        assert_eq!(comp.target(), Some(bc_res as This));
        list2.close();
        host.execute(&[&list2]);
        assert_eq!(comp.dirty_mips.load(Ordering::Acquire), 0, "prelude copied dirty mip 0");
        assert!(stats()[1] > after_make[1], "copies counter must increment");
        // SAFETY: plain device status query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
        assert_eq!(host.log_messages(), None);
        let _ = srv_desc[0];
    }
}
