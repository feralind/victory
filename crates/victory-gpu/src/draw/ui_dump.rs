//! Title-side snapshots of the draws that make and composite the UI plane.

use super::{HostPipeline, ResourceType, Root, RootType, State, This, UsedResource, View};
use crate::ui_diag::{self, BUFFER_BYTES, Draw, Layer, watch};
use std::fmt::Write;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RTV_DIMENSION_TEXTURE2D,
    D3D12_RTV_DIMENSION_TEXTURE2DARRAY,
};

#[derive(Clone, Copy, Debug)]
pub(super) enum Geometry {
    Direct {
        count: u32,
        instances: u32,
        first: u32,
        first_instance: u32,
    },
    Indexed {
        count: u32,
        instances: u32,
        first: u32,
        base: i32,
        first_instance: u32,
    },
    Mesh(u32),
    Indirect {
        kind: u32,
        max: u32,
        arguments: u64,
    },
}

impl std::fmt::Display for Geometry {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Direct {
                count,
                instances,
                first,
                first_instance,
            } => write!(out, "draw({count},{instances},{first},{first_instance})"),
            Self::Indexed {
                count,
                instances,
                first,
                base,
                first_instance,
            } => write!(
                out,
                "indexed({count},{instances},{first},{base},{first_instance})"
            ),
            Self::Mesh(groups) => write!(out, "mesh({groups})"),
            Self::Indirect {
                kind,
                max,
                arguments,
            } => write!(out, "indirect({kind},{max},{arguments:#x})"),
        }
    }
}

fn rgba8(desc: &D3D12_RESOURCE_DESC) -> bool {
    // R8G8B8A8_TYPELESS, UNORM, UNORM_SRGB. A typed RTV can use a typeless resource.
    desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && matches!(desc.Format.0, 27..=29)
}

impl State {
    #[inline]
    pub(super) fn ui_dump(&self, geometry: Geometry) {
        let frame = ui_diag::active_frame();
        if frame != 0 {
            self.ui_dump_active(frame, geometry);
        }
    }

    #[cold]
    fn ui_dump_active(&self, frame: u64, geometry: Geometry) {
        let [target] = self.targets.as_slice() else {
            return;
        };
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return;
        };
        let Some(resource) = crate::resource::host_resource(*target as This) else {
            return;
        };
        // SAFETY: the target owns a live host texture.
        let desc = unsafe { resource.GetDesc() };
        if !p.over && !rgba8(&desc) {
            return;
        }
        let mip = self.ui_target_mip();
        let size = [
            desc.Width.checked_shr(mip).unwrap_or(0).max(1),
            u64::from(desc.Height).checked_shr(mip).unwrap_or(0).max(1),
        ];
        if p.over
            && p.slots == 0
            && matches!(
                geometry,
                Geometry::Direct {
                    count: 3,
                    instances: 1,
                    first: 0,
                    first_instance: 0
                }
            )
            && let Some((source, source_size)) = self.ui_source(p, *target)
        {
            ui_diag::layer(
                frame,
                Layer {
                    target: *target,
                    source,
                    size: source_size,
                    target_size: size,
                },
            );
        }

        let mut text = format!(
            "op={geometry} rt={target:#x} rt_size={size:?} rt_mip={mip} rt_format={} rt_mips={} topology={}",
            desc.Format.0, desc.MipLevels, self.topology
        );
        let _ = write!(text, " viewport=[");
        for v in &self.viewports {
            let _ = write!(
                text,
                " [{:?},{:?},{:?},{:?},{:?},{:?}]",
                v.TopLeftX, v.TopLeftY, v.Width, v.Height, v.MinDepth, v.MaxDepth
            );
        }
        let _ = write!(text, " ] scissor=[");
        for s in &self.scissors {
            let _ = write!(text, " [{},{},{},{}]", s.left, s.top, s.right, s.bottom);
        }
        let _ = write!(text, " ] shaders=[");
        for stage in &p.stages {
            let _ = write!(text, " {}:{}", stage.shader.stage, stage.shader.hash);
        }
        let _ = write!(text, " ]");
        for (slot, root) in self.graphics.iter().enumerate() {
            if let Root::Constants(words) = root {
                let _ = write!(text, " root(slot={slot}");
                write_words(&mut text, words);
                let _ = write!(text, ")");
            }
        }
        let watch_target = self.ui_constant_buffers(p, &mut text);
        self.ui_positions(p, geometry, &mut text);
        ui_diag::draw(
            frame,
            Draw {
                target: *target,
                over: p.over,
                watch_target,
                text,
            },
        );
    }

    fn ui_target_mip(&self) -> u32 {
        // RtvRecord::key stores the original description after its present
        // flag. Use the cached binding rather than re-reading its descriptor.
        let Some((keys, _)) = &self.host_targets else {
            return 0;
        };
        let [(_, (_, words))] = keys.as_slice() else {
            return 0;
        };
        if words[0] != 0
            && [
                D3D12_RTV_DIMENSION_TEXTURE2D.0,
                D3D12_RTV_DIMENSION_TEXTURE2DARRAY.0,
            ]
            .contains(&(words[2] as i32))
        {
            return words[3];
        }
        0
    }

    /// An RGBA8 texture read by the fullscreen premultiplied composite.
    /// Prefer a unique same-size input as in composite_ui. Also accept a
    /// unique differently-sized input so the diagnostic can expose that case.
    fn ui_source(&self, p: &HostPipeline, target: usize) -> Option<(usize, [u64; 2])> {
        let target = crate::resource::host_resource(target as This)?;
        // SAFETY: a live host render target.
        let desc = unsafe { target.GetDesc() };
        let target_size = [desc.Width, u64::from(desc.Height)];
        let mut sources = Vec::new();
        for stage in p.stages.iter().filter(|s| s.shader.stage == "pixel") {
            for entry in stage
                .translated()
                .used
                .iter()
                .filter(|u| u.kind == ResourceType::Srv)
            {
                let Some(View::Shader(resource, _)) =
                    self.ui_table_view(entry).and_then(crate::descriptor::view)
                else {
                    continue;
                };
                let Some(texture) = crate::resource::host_resource(resource as This) else {
                    continue;
                };
                // SAFETY: a live host shader resource.
                let desc = unsafe { texture.GetDesc() };
                if rgba8(&desc)
                    && desc.MipLevels == 1
                    && crate::compose::view(&desc).is_some()
                    && texture != target
                    && !sources.iter().any(|&(r, _)| r == resource)
                {
                    sources.push((resource, [desc.Width, u64::from(desc.Height)]));
                }
            }
        }
        if let [source] = sources.as_slice() {
            return Some(*source);
        }
        let mut same_size = sources.into_iter().filter(|&(_, size)| size == target_size);
        let first = same_size.next()?;
        same_size.next().is_none().then_some(first)
    }

    fn ui_table_view(&self, entry: &UsedResource) -> Option<u64> {
        if let (RootType::Table, Some(Root::Table(table))) =
            (entry.root, self.graphics.get(usize::from(entry.slot)))
        {
            let handle = table.checked_add(u64::from(entry.table_offset_dwords) * 4)?;
            // As in table_entry, only inspect slots in a bound heap.
            self.heap_of(handle)?;
            return Some(handle);
        }
        None
    }

    fn ui_constant_buffers(&self, p: &HostPipeline, text: &mut String) -> Option<watch::Target> {
        let auto = watch::auto();
        let mut target = None;
        for stage in &p.stages {
            let shader = &stage.shader.hash;
            let auto = auto
                .filter(|auto| stage.shader.stage == "vertex" && shader.starts_with(&auto.prefix));
            let mut sample = |text: &mut String, address, len| {
                let dword = auto.filter(|_| target.is_none()).map(|auto| auto.dword);
                if let Some(sample) = write_cbv(text, address, len, dword) {
                    target = Some(sample);
                }
            };
            let translated = stage.translated();
            let mut root_slots: Vec<u8> = stage.root_cbvs.iter().map(|&(slot, _)| slot).collect();
            for entry in translated
                .used
                .iter()
                .filter(|u| u.kind == ResourceType::Cbv)
            {
                if entry.root == RootType::Descriptor && !root_slots.contains(&entry.slot) {
                    // The raw CBV translation can access a root CBV without a host root CBV.
                    root_slots.push(entry.slot);
                }
                if entry.root != RootType::Table {
                    continue;
                }
                let slot = entry.slot;
                let offset = entry.table_offset_dwords;
                let _ = write!(
                    text,
                    " cbv(shader={shader} slot={slot} table_dword={offset}"
                );
                match self.ui_table_view(entry).and_then(crate::descriptor::view) {
                    Some(View::Constant(address, len)) => {
                        sample(text, address, Some(u64::from(len)))
                    }
                    _ => {
                        let _ = write!(text, " unbound");
                    }
                }
                let _ = write!(text, ")");
            }
            // The binding path also selects descriptors by a root constant.
            // This can choose another CBV beyond the first in its range.
            for index in &translated.host.root_indexed_views {
                let slot = index.table_slot;
                let word = self.user_value(
                    false,
                    index.constant_slot,
                    RootType::Constants,
                    index.constant_dword,
                );
                let offset = index.byte_offset.wrapping_add(word << index.shift) / 32 * 8;
                if translated.used.iter().any(|u| {
                    u.root == RootType::Table
                        && u.kind == ResourceType::Cbv
                        && u.slot == slot
                        && u.table_offset_dwords == offset
                }) {
                    continue;
                }
                if let Some(Root::Table(table)) = self.graphics.get(usize::from(slot))
                    && let Some(handle) = table.checked_add(u64::from(offset) * 4)
                    && self.heap_of(handle).is_some()
                    && let Some(View::Constant(address, len)) = crate::descriptor::view(handle)
                {
                    let _ = write!(
                        text,
                        " cbv(shader={shader} slot={slot} selected_table_dword={offset}"
                    );
                    sample(text, address, Some(u64::from(len)));
                    let _ = write!(text, ")");
                }
            }
            for slot in root_slots {
                let _ = write!(text, " cbv(shader={shader} slot={slot} root");
                match self.graphics.get(usize::from(slot)) {
                    Some(&Root::View(address)) if address != 0 => {
                        let len =
                            crate::shadow::find(address, 1).map(|shadow| shadow.left(address));
                        sample(text, address, len);
                    }
                    _ => {
                        let _ = write!(text, " unbound");
                    }
                }
                let _ = write!(text, ")");
            }
        }
        target
    }

    fn ui_positions(&self, p: &HostPipeline, geometry: Geometry, text: &mut String) {
        let count = match geometry {
            Geometry::Direct { count, .. } | Geometry::Indexed { count, .. } => count.min(4),
            _ => return, // Indirect records and mesh vertices may be GPU-generated.
        };
        let Some(input) = p.inputs.iter().find(|i| i.position && !i.per_instance) else {
            return;
        };
        let Some((width, 1)) = crate::resource::element(input.format) else {
            return;
        };
        let view = self.vertex[input.slot as usize];
        let _ = write!(
            text,
            " position(slot={} fmt={} stride={} offset={}",
            input.slot, input.format, view.stride, input.offset
        );
        for sample in 0..count {
            let vertex = match geometry {
                Geometry::Direct { first, .. } => first.checked_add(sample),
                Geometry::Indexed { first, base, .. } => first
                    .checked_add(sample)
                    .and_then(|at| self.ui_index(at))
                    .and_then(|index| u32::try_from(i64::from(index) + i64::from(base)).ok()),
                _ => None,
            };
            let Some(vertex) = vertex else {
                let _ = write!(text, " unreadable-index");
                continue;
            };
            let offset = u64::from(vertex) * u64::from(view.stride) + u64::from(input.offset);
            let Some(address) = view.address.checked_add(offset) else {
                continue;
            };
            if view.address == 0 || offset.saturating_add(width) > u64::from(view.size) {
                continue;
            }
            let mut bytes = [0u8; 16];
            let bytes = &mut bytes[..width as usize];
            let _ = write!(text, " vertex={vertex}@{address:#x}");
            if !crate::host::read_into(address as *const u8, bytes) {
                let _ = write!(text, ":unreadable");
            } else if matches!(input.format, 2 | 6 | 16 | 41) {
                let _ = write!(
                    text,
                    ":{:?}",
                    bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .copied()
                        .map(f32::from_le_bytes)
                        .collect::<Vec<_>>()
                );
            } else {
                let _ = write!(text, ":{bytes:02x?}");
            }
        }
        let _ = write!(text, ")");
    }

    fn ui_index(&self, index: u32) -> Option<u32> {
        let view = self.index;
        let width = match view.format {
            57 => 2, // R16_UINT
            42 => 4, // R32_UINT
            _ => return None,
        };
        let offset = u64::from(index) * width as u64;
        let address = view.address.checked_add(offset)?;
        if view.address == 0 || offset + width as u64 > u64::from(view.size) {
            return None;
        }
        let mut bytes = [0; 4];
        crate::host::read_into(address as *const u8, &mut bytes[..width])
            .then(|| u32::from_le_bytes(bytes))
    }
}

fn write_cbv(
    text: &mut String,
    address: u64,
    len: Option<u64>,
    dword: Option<usize>,
) -> Option<watch::Target> {
    // VIctory's title GPU virtual addresses are also the title's CPU pointers.
    let _ = write!(text, " gpu={address:#x} cpu={address:#x}");
    let mut bytes = [0; BUFFER_BYTES];
    let count = len.unwrap_or(BUFFER_BYTES as u64).min(BUFFER_BYTES as u64) as usize;
    let bytes = &mut bytes[..count];
    if address == 0 || bytes.is_empty() || !crate::host::read_into(address as *const u8, bytes) {
        let _ = write!(text, " unreadable");
        return None;
    }
    let (words, tail) = bytes.as_chunks::<4>();
    let words: Vec<u32> = words.iter().copied().map(u32::from_le_bytes).collect();
    let _ = write!(text, " bytes={count}");
    write_words(text, &words);
    if !tail.is_empty() {
        let _ = write!(text, " tail={tail:02x?}");
    }
    // The observed picker transform fills this entire snapshot.
    dword
        .filter(|_| count == BUFFER_BYTES)
        .and_then(|index| watch::Target::new(address, index, *words.get(index)?))
}

fn write_words(text: &mut String, words: &[u32]) {
    let floats: Vec<f32> = words.iter().copied().map(f32::from_bits).collect();
    let _ = write!(text, " u32={words:?} f32={floats:?}");
}
