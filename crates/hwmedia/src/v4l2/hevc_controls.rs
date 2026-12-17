use crate::parse::hevc::*;
use crate::parse::hevc_dpb::{Frame, RefSets};
use crate::v4l2::hevc_sys::*;

pub struct PictureControls {
    pub sps: HevcSps,
    pub pps: HevcPps,
    pub scaling: Option<HevcScalingMatrix>,
    pub decode: HevcDecodeParams,
    pub slices: Vec<HevcSliceParams>,
    pub data: Vec<u8>,
}

fn flag(set: bool, bit: u64) -> u64 {
    if set {
        bit
    } else {
        0
    }
}

pub fn timestamp_ns(id: u64) -> u64 {
    id * 1000
}

pub fn sps_control(sps: &Sps) -> HevcSps {
    let mut c = HevcSps {
        video_parameter_set_id: sps.vps_id as u8,
        seq_parameter_set_id: sps.id as u8,
        pic_width_in_luma_samples: sps.width as u16,
        pic_height_in_luma_samples: sps.height as u16,
        bit_depth_luma_minus8: (sps.bit_depth_luma - 8) as u8,
        bit_depth_chroma_minus8: (sps.bit_depth_chroma - 8) as u8,
        log2_max_pic_order_cnt_lsb_minus4: (sps.log2_max_poc_lsb - 4) as u8,
        sps_max_dec_pic_buffering_minus1: sps.max_dec_pic_buffering.saturating_sub(1) as u8,
        sps_max_num_reorder_pics: sps.max_num_reorder as u8,
        sps_max_latency_increase_plus1: sps.max_latency_increase_plus1 as u8,
        log2_min_luma_coding_block_size_minus3: (sps.log2_min_cb - 3) as u8,
        log2_diff_max_min_luma_coding_block_size: sps.log2_diff_max_min_cb as u8,
        log2_min_luma_transform_block_size_minus2: (sps.log2_min_tb - 2) as u8,
        log2_diff_max_min_luma_transform_block_size: sps.log2_diff_max_min_tb as u8,
        max_transform_hierarchy_depth_inter: sps.max_th_depth_inter as u8,
        max_transform_hierarchy_depth_intra: sps.max_th_depth_intra as u8,
        num_short_term_ref_pic_sets: sps.st_rps.len() as u8,
        num_long_term_ref_pics_sps: sps.lt_ref_pics.len() as u8,
        chroma_format_idc: sps.chroma_format_idc as u8,
        sps_max_sub_layers_minus1: sps.max_sub_layers_minus1 as u8,
        ..Default::default()
    };
    if sps.pcm {
        c.pcm_sample_bit_depth_luma_minus1 = (sps.pcm_bit_depth_luma - 1) as u8;
        c.pcm_sample_bit_depth_chroma_minus1 = (sps.pcm_bit_depth_chroma - 1) as u8;
        c.log2_min_pcm_luma_coding_block_size_minus3 = (sps.log2_min_pcm_cb - 3) as u8;
        c.log2_diff_max_min_pcm_luma_coding_block_size = sps.log2_diff_max_min_pcm_cb as u8;
    }
    c.flags = flag(sps.separate_colour_plane, SPS_FLAG_SEPARATE_COLOUR_PLANE)
        | flag(sps.scaling_list_enabled, SPS_FLAG_SCALING_LIST_ENABLED)
        | flag(sps.amp, SPS_FLAG_AMP_ENABLED)
        | flag(sps.sao, SPS_FLAG_SAMPLE_ADAPTIVE_OFFSET)
        | flag(sps.pcm, SPS_FLAG_PCM_ENABLED)
        | flag(
            sps.pcm_loop_filter_disabled,
            SPS_FLAG_PCM_LOOP_FILTER_DISABLED,
        )
        | flag(sps.long_term_present, SPS_FLAG_LONG_TERM_REF_PICS_PRESENT)
        | flag(sps.temporal_mvp, SPS_FLAG_TEMPORAL_MVP_ENABLED)
        | flag(sps.strong_intra_smoothing, SPS_FLAG_STRONG_INTRA_SMOOTHING);
    c
}

pub fn pps_control(pps: &Pps, sps: &Sps) -> HevcPps {
    let mut c = HevcPps {
        pic_parameter_set_id: pps.id as u8,
        num_extra_slice_header_bits: pps.num_extra_slice_header_bits as u8,
        num_ref_idx_l0_default_active_minus1: (pps.num_ref_idx_default[0] - 1) as u8,
        num_ref_idx_l1_default_active_minus1: (pps.num_ref_idx_default[1] - 1) as u8,
        init_qp_minus26: (pps.init_qp - 26) as i8,
        diff_cu_qp_delta_depth: pps.diff_cu_qp_delta_depth as u8,
        pps_cb_qp_offset: pps.cb_qp_offset as i8,
        pps_cr_qp_offset: pps.cr_qp_offset as i8,
        pps_beta_offset_div2: pps.beta_offset_div2 as i8,
        pps_tc_offset_div2: pps.tc_offset_div2 as i8,
        log2_parallel_merge_level_minus2: (pps.log2_parallel_merge_level - 2) as u8,
        ..Default::default()
    };
    if pps.tiles {
        c.num_tile_columns_minus1 = (pps.tile_columns - 1) as u8;
        c.num_tile_rows_minus1 = (pps.tile_rows - 1) as u8;
        let (cols, rows) = pps.tile_sizes(sps);
        for (slot, v) in c.column_width_minus1.iter_mut().zip(cols) {
            *slot = v.saturating_sub(1) as u8;
        }
        for (slot, v) in c.row_height_minus1.iter_mut().zip(rows) {
            *slot = v.saturating_sub(1) as u8;
        }
    }
    c.flags = flag(
        pps.dependent_slice_segments,
        PPS_FLAG_DEPENDENT_SLICE_SEGMENT,
    ) | flag(pps.output_flag_present, PPS_FLAG_OUTPUT_FLAG_PRESENT)
        | flag(pps.sign_data_hiding, PPS_FLAG_SIGN_DATA_HIDING)
        | flag(pps.cabac_init_present, PPS_FLAG_CABAC_INIT_PRESENT)
        | flag(pps.constrained_intra_pred, PPS_FLAG_CONSTRAINED_INTRA_PRED)
        | flag(pps.transform_skip, PPS_FLAG_TRANSFORM_SKIP)
        | flag(pps.cu_qp_delta, PPS_FLAG_CU_QP_DELTA)
        | flag(
            pps.slice_chroma_qp_offsets_present,
            PPS_FLAG_SLICE_CHROMA_QP_OFFSETS_PRESENT,
        )
        | flag(pps.weighted_pred, PPS_FLAG_WEIGHTED_PRED)
        | flag(pps.weighted_bipred, PPS_FLAG_WEIGHTED_BIPRED)
        | flag(pps.transquant_bypass, PPS_FLAG_TRANSQUANT_BYPASS)
        | flag(pps.tiles, PPS_FLAG_TILES)
        | flag(pps.entropy_coding_sync, PPS_FLAG_ENTROPY_CODING_SYNC)
        | flag(
            pps.loop_filter_across_tiles,
            PPS_FLAG_LOOP_FILTER_ACROSS_TILES,
        )
        | flag(
            pps.loop_filter_across_slices,
            PPS_FLAG_LOOP_FILTER_ACROSS_SLICES,
        )
        | flag(
            pps.deblocking_override_enabled,
            PPS_FLAG_DEBLOCKING_OVERRIDE,
        )
        | flag(pps.deblocking_disabled, PPS_FLAG_DISABLE_DEBLOCKING)
        | flag(
            pps.lists_modification_present,
            PPS_FLAG_LISTS_MODIFICATION_PRESENT,
        )
        | flag(
            pps.slice_header_extension_present,
            PPS_FLAG_SLICE_HEADER_EXTENSION,
        )
        | flag(
            pps.deblocking_control_present,
            PPS_FLAG_DEBLOCKING_CONTROL_PRESENT,
        )
        | flag(pps.tiles && pps.uniform_spacing, PPS_FLAG_UNIFORM_SPACING);
    c
}

pub fn scaling_control(sps: &Sps, pps: &Pps) -> Option<HevcScalingMatrix> {
    if !sps.scaling_list_enabled {
        return None;
    }
    let lists = pps
        .scaling
        .clone()
        .or_else(|| sps.scaling.clone())
        .unwrap_or_else(ScalingList::default_lists)
        .raster();
    Some(HevcScalingMatrix {
        scaling_list_4x4: lists.l4,
        scaling_list_8x8: lists.l8,
        scaling_list_16x16: lists.l16,
        scaling_list_32x32: lists.l32,
        scaling_list_dc_coef_16x16: lists.dc16,
        scaling_list_dc_coef_32x32: lists.dc32,
    })
}

struct DpbIndex {
    ids: Vec<u64>,
}

impl DpbIndex {
    fn of(&self, id: u64) -> Option<u8> {
        self.ids.iter().position(|i| *i == id).map(|i| i as u8)
    }

    fn all(&self, ids: &[u64]) -> Vec<u8> {
        ids.iter().filter_map(|id| self.of(*id)).collect()
    }
}

pub fn decode_control<T: Clone>(
    first: &SliceHeader,
    poc: i32,
    frames: &[Frame<T>],
    sets: &RefSets,
) -> HevcDecodeParams {
    let mut c = HevcDecodeParams {
        pic_order_cnt_val: poc,
        short_term_ref_pic_set_size: first.st_rps_bits as u16,
        ..Default::default()
    };
    let refs: Vec<&Frame<T>> = frames
        .iter()
        .filter(|f| f.reference)
        .take(DPB_ENTRIES)
        .collect();
    let index = DpbIndex {
        ids: refs.iter().map(|f| f.id).collect(),
    };
    for (slot, f) in refs.iter().enumerate() {
        c.dpb[slot] = HevcDpbEntry {
            timestamp: timestamp_ns(f.id),
            flags: if f.long { DPB_LONG_TERM } else { 0 },
            pic_order_cnt_val: f.poc,
            ..Default::default()
        };
    }
    c.num_active_dpb_entries = refs.len() as u8;
    let fill = |dst: &mut [u8; DPB_ENTRIES], ids: &[u64]| -> u8 {
        let v = index.all(ids);
        dst[..v.len()].copy_from_slice(&v);
        v.len() as u8
    };
    c.num_poc_st_curr_before = fill(&mut c.poc_st_curr_before, &sets.st_before);
    c.num_poc_st_curr_after = fill(&mut c.poc_st_curr_after, &sets.st_after);
    c.num_poc_lt_curr = fill(&mut c.poc_lt_curr, &sets.lt_curr);
    let irap = is_irap(first.nal_type);
    c.flags = flag(irap, DECODE_FLAG_IRAP)
        | flag(is_idr(first.nal_type), DECODE_FLAG_IDR)
        | flag(
            irap && first.no_output_of_prior_pics,
            DECODE_FLAG_NO_OUTPUT_OF_PRIOR,
        );
    c
}

fn reference_lists(
    sh: &SliceHeader,
    before: &[u8],
    after: &[u8],
    lt: &[u8],
) -> ([u8; DPB_ENTRIES], [u8; DPB_ENTRIES]) {
    let mut out = [[0u8; DPB_ENTRIES]; 2];
    if sh.slice_type == SLICE_I {
        return (out[0], out[1]);
    }
    let orders: [Vec<u8>; 2] = [
        before.iter().chain(after).chain(lt).copied().collect(),
        after.iter().chain(before).chain(lt).copied().collect(),
    ];
    let lists = if sh.slice_type == SLICE_B { 2 } else { 1 };
    for l in 0..lists {
        let base = &orders[l];
        if base.is_empty() {
            continue;
        }
        let active = (sh.num_ref_idx_active[l] as usize).min(DPB_ENTRIES);
        let len = active.max(base.len());
        let temp: Vec<u8> = base.iter().copied().cycle().take(len).collect();
        for i in 0..active {
            out[l][i] = match &sh.list_entries[l] {
                Some(entries) => temp.get(entries[i] as usize).copied().unwrap_or(0),
                None => temp[i],
            };
        }
    }
    (out[0], out[1])
}

pub fn has_explicit_weights(sh: &SliceHeader) -> bool {
    let Some(w) = &sh.weights else {
        return false;
    };
    let luma = w.delta_luma.iter().flatten().any(|v| *v != 0)
        || w.luma_offset.iter().flatten().any(|v| *v != 0);
    let chroma = w.delta_chroma.iter().flatten().flatten().any(|v| *v != 0)
        || w.delta_chroma_offset
            .iter()
            .flatten()
            .flatten()
            .any(|v| *v != 0);
    luma || chroma
}

fn weights_control(sh: &SliceHeader) -> HevcPredWeightTable {
    let mut t = HevcPredWeightTable::default();
    if !has_explicit_weights(sh) {
        return t;
    }
    if let Some(w) = &sh.weights {
        t.luma_log2_weight_denom = w.luma_log2_denom as u8;
        t.delta_chroma_log2_weight_denom = w.delta_chroma_log2_denom as i8;
        let n = DPB_ENTRIES - 1;
        let raw = |l: usize| w.delta_chroma_offset[l].map(|p| p.map(|v| v.clamp(-128, 127) as i8));
        t.delta_luma_weight_l0[..n].copy_from_slice(&w.delta_luma[0]);
        t.luma_offset_l0[..n].copy_from_slice(&w.luma_offset[0]);
        t.delta_luma_weight_l1[..n].copy_from_slice(&w.delta_luma[1]);
        t.luma_offset_l1[..n].copy_from_slice(&w.luma_offset[1]);
        t.delta_chroma_weight_l0[..n].copy_from_slice(&w.delta_chroma[0]);
        t.chroma_offset_l0[..n].copy_from_slice(&raw(0));
        t.delta_chroma_weight_l1[..n].copy_from_slice(&w.delta_chroma[1]);
        t.chroma_offset_l1[..n].copy_from_slice(&raw(1));
    }
    t
}

pub fn slice_control(
    sh: &SliceHeader,
    nal: &[u8],
    poc: i32,
    before: &[u8],
    after: &[u8],
    lt: &[u8],
) -> HevcSliceParams {
    let (l0, l1) = reference_lists(sh, before, after, lt);
    let data_byte_offset = sh.data_byte_offset + sh.emulation_bytes;
    let mut s = HevcSliceParams {
        bit_size: (nal.len().saturating_sub(data_byte_offset as usize) * 8) as u32,
        data_byte_offset,
        num_entry_point_offsets: sh.num_entry_points,
        nal_unit_type: sh.nal_type,
        nuh_temporal_id_plus1: sh.temporal_id + 1,
        slice_type: sh.slice_type as u8,
        colour_plane_id: sh.colour_plane_id as u8,
        slice_pic_order_cnt: poc,
        num_ref_idx_l0_active_minus1: sh.num_ref_idx_active[0].saturating_sub(1) as u8,
        num_ref_idx_l1_active_minus1: sh.num_ref_idx_active[1].saturating_sub(1) as u8,
        collocated_ref_idx: sh.collocated_ref_idx as u8,
        five_minus_max_num_merge_cand: sh.five_minus_max_merge_cand as u8,
        slice_qp_delta: sh.qp_delta as i8,
        slice_cb_qp_offset: sh.cb_qp_offset as i8,
        slice_cr_qp_offset: sh.cr_qp_offset as i8,
        slice_beta_offset_div2: sh.beta_offset_div2 as i8,
        slice_tc_offset_div2: sh.tc_offset_div2 as i8,
        slice_segment_addr: sh.address,
        ref_idx_l0: l0,
        ref_idx_l1: l1,
        short_term_ref_pic_set_size: sh.st_rps_bits as u16,
        pred_weight_table: weights_control(sh),
        ..HevcSliceParams::default()
    };
    s.flags = flag(sh.sao_luma, SLICE_FLAG_SAO_LUMA)
        | flag(sh.sao_chroma, SLICE_FLAG_SAO_CHROMA)
        | flag(sh.temporal_mvp, SLICE_FLAG_TEMPORAL_MVP)
        | flag(sh.mvd_l1_zero, SLICE_FLAG_MVD_L1_ZERO)
        | flag(sh.cabac_init, SLICE_FLAG_CABAC_INIT)
        | flag(sh.collocated_from_l0, SLICE_FLAG_COLLOCATED_FROM_L0)
        | flag(sh.deblocking_disabled, SLICE_FLAG_DEBLOCKING_DISABLED)
        | flag(
            sh.loop_filter_across_slices,
            SLICE_FLAG_LOOP_FILTER_ACROSS_SLICES,
        )
        | flag(sh.dependent, SLICE_FLAG_DEPENDENT);
    s
}

pub fn picture_controls<T: Clone>(
    slices: &[(SliceHeader, Vec<u8>)],
    sps: &Sps,
    pps: &Pps,
    poc: i32,
    frames: &[Frame<T>],
    sets: &RefSets,
    start_code: bool,
) -> PictureControls {
    let first = &slices[0].0;
    let decode = decode_control(first, poc, frames, sets);
    let before = decode.poc_st_curr_before[..usize::from(decode.num_poc_st_curr_before)].to_vec();
    let after = decode.poc_st_curr_after[..usize::from(decode.num_poc_st_curr_after)].to_vec();
    let lt = decode.poc_lt_curr[..usize::from(decode.num_poc_lt_curr)].to_vec();
    let mut data = Vec::new();
    let mut controls = Vec::new();
    for (sh, nal) in slices {
        let prefix: &[u8] = if start_code { &[0, 0, 0, 1] } else { &[] };
        let mut s = slice_control(sh, nal, poc, &before, &after, &lt);
        s.data_byte_offset += prefix.len() as u32;
        data.extend_from_slice(prefix);
        data.extend_from_slice(nal);
        controls.push(s);
    }
    PictureControls {
        sps: sps_control(sps),
        pps: pps_control(pps, sps),
        scaling: scaling_control(sps, pps),
        decode,
        slices: controls,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::hevc_dpb::Tracker;
    use crate::parse::hevc_stream::{HevcStream, Unit};
    use crate::Packaging;

    const STREAM: &[u8] = include_bytes!("../../tests/fixtures/hevc_b.h265");

    fn pictures() -> Vec<PictureControls> {
        let mut stream = HevcStream::default();
        let mut tracker: Tracker<()> = Tracker::new();
        let mut out = Vec::new();
        for unit in stream.units(STREAM, Packaging::AnnexB) {
            let Unit::Picture(p) = unit.unwrap() else {
                continue;
            };
            let first = &p.slices[0].0;
            let Some(no_rasl) = tracker.admit(first).unwrap() else {
                continue;
            };
            let started = tracker.start(&p.sps, first, no_rasl);
            out.push(picture_controls(
                &p.slices,
                &p.sps,
                &p.pps,
                started.poc,
                &tracker.frames,
                &started.sets,
                false,
            ));
            tracker.finish((), started.poc, first.pic_output);
        }
        out
    }

    #[test]
    fn the_fixture_builds_one_control_set_per_picture() {
        let pics = pictures();
        assert_eq!(pics.len(), 24);
        let first = &pics[0];
        assert_eq!(first.sps.pic_width_in_luma_samples, 320);
        assert_eq!(first.sps.pic_height_in_luma_samples, 240);
        assert_eq!(first.sps.bit_depth_luma_minus8, 0);
        assert_eq!(first.decode.flags & DECODE_FLAG_IDR, DECODE_FLAG_IDR);
        assert_eq!(first.decode.num_active_dpb_entries, 0);
    }

    #[test]
    fn reference_indices_point_into_the_dpb_entries_filled() {
        let pics = pictures();
        let mut seen_refs = 0;
        for p in &pics {
            let d = &p.decode;
            let active = usize::from(d.num_active_dpb_entries);
            for &index in &d.poc_st_curr_before[..usize::from(d.num_poc_st_curr_before)] {
                assert!(usize::from(index) < active);
                seen_refs += 1;
            }
            for &index in &d.poc_st_curr_after[..usize::from(d.num_poc_st_curr_after)] {
                assert!(usize::from(index) < active);
            }
            for s in &p.slices {
                if s.slice_type != SLICE_I as u8 {
                    for &index in &s.ref_idx_l0[..=usize::from(s.num_ref_idx_l0_active_minus1)] {
                        assert!(usize::from(index) < active);
                    }
                }
            }
        }
        assert!(seen_refs > 20);
    }

    #[test]
    fn timestamps_of_the_dpb_entries_are_distinct_and_match_ids() {
        for p in pictures() {
            let active = usize::from(p.decode.num_active_dpb_entries);
            let mut ts: Vec<u64> = p.decode.dpb[..active].iter().map(|e| e.timestamp).collect();
            ts.sort_unstable();
            ts.dedup();
            assert_eq!(ts.len(), active);
            assert!(ts.iter().all(|t| t % 1000 == 0 && *t > 0));
        }
    }

    #[test]
    fn slice_data_is_the_concatenated_nal_units_with_their_offsets() {
        for p in pictures() {
            let total: usize = p
                .slices
                .iter()
                .map(|s| (s.bit_size / 8 + s.data_byte_offset) as usize)
                .sum();
            assert_eq!(total, p.data.len());
            for s in &p.slices {
                assert!(s.data_byte_offset < s.bit_size / 8 + s.data_byte_offset);
            }
        }
    }

    #[test]
    fn a_start_code_prefix_shifts_offsets_and_sizes_by_four_bytes() {
        let mut stream = HevcStream::default();
        let mut tracker: Tracker<()> = Tracker::new();
        let Unit::Picture(p) = stream
            .units(STREAM, Packaging::AnnexB)
            .into_iter()
            .find_map(|u| match u.unwrap() {
                u @ Unit::Picture(_) => Some(u),
                _ => None,
            })
            .unwrap()
        else {
            unreachable!()
        };
        let first = &p.slices[0].0;
        let no_rasl = tracker.admit(first).unwrap().unwrap();
        let started = tracker.start(&p.sps, first, no_rasl);
        let build = |sc| {
            picture_controls(
                &p.slices,
                &p.sps,
                &p.pps,
                started.poc,
                &tracker.frames,
                &started.sets,
                sc,
            )
        };
        let (plain, coded) = (build(false), build(true));
        assert_eq!(coded.data.len(), plain.data.len() + 4 * p.slices.len());
        assert_eq!(coded.slices[0].bit_size, plain.slices[0].bit_size);
        assert_eq!(&coded.data[..4], &[0, 0, 0, 1]);
        assert_eq!(
            coded.slices[0].data_byte_offset,
            plain.slices[0].data_byte_offset + 4
        );
    }

    #[test]
    fn long_term_and_idr_flags_follow_the_header() {
        let idr = SliceHeader {
            nal_type: 19,
            ..Default::default()
        };
        let d = decode_control::<()>(&idr, 0, &[], &RefSets::default());
        assert_eq!(d.flags, DECODE_FLAG_IRAP | DECODE_FLAG_IDR);
        let frames = vec![Frame {
            id: 3,
            poc: 8,
            reference: true,
            long: true,
            waiting: false,
            latency: 0,
            payload: (),
        }];
        let sets = RefSets {
            lt_curr: vec![3],
            ..Default::default()
        };
        let trail = SliceHeader {
            nal_type: 1,
            ..Default::default()
        };
        let d = decode_control(&trail, 9, &frames, &sets);
        assert_eq!(d.dpb[0].flags, DPB_LONG_TERM);
        assert_eq!(d.dpb[0].timestamp, 3000);
        assert_eq!(d.num_poc_lt_curr, 1);
        assert_eq!(d.poc_lt_curr[0], 0);
    }
}
