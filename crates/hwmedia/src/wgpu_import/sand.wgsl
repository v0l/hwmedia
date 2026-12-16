struct Params {
    row_samples: u32,
    rows: u32,
    row_words: u32,
    out_row_words: u32,
    column_samples: u32,
    column_stride_words: u32,
    line_words: u32,
    samples_per_word: u32,
    sample_bits: u32,
    msb_shift: u32,
    out_kind: u32,
    src_base_word: u32,
    out_base_word: u32,
    inv_column_samples: u32,
    inv_samples_per_word: u32,
    pad2: u32,
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> src: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst: array<u32>;

fn locate(s: u32, y: u32) -> vec2<u32> {
    let column = u32((f32(s) + 0.5) * bitcast<f32>(p.inv_column_samples));
    let within = s - column * p.column_samples;
    let word_in_line = u32((f32(within) + 0.5) * bitcast<f32>(p.inv_samples_per_word));
    let lane = within - word_in_line * p.samples_per_word;
    let at = p.src_base_word + column * p.column_stride_words + y * p.line_words + word_in_line;
    return vec2<u32>(at, lane);
}

fn lane_code(w: u32, lane: u32) -> u32 {
    let mask = (1u << p.sample_bits) - 1u;
    return (w >> (lane * p.sample_bits)) & mask;
}

fn live(s: u32) -> bool {
    return s < p.row_samples;
}

fn unit(c: u32) -> f32 {
    return f32(c << p.msb_shift) / 65535.0;
}

@compute @workgroup_size(128, 1, 1)
fn detile(@builtin(global_invocation_id) id: vec3<u32>) {
    let x = id.x;
    let y = id.y;
    if (x >= p.row_words || y >= p.rows) {
        return;
    }
    var word = 0u;
    if (p.out_kind == 0u) {
        let s = x * 4u;
        let at = locate(s, y);
        let w = src[at.x];
        let valid = min(4u, p.row_samples - min(s, p.row_samples));
        var keep = 0xffffffffu;
        if (valid < 4u) {
            keep = (1u << (valid * 8u)) - 1u;
        }
        word = w & keep;
    } else {
        let s = x * 2u;
        let first = locate(s, y);
        let w0 = src[first.x];
        var a = 0u;
        var b = 0u;
        if (live(s)) {
            a = lane_code(w0, first.y);
        }
        if (live(s + 1u)) {
            if (first.y + 1u < p.samples_per_word) {
                b = lane_code(w0, first.y + 1u);
            } else {
                let next = locate(s + 1u, y);
                b = lane_code(src[next.x], next.y);
            }
        }
        if (p.out_kind == 1u) {
            word = (a << p.msb_shift) | ((b << p.msb_shift) << 16u);
        } else {
            word = pack2x16float(vec2<f32>(unit(a), unit(b)));
        }
    }
    dst[p.out_base_word + y * p.out_row_words + x] = word;
}
