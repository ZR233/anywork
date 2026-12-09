//! Opaque, owner-derived identities of accepted collaboration runs.

pub(crate) fn native(thread_id: &str, message_sequence: u64) -> String {
    format!(
        "run.native.v1.{}:{thread_id}:{message_sequence}",
        thread_id.len()
    )
}

pub(crate) fn acp(generation: &str, instance: u64, sequence: u64) -> String {
    format!(
        "run.acp.v1.{}:{generation}:{instance}:{sequence}",
        generation.len()
    )
}
