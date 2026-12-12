//! Extension contract only. Validation grants no authority to run or access data.
//! Adapters must preserve all fields (including duplicates) and reject unsupported
//! value shapes before calling [`validate`]. No wire format is assumed.
#![forbid(unsafe_code)]

pub mod containment;

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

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
enum Rejection {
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
}

/// A single outcome hides schema, identity, membership and provenance failures.
/// Even a malformed presentation with no reliable label gets the maximum floor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused;

impl Refused {
    pub const fn floor(self) -> Sensitivity {
        Sensitivity::Restricted
    }
}

/// The host supplies a stable principal independently of the extension ID.
#[derive(Clone, Copy)]
pub struct Presentation<'a> {
    pub principal: &'a str,
    pub fields: &'a [(&'a str, Value<'a>)],
}

// Hash only schema-checked, bounded inputs. Counts and byte lengths are u64 BE.
// Tags separate values even when their encoded contents would coincide.
fn binding(input: Presentation<'_>) -> [u8; 32] {
    fn part(hash: &mut Sha256, bytes: &[u8]) {
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }

    let mut hash = Sha256::new();
    hash.update(b"cyberspine-manifest-v1");
    part(&mut hash, input.principal.as_bytes());
    hash.update((input.fields.len() as u64).to_be_bytes());
    for (name, value) in input.fields {
        part(&mut hash, name.as_bytes());
        match value {
            Value::Version(version) => {
                hash.update([0]);
                part(&mut hash, &version.to_be_bytes());
            }
            Value::Text(text) => {
                hash.update([1]);
                part(&mut hash, text.as_bytes());
            }
            Value::Capabilities(names) => {
                hash.update([2]);
                hash.update((names.len() as u64).to_be_bytes());
                for name in *names {
                    part(&mut hash, name.as_bytes());
                }
            }
        }
    }
    hash.finalize().into()
}

/// Opaque validated snapshot. No Debug or public constructor.
#[derive(Clone, Copy)]
pub struct Manifest<'a> {
    principal: &'a str,
    digest: [u8; 32],
    id: &'a str,
    role: Role,
    declared_floor: Sensitivity,
}

pub fn validate(input: Presentation<'_>) -> Result<Manifest<'_>, Refused> {
    parse(input).map_err(|_| Refused)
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
fn parse(input: Presentation<'_>) -> Result<Manifest<'_>, Rejection> {
    use Rejection::*;
    use Value::*;
    let (mut version, mut id, mut role, mut class, mut floor, mut requests) =
        (None, None, None, None, None, None);
    for &(name, value) in input.fields {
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
    for name in [id, input.principal] {
        if name.is_empty()
            || name.len() > MAX_ID_BYTES
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(InvalidId);
        }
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
        principal: input.principal,
        digest: binding(input),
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
    participants: BTreeMap<&'a str, Role>,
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
}

/// Complete active cohort, supplied by the trusted host. Never split by role.
pub struct Grants<'a>(&'a [Manifest<'a>]);

impl<'a> Grants<'a> {
    pub fn new(active: &'a [Manifest<'a>]) -> Self {
        Self(active)
    }

    fn checked(
        &self,
        grant: &Manifest<'_>,
        current: Presentation<'_>,
    ) -> Result<(&Manifest<'a>, Sensitivity), Refused> {
        if validate(current)?.digest != grant.digest {
            return Err(Refused);
        }
        let effective = self
            .0
            .iter()
            .find(|m| m.digest == grant.digest)
            .ok_or(Refused)?;
        let mut floor = effective.declared_floor;
        for other in self.0 {
            if other.principal == effective.principal {
                // Distinct V1 roles (including sensor classes) have no shared scope.
                if other.role != effective.role {
                    return Err(Refused);
                }
                floor = floor.max(other.declared_floor);
            }
        }
        Ok((effective, floor))
    }

    /// Only for fresh host-classified ingress. Derived data must use relay.
    pub fn stamp(
        &self,
        grant: &Manifest<'_>,
        current: Presentation<'_>,
        actual: DataClass,
        label: Sensitivity,
    ) -> Result<Envelope<'a>, Refused> {
        let (sensor, floor) = self.checked(grant, current)?;
        if sensor.role != Role::Sensor(actual) {
            return Err(Refused);
        }
        Ok(Envelope {
            participants: BTreeMap::from([(sensor.principal, sensor.role)]),
            id: sensor.id,
            class: actual,
            floor: actual.minimum().max(floor).max(label),
        })
    }

    /// Preserve original provenance through every read or sealed dispatch.
    pub fn relay<'b>(
        &self,
        grant: &Manifest<'_>,
        current: Presentation<'_>,
        operation: Capability,
        input: &Envelope<'b>,
        label: Sensitivity,
    ) -> Result<Envelope<'b>, Refused>
    where
        'a: 'b,
    {
        let (actor, floor) = self.checked(grant, current)?;
        // Remember prior roles even when the host replaces the active cohort.
        if input
            .participants
            .get(actor.principal)
            .is_some_and(|role| *role != actor.role)
            || !matches!(
                (actor.role, operation),
                (Role::AuditedReader, Capability::ScopedRead)
                    | (Role::SealedLimb, Capability::SealedDispatch)
            )
        {
            return Err(Refused);
        }
        let mut participants = input.participants.clone();
        participants.insert(actor.principal, actor.role);
        Ok(Envelope {
            participants,
            floor: input.floor.max(floor).max(label),
            ..*input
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
