use crate::normalize_pci_bus_id;

pub(crate) fn cuda_ordinal_of(bus: &str, visible: &[Option<String>]) -> Option<usize> {
    let want = normalize_pci_bus_id(bus);
    visible.iter().position(|b| {
        b.as_deref()
            .is_some_and(|b| normalize_pci_bus_id(b) == want)
    })
}

pub(crate) fn check_ordinal(
    bus: &str,
    nvd_gpu: Option<&str>,
    visible: &[Option<String>],
) -> Result<(), String> {
    if visible.is_empty() {
        return Ok(());
    }
    let Some(expected) = cuda_ordinal_of(bus, visible) else {
        return Err(format!(
            "the NVIDIA GPU {bus} is not in the CUDA device list of this process ({} visible), CUDA_VISIBLE_DEVICES hides it and the NVIDIA VA-API driver would decode on the wrong device or wedge",
            visible.len()
        ));
    };
    let Some(text) = nvd_gpu else {
        return Ok(());
    };
    match text.trim().parse::<i64>() {
        Ok(n) if n < 0 => Ok(()),
        Ok(n) if n as usize == expected => Ok(()),
        _ => Err(format!(
            "NVD_GPU={text} does not name the CUDA ordinal of {bus}, which is {expected} in this process: the NVIDIA VA-API driver takes NVD_GPU as a CUDA ordinal (not a render node index), uses it instead of the DRM fd, and wedges on a wrong one. Set NVD_GPU={expected} or leave it unset"
        )),
    }
}

pub(crate) fn installed_gpus() -> usize {
    std::fs::read_dir("/proc/driver/nvidia/gpus")
        .map(|d| d.count())
        .unwrap_or(0)
}

pub(crate) fn check_narrowing(visible: usize, installed: usize) -> Result<(), String> {
    if visible > 0 && installed > visible {
        return Err(format!(
            "the CUDA device list of this process shows {visible} of {installed} NVIDIA GPUs (CUDA_VISIBLE_DEVICES, as set by gpu-run): the NVIDIA VA-API driver never finishes a decode then, whatever NVD_GPU says. Unset CUDA_VISIBLE_DEVICES for the VA-API process and name the GPU by its render node or NVD_GPU={{CUDA ordinal in the full list}}"
        ));
    }
    Ok(())
}

#[cfg(all(feature = "nvidia", target_pointer_width = "64"))]
pub(crate) fn visible_topology() -> Vec<Option<String>> {
    crate::nvidia::visible_buses()
}

#[cfg(not(all(feature = "nvidia", target_pointer_width = "64")))]
pub(crate) fn visible_topology() -> Vec<Option<String>> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_gpus() -> Vec<Option<String>> {
        vec![Some("0000:01:00.0".into()), Some("0000:21:00.0".into())]
    }

    fn only_gpu1() -> Vec<Option<String>> {
        vec![Some("0000:21:00.0".into())]
    }

    #[test]
    fn ordinal_is_found_through_the_pci_bus_id() {
        assert_eq!(cuda_ordinal_of("0000:21:00.0", &two_gpus()), Some(1));
        assert_eq!(cuda_ordinal_of("0000:21:00.0", &only_gpu1()), Some(0));
        assert_eq!(cuda_ordinal_of("0000:21:00.0", &[]), None);
    }

    #[test]
    fn render_node_index_that_is_not_the_cuda_ordinal_is_refused() {
        let err = check_ordinal("0000:21:00.0", Some("1"), &only_gpu1()).unwrap_err();
        assert!(err.contains("NVD_GPU=0"), "{err}");
    }

    #[test]
    fn matching_or_unset_nvd_gpu_passes() {
        assert!(check_ordinal("0000:21:00.0", Some("1"), &two_gpus()).is_ok());
        assert!(check_ordinal("0000:21:00.0", Some("0"), &only_gpu1()).is_ok());
        assert!(check_ordinal("0000:21:00.0", None, &only_gpu1()).is_ok());
        assert!(check_ordinal("0000:21:00.0", Some("-1"), &only_gpu1()).is_ok());
    }

    #[test]
    fn hidden_gpu_is_refused() {
        let err = check_ordinal("0000:01:00.0", None, &only_gpu1()).unwrap_err();
        assert!(err.contains("CUDA_VISIBLE_DEVICES"), "{err}");
    }

    #[test]
    fn narrowed_cuda_list_is_refused() {
        assert!(check_narrowing(1, 2).is_err());
        assert!(check_narrowing(2, 2).is_ok());
        assert!(check_narrowing(0, 2).is_ok());
    }

    #[test]
    fn unknown_topology_is_not_judged() {
        assert!(check_ordinal("0000:21:00.0", Some("7"), &[]).is_ok());
    }
}
