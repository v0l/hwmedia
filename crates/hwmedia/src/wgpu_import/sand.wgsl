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
    pad0: u32,
    pad1: u32,
    pad2: u32,
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> src: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst: array<u32>;

fn code(s: u32, y: u32) -> u32 {
    if (s >= p.row_samples) {
        return 0u;
    }
    let column = s / p.column_samples;
    let within = s % p.column_samples;
    let at = p.src_base_word + column * p.column_stride_words + y * p.line_words + within / p.samples_per_word;
    let mask = (1u << p.sample_bits) - 1u;
    return (src[at] >> ((within % p.samples_per_word) * p.sample_bits)) & mask;
}

fn unit(c: u32) -> f32 {
    return f32(c << p.msb_shift) / 65535.0;
}

@compute @workgroup_size(8, 8, 1)
fn detile(@builtin(global_invocation_id) id: vec3<u32>) {
    let x = id.x;
    let y = id.y;
    if (x >= p.row_words || y >= p.rows) {
        return;
    }
    var word = 0u;
    if (p.out_kind == 0u) {
        let s = x * 4u;
        word = code(s, y) | (code(s + 1u, y) << 8u) | (code(s + 2u, y) << 16u) | (code(s + 3u, y) << 24u);
    } else if (p.out_kind == 1u) {
        let s = x * 2u;
        word = (code(s, y) << p.msb_shift) | ((code(s + 1u, y) << p.msb_shift) << 16u);
    } else {
        let s = x * 2u;
        word = pack2x16float(vec2<f32>(unit(code(s, y)), unit(code(s + 1u, y))));
    }
    dst[p.out_base_word + y * p.out_row_words + x] = word;
}
