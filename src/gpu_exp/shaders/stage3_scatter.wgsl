// Stage 3: Scatter (2D Grid DDA clipping + 4096-extent i16 quantization)
// Writes 2 OutVerts per tile slot into `out_raw` at deterministic prefix-scanned offsets.

struct Params {
    num_verts: u32,
    zoom: u32,
    _pad0: u32,
    _pad1: u32,
};

struct ProjVert {
    tx: u32,
    ty: u32,
    lx: f32,
    ly: f32,
};

struct OutVert {
    tile_key_lo: u32, // (tx << 16) | ty
    tile_key_hi: u32, // zoom (or 0xFFFFFFFF for sentinel)
    line_id: u32,
    xy_packed: u32,   // (u32(i16(y)) << 16) | (u32(i16(x)) & 0xFFFF)
};

const INVALID_HI: u32 = 0xFFFFFFFFu;
const EXTENT: f32 = 4096.0;
const INV_EXTENT: f32 = 1.0 / 4096.0;

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> proj_verts: array<ProjVert>;
@group(0) @binding(2) var<storage, read> edge_counts: array<u32>;
@group(0) @binding(3) var<storage, read> edge_offsets: array<u32>;
@group(0) @binding(4) var<storage, read> edge_line_idx: array<u32>;
@group(0) @binding(5) var<storage, read> line_ids: array<u32>;
@group(0) @binding(6) var<storage, read_write> out_raw: array<OutVert>;

fn round_away(v: f32) -> i32 {
    if (v >= 0.0) {
        return i32(floor(v + 0.5));
    } else {
        return -i32(floor(-v + 0.5));
    }
}

fn pack_xy(x: f32, y: f32) -> u32 {
    let xi = clamp(round_away(x), -32768, 32767);
    let yi = clamp(round_away(y), -32768, 32767);
    return (u32(xi) & 0xFFFFu) | ((u32(yi) & 0xFFFFu) << 16u);
}

fn make_sentinel() -> OutVert {
    return OutVert(0xFFFFFFFFu, INVALID_HI, 0u, 0u);
}

@compute @workgroup_size(256)
fn scatter_segments(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= params.num_verts) {
        return;
    }

    let k_i = edge_counts[i];
    if (k_i == 0u) {
        return;
    }

    let base_slot = edge_offsets[i];
    let p0 = proj_verts[i];
    let p1 = proj_verts[i + 1u];
    let line_id = line_ids[edge_line_idx[i]];
    let z = params.zoom;

    // Fast path: both endpoints in the same tile (handles >95% of OSM segments)
    if (k_i == 1u) {
        let tk_lo = (p0.tx << 16u) | p0.ty;
        let out_idx = base_slot * 2u;
        out_raw[out_idx] = OutVert(tk_lo, z, line_id, pack_xy(p0.lx, p0.ly));
        out_raw[out_idx + 1u] = OutVert(tk_lo, z, line_id, pack_xy(p1.lx, p1.ly));
        return;
    }

    // Multi-tile 2D DDA grid traversal from (p0.tx, p0.ty) to (p1.tx, p1.ty)
    let tx0 = i32(p0.tx);
    let ty0 = i32(p0.ty);
    let tx1 = i32(p1.tx);
    let ty1 = i32(p1.ty);

    // Segment vector in tile units (relative to p0's tile, preserving full f32 precision)
    let dx = f32(tx1 - tx0) + (p1.lx - p0.lx) * INV_EXTENT;
    let dy = f32(ty1 - ty0) + (p1.ly - p0.ly) * INV_EXTENT;
    let p0_fx = p0.lx * INV_EXTENT;
    let p0_fy = p0.ly * INV_EXTENT;

    let step_x = select(-1, 1, tx1 >= tx0);
    let step_y = select(-1, 1, ty1 >= ty0);

    var cx = tx0;
    var cy = ty0;
    var t_cur: f32 = 0.0;
    var done = false;

    for (var s: u32 = 0u; s < k_i; s += 1u) {
        let out_idx = (base_slot + s) * 2u;
        if (done) {
            out_raw[out_idx] = make_sentinel();
            out_raw[out_idx + 1u] = make_sentinel();
            continue;
        }

        // Compute parametric t where the segment exits tile (cx, cy) along X and Y
        var t_next_x: f32 = 2.0;
        if (cx != tx1 && dx != 0.0) {
            let edge_x = select(f32(cx - tx0), f32(cx + 1 - tx0), step_x > 0);
            t_next_x = (edge_x - p0_fx) / dx;
        }
        var t_next_y: f32 = 2.0;
        if (cy != ty1 && dy != 0.0) {
            let edge_y = select(f32(cy - ty0), f32(cy + 1 - ty0), step_y > 0);
            t_next_y = (edge_y - p0_fy) / dy;
        }

        let t_end = clamp(min(1.0, min(t_next_x, t_next_y)), t_cur, 1.0);

        if (t_end > t_cur) {
            // Local coordinates inside tile (cx, cy) at t_cur and t_end
            let ox = f32(tx0 - cx);
            let oy = f32(ty0 - cy);
            let ax = clamp((ox + p0_fx + t_cur * dx) * EXTENT, 0.0, EXTENT);
            let ay = clamp((oy + p0_fy + t_cur * dy) * EXTENT, 0.0, EXTENT);
            let bx = clamp((ox + p0_fx + t_end * dx) * EXTENT, 0.0, EXTENT);
            let by = clamp((oy + p0_fy + t_end * dy) * EXTENT, 0.0, EXTENT);

            let tk_lo = (u32(cx) << 16u) | u32(cy);
            out_raw[out_idx] = OutVert(tk_lo, z, line_id, pack_xy(ax, ay));
            out_raw[out_idx + 1u] = OutVert(tk_lo, z, line_id, pack_xy(bx, by));
        } else {
            // Zero-length grazing contact on tile boundary -> drop via sentinel
            out_raw[out_idx] = make_sentinel();
            out_raw[out_idx + 1u] = make_sentinel();
        }

        t_cur = t_end;
        if (cx == tx1 && cy == ty1) {
            done = true;
        } else if (t_next_x < t_next_y) {
            cx += step_x;
        } else if (t_next_y < t_next_x) {
            cy += step_y;
        } else {
            // Exact corner crossing: step diagonally
            cx += step_x;
            cy += step_y;
        }
    }
}
