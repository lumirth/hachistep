//! Save-state loading helpers.
use crate::{Error, Time};

pub(crate) fn require(valid: bool, reason: &'static str) -> Result<(), Error> {
    if valid {
        Ok(())
    } else {
        Err(Error::Corrupt(reason))
    }
}
pub(crate) fn future(at: Option<Time>, now: Time) -> Result<(), Error> {
    require(
        at.is_none_or(|at| at >= now),
        "saved appointment is in the past",
    )
}
