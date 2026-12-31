//! Step 2: `wgpu` + WGSL 4-stage Monoid-Scan Compute Pipeline (Metal backend on Apple Silicon).
//!
//! Stages (all zero dynamic allocation on GPU):
//!   1. Map: Web Mercator z14 projection + Manhattan tile count `k_i` per edge
//!   2. Exclusive Prefix Scan: work-efficient multi-level Blelloch scan on `(+, 0)`
//!   3. Scatter: 2D DDA grid clipping + 4096-extent `i16` quantization
//!   4. Stream Compaction: flag consecutive duplicates/sentinels + Exclusive Prefix Scan + scatter

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use super::cpu_ref::ZOOM_Z14;
use super::soa::SoaLines;

const SCAN_BLOCK_SIZE: u32 = 512;
const MAX_WG_X: u32 = 65535;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct OutVert {
    pub tile_key_lo: u32,
    pub tile_key_hi: u32,
    pub line_id: u32,
    pub xy_packed: u32,
}

impl OutVert {
    #[inline]
    pub fn tile_key(&self) -> u64 {
        ((self.tile_key_hi as u64) << 32) | (self.tile_key_lo as u64)
    }

    #[inline]
    pub fn xy(&self) -> [i16; 2] {
        let x = (self.xy_packed & 0xFFFF) as u16 as i16;
        let y = (self.xy_packed >> 16) as u16 as i16;
        [x, y]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Stage1Params {
    num_verts: u32,
    num_lines: u32,
    table_len: u32,
    _pad1: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MercYAnchor {
    ty0: u32,
    ly0: f32,
    c1: f32,
    c2: f32,
    c3: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
}

const TABLE_BASE_E7: i32 = -850_625_000;
const TABLE_STEP_E7: i32 = 312_500;
const TABLE_LEN: usize = 5445; // -2722..=+2722 inclusive

fn build_merc_y_table() -> Vec<MercYAnchor> {
    let mut table = Vec::with_capacity(TABLE_LEN);
    let scale = (1u64 << ZOOM_Z14) as f64 * 4096.0 / (2.0 * std::f64::consts::PI);
    let deg_e7_to_rad = std::f64::consts::PI / 1_800_000_000.0;
    for i in 0..TABLE_LEN {
        let lat_e7 = TABLE_BASE_E7 + (i as i32) * TABLE_STEP_E7;
        let lat = (lat_e7 as f64 * 1e-7).clamp(-85.051_128_779_806_59, 85.051_128_779_806_59);
        let phi = lat.to_radians();
        let s = phi.sin();
        let y_face = (0.5 + ((1.0 + s) / (1.0 - s)).ln() * (0.25 * std::f64::consts::FRAC_1_PI)).clamp(0.0, 1.0);
        let y_tiles = y_face * (1u32 << ZOOM_Z14) as f64;
        let ty0 = (y_tiles.floor().max(0.0) as u32).min((1u32 << ZOOM_Z14) - 1);
        let ly0 = (y_tiles - ty0 as f64) * 4096.0;

        let sec = 1.0 / phi.cos();
        let tan = phi.tan();
        let d1 = scale * sec;
        let d2 = 0.5 * d1 * tan;
        let d3 = (1.0 / 6.0) * d1 * (1.0 + 2.0 * tan * tan);

        table.push(MercYAnchor {
            ty0,
            ly0: ly0 as f32,
            c1: (d1 * deg_e7_to_rad) as f32,
            c2: (d2 * deg_e7_to_rad * deg_e7_to_rad) as f32,
            c3: (d3 * deg_e7_to_rad * deg_e7_to_rad * deg_e7_to_rad) as f32,
            _pad0: 0.0,
            _pad1: 0.0,
            _pad2: 0.0,
        });
    }
    table
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ScanParams {
    n: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Stage3Params {
    num_verts: u32,
    zoom: u32,
    _pad0: u32,
    _pad1: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Stage4Params {
    num_raw_verts: u32,
    grid_x_elems: u32,
    _pad1: u32,
    _pad2: u32,
}

#[derive(Debug, Clone)]
pub struct GpuTimings {
    pub upload_and_alloc: Duration,
    pub stage12_compute: Duration,
    pub stage34_alloc: Duration,
    pub stage34_compute: Duration,
    pub readback: Duration,
    pub total: Duration,
}

impl GpuTimings {
    pub fn pure_compute(&self) -> Duration {
        self.stage12_compute + self.stage34_compute
    }
}

#[derive(Debug)]
pub struct GpuRunResult {
    pub timings: GpuTimings,
    pub total_tile_slots: u32,
    pub total_raw_verts: u32,
    pub total_compacted_verts: u32,
    pub verts: Vec<OutVert>,
}

pub struct GpuMonoidPipeline {
    pub adapter_info: wgpu::AdapterInfo,
    device: wgpu::Device,
    queue: wgpu::Queue,
    stage1_project_pl: wgpu::ComputePipeline,
    stage1_count_pl: wgpu::ComputePipeline,
    stage1_bgl: wgpu::BindGroupLayout,
    merc_y_table_buf: wgpu::Buffer,
    scan_blocks_pl: wgpu::ComputePipeline,
    scan_add_pl: wgpu::ComputePipeline,
    scan_bgl: wgpu::BindGroupLayout,
    stage3_scatter_pl: wgpu::ComputePipeline,
    stage3_bgl: wgpu::BindGroupLayout,
    stage4_flag_pl: wgpu::ComputePipeline,
    stage4_compact_pl: wgpu::ComputePipeline,
    stage4_bgl: wgpu::BindGroupLayout,
}

impl GpuMonoidPipeline {
    pub fn new() -> Result<Self> {
        pollster::block_on(Self::new_async())
    }

    async fn new_async() -> Result<Self> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::METAL | wgpu::Backends::PRIMARY,
            ..Default::default()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
            })
            .await
            .context("No suitable GPU adapter found")?;

        let adapter_info = adapter.get_info();
        let limits = adapter.limits();
        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("cosmotiler-gpu-exp"),
                    required_features: wgpu::Features::empty(),
                    required_limits: limits,
                    memory_hints: wgpu::MemoryHints::Performance,
                },
                None,
            )
            .await
            .context("Failed to request wgpu device")?;

        // --- Stage 1 pipelines ---
        let stage1_sm = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("stage1_map"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/stage1_map.wgsl").into()),
        });
        let stage1_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("stage1_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_storage(1, true),
                bgl_storage(2, true),
                bgl_storage(3, true),
                bgl_storage(4, false),
                bgl_storage(5, false),
                bgl_storage(6, false),
                bgl_storage(7, true),
            ],
        });
        let merc_y_table = build_merc_y_table();
        let merc_y_table_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("merc_y_table"),
            contents: bytemuck::cast_slice(&merc_y_table),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let stage1_pl_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("stage1_pl_layout"),
            bind_group_layouts: &[&stage1_bgl],
            push_constant_ranges: &[],
        });
        let stage1_project_pl = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("stage1_project"),
            layout: Some(&stage1_pl_layout),
            module: &stage1_sm,
            entry_point: Some("project_vertices"),
            compilation_options: Default::default(),
            cache: None,
        });
        let stage1_count_pl = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("stage1_count"),
            layout: Some(&stage1_pl_layout),
            module: &stage1_sm,
            entry_point: Some("count_edges"),
            compilation_options: Default::default(),
            cache: None,
        });

        // --- Stage 2 scan pipelines ---
        let scan_sm = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("stage2_scan"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/stage2_scan.wgsl").into()),
        });
        let scan_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scan_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_storage(1, true),
                bgl_storage(2, false),
                bgl_storage(3, false),
            ],
        });
        let scan_pl_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scan_pl_layout"),
            bind_group_layouts: &[&scan_bgl],
            push_constant_ranges: &[],
        });
        let scan_blocks_pl = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("scan_blocks"),
            layout: Some(&scan_pl_layout),
            module: &scan_sm,
            entry_point: Some("scan_blocks"),
            compilation_options: Default::default(),
            cache: None,
        });
        let scan_add_pl = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("add_block_sums"),
            layout: Some(&scan_pl_layout),
            module: &scan_sm,
            entry_point: Some("add_block_sums"),
            compilation_options: Default::default(),
            cache: None,
        });

        // --- Stage 3 scatter pipeline ---
        let stage3_sm = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("stage3_scatter"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/stage3_scatter.wgsl").into()),
        });
        let stage3_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("stage3_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_storage(1, true),
                bgl_storage(2, true),
                bgl_storage(3, true),
                bgl_storage(4, true),
                bgl_storage(5, true),
                bgl_storage(6, false),
            ],
        });
        let stage3_pl_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("stage3_pl_layout"),
            bind_group_layouts: &[&stage3_bgl],
            push_constant_ranges: &[],
        });
        let stage3_scatter_pl = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("stage3_scatter"),
            layout: Some(&stage3_pl_layout),
            module: &stage3_sm,
            entry_point: Some("scatter_segments"),
            compilation_options: Default::default(),
            cache: None,
        });

        // --- Stage 4 compact pipelines ---
        let stage4_sm = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("stage4_compact"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/stage4_compact.wgsl").into()),
        });
        let stage4_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("stage4_bgl"),
            entries: &[
                bgl_uniform(0),
                bgl_storage(1, true),
                bgl_storage(2, false),
                bgl_storage(3, true),
                bgl_storage(4, false),
            ],
        });
        let stage4_pl_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("stage4_pl_layout"),
            bind_group_layouts: &[&stage4_bgl],
            push_constant_ranges: &[],
        });
        let stage4_flag_pl = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("stage4_flag_unique"),
            layout: Some(&stage4_pl_layout),
            module: &stage4_sm,
            entry_point: Some("flag_unique"),
            compilation_options: Default::default(),
            cache: None,
        });
        let stage4_compact_pl = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("stage4_compact_scatter"),
            layout: Some(&stage4_pl_layout),
            module: &stage4_sm,
            entry_point: Some("compact_scatter"),
            compilation_options: Default::default(),
            cache: None,
        });

        Ok(Self {
            adapter_info,
            device,
            queue,
            stage1_project_pl,
            stage1_count_pl,
            stage1_bgl,
            merc_y_table_buf,
            scan_blocks_pl,
            scan_add_pl,
            scan_bgl,
            stage3_scatter_pl,
            stage3_bgl,
            stage4_flag_pl,
            stage4_compact_pl,
            stage4_bgl,
        })
    }

    /// Encode a multi-level exclusive prefix scan of `input_buf[0..n]` into `output_buf[0..n]`,
    /// returning the 4-byte GPU buffer holding the total sum `sum(input_buf[0..n])`.
    /// Supports up to `512^3 = 134,217,728` elements (3 levels, zero CPU roundtrips).
    fn encode_exclusive_scan(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        input_buf: &wgpu::Buffer,
        output_buf: &wgpu::Buffer,
        n: u32,
    ) -> Result<wgpu::Buffer> {
        let storage_rw = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC;
        let b0 = n.div_ceil(SCAN_BLOCK_SIZE).max(1);
        if b0 > MAX_WG_X {
            bail!("scan input {n} exceeds 1D workgroup capacity ({} elements)", MAX_WG_X * SCAN_BLOCK_SIZE);
        }

        let p0 = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scan_p0"),
            contents: bytemuck::bytes_of(&ScanParams { n, _pad0: 0, _pad1: 0, _pad2: 0 }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let sums0 = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scan_sums0"),
            size: (b0 as u64) * 4,
            usage: storage_rw,
            mapped_at_creation: false,
        });
        let bg0 = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scan_bg0"),
            layout: &self.scan_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: p0.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: input_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: output_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: sums0.as_entire_binding() },
            ],
        });

        // Level 0 scan
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("scan_l0"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.scan_blocks_pl);
            pass.set_bind_group(0, &bg0, &[]);
            pass.dispatch_workgroups(b0, 1, 1);
        }

        if b0 == 1 {
            return Ok(sums0);
        }

        // Level 1 scan over sums0 (length b0) -> sums0_scanned
        let b1 = b0.div_ceil(SCAN_BLOCK_SIZE).max(1);
        let p1 = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scan_p1"),
            contents: bytemuck::bytes_of(&ScanParams { n: b0, _pad0: 0, _pad1: 0, _pad2: 0 }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let sums0_scanned = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scan_sums0_scanned"),
            size: (b0 as u64) * 4,
            usage: storage_rw,
            mapped_at_creation: false,
        });
        let sums1 = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scan_sums1"),
            size: (b1 as u64) * 4,
            usage: storage_rw,
            mapped_at_creation: false,
        });
        let bg1 = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scan_bg1"),
            layout: &self.scan_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: p1.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: sums0.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: sums0_scanned.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: sums1.as_entire_binding() },
            ],
        });

        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("scan_l1"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.scan_blocks_pl);
            pass.set_bind_group(0, &bg1, &[]);
            pass.dispatch_workgroups(b1, 1, 1);
        }

        let total_buf = if b1 == 1 {
            sums1
        } else {
            // Level 2 scan over sums1 (length b1 <= 512) -> sums1_scanned + total_buf (1 u32)
            assert!(b1 <= SCAN_BLOCK_SIZE, "b1={b1} exceeds 3-level scan limit");
            let p2 = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("scan_p2"),
                contents: bytemuck::bytes_of(&ScanParams { n: b1, _pad0: 0, _pad1: 0, _pad2: 0 }),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let sums1_scanned = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("scan_sums1_scanned"),
                size: (b1 as u64) * 4,
                usage: storage_rw,
                mapped_at_creation: false,
            });
            let total = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("scan_total"),
                size: 4,
                usage: storage_rw,
                mapped_at_creation: false,
            });
            let bg2 = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("scan_bg2"),
                layout: &self.scan_bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: p2.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: sums1.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: sums1_scanned.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: total.as_entire_binding() },
                ],
            });
            let bg_add1 = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("scan_bg_add1"),
                layout: &self.scan_bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: p1.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: sums0.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: sums0_scanned.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: sums1_scanned.as_entire_binding() },
                ],
            });
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("scan_l2_and_add1"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.scan_blocks_pl);
                pass.set_bind_group(0, &bg2, &[]);
                pass.dispatch_workgroups(1, 1, 1);

                pass.set_pipeline(&self.scan_add_pl);
                pass.set_bind_group(0, &bg_add1, &[]);
                pass.dispatch_workgroups(b1, 1, 1);
            }
            total
        };

        // Add scanned block sums back into output_buf
        let bg_add0 = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scan_bg_add0"),
            layout: &self.scan_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: p0.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: input_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: output_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: sums0_scanned.as_entire_binding() },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("scan_add0"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.scan_add_pl);
            pass.set_bind_group(0, &bg_add0, &[]);
            pass.dispatch_workgroups(b0, 1, 1);
        }

        Ok(total_buf)
    }

    fn read_u32_sync(&self, src: &wgpu::Buffer) -> Result<u32> {
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("read_u32_staging"),
            size: 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("read_u32_enc"),
        });
        enc.copy_buffer_to_buffer(src, 0, &staging, 0, 4);
        self.queue.submit(Some(enc.finish()));
        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.device.poll(wgpu::Maintain::Wait);
        rx.recv()??;
        let data = slice.get_mapped_range();
        let val = u32::from_le_bytes(data[0..4].try_into().unwrap());
        drop(data);
        staging.unmap();
        Ok(val)
    }

    /// Execute the full 4-stage GPU Monoid-Scan pipeline on `soa`.
    /// If `readback_verts` is true, copies compacted `OutVert`s back to host memory.
    pub fn run(&self, soa: &SoaLines, readback_verts: bool) -> Result<GpuRunResult> {
        let num_verts = soa.num_vertices() as u32;
        let num_lines = soa.num_lines() as u32;
        if num_verts == 0 || num_lines == 0 {
            return Ok(GpuRunResult {
                timings: GpuTimings {
                    upload_and_alloc: Duration::ZERO,
                    stage12_compute: Duration::ZERO,
                    stage34_alloc: Duration::ZERO,
                    stage34_compute: Duration::ZERO,
                    readback: Duration::ZERO,
                    total: Duration::ZERO,
                },
                total_tile_slots: 0,
                total_raw_verts: 0,
                total_compacted_verts: 0,
                verts: Vec::new(),
            });
        }

        let t_total = Instant::now();

        // --- Upload input SoA & allocate Stage 1/2 VRAM buffers ---
        let t_up = Instant::now();
        let coords_x_buf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("coords_x"),
            contents: bytemuck::cast_slice(&soa.coords_x),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let coords_y_buf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("coords_y"),
            contents: bytemuck::cast_slice(&soa.coords_y),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let line_offsets_buf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("line_offsets"),
            contents: bytemuck::cast_slice(&soa.line_offsets),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let line_ids_buf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("line_ids"),
            contents: bytemuck::cast_slice(&soa.line_ids),
            usage: wgpu::BufferUsages::STORAGE,
        });

        let proj_verts_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("proj_verts"),
            size: (num_verts as u64) * 16,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let edge_counts_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("edge_counts"),
            size: (num_verts as u64) * 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let edge_offsets_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("edge_offsets"),
            size: (num_verts as u64) * 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let edge_line_idx_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("edge_line_idx"),
            size: (num_verts as u64) * 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let stage1_params_buf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("stage1_params"),
            contents: bytemuck::bytes_of(&Stage1Params {
                num_verts,
                num_lines,
                table_len: TABLE_LEN as u32,
                _pad1: 0,
            }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let stage1_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("stage1_bg"),
            layout: &self.stage1_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: stage1_params_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: coords_x_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: coords_y_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: line_offsets_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: proj_verts_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: edge_counts_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: edge_line_idx_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 7, resource: self.merc_y_table_buf.as_entire_binding() },
            ],
        });
        let upload_and_alloc = t_up.elapsed();

        // --- Stage 1 (Map) + Stage 2 (Exclusive Prefix Scan) ---
        let t_s12 = Instant::now();
        let mut enc12 = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("stage12_enc"),
        });
        let wg_verts = num_verts.div_ceil(256);
        {
            let mut pass = enc12.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("stage1_map"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.stage1_project_pl);
            pass.set_bind_group(0, &stage1_bg, &[]);
            pass.dispatch_workgroups(wg_verts, 1, 1);

            pass.set_pipeline(&self.stage1_count_pl);
            pass.set_bind_group(0, &stage1_bg, &[]);
            pass.dispatch_workgroups(wg_verts, 1, 1);
        }
        let total_slots_buf = self.encode_exclusive_scan(&mut enc12, &edge_counts_buf, &edge_offsets_buf, num_verts)?;
        self.queue.submit(Some(enc12.finish()));
        self.device.poll(wgpu::Maintain::Wait);
        let stage12_compute = t_s12.elapsed();

        let total_tile_slots = self.read_u32_sync(&total_slots_buf)?;
        let total_raw_verts = total_tile_slots.saturating_mul(2);
        if total_raw_verts == 0 {
            return Ok(GpuRunResult {
                timings: GpuTimings {
                    upload_and_alloc,
                    stage12_compute,
                    stage34_alloc: Duration::ZERO,
                    stage34_compute: Duration::ZERO,
                    readback: Duration::ZERO,
                    total: t_total.elapsed(),
                },
                total_tile_slots: 0,
                total_raw_verts: 0,
                total_compacted_verts: 0,
                verts: Vec::new(),
            });
        }

        // --- Allocate Stage 3/4 VRAM buffers ---
        let t_a34 = Instant::now();
        let raw_verts_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("raw_verts"),
            size: (total_raw_verts as u64) * std::mem::size_of::<OutVert>() as u64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let flags_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("flags"),
            size: (total_raw_verts as u64) * 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let compact_offsets_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compact_offsets"),
            size: (total_raw_verts as u64) * 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let compacted_verts_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compacted_verts"),
            size: (total_raw_verts as u64) * std::mem::size_of::<OutVert>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        let stage3_params_buf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("stage3_params"),
            contents: bytemuck::bytes_of(&Stage3Params {
                num_verts,
                zoom: ZOOM_Z14 as u32,
                _pad0: 0,
                _pad1: 0,
            }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let stage3_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("stage3_bg"),
            layout: &self.stage3_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: stage3_params_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: proj_verts_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: edge_counts_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: edge_offsets_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: edge_line_idx_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: line_ids_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: raw_verts_buf.as_entire_binding() },
            ],
        });

        // 2D dispatch geometry for Stage 4 (safe past 65535 * 256 = 16.7M raw vertices)
        let total_wg4 = total_raw_verts.div_ceil(256);
        let (wg4_x, wg4_y) = if total_wg4 <= MAX_WG_X {
            (total_wg4, 1u32)
        } else {
            let x = 32768u32;
            let y = total_wg4.div_ceil(x);
            (x, y)
        };
        let stage4_params_buf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("stage4_params"),
            contents: bytemuck::bytes_of(&Stage4Params {
                num_raw_verts: total_raw_verts,
                grid_x_elems: wg4_x * 256,
                _pad1: 0,
                _pad2: 0,
            }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let stage4_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("stage4_bg"),
            layout: &self.stage4_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: stage4_params_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: raw_verts_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: flags_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: compact_offsets_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: compacted_verts_buf.as_entire_binding() },
            ],
        });
        let stage34_alloc = t_a34.elapsed();

        // --- Stage 3 (Scatter) + Stage 4 (Flag + Scan + Compact) in 1 submission ---
        let t_s34 = Instant::now();
        let mut enc34 = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("stage34_enc"),
        });
        {
            let mut pass = enc34.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("stage3_scatter_and_4a_flag"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.stage3_scatter_pl);
            pass.set_bind_group(0, &stage3_bg, &[]);
            pass.dispatch_workgroups(wg_verts, 1, 1);

            pass.set_pipeline(&self.stage4_flag_pl);
            pass.set_bind_group(0, &stage4_bg, &[]);
            pass.dispatch_workgroups(wg4_x, wg4_y, 1);
        }
        let total_compacted_buf = self.encode_exclusive_scan(&mut enc34, &flags_buf, &compact_offsets_buf, total_raw_verts)?;
        {
            let mut pass = enc34.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("stage4c_compact"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.stage4_compact_pl);
            pass.set_bind_group(0, &stage4_bg, &[]);
            pass.dispatch_workgroups(wg4_x, wg4_y, 1);
        }
        self.queue.submit(Some(enc34.finish()));
        self.device.poll(wgpu::Maintain::Wait);
        let stage34_compute = t_s34.elapsed();

        // --- Readback ---
        let t_rb = Instant::now();
        let total_compacted_verts = self.read_u32_sync(&total_compacted_buf)?;
        let verts = if readback_verts && total_compacted_verts > 0 {
            let byte_len = (total_compacted_verts as u64) * std::mem::size_of::<OutVert>() as u64;
            let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("compacted_staging"),
                size: byte_len,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("readback_enc"),
            });
            enc.copy_buffer_to_buffer(&compacted_verts_buf, 0, &staging, 0, byte_len);
            self.queue.submit(Some(enc.finish()));

            let slice = staging.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            self.device.poll(wgpu::Maintain::Wait);
            rx.recv()??;
            let data = slice.get_mapped_range();
            let out: Vec<OutVert> = bytemuck::cast_slice(&data).to_vec();
            drop(data);
            staging.unmap();
            out
        } else {
            Vec::new()
        };
        let readback = t_rb.elapsed();
        let total = t_total.elapsed();

        Ok(GpuRunResult {
            timings: GpuTimings {
                upload_and_alloc,
                stage12_compute,
                stage34_alloc,
                stage34_compute,
                readback,
                total,
            },
            total_tile_slots,
            total_raw_verts,
            total_compacted_verts,
            verts,
        })
    }
}

fn bgl_uniform(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn bgl_storage(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
