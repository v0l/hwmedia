use std::fmt;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct DeviceIdentity {
    pub uuid: Option<[u8; 16]>,
    pub pci_bus_id: Option<String>,
    pub luid: Option<u64>,
    pub registry_id: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct DeviceTarget {
    pub uuid: Option<[u8; 16]>,
    pub pci_bus_id: Option<String>,
    pub luid: Option<u64>,
    pub registry_id: Option<u64>,
}

pub fn normalize_pci_bus_id(text: &str) -> String {
    let lower = text.trim().to_ascii_lowercase();
    let parts: Vec<&str> = lower.split(':').collect();
    match parts.as_slice() {
        [bus, rest] => format!("0000:{bus}:{rest}"),
        [domain, bus, rest] => {
            let domain = domain.trim_start_matches('0');
            format!("{domain:0>4}:{bus}:{rest}")
        }
        _ => lower,
    }
}

fn pci_eq(a: &str, b: &str) -> bool {
    normalize_pci_bus_id(a) == normalize_pci_bus_id(b)
}

fn differs<T: PartialEq>(a: &Option<T>, b: &Option<T>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a != b)
}

fn shares<T>(a: &Option<T>, b: &Option<T>) -> bool {
    a.is_some() && b.is_some()
}

fn pci_differs(a: &Option<String>, b: &Option<String>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if !pci_eq(a, b))
}

impl DeviceIdentity {
    pub fn is_empty(&self) -> bool {
        self.uuid.is_none()
            && self.pci_bus_id.is_none()
            && self.luid.is_none()
            && self.registry_id.is_none()
    }

    pub fn same_device(&self, other: &DeviceIdentity) -> bool {
        let compared = shares(&self.uuid, &other.uuid)
            || shares(&self.pci_bus_id, &other.pci_bus_id)
            || shares(&self.luid, &other.luid)
            || shares(&self.registry_id, &other.registry_id);
        compared
            && !differs(&self.uuid, &other.uuid)
            && !pci_differs(&self.pci_bus_id, &other.pci_bus_id)
            && !differs(&self.luid, &other.luid)
            && !differs(&self.registry_id, &other.registry_id)
    }

    pub fn conflicts_with(&self, other: &DeviceIdentity) -> bool {
        differs(&self.uuid, &other.uuid)
            || pci_differs(&self.pci_bus_id, &other.pci_bus_id)
            || differs(&self.luid, &other.luid)
            || differs(&self.registry_id, &other.registry_id)
    }
}

impl DeviceTarget {
    pub fn is_empty(&self) -> bool {
        self.identity().is_empty()
    }

    pub fn identity(&self) -> DeviceIdentity {
        DeviceIdentity {
            uuid: self.uuid,
            pci_bus_id: self.pci_bus_id.clone(),
            luid: self.luid,
            registry_id: self.registry_id,
        }
    }

    pub fn from_pci_bus_id(text: &str) -> Self {
        Self {
            pci_bus_id: Some(normalize_pci_bus_id(text)),
            ..Self::default()
        }
    }

    pub fn from_uuid(uuid: [u8; 16]) -> Self {
        Self {
            uuid: Some(uuid),
            ..Self::default()
        }
    }

    pub fn names(&self, device: &DeviceIdentity) -> bool {
        self.identity().same_device(device)
    }
}

impl From<DeviceIdentity> for DeviceTarget {
    fn from(id: DeviceIdentity) -> Self {
        Self {
            uuid: id.uuid,
            pci_bus_id: id.pci_bus_id,
            luid: id.luid,
            registry_id: id.registry_id,
        }
    }
}

fn hex_uuid(uuid: &[u8; 16]) -> String {
    let mut out = String::with_capacity(36);
    for (i, byte) in uuid.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn describe(
    f: &mut fmt::Formatter<'_>,
    uuid: &Option<[u8; 16]>,
    pci: &Option<String>,
    luid: &Option<u64>,
    registry: &Option<u64>,
) -> fmt::Result {
    let mut parts = Vec::new();
    if let Some(uuid) = uuid {
        parts.push(format!("uuid {}", hex_uuid(uuid)));
    }
    if let Some(pci) = pci {
        parts.push(format!("pci {}", normalize_pci_bus_id(pci)));
    }
    if let Some(luid) = luid {
        parts.push(format!("luid {luid:#x}"));
    }
    if let Some(id) = registry {
        parts.push(format!("registry id {id:#x}"));
    }
    if parts.is_empty() {
        f.write_str("unidentified device")
    } else {
        f.write_str(&parts.join(", "))
    }
}

impl fmt::Display for DeviceIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        describe(
            f,
            &self.uuid,
            &self.pci_bus_id,
            &self.luid,
            &self.registry_id,
        )
    }
}

impl fmt::Display for DeviceTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        describe(
            f,
            &self.uuid,
            &self.pci_bus_id,
            &self.luid,
            &self.registry_id,
        )
    }
}
