//! Child wake-lease settlement ordering: one child, several live Turns.
use super::close_regression_tests::register_member;
use crate::session::SessionRuntime;
use crate::studio::session_runtime::wake_leases::{
    AcpRunKey, ChildWakeBinding, NativeTerminalSettlement,
};
use any_agent::thread::AgentHost;

fn member(owner: &SessionRuntime, id: &str, parent: Option<&str>) {
    register_member(
        owner,
        id,
        parent,
        AgentHost::start_current(id.into(), None).unwrap(),
    );
}

fn owner_with_child() -> SessionRuntime {
    let owner = SessionRuntime::default();
    member(&owner, "root", None);
    member(&owner, "child", Some("root"));
    owner
}

#[tokio::test]
async fn terminal_settlement_releases_only_the_deliveries_that_turn_covered() {
    let owner = owner_with_child();
    let first = owner.acquire_child_wake_lease("root", "child");
    first.bind_native_message(1);
    let second = owner.acquire_child_wake_lease("root", "child");
    second.bind_native_message(2);
    assert_eq!(
        owner.child_wake_bindings("child"),
        [
            ChildWakeBinding::NativeMessage {
                message_sequence: 1
            },
            ChildWakeBinding::NativeMessage {
                message_sequence: 2
            },
        ]
    );

    owner.settle_native_child_wake_leases("child", NativeTerminalSettlement::new(1));
    assert_eq!(
        owner.child_wake_bindings("child"),
        [ChildWakeBinding::NativeMessage {
            message_sequence: 2
        }],
        "turn 1 settlement must not release the delivery turn 2 is running for"
    );

    owner.settle_native_child_wake_leases("child", NativeTerminalSettlement::new(2));
    assert!(owner.child_wake_bindings("child").is_empty());
}

#[tokio::test]
async fn settlement_that_arrives_before_the_bind_releases_the_late_delivery() {
    let owner = owner_with_child();
    let fast = owner.acquire_child_wake_lease("root", "child");
    assert_eq!(
        owner.child_wake_bindings("child"),
        [ChildWakeBinding::InFlight]
    );

    // The child answered faster than its own delivery could be attributed.
    owner.settle_native_child_wake_leases("child", NativeTerminalSettlement::new(5));
    assert_eq!(
        owner.child_wake_bindings("child"),
        [ChildWakeBinding::InFlight],
        "an in-flight delivery is never settled by an older terminal state"
    );

    fast.bind_native_message(5);
    assert!(
        owner.child_wake_bindings("child").is_empty(),
        "the already settled sequence must release its own late bind"
    );
}

#[tokio::test]
async fn cancelled_delivery_drop_keeps_the_running_turns_lease() {
    let owner = owner_with_child();
    let running = owner.acquire_child_wake_lease("root", "child");
    running.bind_native_message(1);

    let rejected = owner.acquire_child_wake_lease("root", "child");
    assert_eq!(owner.child_wake_bindings("child").len(), 2);
    drop(rejected);

    assert_eq!(
        owner.child_wake_bindings("child"),
        [ChildWakeBinding::NativeMessage {
            message_sequence: 1
        }],
        "a rejected second delivery releases only its own acquisition"
    );
}

#[tokio::test]
async fn acp_run_settlement_never_releases_a_newer_run() {
    let owner = owner_with_child();
    let newer = owner.acquire_child_wake_lease("root", "child");
    newer.bind_acp_run(AcpRunKey::new(1, 2));

    // The replaced run finishes after its successor was already dispatched.
    owner.settle_acp_child_wake_lease("child", AcpRunKey::new(1, 1));
    assert_eq!(
        owner.child_wake_bindings("child"),
        [ChildWakeBinding::AcpRun(AcpRunKey::new(1, 2))]
    );

    owner.settle_acp_child_wake_lease("child", AcpRunKey::new(1, 2));
    assert!(owner.child_wake_bindings("child").is_empty());
}

#[tokio::test]
async fn acp_run_that_ended_before_its_dispatch_was_attributed_releases_its_own_bind() {
    let owner = owner_with_child();
    let run = AcpRunKey::new(2, 7);
    let dispatching = owner.acquire_child_wake_lease("root", "child");
    assert_eq!(
        owner.child_wake_bindings("child"),
        [ChildWakeBinding::InFlight]
    );

    owner.settle_acp_child_wake_lease("child", run);
    dispatching.bind_acp_run(run);

    assert!(
        owner.child_wake_bindings("child").is_empty(),
        "the early terminal callback must not leave the late bind behind"
    );
}

#[tokio::test]
async fn releasing_a_departing_child_clears_its_leases_and_its_barrier_place() {
    let owner = owner_with_child();
    member(&owner, "sibling", Some("root"));
    let held = owner.acquire_child_wake_lease("root", "child");
    held.bind_native_message(1);
    owner.arm_parent_wake_gate_all(
        "root",
        ["child".to_owned(), "sibling".to_owned()]
            .into_iter()
            .collect(),
    );
    assert!(!owner.should_wake_parent_for_child("root", "sibling", false));

    owner.release_all_child_wake_leases("child");
    assert!(owner.child_wake_bindings("child").is_empty());
    assert!(
        owner.should_wake_parent_for_child("root", "sibling", false),
        "a departed member must not hold every later sibling report silent"
    );
}

#[tokio::test]
async fn trigger_watermark_settles_only_the_delivery_that_turn_owned() {
    let owner = owner_with_child();
    let trigger = owner.acquire_child_wake_lease("root", "child");
    trigger.bind_native_message(1);
    let successor = owner.acquire_child_wake_lease("root", "child");
    successor.bind_native_message(2);

    // The Turn was started for message 1 and ended before delivering it; its own identity names
    // that exact watermark, so nothing is guessed from arrival order.
    owner.settle_native_child_wake_leases("child", NativeTerminalSettlement::new(1));
    assert_eq!(
        owner.child_wake_bindings("child"),
        [ChildWakeBinding::NativeMessage {
            message_sequence: 2
        }],
        "a Turn that ended before delivering still settles the trigger it was started for"
    );
}

#[tokio::test]
async fn turn_without_a_message_trigger_settles_no_delivery() {
    let owner = owner_with_child();
    let first = owner.acquire_child_wake_lease("root", "child");
    first.bind_native_message(1);
    let second = owner.acquire_child_wake_lease("root", "child");
    second.bind_native_message(2);

    // An admitted-input Turn owns no inbox delivery, so its zero watermark settles nothing.
    owner.settle_native_child_wake_leases("child", NativeTerminalSettlement::new(0));
    assert_eq!(
        owner.child_wake_bindings("child"),
        [
            ChildWakeBinding::NativeMessage {
                message_sequence: 1
            },
            ChildWakeBinding::NativeMessage {
                message_sequence: 2
            },
        ],
        "an unrelated Turn must not release a delivery it never owned"
    );
}

#[tokio::test]
async fn settled_replay_after_draining_every_entry_still_releases_its_own_bind() {
    let owner = owner_with_child();
    let original = owner.acquire_child_wake_lease("root", "child");
    original.bind_native_message(5);
    owner.settle_native_child_wake_leases("child", NativeTerminalSettlement::new(5));
    assert!(owner.child_wake_bindings("child").is_empty());
    assert!(
        !owner.0.state().session.child_wake_leases.tracks("child"),
        "a settled child has no active acquisition left"
    );

    // An idempotent replay of the already consumed message 5 arrives after the Turn that owned it
    // is gone: the retained watermark must still release the acquisition it takes.
    let replay = owner.acquire_child_wake_lease("root", "child");
    replay.bind_native_message(5);
    assert!(
        owner.child_wake_bindings("child").is_empty(),
        "a replayed delivery of a settled sequence must release itself"
    );

    // A newer delivery is a new Turn's work and stays held until that Turn settles.
    let next = owner.acquire_child_wake_lease("root", "child");
    next.bind_native_message(6);
    assert_eq!(
        owner.child_wake_bindings("child"),
        [ChildWakeBinding::NativeMessage {
            message_sequence: 6
        }]
    );
    owner.settle_native_child_wake_leases("child", NativeTerminalSettlement::new(6));
    assert!(owner.child_wake_bindings("child").is_empty());
}

#[tokio::test]
async fn draining_a_child_never_moves_the_settlement_watermark() {
    let owner = owner_with_child();
    let running = owner.acquire_child_wake_lease("root", "child");
    running.bind_native_message(1);

    // A replayed review decision drains what the child holds now, claiming no sequence.
    owner.settle_native_child_wake_leases("child", NativeTerminalSettlement::DrainExisting);
    assert!(owner.child_wake_bindings("child").is_empty());

    let fresh = owner.acquire_child_wake_lease("root", "child");
    fresh.bind_native_message(1);
    assert_eq!(
        owner.child_wake_bindings("child"),
        [ChildWakeBinding::NativeMessage {
            message_sequence: 1
        }],
        "draining must not claim the sequence of a delivery that was never settled"
    );
    owner.settle_native_child_wake_leases("child", NativeTerminalSettlement::new(1));
    assert!(owner.child_wake_bindings("child").is_empty());
}

#[tokio::test]
async fn replaced_acp_run_settlement_leaves_no_record_for_the_new_dispatch() {
    let owner = owner_with_child();
    let replaced = AcpRunKey::new(1, 1);
    let successor = AcpRunKey::new(1, 2);
    let previous = owner.acquire_child_wake_lease("root", "child");
    previous.bind_acp_run(replaced);
    // `replace` dispatches the successor before the replaced run reports its own terminal state.
    let dispatching = owner.acquire_child_wake_lease("root", "child");

    owner.settle_acp_child_wake_lease("child", replaced);
    assert_eq!(
        owner.child_wake_bindings("child"),
        [ChildWakeBinding::InFlight],
        "the successor dispatch keeps the child's only remaining acquisition"
    );
    assert!(
        owner.child_wake_recorded_runs("child").is_empty(),
        "a settled run that still had its own bind must not record a pending terminal"
    );

    dispatching.bind_acp_run(successor);
    assert_eq!(
        owner.child_wake_bindings("child"),
        [ChildWakeBinding::AcpRun(successor)]
    );
    owner.settle_acp_child_wake_lease("child", successor);
    assert!(owner.child_wake_bindings("child").is_empty());
    assert!(owner.child_wake_recorded_runs("child").is_empty());
}
