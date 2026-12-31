// Stage 1: Map (Web Mercator z14 projection + Manhattan tile count per edge)
// - X: exact u32 rational arithmetic (1 z14 tile = 3515625 / 16 in 1e-7 deg units)
// - Y: f64-precomputed 1/32-degree cubic Taylor anchor table (fast-math immune, < 1e-5 px error)

struct Params {
    num_verts: u32,
    num_lines: u32,
    table_len: u32,
    _pad1: u32,
};

struct MercYAnchor {
    ty0: u32,
    ly0: f32,
    c1: f32,
    c2: f32,
    c3: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

struct ProjVert {
    tx: u32,
    ty: u32,
    lx: f32,
    ly: f32,
};

const LAT_MIN_E7: i32 = -850511288;
const LAT_MAX_E7: i32 = 850511288;
const TABLE_BASE_E7: i32 = -850625000; // -2722 * 312500
const TABLE_STEP_E7: i32 = 312500;     // 0.03125 deg = 1/32 deg

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> coords_x: array<i32>;
@group(0) @binding(2) var<storage, read> coords_y: array<i32>;
@group(0) @binding(3) var<storage, read> line_offsets: array<u32>;
@group(0) @binding(4) var<storage, read_write> proj_verts: array<ProjVert>;
@group(0) @binding(5) var<storage, read_write> edge_counts: array<u32>;
@group(0) @binding(6) var<storage, read_write> edge_line_idx: array<u32>;
@group(0) @binding(7) var<storage, read> merc_y_table: array<MercYAnchor>;

@compute @workgroup_size(256)
fn project_vertices(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= params.num_verts) {
        return;
    }

    // --- X projection: exact integer rational arithmetic for z14 ---
    // lon_e7 in [-1.8e9, 1.8e9] -> u in [0, 3.6e9] (via bitcast to avoid i32 overflow)
    // 1 z14 tile = 3.6e9 / 16384 = 3515625 / 16
    let lon_e7 = clamp(coords_x[i], -1800000000, 1800000000);
    let u = bitcast<u32>(lon_e7) + 1800000000u;
    let q = u / 3515625u;
    let r = u - q * 3515625u;
    let r16 = r * 16u;
    let tx_raw = q * 16u + (r16 / 3515625u);
    var tx: u32;
    var lx: f32;
    if (tx_raw >= 16384u) {
        tx = 16383u;
        lx = 4096.0;
    } else {
        tx = tx_raw;
        let rem = r16 % 3515625u;
        lx = f32(rem) * (4096.0 / 3515625.0);
    }

    // --- Y projection: f64-precomputed anchor + cubic Taylor in local tile pixels ---
    let lat_e7 = coords_y[i];
    var ty: u32;
    var ly: f32;
    if (lat_e7 >= LAT_MAX_E7) {
        ty = 16383u;
        ly = 4096.0;
    } else if (lat_e7 <= LAT_MIN_E7) {
        ty = 0u;
        ly = 0.0;
    } else {
        let off = lat_e7 - TABLE_BASE_E7;
        let idx_i = clamp((off + (TABLE_STEP_E7 / 2)) / TABLE_STEP_E7, 0, i32(params.table_len) - 1);
        let anchor_lat = TABLE_BASE_E7 + idx_i * TABLE_STEP_E7;
        let d = f32(lat_e7 - anchor_lat);
        let a = merc_y_table[u32(idx_i)];
        let ly_raw = a.ly0 + d * (a.c1 + d * (a.c2 + d * a.c3));
        let tile_shift = i32(floor(ly_raw * (1.0 / 4096.0)));
        let ty_i = i32(a.ty0) + tile_shift;
        if (ty_i >= 16384) {
            ty = 16383u;
            ly = 4096.0;
        } else if (ty_i < 0) {
            ty = 0u;
            ly = 0.0;
        } else {
            ty = u32(ty_i);
            ly = clamp(ly_raw - f32(tile_shift) * 4096.0, 0.0, 4096.0);
        }
    }

    proj_verts[i] = ProjVert(tx, ty, lx, ly);
}

@compute @workgroup_size(256)
fn count_edges(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= params.num_verts) {
        return;
    }

    // Binary search line_offsets[0..=num_lines] to find line l with line_offsets[l] <= i < line_offsets[l+1]
    var lo: u32 = 0u;
    var hi: u32 = params.num_lines;
    while (lo + 1u < hi) {
        let mid = (lo + hi) >> 1u;
        if (line_offsets[mid] <= i) {
            lo = mid;
        } else {
            hi = mid;
        }
    }

    let line_end = line_offsets[lo + 1u];
    if (i + 1u >= line_end) {
        edge_counts[i] = 0u;
        edge_line_idx[i] = 0xFFFFFFFFu;
        return;
    }

    let p0 = proj_verts[i];
    let p1 = proj_verts[i + 1u];
    let dx_t = abs(i32(p1.tx) - i32(p0.tx));
    let dy_t = abs(i32(p1.ty) - i32(p0.ty));
    let k_i = u32(dx_t + dy_t + 1);

    edge_counts[i] = k_i;
    edge_line_idx[i] = lo;
}
