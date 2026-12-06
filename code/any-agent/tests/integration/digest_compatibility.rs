use any_agent::context::{OpaquePayload, content_hash};

#[test]
fn content_hash_preserves_sha256_lowercase_hex_identity() {
    let digest = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(content_hash(b"abc"), digest);
    assert_eq!(OpaquePayload::text("abc").content_digest(), digest);
}
