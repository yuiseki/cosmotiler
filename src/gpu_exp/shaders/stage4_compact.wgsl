// Stage 4: Stream Compaction (deduplicate consecutive identical vertices within the same
// tile and line, and remove sentinel slots from corner-skip/grazing cases).

struct CompactParams {
    num_raw_verts: u32,
    grid_x_elems: u32,
    _pad1: u32,
    _pad2: u32,
};

struct OutVert {
    tile_key_lo: u32,
    tile_key_hi: u32,
    line_id: u32,
    xy_packed: u32,
};

const INVALID_HI: u32 = 0xFFFFFFFFu;

@group(0) @binding(0) var<uniform> params: CompactParams;
@group(0) @binding(1) var<storage, read> raw_verts: array<OutVert>;
@group(0) @binding(2) var<storage, read_write> flags: array<u32>;
@group(0) @binding(3) var<storage, read> compact_offsets: array<u32>;
@group(0) @binding(4) var<storage, read_write> compacted_verts: array<OutVert>;

@compute @workgroup_size(256)
fn flag_unique(@builtin(global_invocation_id) gid: vec3<u32>) {
    let j = gid.y * params.grid_x_elems + gid.x;
    if (j >= params.num_raw_verts) {
        return;
    }

    let v = raw_verts[j];
    if (v.tile_key_hi == INVALID_HI) {
        flags[j] = 0u;
        return;
    }

    if (j == 0u) {
        flags[j] = 1u;
        return;
    }

    // Find the immediately preceding non-sentinel vertex (almost always j - 1)
    var prev_idx = j - 1u;
    var prev = raw_verts[prev_idx];
    while (prev.tile_key_hi == INVALID_HI && prev_idx > 0u) {
        prev_idx -= 1u;
        prev = raw_verts[prev_idx];
    }

    if (prev.tile_key_hi == INVALID_HI) {
        flags[j] = 1u;
        return;
    }

    let is_dup = (v.tile_key_lo == prev.tile_key_lo)
        && (v.tile_key_hi == prev.tile_key_hi)
        && (v.line_id == prev.line_id)
        && (v.xy_packed == prev.xy_packed);

    flags[j] = select(1u, 0u, is_dup);
}

@compute @workgroup_size(256)
fn compact_scatter(@builtin(global_invocation_id) gid: vec3<u32>) {
    let j = gid.y * params.grid_x_elems + gid.x;
    if (j >= params.num_raw_verts) {
        return;
    }
    if (flags[j] == 1u) {
        compacted_verts[compact_offsets[j]] = raw_verts[j];
    }
}
