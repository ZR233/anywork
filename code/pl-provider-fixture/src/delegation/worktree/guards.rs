//! Distinguish reversible admission rejections from a sealed close blocked by a Git lock.
use super::*;

#[derive(Clone, Copy)]
enum Expected {
    Locked,
    Removed,
}

pub(super) fn run(flow: &Flow<'_>, root: &str, environment: &Environment) -> Progress<Evidence> {
    let parent = git::capture(flow, "guards-parent", Action::Read, &[])?;
    require(
        parent.status.is_empty(),
        "cleanup guards must start at a clean parent",
    )?;
    let mut evidence = Evidence::default();
    evidence.checkpoint("parent", parent.clone());
    let (a, b) = routes(flow)?;
    close_unmerged(flow, root, &parent, &a, &mut evidence)?;
    close_dirty(flow, root, &parent, &a, &mut evidence)?;
    let child = guard_child(flow, root, &parent, &a, "guard-borrowed", "read")?;
    let reviewer = check_borrow(flow, root, &parent, &child, &b, &mut evidence)?;
    close_after_unlock(flow, root, &parent, &child, environment, &mut evidence)?;
    evidence.children.extend([child, reviewer]);
    absent::run(flow, root, &parent, &a, &mut evidence)?;
    Ok(evidence)
}

fn close_unmerged(
    flow: &Flow<'_>,
    root: &str,
    parent: &Git,
    route: &Route,
    evidence: &mut Evidence,
) -> Progress<()> {
    let child = guard_child(flow, root, parent, route, "guard-unmerged", "commit")?;
    require(
        child.git.head != parent.head
            && child.git.status.is_empty()
            && child.git.commit_file.as_deref()
                == Some(b"synthetic unmerged child commit\n".as_slice())
            && child
                .git
                .files
                .get("fixture-child-commit.txt")
                .and_then(Option::as_deref)
                == Some("synthetic unmerged child commit\n"),
        "unmerged child report lacks its independent clean commit",
    )?;
    let closed = successful_close(flow, "guard-unmerged-default", &child, parent)?;
    git::removed(parent, &child.git, &closed.git)?;
    evidence.closes.push(closed);
    evidence.children.push(child);
    Ok(())
}

fn close_dirty(
    flow: &Flow<'_>,
    root: &str,
    parent: &Git,
    route: &Route,
    evidence: &mut Evidence,
) -> Progress<()> {
    let child = guard_child(flow, root, parent, route, "guard-dirty", "dirty")?;
    require(
        child.git.head == parent.head
            && child.git.status == "?? fixture-child-dirty.txt\n"
            && child
                .git
                .files
                .get("fixture-child-dirty.txt")
                .and_then(Option::as_deref)
                == Some("synthetic child dirty guard\n"),
        "dirty child report lacks the intended untracked content",
    )?;
    evidence.admissions.push(rejected_close(
        flow,
        root,
        "guard-dirty-default",
        parent,
        &child,
        false,
        "child has uncommitted or untracked changes",
    )?);
    evidence.closes.push(force_close(
        flow,
        "guard-dirty-force",
        parent,
        &child,
        Expected::Removed,
    )?);
    evidence.children.push(child);
    Ok(())
}

fn guard_child(
    flow: &Flow<'_>,
    root: &str,
    parent: &Git,
    route: &Route,
    label: &str,
    mode: &str,
) -> Progress<Child> {
    let spawn = flow.spawn(
        label,
        "worktree_executor",
        Some(route),
        &marker(mode, parent),
        None,
    )?;
    let child = observe_child(flow, label, root, spawn)?;
    git::new_detached_child(parent, &child.git)?;
    Ok(child)
}

fn check_borrow(
    flow: &Flow<'_>,
    root: &str,
    parent: &Git,
    child: &Child,
    reviewer_route: &Route,
    evidence: &mut Evidence,
) -> Progress<Child> {
    require(
        child.git.head == parent.head && child.git.status.is_empty(),
        "borrowed guard did not start clean at parent HEAD",
    )?;
    let before_review = git::capture(
        flow,
        "guard-borrow-before-review",
        Action::Read,
        std::slice::from_ref(&child.git.path),
    )?;
    let reviewer = flow.spawn(
        "guard-borrower",
        "reviewer",
        Some(reviewer_route),
        &review::message(parent),
        Some(&child.spawn.agent_id),
    )?;
    let reviewer = observe_child(flow, "guard-borrower", root, reviewer)?;
    review::require_target(&reviewer, child)?;
    require(
        reviewer.git.path == child.git.path
            && reviewer.git.head == child.git.head
            && reviewer.git.common_dir == child.git.common_dir,
        "borrower did not execute at target actual assignment",
    )?;
    let after_review = git::capture(
        flow,
        "guard-borrow-after-review",
        Action::Read,
        std::slice::from_ref(&child.git.path),
    )?;
    require(
        before_review.refs == after_review.refs
            && before_review.worktrees == after_review.worktrees,
        "borrower created a worktree/ref",
    )?;
    evidence.checkpoint("before-borrow", before_review);
    evidence.checkpoint("active-borrow", after_review);
    // The reviewer is complete but intentionally Open, so its real borrowed
    // assignment remains owned by the product, not by the scripted provider.
    evidence.admissions.push(rejected_close(
        flow,
        root,
        "guard-borrow-force",
        parent,
        child,
        true,
        &format!(
            "workspace is still used or resolving by agents: {}",
            reviewer.spawn.agent_id
        ),
    )?);
    let review_close = successful_close(flow, "guard-release-reviewer", &reviewer, parent)?;
    git::retained(parent, &child.git, &review_close.git)?;
    evidence.closes.push(review_close);
    Ok(reviewer)
}

fn close_after_unlock(
    flow: &Flow<'_>,
    root: &str,
    parent: &Git,
    child: &Child,
    environment: &Environment,
    evidence: &mut Evidence,
) -> Progress<()> {
    let locked = git::capture(
        flow,
        "guard-lock-original",
        Action::Lock,
        std::slice::from_ref(&child.git.path),
    )?;
    require(
        locked.worktrees.iter().any(|tree| {
            tree.path == child.git.path
                && tree.locked.as_deref() == Some("synthetic acceptance lock")
        }),
        "synthetic original worktree lock was not registered",
    )?;
    evidence.checkpoint("locked", locked);
    let denied = force_close(flow, "guard-locked-force", parent, child, Expected::Locked)?;
    require(
        denied.git.worktrees.iter().any(|tree| {
            tree.path == child.git.path
                && tree.locked.as_deref() == Some("synthetic acceptance lock")
        }),
        "force bypassed or changed the Git lock",
    )?;
    // Only a failure after admission seals execution. A lock blocks physical removal.
    evidence.partial_closed_sends.push(partial_close::verify(
        flow,
        environment,
        root,
        "guard-locked-sealed-send",
        child,
        &denied,
    )?);
    evidence.closes.push(denied);
    let unlocked = git::capture(
        flow,
        "guard-unlock-own-lock",
        Action::Unlock,
        std::slice::from_ref(&child.git.path),
    )?;
    git::retained(parent, &child.git, &unlocked)?;
    require(
        unlocked
            .worktrees
            .iter()
            .any(|tree| tree.path == child.git.path && tree.locked.is_none()),
        "synthetic lock was not released",
    )?;
    evidence.checkpoint("unlocked", unlocked);
    evidence.closes.push(force_close(
        flow,
        "guard-final-force",
        parent,
        child,
        Expected::Removed,
    )?);
    Ok(())
}

fn rejected_close(
    flow: &Flow<'_>,
    root: &str,
    label: &str,
    parent: &Git,
    child: &Child,
    force: bool,
    reason: &str,
) -> Progress<Admission> {
    let target = &child.spawn.agent_id;
    let paths = std::slice::from_ref(&child.git.path);
    let before = git::capture(flow, &format!("{label}-before"), Action::Read, paths)?;
    git::retained(parent, &child.git, &before)?;
    let args = json!({"target":target, "force":force});
    let directory_before = admission::directory(flow, &format!("{label}-directory-before"), root)?;
    flow.rejected(label, "close_agent", args.clone(), reason)?;
    let rejection = flow.raw(label, "close_agent", args)?;
    let after = git::capture(flow, &format!("{label}-after"), Action::Read, paths)?;
    git::retained(parent, &child.git, &after)?;
    git::close_preserved(&before, &after, None)?;
    let rows: Vec<AgentRow> = flow.read(
        &format!("{label}-directory-after"),
        "list_agents",
        json!({}),
    )?;
    require(
        rows.iter().any(|row| row.id == *target && row.idle_child()),
        "rejected close sealed the child",
    )?;
    let directory_after = admission::identities(rows, root)?;
    require(
        directory_before == directory_after,
        "rejected close changed membership",
    )?;
    Ok(Admission {
        label: label.into(),
        before,
        after,
        directory_before,
        directory_after,
        rejection,
    })
}

fn force_close(
    flow: &Flow<'_>,
    label: &str,
    parent: &Git,
    child: &Child,
    expected: Expected,
) -> Progress<Close> {
    let before = git::capture(
        flow,
        &format!("{label}-before"),
        Action::Read,
        std::slice::from_ref(&child.git.path),
    )?;
    git::retained(parent, &child.git, &before)?;
    let arguments = json!({"target":child.spawn.agent_id,"force":true});
    let (tool_output, owner_error) = if matches!(expected, Expected::Removed) {
        (
            flow.successful_output(label, "close_agent", arguments)?,
            None,
        )
    } else {
        let owner_error = match flow.read::<Closed>(label, "close_agent", arguments.clone()) {
            Err(Stop::Call(call)) => return Err(Stop::Call(call)),
            Err(Stop::Failed(error)) => Some(format!("{error:#}")),
            Ok(result) => {
                require(
                    result.error.is_some(),
                    "protected cleanup unexpectedly succeeded",
                )?;
                None
            }
        };
        (
            no_head::observed_failure(flow, label, "close_agent", arguments)?.output,
            owner_error,
        )
    };
    // Expected cleanup failures retain their actual structured partial result,
    // even though the framework appends its tool-failure annotation afterwards.
    let result: Closed = exec::first(&tool_output)?;
    require(
        result.target == child.spawn.agent_id && result.agents.len() == 1,
        "guard close returned another target or unexpected target tree",
    )?;
    let target = &result.agents[0];
    require(
        target.agent_id == child.spawn.agent_id && target.execution_closed,
        "guard close did not really seal the exact execution",
    )?;
    match expected {
        Expected::Removed => {
            require(
                !tool_output.contains("Framework recorded tool failure:")
                    && result.succeeded_for(&child.spawn.agent_id)
                    && matches!(&target.worktree_cleanup, WorktreeCleanup::Removed { path } if path == &child.git.path),
                "close did not remove its exact original binding",
            )?;
        }
        Expected::Locked => {
            let error = result
                .error
                .as_ref()
                .context("protected cleanup returned no top-level failure")?;
            let WorktreeCleanup::Failed {
                path,
                error: cleanup_error,
            } = &target.worktree_cleanup
            else {
                return Err(anyhow::anyhow!("protected cleanup did not return Failed").into());
            };
            require(
                path.as_deref() == Some(child.git.path.as_str())
                    && error.code == "agentCloseIncomplete"
                    && cleanup_error.code == "agentCloseIncomplete"
                    && error.message.contains(&cleanup_error.message)
                    && cleanup_error.message.contains("locked worktree"),
                "cleanup failure did not identify the original locked worktree",
            )?;
        }
    }
    let git = git::capture(
        flow,
        &format!("{label}-git"),
        Action::Read,
        std::slice::from_ref(&child.git.path),
    )?;
    if matches!(expected, Expected::Removed) {
        git::removed(parent, &child.git, &git)?;
        git::close_preserved(&before, &git, Some(child.git.path.as_str()))?;
    } else {
        git::retained(parent, &child.git, &git)?;
        git::close_preserved(&before, &git, None)?;
    }
    Ok(Close {
        label: label.into(),
        force: true,
        result,
        tool_output,
        owner_error,
        before: Some(before),
        git,
    })
}
