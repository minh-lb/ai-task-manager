use serde::{Deserialize, Serialize};
use std::{fmt, num::NonZeroU64, str::FromStr};
use uuid::Uuid;

/// Server-generated opaque identifier; never interpret it as a filesystem path.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Id(Uuid);
impl Id {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}
impl Default for Id {
    fn default() -> Self {
        Self::new()
    }
}
impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl FromStr for Id {
    type Err = uuid::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(Uuid::parse_str(s)?))
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Revision(NonZeroU64);
impl Revision {
    pub fn initial() -> Self {
        Self(NonZeroU64::MIN)
    }
    pub fn validate(self, expected: Self) -> Result<(), DomainError> {
        if self == expected {
            Ok(())
        } else {
            Err(DomainError::RevisionConflict)
        }
    }
    pub fn increment(self) -> Result<Self, DomainError> {
        self.0
            .get()
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .map(Self)
            .ok_or(DomainError::RevisionOverflow)
    }
    pub fn get(self) -> u64 {
        self.0.get()
    }
}
#[derive(Debug, thiserror::Error)]
pub enum DomainError {
    #[error("revision conflict")]
    RevisionConflict,
    #[error("revision overflow")]
    RevisionOverflow,
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn revision_conflict_and_increment() {
        let v = Revision::initial();
        let n = v.increment().unwrap();
        assert_eq!(n.get(), 2);
        assert!(n.validate(v).is_err());
    }
    #[test]
    fn opaque_id_roundtrip() {
        let id = Id::new();
        assert_eq!(id.to_string().parse::<Id>().unwrap(), id);
        assert!("../../etc".parse::<Id>().is_err());
    }
}
