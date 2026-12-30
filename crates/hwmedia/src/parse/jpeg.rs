use jfifdump::{Reader, SegmentKind};

use crate::{Error, Layer, Result};

pub const BASE_LUMA_QUANT: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

pub const BASE_CHROMA_QUANT: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HuffmanTable {
    pub lengths: [u8; 16],
    pub values: Vec<u8>,
}

const LUMA_DC_LENGTHS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const CHROMA_DC_LENGTHS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const DC_VALUES: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const LUMA_AC_LENGTHS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125];
const CHROMA_AC_LENGTHS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 119];

const LUMA_AC_VALUES: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

const CHROMA_AC_VALUES: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

pub fn standard_dc(table: usize) -> HuffmanTable {
    let lengths = [LUMA_DC_LENGTHS, CHROMA_DC_LENGTHS][table];
    HuffmanTable {
        lengths,
        values: DC_VALUES.to_vec(),
    }
}

pub fn standard_ac(table: usize) -> HuffmanTable {
    let (lengths, values) = [
        (LUMA_AC_LENGTHS, LUMA_AC_VALUES),
        (CHROMA_AC_LENGTHS, CHROMA_AC_VALUES),
    ][table];
    HuffmanTable {
        lengths,
        values: values.to_vec(),
    }
}

pub fn zigzag(natural: &[u8; 64]) -> [u8; 64] {
    ZIGZAG.map(|at| natural[at])
}

pub fn scaled_quant(base: &[u8; 64], quality: u8) -> [u8; 64] {
    let quality = u32::from(quality.clamp(1, 100));
    let scale = if quality < 50 {
        5000 / quality
    } else {
        200 - quality * 2
    };
    zigzag(base).map(|v| (u32::from(v) * scale / 100).clamp(1, 255) as u8)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sampling {
    Gray,
    Yuv420,
    Yuv422,
    Yuv440,
    Yuv444,
    Yuv411,
}

impl Sampling {
    pub fn chroma_step(self) -> (usize, usize) {
        match self {
            Sampling::Gray | Sampling::Yuv444 => (1, 1),
            Sampling::Yuv420 => (2, 2),
            Sampling::Yuv422 => (2, 1),
            Sampling::Yuv440 => (1, 2),
            Sampling::Yuv411 => (4, 1),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Component {
    pub id: u8,
    pub h: u8,
    pub v: u8,
    pub quant: u8,
    pub dc: u8,
    pub ac: u8,
}

#[derive(Clone, Debug)]
pub struct Picture<'a> {
    pub width: u32,
    pub height: u32,
    pub sampling: Sampling,
    pub components: Vec<Component>,
    pub quant: [Option<[u8; 64]>; 4],
    pub dc: [Option<HuffmanTable>; 2],
    pub ac: [Option<HuffmanTable>; 2],
    pub restart_interval: u16,
    pub scan: &'a [u8],
}

impl Picture<'_> {
    pub fn mcu_size(&self) -> (u32, u32) {
        let (x, y) = self.sampling.chroma_step();
        (8 * x as u32, 8 * y as u32)
    }

    pub fn mcus(&self) -> u32 {
        let (w, h) = self.mcu_size();
        self.width.div_ceil(w) * self.height.div_ceil(h)
    }
}

fn bad(what: impl std::fmt::Display) -> Error {
    Error::invalid_config(format!("bad JPEG: {what}"))
}

fn unsupported(what: impl Into<String>) -> Error {
    Error::unsupported(Layer::Capability, what.into())
}

fn sampling_of(components: &[Component]) -> Result<Sampling> {
    match components {
        [_] => Ok(Sampling::Gray),
        [y, cb, cr] => {
            if (cb.h, cb.v) != (cr.h, cr.v) || cb.h == 0 || cb.v == 0 {
                return Err(unsupported("uneven JPEG chroma sampling"));
            }
            if y.h % cb.h != 0 || y.v % cb.v != 0 {
                return Err(unsupported("fractional JPEG chroma sampling"));
            }
            match (y.h / cb.h, y.v / cb.v, cb.h, cb.v) {
                (2, 2, 1, 1) => Ok(Sampling::Yuv420),
                (2, 1, 1, 1) => Ok(Sampling::Yuv422),
                (1, 2, 1, 1) => Ok(Sampling::Yuv440),
                (1, 1, 1, 1) => Ok(Sampling::Yuv444),
                (4, 1, 1, 1) => Ok(Sampling::Yuv411),
                _ => Err(unsupported(format!(
                    "JPEG sampling {}x{} with {}x{} chroma",
                    y.h, y.v, cb.h, cb.v
                ))),
            }
        }
        _ => Err(unsupported(format!(
            "a JPEG with {} components",
            components.len()
        ))),
    }
}

fn entropy_data(data: &[u8], scan_marker: usize) -> Result<&[u8]> {
    let length = data
        .get(scan_marker + 2..scan_marker + 4)
        .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
        .ok_or_else(|| bad("truncated scan header"))?;
    let rest = data
        .get(scan_marker + 2 + length..)
        .ok_or_else(|| bad("truncated scan"))?;
    let end = rest
        .windows(2)
        .position(|w| w[0] == 0xff && !matches!(w[1], 0x00 | 0xd0..=0xd7 | 0xff))
        .ok_or_else(|| bad("the scan has no end marker"))?;
    if rest[end + 1] != 0xd9 {
        return Err(unsupported("a JPEG with more than one scan"));
    }
    Ok(&rest[..end])
}

pub fn parse(data: &[u8]) -> Result<Picture<'_>> {
    let mut reader = Reader::new(data).map_err(|e| bad(format!("{e:?}")))?;
    let mut frame: Option<(u32, u32, Vec<Component>)> = None;
    let mut quant = [None; 4];
    let mut dc: [Option<HuffmanTable>; 2] = [None, None];
    let mut ac: [Option<HuffmanTable>; 2] = [None, None];
    let mut restart_interval = 0;
    loop {
        let segment = reader.next_segment().map_err(|e| bad(format!("{e:?}")))?;
        match segment.kind {
            SegmentKind::Frame(f) => {
                if !matches!(f.sof, 0xc0 | 0xc1) || f.precision != 8 {
                    return Err(unsupported("only baseline 8 bit JPEG is decoded"));
                }
                if f.dimension_x == 0 || f.dimension_y == 0 {
                    return Err(bad("zero size"));
                }
                let components = f
                    .components
                    .iter()
                    .map(|c| Component {
                        id: c.id,
                        h: c.horizontal_sampling_factor,
                        v: c.vertical_sampling_factor,
                        quant: c.quantization_table,
                        dc: 0,
                        ac: 0,
                    })
                    .collect();
                frame = Some((f.dimension_x.into(), f.dimension_y.into(), components));
            }
            SegmentKind::Dqt(tables) => {
                for t in tables {
                    if t.precision != 0 {
                        return Err(unsupported("16 bit JPEG quantiser tables"));
                    }
                    *quant
                        .get_mut(usize::from(t.dest))
                        .ok_or_else(|| bad("quantiser table id"))? = Some(*t.values);
                }
            }
            SegmentKind::Dht(tables) => {
                for t in tables {
                    let dc_table = t.class == 0;
                    let most = if dc_table { 12 } else { 162 };
                    if t.values.len() > most {
                        return Err(bad("oversized Huffman table"));
                    }
                    let slot = if dc_table { &mut dc } else { &mut ac };
                    *slot
                        .get_mut(usize::from(t.dest))
                        .ok_or_else(|| unsupported("more than two JPEG Huffman tables"))? =
                        Some(HuffmanTable {
                            lengths: t.code_lengths,
                            values: t.values,
                        });
                }
            }
            SegmentKind::Dri(interval) => restart_interval = interval,
            SegmentKind::App { nr: 14, data }
                if data.starts_with(b"Adobe") && data.get(11) == Some(&0) =>
            {
                return Err(unsupported("RGB and CMYK JPEG"));
            }
            SegmentKind::Scan(scan) => {
                let (width, height, mut components) =
                    frame.ok_or_else(|| bad("scan before frame header"))?;
                if scan.components.len() != components.len() {
                    return Err(unsupported("a JPEG with more than one scan"));
                }
                for (component, selected) in components.iter_mut().zip(&scan.components) {
                    if component.id != selected.id {
                        return Err(bad("scan components out of order"));
                    }
                    component.dc = selected.dc_table;
                    component.ac = selected.ac_table;
                }
                let sampling = sampling_of(&components)?;
                if sampling == Sampling::Gray {
                    components[0].h = 1;
                    components[0].v = 1;
                }
                for (table, (d, a)) in dc.iter_mut().zip(ac.iter_mut()).enumerate() {
                    d.get_or_insert_with(|| standard_dc(table));
                    a.get_or_insert_with(|| standard_ac(table));
                }
                for c in &components {
                    if c.dc > 1 || c.ac > 1 {
                        return Err(unsupported("more than two JPEG Huffman tables"));
                    }
                    if quant.get(usize::from(c.quant)).is_none_or(Option::is_none) {
                        return Err(bad("missing quantiser table"));
                    }
                }
                return Ok(Picture {
                    width,
                    height,
                    sampling,
                    components,
                    quant,
                    dc,
                    ac,
                    restart_interval,
                    scan: entropy_data(data, segment.position)?,
                });
            }
            SegmentKind::Eoi => return Err(bad("no scan")),
            _ => {}
        }
    }
}

fn segment(out: &mut Vec<u8>, marker: u8, body: &[u8]) {
    out.extend_from_slice(&[0xff, marker]);
    out.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
    out.extend_from_slice(body);
}

pub fn baseline_420_header(width: u16, height: u16, quality: u8) -> Vec<u8> {
    let mut out = vec![0xff, 0xd8];
    segment(&mut out, 0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
    for (id, base) in [&BASE_LUMA_QUANT, &BASE_CHROMA_QUANT]
        .into_iter()
        .enumerate()
    {
        let mut body = vec![id as u8];
        body.extend_from_slice(&scaled_quant(base, quality));
        segment(&mut out, 0xdb, &body);
    }
    let mut body = vec![8];
    body.extend_from_slice(&height.to_be_bytes());
    body.extend_from_slice(&width.to_be_bytes());
    body.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
    segment(&mut out, 0xc0, &body);
    for table in 0..2 {
        for (class, huffman) in [(0x00, standard_dc(table)), (0x10, standard_ac(table))] {
            let mut body = vec![class | table as u8];
            body.extend_from_slice(&huffman.lengths);
            body.extend_from_slice(&huffman.values);
            segment(&mut out, 0xc4, &body);
        }
    }
    segment(&mut out, 0xda, &[3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    fn with_scan(mut header: Vec<u8>) -> Vec<u8> {
        header.extend_from_slice(&[0x12, 0xff, 0x00, 0xff, 0xd0, 0x34, 0xff, 0xd9]);
        header
    }

    #[test]
    fn written_header_parses_back() {
        let data = with_scan(baseline_420_header(33, 17, 90));
        let p = parse(&data).unwrap();
        assert_eq!((p.width, p.height, p.sampling), (33, 17, Sampling::Yuv420));
        assert_eq!(p.mcus(), 6);
        assert_eq!(p.scan, &[0x12, 0xff, 0x00, 0xff, 0xd0, 0x34]);
        assert_eq!(p.quant[0].unwrap(), scaled_quant(&BASE_LUMA_QUANT, 90));
        assert_eq!(p.dc[1], Some(standard_dc(1)));
        assert_eq!(p.ac[0], Some(standard_ac(0)));
        assert_eq!((p.components[2].dc, p.components[2].ac), (1, 1));
    }

    #[test]
    fn standard_tables_count_their_values() {
        for table in 0..2 {
            for t in [standard_dc(table), standard_ac(table)] {
                let count: usize = t.lengths.iter().map(|&n| usize::from(n)).sum();
                assert_eq!(count, t.values.len());
            }
        }
    }

    #[test]
    fn broken_and_unsupported_streams_are_named() {
        assert_eq!(
            parse(&[1, 2, 3, 4]).unwrap_err().kind,
            ErrorKind::InvalidConfig
        );
        let good = with_scan(baseline_420_header(16, 16, 50));
        assert!(parse(&good[..good.len() - 2]).is_err());
        let sof = good.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
        let mut progressive = good.clone();
        progressive[sof + 1] = 0xc2;
        assert_eq!(
            parse(&progressive).unwrap_err().kind,
            ErrorKind::Unsupported
        );
        let mut two_scans = good.clone();
        let last = two_scans.len() - 1;
        two_scans[last] = 0xda;
        assert_eq!(parse(&two_scans).unwrap_err().kind, ErrorKind::Unsupported);
    }
}
