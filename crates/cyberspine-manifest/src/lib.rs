//! Extension contract only. Validation grants no authority to run or access data.
//! Adapters must preserve all fields (including duplicates) and reject unsupported
//! value shapes before calling [`validate`]. No wire format is assumed.
#![forbid(unsafe_code)]

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_ID_BYTES: usize = 64;
pub const MAX_CAPABILITIES: usize = 6;

#[derive(Clone, Copy)]
pub enum Value<'a> {
    Version(u32),
    Text(&'a str),
    Capabilities(&'a [&'a str]),
}

/// Mirrors core PrivacyLevel in increasing order of sensitivity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sensitivity {
    Public,
    Internal,
    Sensitive,
    Restricted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataClass {
    DeviceHealth,
    ActivitySummary,
}

impl DataClass {
    pub const fn minimum(self) -> Sensitivity {
        match self {
            Self::DeviceHealth => Sensitivity::Internal,
            Self::ActivitySummary => Sensitivity::Sensitive,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Sensor(DataClass),
    AuditedReader,
    SealedLimb,
}

/// The last three requests are recognized for rejection only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    Ingress,
    ScopedRead,
    SealedDispatch,
    AmbientRead,
    UnsealedEgress,
    RawCredentialAccess,
}

impl Role {
    // V1 requires exactly the operation belonging to the role.
    pub const fn capability(self) -> Capability {
        match self {
            Self::Sensor(_) => Capability::Ingress,
            Self::AuditedReader => Capability::ScopedRead,
            Self::SealedLimb => Capability::SealedDispatch,
        }
    }
}

/// First failure only. No input text, identifiers or credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    UnknownField,
    DuplicateField,
    MissingField,
    InvalidValue,
    UnsupportedVersion,
    InvalidId,
    TooManyCapabilities,
    UnknownCapability,
    DuplicateCapability,
    AmbientReadWithEgress,
    RoleCapabilityMismatch,
    FloorTooLow,
    WrongIngressSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Accepted,
    Rejected(Rejection),
}

/// Private fields keep the validated identity and role bound together.
/// Deliberately lacks Debug. Use [`verdict`] for audit output.
pub struct Manifest<'a> {
    id: &'a str,
    role: Role,
    declared_floor: Sensitivity,
}

pub fn verdict(result: &Result<Manifest<'_>, Rejection>) -> Verdict {
    match result {
        Ok(_) => Verdict::Accepted,
        Err(kind) => Verdict::Rejected(*kind),
    }
}

fn check_requests(role: Role, names: &[&str]) -> Result<(), Rejection> {
    use Capability::*;
    if names.len() > MAX_CAPABILITIES {
        return Err(Rejection::TooManyCapabilities);
    }
    let mut requests = Vec::with_capacity(names.len());
    for name in names {
        let request = match *name {
            "ingress" => Ingress,
            "scoped_read" => ScopedRead,
            "sealed_dispatch" => SealedDispatch,
            "ambient_read" => AmbientRead,
            "unsealed_egress" => UnsealedEgress,
            "raw_credential_access" => RawCredentialAccess,
            _ => return Err(Rejection::UnknownCapability),
        };
        if requests.contains(&request) {
            return Err(Rejection::DuplicateCapability);
        }
        requests.push(request);
    }
    if requests.contains(&AmbientRead) && requests.contains(&UnsealedEgress) {
        return Err(Rejection::AmbientReadWithEgress);
    }
    if requests != [role.capability()] {
        return Err(Rejection::RoleCapabilityMismatch);
    }
    Ok(())
}

/// V1 uses an exact integer major version. Only sensors have a data_class.
pub fn validate<'a>(fields: &[(&str, Value<'a>)]) -> Result<Manifest<'a>, Rejection> {
    use Rejection::*;
    use Value::*;
    let (mut version, mut id, mut role, mut class, mut floor, mut requests) =
        (None, None, None, None, None, None);
    for &(name, value) in fields {
        let slot = match name {
            "protocol_version" => &mut version,
            "id" => &mut id,
            "role" => &mut role,
            "data_class" => &mut class,
            "declared_floor" => &mut floor,
            "capabilities" => &mut requests,
            _ => return Err(UnknownField),
        };
        if slot.replace(value).is_some() {
            return Err(DuplicateField);
        }
    }
    match version.ok_or(MissingField)? {
        Version(PROTOCOL_VERSION) => (),
        Version(_) => return Err(UnsupportedVersion),
        _ => return Err(InvalidValue),
    }
    let Text(id) = id.ok_or(MissingField)? else {
        return Err(InvalidValue);
    };
    if id.is_empty()
        || id.len() > MAX_ID_BYTES
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(InvalidId);
    }
    let role = match (role.ok_or(MissingField)?, class) {
        (Text("sensor"), Some(Text("device_health"))) => Role::Sensor(DataClass::DeviceHealth),
        (Text("sensor"), Some(Text("activity_summary"))) => {
            Role::Sensor(DataClass::ActivitySummary)
        }
        (Text("sensor"), None) => return Err(MissingField),
        (Text("audited_reader"), None) => Role::AuditedReader,
        (Text("sealed_limb"), None) => Role::SealedLimb,
        _ => return Err(InvalidValue),
    };
    let declared_floor = match floor.ok_or(MissingField)? {
        Text("public") => Sensitivity::Public,
        Text("internal") => Sensitivity::Internal,
        Text("sensitive") => Sensitivity::Sensitive,
        Text("restricted") => Sensitivity::Restricted,
        _ => return Err(InvalidValue),
    };
    if let Role::Sensor(class) = role
        && declared_floor < class.minimum()
    {
        return Err(FloorTooLow);
    }
    let Capabilities(names) = requests.ok_or(MissingField)? else {
        return Err(InvalidValue);
    };
    check_requests(role, names)?;
    Ok(Manifest {
        id,
        role,
        declared_floor,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustTier {
    ThirdParty,
}

/// Core-owned ingress metadata. The ID is a validated name, not proof of identity.
pub struct Envelope<'a> {
    id: &'a str,
    class: DataClass,
    floor: Sensitivity,
}

impl<'a> Manifest<'a> {
    pub fn id(&self) -> &'a str {
        self.id
    }
    pub fn protocol_version(&self) -> u32 {
        PROTOCOL_VERSION
    }
    pub fn role(&self) -> Role {
        self.role
    }
    pub fn declared_floor(&self) -> Sensitivity {
        self.declared_floor
    }

    /// The host supplies the actual ingress class independently of the extension.
    pub fn stamp(&self, actual: DataClass, label: Sensitivity) -> Result<Envelope<'a>, Rejection> {
        if self.role != Role::Sensor(actual) {
            return Err(Rejection::WrongIngressSource);
        }
        Ok(Envelope {
            id: self.id,
            class: actual,
            floor: actual.minimum().max(self.declared_floor).max(label),
        })
    }
}

impl Envelope<'_> {
    pub fn extension_id(&self) -> &str {
        self.id
    }
    pub fn trust_tier(&self) -> TrustTier {
        TrustTier::ThirdParty
    }
    pub fn data_class(&self) -> DataClass {
        self.class
    }
    pub fn floor(&self) -> Sensitivity {
        self.floor
    }
}

#[cfg(test)]
mod tests;
