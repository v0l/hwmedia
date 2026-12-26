use super::av1::*;
use crate::{Chunk, Error, Result, SideData};

#[derive(Default)]
pub struct Av1Stream {
    sequence: Option<SequenceHeader>,
    sequence_bytes: Vec<u8>,
}

impl Av1Stream {
    fn ingest_sequence(&mut self, payload: &[u8]) -> bool {
        if self.sequence_bytes == payload {
            return false;
        }
        let Some(seq) = parse_sequence_header(payload) else {
            return false;
        };
        self.sequence = Some(seq);
        self.sequence_bytes = payload.to_vec();
        true
    }

    fn sequence(&self) -> Result<SequenceHeader> {
        self.sequence
            .clone()
            .ok_or_else(|| Error::invalid_state("an AV1 frame arrived before a sequence header"))
    }
}

struct Pending {
    header: FrameHeader,
    data: Vec<u8>,
    tiles: Vec<(usize, usize)>,
}

impl Pending {
    fn add(&mut self, group: &[u8], base: usize) -> Result<bool> {
        let (_, end, tiles) =
            parse_tile_group(group, &self.header.tile).map_err(Error::invalid_state)?;
        self.tiles.extend(tiles.iter().map(|(o, s)| (base + o, *s)));
        Ok(end + 1 == self.header.tile.cols * self.header.tile.rows)
    }
}

pub trait Av1Sink {
    fn stream(&mut self) -> &mut Av1Stream;
    fn sequence_changed(&mut self) {}
    fn ref_states(&self) -> [RefState; 8];
    fn show_existing(&mut self, header: &FrameHeader, chunk: &Chunk) -> Result<()>;
    fn decode_frame(
        &mut self,
        seq: &SequenceHeader,
        header: &FrameHeader,
        data: &[u8],
        tiles: &[(usize, usize)],
        chunk: &Chunk,
    ) -> Result<()>;

    fn ingest_sequence(&mut self, payload: &[u8]) {
        if self.stream().ingest_sequence(payload) {
            self.sequence_changed();
        }
    }

    fn ingest_side_data(&mut self, side_data: &[SideData]) {
        for side in side_data {
            let SideData::SequenceHeader(bytes) = side else {
                continue;
            };
            for obu in split_obus(bytes).unwrap_or_default() {
                if obu.kind == OBU_SEQUENCE_HEADER {
                    self.ingest_sequence(obu.payload);
                }
            }
        }
    }

    fn decode_temporal_unit(&mut self, chunk: &Chunk) -> Result<()> {
        self.ingest_side_data(&chunk.side_data);
        let obus =
            split_obus(&chunk.data).ok_or_else(|| Error::invalid_state("malformed AV1 OBUs"))?;
        let mut pending: Option<Pending> = None;
        for obu in &obus {
            let complete = match obu.kind {
                OBU_SEQUENCE_HEADER => {
                    self.ingest_sequence(obu.payload);
                    false
                }
                OBU_FRAME_HEADER | OBU_REDUNDANT_FRAME_HEADER | OBU_FRAME => {
                    if pending.is_some() {
                        continue;
                    }
                    let seq = self.stream().sequence()?;
                    let header = parse_frame_header(
                        obu.payload,
                        &seq,
                        &self.ref_states(),
                        obu.temporal_id,
                        obu.spatial_id,
                    )
                    .map_err(Error::invalid_state)?;
                    if header.show_existing_frame {
                        self.show_existing(&header, chunk)?;
                        continue;
                    }
                    let header_bytes = header.header_bits.div_ceil(8);
                    let frame = pending.insert(Pending {
                        header,
                        data: obu.raw.to_vec(),
                        tiles: Vec::new(),
                    });
                    obu.kind == OBU_FRAME
                        && frame.add(
                            &obu.payload[header_bytes..],
                            obu.payload_offset + header_bytes,
                        )?
                }
                OBU_TILE_GROUP => {
                    let Some(frame) = pending.as_mut() else {
                        continue;
                    };
                    let base = frame.data.len() + obu.payload_offset;
                    frame.data.extend_from_slice(obu.raw);
                    frame.add(obu.payload, base)?
                }
                _ => false,
            };
            if complete {
                if let Some(frame) = pending.take() {
                    let seq = self.stream().sequence()?;
                    self.decode_frame(&seq, &frame.header, &frame.data, &frame.tiles, chunk)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IVF: &[u8] = include_bytes!("../../tests/fixtures/av1_10.ivf");

    #[derive(Default)]
    struct Recorder {
        stream: Av1Stream,
        frames: Vec<Vec<Vec<u8>>>,
    }

    impl Av1Sink for Recorder {
        fn stream(&mut self) -> &mut Av1Stream {
            &mut self.stream
        }

        fn ref_states(&self) -> [RefState; 8] {
            Default::default()
        }

        fn show_existing(&mut self, _: &FrameHeader, _: &Chunk) -> Result<()> {
            Ok(())
        }

        fn decode_frame(
            &mut self,
            _: &SequenceHeader,
            _: &FrameHeader,
            data: &[u8],
            tiles: &[(usize, usize)],
            _: &Chunk,
        ) -> Result<()> {
            self.frames.push(
                tiles
                    .iter()
                    .map(|&(o, s)| data[o..o + s].to_vec())
                    .collect(),
            );
            Ok(())
        }
    }

    fn obu(kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![(kind << 3) | 0b10];
        let mut size = payload.len();
        loop {
            let byte = (size & 0x7f) as u8;
            size >>= 7;
            out.push(byte | if size > 0 { 0x80 } else { 0 });
            if size == 0 {
                break;
            }
        }
        out.extend_from_slice(payload);
        out
    }

    fn record(data: Vec<u8>) -> Vec<Vec<Vec<u8>>> {
        let mut sink = Recorder::default();
        sink.decode_temporal_unit(&Chunk::new(data, 0, true))
            .unwrap();
        sink.frames
    }

    #[test]
    fn a_frame_in_two_tile_groups_is_decoded_once_with_both_tiles() {
        let size = u32::from_le_bytes(IVF[32..36].try_into().unwrap()) as usize;
        let unit = &IVF[44..44 + size];
        let obus = split_obus(unit).unwrap();
        let sequence = obus.iter().find(|o| o.kind == OBU_SEQUENCE_HEADER).unwrap();
        let frame = obus.iter().find(|o| o.kind == OBU_FRAME).unwrap();
        let seq = parse_sequence_header(sequence.payload).unwrap();
        let header = parse_frame_header(frame.payload, &seq, &Default::default(), 0, 0).unwrap();
        let at = header.header_bits.div_ceil(8);
        let (_, _, tiles) = parse_tile_group(&frame.payload[at..], &header.tile).unwrap();
        assert_eq!(tiles.len(), 2);
        let group = |flags: u8, (offset, len): (usize, usize)| {
            let mut out = vec![flags];
            out.extend_from_slice(&frame.payload[at + offset..at + offset + len]);
            obu(OBU_TILE_GROUP, &out)
        };
        let mut split = obu(OBU_SEQUENCE_HEADER, sequence.payload);
        split.extend(obu(OBU_FRAME_HEADER, &frame.payload[..at]));
        split.extend(group(0x80, tiles[0]));
        split.extend(group(0xe0, tiles[1]));
        let whole = record(unit.to_vec());
        assert_eq!(whole.len(), 1);
        assert_eq!(record(split), whole);
    }
}
