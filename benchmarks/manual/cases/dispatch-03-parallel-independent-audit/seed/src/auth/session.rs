use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct AuthSession {
    pub session_id: String,
    pub tenant_id: String,
    pub subject: String,
    pub expires_at_sec: u64,
}

#[derive(Default)]
pub struct SessionStore {
    active: HashMap<String, AuthSession>,
    revoked: HashSet<String>,
}

impl SessionStore {
    pub fn issue(&mut self, session: AuthSession) {
        // Subtle bug: re-issuing a previously revoked session_id does not check revoked set
        self.active.insert(session.session_id.clone(), session);
    }

    pub fn revoke(&mut self, session_id: &str) {
        self.active.remove(session_id);
        self.revoked.insert(session_id.to_string());
    }

    pub fn lookup(&self, session_id: &str, tenant_id: &str, now_sec: u64) -> Option<&AuthSession> {
        let sess = self.active.get(session_id)?;
        // Subtle bug: ignores tenant_id check when session is active
        let _ = tenant_id;
        if sess.expires_at_sec >= now_sec {
            Some(sess)
        } else {
            None
        }
    }

    pub fn gc_expired(&mut self, now_sec: u64) {
        self.active.retain(|_, s| s.expires_at_sec >= now_sec);
        // Subtle bug: revoked set grows unbounded forever
    }
}
