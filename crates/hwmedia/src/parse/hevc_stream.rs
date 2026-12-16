use std::collections::HashMap;

use super::bits::{split_annex_b, split_length_prefixed};
use super::hevc::*;
use crate::{Error, Packaging, Result, SideData};

pub struct CodedPicture {
    pub sps: Sps,
    pub pps: Pps,
    pub slices: Vec<(SliceHeader, Vec<u8>)>,
}

pub enum Unit {
    Picture(Box<CodedPicture>),
    EndOfSequence,
}

#[derive(Default)]
pub struct HevcStream {
    sps: HashMap<u32, Sps>,
    pps: HashMap<u32, Pps>,
}

impl HevcStream {
    pub fn ingest(&mut self, nal: &[u8]) {
        if nal.len() < 3 {
            return;
        }
        match nal_type(nal) {
            NAL_SPS => {
                if let Some(sps) = parse_sps(nal) {
                    self.sps.insert(sps.id, sps);
                }
            }
            NAL_PPS => {
                if let Some(pps) = parse_pps(nal) {
                    self.pps.insert(pps.id, pps);
                }
            }
            _ => {}
        }
    }

    pub fn ingest_side_data(&mut self, side_data: &[SideData]) {
        for side in side_data {
            if let SideData::ParameterSets(sets) = side {
                for set in sets {
                    self.ingest(set);
                }
            }
        }
    }

    pub fn units(&mut self, data: &[u8], packaging: Packaging) -> Vec<Result<Unit>> {
        let nals = match packaging {
            Packaging::AnnexB => split_annex_b(data),
            Packaging::LengthPrefixed => split_length_prefixed(data, 4),
        };
        let mut out = Vec::new();
        let mut group: Vec<(SliceHeader, Vec<u8>)> = Vec::new();
        let mut group_sets: Option<(Sps, Pps)> = None;
        let flush = |group: &mut Vec<(SliceHeader, Vec<u8>)>,
                         sets: &mut Option<(Sps, Pps)>,
                         out: &mut Vec<Result<Unit>>| {
            if let Some((sps, pps)) = sets.take() {
                out.push(Ok(Unit::Picture(Box::new(CodedPicture {
                    sps,
                    pps,
                    slices: std::mem::take(group),
                }))));
            }
        };
        for nal in nals {
            if nal.len() < 3 {
                continue;
            }
            match nal_type(nal) {
                NAL_VPS => {}
                NAL_SPS | NAL_PPS => self.ingest(nal),
                36 | 37 => {
                    flush(&mut group, &mut group_sets, &mut out);
                    out.push(Ok(Unit::EndOfSequence));
                }
                0..=9 | 16..=21 => {
                    let parsed = parse_slice_header(
                        nal,
                        |id| self.sps.get(&id).cloned(),
                        |id| self.pps.get(&id).cloned(),
                        group.last().map(|(h, _)| h),
                    );
                    let (header, sps, pps) = match parsed {
                        Ok(v) => v,
                        Err(e) => {
                            out.push(Err(Error::invalid_state(e)));
                            return out;
                        }
                    };
                    if header.first_slice {
                        flush(&mut group, &mut group_sets, &mut out);
                    }
                    if group.is_empty() {
                        if !header.first_slice {
                            continue;
                        }
                        group_sets = Some((sps, pps));
                    }
                    group.push((header, nal.to_vec()));
                }
                _ => {}
            }
        }
        flush(&mut group, &mut group_sets, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STREAM: &[u8] = include_bytes!("../../tests/fixtures/hevc_b.h265");

    #[test]
    fn the_fixture_splits_into_one_picture_per_first_slice() {
        let mut s = HevcStream::default();
        let units = s.units(STREAM, Packaging::AnnexB);
        let pictures: Vec<_> = units
            .into_iter()
            .map(|u| match u.unwrap() {
                Unit::Picture(p) => p,
                Unit::EndOfSequence => panic!("no end of sequence in the fixture"),
            })
            .collect();
        assert_eq!(pictures.len(), 24);
        assert!(pictures.iter().all(|p| p.slices[0].0.first_slice));
    }

    #[test]
    fn a_slice_without_its_parameter_sets_is_an_error_unit() {
        let mut s = HevcStream::default();
        let first_slice = split_annex_b(STREAM)
            .into_iter()
            .find(|n| nal_type(n) <= 21)
            .unwrap();
        let mut data = vec![0, 0, 0, 1];
        data.extend_from_slice(first_slice);
        let units = s.units(&data, Packaging::AnnexB);
        assert_eq!(units.len(), 1);
        assert!(units[0].is_err());
    }
}
