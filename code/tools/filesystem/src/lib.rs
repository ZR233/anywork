//! Filesystem patch tool and narrow patch execution boundary.
//!
//! Implementations retain path confinement, authorization and physical mutation
//! semantics. Tools do not obtain a host context or an unrestricted filesystem.

pub mod apply_patch;
