// Stage 2 (and Stage 4b): Work-efficient Blelloch Exclusive Prefix Scan for u32 arrays
// Additive monoid (+, 0). Block size = 512 elements per 256-thread workgroup.

struct ScanParams {
    n: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var<uniform> params: ScanParams;
@group(0) @binding(1) var<storage, read> input: array<u32>;
@group(0) @binding(2) var<storage, read_write> output: array<u32>;
@group(0) @binding(3) var<storage, read_write> block_sums: array<u32>;

var<workgroup> temp: array<u32, 512>;

@compute @workgroup_size(256)
fn scan_blocks(
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let tid = lid.x;
    let base = wid.x * 512u;
    let i0 = base + tid;
    let i1 = base + tid + 256u;

    temp[tid] = select(0u, input[i0], i0 < params.n);
    temp[tid + 256u] = select(0u, input[i1], i1 < params.n);

    // Up-sweep (reduction) phase
    var offset: u32 = 1u;
    for (var d: u32 = 256u; d > 0u; d >>= 1u) {
        workgroupBarrier();
        if (tid < d) {
            let ai = offset * (2u * tid + 1u) - 1u;
            let bi = offset * (2u * tid + 2u) - 1u;
            temp[bi] += temp[ai];
        }
        offset <<= 1u;
    }

    // Save block total and clear last element for exclusive scan
    workgroupBarrier();
    if (tid == 0u) {
        block_sums[wid.x] = temp[511u];
        temp[511u] = 0u;
    }

    // Down-sweep phase
    for (var d: u32 = 1u; d < 512u; d <<= 1u) {
        offset >>= 1u;
        workgroupBarrier();
        if (tid < d) {
            let ai = offset * (2u * tid + 1u) - 1u;
            let bi = offset * (2u * tid + 2u) - 1u;
            let t = temp[ai];
            temp[ai] = temp[bi];
            temp[bi] += t;
        }
    }

    workgroupBarrier();
    if (i0 < params.n) {
        output[i0] = temp[tid];
    }
    if (i1 < params.n) {
        output[i1] = temp[tid + 256u];
    }
}

@compute @workgroup_size(256)
fn add_block_sums(
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let tid = lid.x;
    let base = wid.x * 512u;
    let add = block_sums[wid.x];
    if (add == 0u) {
        return;
    }
    let i0 = base + tid;
    let i1 = base + tid + 256u;
    if (i0 < params.n) {
        output[i0] += add;
    }
    if (i1 < params.n) {
        output[i1] += add;
    }
}
