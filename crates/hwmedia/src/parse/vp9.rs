use super::bits::BitReader;
use super::vp9_quant::{AC_Q_10, AC_Q_12, DC_Q_10, DC_Q_12};

pub const KEY_FRAME: u32 = 0;
const SYNC_CODE: u32 = 0x49_83_42;

pub const DC_Q: [i16; 256] = [
    4, 8, 8, 9, 10, 11, 12, 12, 13, 14, 15, 16, 17, 18, 19, 19, 20, 21, 22, 23, 24, 25, 26, 26, 27,
    28, 29, 30, 31, 32, 32, 33, 34, 35, 36, 37, 38, 38, 39, 40, 41, 42, 43, 43, 44, 45, 46, 47, 48,
    48, 49, 50, 51, 52, 53, 53, 54, 55, 56, 57, 57, 58, 59, 60, 61, 62, 62, 63, 64, 65, 66, 66, 67,
    68, 69, 70, 70, 71, 72, 73, 74, 74, 75, 76, 77, 78, 78, 79, 80, 81, 81, 82, 83, 84, 85, 85, 87,
    88, 90, 92, 93, 95, 96, 98, 99, 101, 102, 104, 105, 107, 108, 110, 111, 113, 114, 116, 117,
    118, 120, 121, 123, 125, 127, 129, 131, 134, 136, 138, 140, 142, 144, 146, 148, 150, 152, 154,
    156, 158, 161, 164, 166, 169, 172, 174, 177, 180, 182, 185, 187, 190, 192, 195, 199, 202, 205,
    208, 211, 214, 217, 220, 223, 226, 230, 233, 237, 240, 243, 247, 250, 253, 257, 261, 265, 269,
    272, 276, 280, 284, 288, 292, 296, 300, 304, 309, 313, 317, 322, 326, 330, 335, 340, 344, 349,
    354, 359, 364, 369, 374, 379, 384, 389, 395, 400, 406, 411, 417, 423, 429, 435, 441, 447, 454,
    461, 467, 475, 482, 489, 497, 505, 513, 522, 530, 539, 549, 559, 569, 579, 590, 602, 614, 626,
    640, 654, 668, 684, 700, 717, 736, 755, 775, 796, 819, 843, 869, 896, 925, 955, 988, 1022,
    1058, 1098, 1139, 1184, 1232, 1282, 1336,
];

const AC_Q_TAIL: [i16; 160] = [
    104, 106, 108, 110, 112, 114, 116, 118, 120, 122, 124, 126, 128, 130, 132, 134, 136, 138, 140,
    142, 144, 146, 148, 150, 152, 155, 158, 161, 164, 167, 170, 173, 176, 179, 182, 185, 188, 191,
    194, 197, 200, 203, 207, 211, 215, 219, 223, 227, 231, 235, 239, 243, 247, 251, 255, 260, 265,
    270, 275, 280, 285, 290, 295, 300, 305, 311, 317, 323, 329, 335, 341, 347, 353, 359, 366, 373,
    380, 387, 394, 401, 408, 416, 424, 432, 440, 448, 456, 465, 474, 483, 492, 501, 510, 520, 530,
    540, 550, 560, 571, 582, 593, 604, 615, 627, 639, 651, 663, 676, 689, 702, 715, 729, 743, 757,
    771, 786, 801, 816, 832, 848, 864, 881, 898, 915, 933, 951, 969, 988, 1007, 1026, 1046, 1066,
    1087, 1108, 1129, 1151, 1173, 1196, 1219, 1243, 1267, 1292, 1317, 1343, 1369, 1396, 1423, 1451,
    1479, 1508, 1537, 1567, 1597, 1628, 1660, 1692, 1725, 1759, 1793, 1828,
];

pub fn dc_q(index: i32, bit_depth: u32) -> i16 {
    let index = index.clamp(0, 255) as usize;
    match bit_depth {
        12 => DC_Q_12[index],
        10 => DC_Q_10[index],
        _ => DC_Q[index],
    }
}

pub fn ac_q(index: i32, bit_depth: u32) -> i16 {
    let index = index.clamp(0, 255);
    match bit_depth {
        12 => return AC_Q_12[index as usize],
        10 => return AC_Q_10[index as usize],
        _ => {}
    }
    match index {
        0 => 4,
        i @ 1..=95 => (i + 7) as i16,
        i => AC_Q_TAIL[(i - 96) as usize],
    }
}

#[cfg(any(target_vendor = "apple", test))]
const LEVEL_PICTURE_SIZES: [(u8, u64); 8] = [
    (10, 36_864),
    (11, 73_728),
    (20, 122_880),
    (21, 245_760),
    (30, 552_960),
    (31, 983_040),
    (40, 2_228_224),
    (50, 8_912_896),
];

#[cfg(any(target_vendor = "apple", test))]
const LARGEST_LEVEL: u8 = 60;

#[cfg(any(target_vendor = "apple", test))]
fn level_for(width: u32, height: u32) -> u8 {
    let size = u64::from(width) * u64::from(height);
    LEVEL_PICTURE_SIZES
        .iter()
        .find(|(_, limit)| size <= *limit)
        .map_or(LARGEST_LEVEL, |(level, _)| *level)
}

#[cfg(any(target_vendor = "apple", test))]
pub struct CodecRecord {
    pub profile: u32,
    pub bit_depth: u32,
    pub subsampling: (u32, u32),
    pub color_space: u32,
    pub full_range: bool,
    pub width: u32,
    pub height: u32,
}

#[cfg(any(target_vendor = "apple", test))]
impl CodecRecord {
    pub fn of_key_frame(data: &[u8]) -> Option<Self> {
        let h = parse_frame_header(data, &mut Persistent::default())
            .filter(|h| h.show_existing.is_none() && h.frame_type == KEY_FRAME)?;
        Some(Self {
            profile: h.profile,
            bit_depth: h.bit_depth,
            subsampling: h.subsampling,
            color_space: h.color_space,
            full_range: h.full_range,
            width: h.width,
            height: h.height,
        })
    }

    pub fn vpcc(&self) -> [u8; 12] {
        let chroma = match self.subsampling {
            (1, 1) => 1,
            (1, _) => 2,
            _ => 3,
        };
        let (primaries, transfer, matrix) = match self.color_space {
            1 => (5, 6, 5),
            2 => (1, 1, 1),
            3 => (6, 6, 6),
            4 => (7, 7, 7),
            5 if self.bit_depth > 10 => (9, 15, 9),
            5 => (9, 14, 9),
            7 => (1, 13, 0),
            _ => (2, 2, 2),
        };
        let packed = (self.bit_depth as u8) << 4 | chroma << 1 | u8::from(self.full_range);
        [
            1,
            0,
            0,
            0,
            self.profile as u8,
            level_for(self.width, self.height),
            packed,
            primaries,
            transfer,
            matrix,
            0,
            0,
        ]
    }
}

pub fn split_superframe(data: &[u8]) -> Vec<&[u8]> {
    let Some(&marker) = data.last() else {
        return Vec::new();
    };
    if marker & 0xe0 == 0xc0 {
        let frames = usize::from(marker & 7) + 1;
        let mag = usize::from((marker >> 3) & 3) + 1;
        let index = 2 + mag * frames;
        if data.len() >= index && data[data.len() - index] == marker {
            let mut out = Vec::new();
            let mut at = 0;
            let mut pos = data.len() - index + 1;
            for _ in 0..frames {
                let mut size = 0usize;
                for b in 0..mag {
                    size |= usize::from(data[pos + b]) << (8 * b);
                }
                pos += mag;
                if size == 0 || at + size > data.len() - index {
                    break;
                }
                out.push(&data[at..at + size]);
                at += size;
            }
            return out;
        }
    }
    vec![data]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SegmentFeature {
    pub enabled: bool,
    pub value: i32,
}

#[derive(Clone, Debug)]
pub struct Persistent {
    pub ref_deltas: [i32; 4],
    pub mode_deltas: [i32; 2],
    pub tree_probs: [u8; 7],
    pub pred_probs: [u8; 3],
    pub abs_delta: bool,
    pub features: [[SegmentFeature; 4]; 8],
    pub slot_sizes: [(u32, u32); 8],
    pub bit_depth: u32,
    pub subsampling: (u32, u32),
}

impl Default for Persistent {
    fn default() -> Self {
        Self {
            ref_deltas: [1, 0, -1, -1],
            mode_deltas: [0, 0],
            tree_probs: [255; 7],
            pred_probs: [255; 3],
            abs_delta: false,
            features: [[SegmentFeature::default(); 4]; 8],
            slot_sizes: [(0, 0); 8],
            bit_depth: 8,
            subsampling: (1, 1),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct FrameHeader {
    pub profile: u32,
    pub show_existing: Option<usize>,
    pub frame_type: u32,
    pub show_frame: bool,
    pub error_resilient: bool,
    pub intra_only: bool,
    pub reset_frame_context: u32,
    pub subsampling: (u32, u32),
    pub bit_depth: u32,
    pub color_space: u32,
    pub full_range: bool,
    pub refresh_flags: u8,
    pub ref_idx: [usize; 3],
    pub sign_bias: [bool; 3],
    pub width: u32,
    pub height: u32,
    pub high_precision_mv: bool,
    pub interp_filter: u32,
    pub refresh_frame_context: bool,
    pub frame_parallel: bool,
    pub frame_context_idx: u32,
    pub filter_level: u32,
    pub sharpness: u32,
    pub delta_enabled: bool,
    pub base_q_idx: i32,
    pub delta_q: [i32; 3],
    pub segmentation: bool,
    pub seg_update_map: bool,
    pub seg_temporal_update: bool,
    pub log2_tile_cols: u32,
    pub log2_tile_rows: u32,
    pub header_size: u32,
    pub uncompressed_size: u32,
}

impl FrameHeader {
    pub fn intra(&self) -> bool {
        self.frame_type == KEY_FRAME || self.intra_only
    }

    pub fn lossless(&self) -> bool {
        self.base_q_idx == 0 && self.delta_q == [0, 0, 0]
    }

    pub fn segment_qindex(&self, state: &Persistent, seg: usize) -> i32 {
        let f = state.features[seg][0];
        if self.segmentation && f.enabled {
            if state.abs_delta {
                f.value
            } else {
                (self.base_q_idx + f.value).clamp(0, 255)
            }
        } else {
            self.base_q_idx
        }
    }

    pub fn segment_filter_levels(&self, state: &Persistent, seg: usize) -> [[u8; 2]; 4] {
        let f = state.features[seg][1];
        let mut level = self.filter_level as i32;
        if self.segmentation && f.enabled {
            level = if state.abs_delta {
                f.value
            } else {
                level + f.value
            };
            level = level.clamp(0, 63);
        }
        let shift = level >> 5;
        let clip = |v: i32| v.clamp(0, 63) as u8;
        let r = state.ref_deltas;
        let m = state.mode_deltas;
        let mut out = [[level as u8; 2]; 4];
        if self.delta_enabled {
            out[0] = [clip(level + (r[0] << shift)); 2];
            for (j, row) in out.iter_mut().enumerate().skip(1) {
                row[0] = clip(level + ((r[j] + m[0]) << shift));
                row[1] = clip(level + ((r[j] + m[1]) << shift));
            }
        }
        out
    }
}

fn su(r: &mut BitReader, bits: u32) -> Option<i32> {
    let value = r.bits(bits)? as i32;
    Some(if r.flag()? { -value } else { value })
}

fn color_config(r: &mut BitReader, h: &mut FrameHeader) -> Option<()> {
    h.bit_depth = 8;
    if h.profile >= 2 {
        h.bit_depth = if r.flag()? { 12 } else { 10 };
    }
    let color_space = r.bits(3)?;
    h.color_space = color_space;
    if color_space != 7 {
        h.full_range = r.flag()?;
        if h.profile == 1 || h.profile == 3 {
            h.subsampling = (r.bit()?, r.bit()?);
            r.skip(1)?;
        } else {
            h.subsampling = (1, 1);
        }
    } else {
        h.full_range = true;
        h.subsampling = (0, 0);
        if h.profile == 1 || h.profile == 3 {
            r.skip(1)?;
        }
    }
    Some(())
}

fn frame_size(r: &mut BitReader, h: &mut FrameHeader) -> Option<()> {
    h.width = r.bits(16)? + 1;
    h.height = r.bits(16)? + 1;
    Some(())
}

fn render_size(r: &mut BitReader) -> Option<()> {
    if r.flag()? {
        r.skip(32)?;
    }
    Some(())
}

pub fn parse_frame_header(data: &[u8], state: &mut Persistent) -> Option<FrameHeader> {
    let mut r = BitReader::new(data);
    let mut h = FrameHeader::default();
    if r.bits(2)? != 2 {
        return None;
    }
    let low = r.bit()?;
    let high = r.bit()?;
    h.profile = (high << 1) | low;
    if h.profile == 3 {
        r.skip(1)?;
    }
    if r.flag()? {
        h.show_existing = Some(r.bits(3)? as usize);
        return Some(h);
    }
    h.frame_type = r.bit()?;
    h.show_frame = r.flag()?;
    h.error_resilient = r.flag()?;
    if h.frame_type == KEY_FRAME {
        if r.bits(24)? != SYNC_CODE {
            return None;
        }
        color_config(&mut r, &mut h)?;
        state.bit_depth = h.bit_depth;
        state.subsampling = h.subsampling;
        frame_size(&mut r, &mut h)?;
        render_size(&mut r)?;
        h.refresh_flags = 0xff;
    } else {
        h.intra_only = if h.show_frame { false } else { r.flag()? };
        h.reset_frame_context = if h.error_resilient { 0 } else { r.bits(2)? };
        if h.intra_only {
            if r.bits(24)? != SYNC_CODE {
                return None;
            }
            if h.profile > 0 {
                color_config(&mut r, &mut h)?;
            } else {
                h.bit_depth = 8;
                h.subsampling = (1, 1);
            }
            state.bit_depth = h.bit_depth;
            state.subsampling = h.subsampling;
            h.refresh_flags = r.bits(8)? as u8;
            frame_size(&mut r, &mut h)?;
            render_size(&mut r)?;
        } else {
            h.bit_depth = state.bit_depth;
            h.subsampling = state.subsampling;
            h.refresh_flags = r.bits(8)? as u8;
            for i in 0..3 {
                h.ref_idx[i] = r.bits(3)? as usize;
                h.sign_bias[i] = r.flag()?;
            }
            let mut found = false;
            for i in 0..3 {
                if r.flag()? {
                    (h.width, h.height) = state.slot_sizes[h.ref_idx[i]];
                    found = true;
                    break;
                }
            }
            if !found {
                frame_size(&mut r, &mut h)?;
            }
            render_size(&mut r)?;
            h.high_precision_mv = r.flag()?;
            h.interp_filter = if r.flag()? {
                4
            } else {
                [1, 0, 2, 3][r.bits(2)? as usize]
            };
        }
    }
    if !h.error_resilient {
        h.refresh_frame_context = r.flag()?;
        h.frame_parallel = r.flag()?;
    } else {
        h.frame_parallel = true;
    }
    h.frame_context_idx = r.bits(2)?;
    if h.intra() || h.error_resilient {
        state.ref_deltas = [1, 0, -1, -1];
        state.mode_deltas = [0, 0];
        state.features = [[SegmentFeature::default(); 4]; 8];
        state.abs_delta = false;
    }
    h.filter_level = r.bits(6)?;
    h.sharpness = r.bits(3)?;
    h.delta_enabled = r.flag()?;
    if h.delta_enabled && r.flag()? {
        for d in state.ref_deltas.iter_mut() {
            if r.flag()? {
                *d = su(&mut r, 6)?;
            }
        }
        for d in state.mode_deltas.iter_mut() {
            if r.flag()? {
                *d = su(&mut r, 6)?;
            }
        }
    }
    h.base_q_idx = r.bits(8)? as i32;
    for d in h.delta_q.iter_mut() {
        if r.flag()? {
            *d = su(&mut r, 4)?;
        }
    }
    h.segmentation = r.flag()?;
    if h.segmentation {
        h.seg_update_map = r.flag()?;
        if h.seg_update_map {
            for p in state.tree_probs.iter_mut() {
                *p = if r.flag()? { r.bits(8)? as u8 } else { 255 };
            }
            h.seg_temporal_update = r.flag()?;
            for p in state.pred_probs.iter_mut() {
                *p = if h.seg_temporal_update && r.flag()? {
                    r.bits(8)? as u8
                } else {
                    255
                };
            }
        }
        if r.flag()? {
            state.abs_delta = r.flag()?;
            let bits = [8, 6, 2, 0];
            let signed = [true, true, false, false];
            for seg in state.features.iter_mut() {
                for (k, f) in seg.iter_mut().enumerate() {
                    f.enabled = r.flag()?;
                    f.value = 0;
                    if f.enabled {
                        let mut v = r.bits(bits[k])? as i32;
                        if signed[k] && r.flag()? {
                            v = -v;
                        }
                        f.value = v;
                    }
                }
            }
        }
    }
    let sb_cols = h.width.div_ceil(64);
    let mut min_log2 = 0;
    while (64 << min_log2) < sb_cols {
        min_log2 += 1;
    }
    let mut max_log2 = 1;
    while (sb_cols >> max_log2) >= 4 {
        max_log2 += 1;
    }
    max_log2 -= 1;
    h.log2_tile_cols = min_log2;
    while h.log2_tile_cols < max_log2 && r.flag()? {
        h.log2_tile_cols += 1;
    }
    h.log2_tile_rows = r.bit()?;
    if h.log2_tile_rows == 1 {
        h.log2_tile_rows += r.bit()?;
    }
    h.header_size = r.bits(16)?;
    h.uncompressed_size = r.position().div_ceil(8) as u32;
    if h.header_size == 0 || (h.uncompressed_size + h.header_size) as usize > data.len() {
        return None;
    }
    Some(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IVF: &[u8] = include_bytes!("../../tests/fixtures/vp9_alt.ivf");

    fn ivf_frames() -> Vec<&'static [u8]> {
        let mut at = 32;
        let mut out = Vec::new();
        while at + 12 <= IVF.len() {
            let size = u32::from_le_bytes(IVF[at..at + 4].try_into().unwrap()) as usize;
            out.push(&IVF[at + 12..at + 12 + size]);
            at += 12 + size;
        }
        out
    }

    #[test]
    fn codec_record_of_fixture_key_frame() {
        let record = CodecRecord::of_key_frame(ivf_frames()[0]).unwrap();
        let vpcc = record.vpcc();
        assert_eq!(&vpcc[..5], [1, 0, 0, 0, 0]);
        assert_eq!(vpcc[5], level_for(record.width, record.height));
        assert_eq!(vpcc[6] >> 1, 8 << 3 | 1);
        assert!(CodecRecord::of_key_frame(ivf_frames()[1]).is_none());
        assert_eq!(level_for(1920, 1080), 40);
        assert_eq!(level_for(8192, 4320), 60);
    }

    #[test]
    fn quant_tables_match_libvpx() {
        assert_eq!(ac_q(0, 8), 4);
        assert_eq!(ac_q(1, 8), 8);
        assert_eq!(ac_q(95, 8), 102);
        assert_eq!(ac_q(96, 8), 104);
        assert_eq!(ac_q(255, 8), 1828);
        assert_eq!(dc_q(255, 8), 1336);
        assert_eq!(dc_q(98, 8), 90);
        assert_eq!(dc_q(255, 10), 5347);
        assert_eq!(ac_q(255, 10), 7312);
    }

    #[test]
    fn fixture_headers_parse() {
        let mut state = Persistent::default();
        let mut shown = 0;
        let mut hidden = 0;
        for packet in ivf_frames() {
            for frame in split_superframe(packet) {
                let h = parse_frame_header(frame, &mut state).expect("header");
                if h.show_existing.is_some() {
                    shown += 1;
                    continue;
                }
                assert_eq!((h.width, h.height), (330, 250));
                for (i, size) in state.slot_sizes.iter_mut().enumerate() {
                    if h.refresh_flags & (1 << i) != 0 {
                        *size = (h.width, h.height);
                    }
                }
                if h.show_frame {
                    shown += 1;
                } else {
                    hidden += 1;
                }
            }
        }
        assert_eq!(shown, 20);
        assert!(hidden > 0);
    }
}
