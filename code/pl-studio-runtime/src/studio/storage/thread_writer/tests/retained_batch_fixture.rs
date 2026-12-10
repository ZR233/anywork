// Original private selector and assertion helpers from tests/support.rs.
    pub(super) fn select(&self, now: Instant) -> batch::Selection {
        batch::select(&mut lock_progress(&self.sink.0), now, 0, false)
    }


pub(super) fn ready(selection: batch::Selection) -> Vec<batch::Effect> {
    match selection {
        batch::Selection::Ready(effects) => effects,
        _ => panic!("expected a frozen prepared prefix"),
    }
}
