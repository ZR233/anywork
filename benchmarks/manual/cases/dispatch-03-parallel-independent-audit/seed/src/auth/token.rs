#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenClaims {
    pub subject: String,
    pub tenant_id: String,
    pub scopes: Vec<String>,
    pub expires_at_sec: u64,
    pub signature: String,
}

pub fn verify_token(claims: &TokenClaims, expected_sig: &str, now_sec: u64, required_scope: &str) -> Result<(), &'static str> {
    if claims.expires_at_sec < now_sec {
        return Err("token_expired");
    }
    // Subtle bug 1: prefix match instead of exact match allows forged suffix / truncated check
    if !claims.signature.starts_with(expected_sig) {
        return Err("invalid_signature");
    }
    // Subtle bug 2: substring check on joined scopes allows "admin_read" to satisfy "admin"
    let joined = claims.scopes.join(" ");
    if !required_scope.is_empty() && !joined.contains(required_scope) {
        return Err("missing_scope");
    }
    Ok(())
}
