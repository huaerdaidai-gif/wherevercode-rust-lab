//! End-to-end service-flow tests for wc-task-server.
//!
//! These drive the public API only (no internals), walking the full
//! dispatch → claim → submit → review → approve/rework lifecycle plus
//! lease expiry and idempotent replay across a reopen.

use wc_task_core::{Kind, State};
use wc_task_server::{
    Evidence, Fence, StartTask, TaskService, Verdict, LEASE_SECONDS, PACK_TIMEOUT_SECONDS,
};

fn svc() -> TaskService {
    let mut s = TaskService::new();
    s.register_agent("dev1").unwrap();
    s.register_agent("rev1").unwrap();
    s.register_agent("dev2").unwrap();
    s
}

fn start_with_reviewer(s: &mut TaskService, now: u64) -> String {
    s.start_task(
        StartTask::new("dev1", "完整交付流程", "proj1")
            .unwrap()
            .reviewer("rev1")
            .unwrap()
            .channel("ch1")
            .unwrap(),
        now,
    )
    .unwrap()
}

fn review_subtask(s: &TaskService) -> String {
    s.list_all()
        .into_iter()
        .find(|t| t.kind() == Kind::Review)
        .unwrap()
        .task_id()
        .to_string()
}

#[test]
fn full_dispatch_claim_submit_approve_flow() {
    let mut s = svc();
    let id = start_with_reviewer(&mut s, 100);

    s.claim_task(&id, "dev1", Some("a1"), 200).unwrap();
    assert_eq!(s.get(&id).unwrap().lease_until(), 200 + LEASE_SECONDS);

    s.report_progress(&id, "dev1", "开发中", 300).unwrap();

    let ev = Evidence::new()
        .summary("登录页完成")
        .unwrap()
        .branch("feat/login")
        .unwrap()
        .commit_sha("deadbeef")
        .unwrap();
    s.submit_work(&id, "dev1", ev, Fence::new().attempt_id("a1"), 400)
        .unwrap();
    assert_eq!(s.get(&id).unwrap().state(), State::Reviewing);

    let review_id = review_subtask(&s);
    s.claim_task(&review_id, "rev1", None, 500).unwrap();
    s.submit_verdict(
        &review_id,
        "rev1",
        Verdict::Approve,
        None,
        Fence::new(),
        600,
    )
    .unwrap();

    assert_eq!(s.get(&review_id).unwrap().state(), State::Done);
    assert_eq!(s.get(&id).unwrap().state(), State::Approved);
    assert_eq!(
        s.event_kinds(&id),
        vec![
            "created",
            "claimed",
            "progress",
            "submitted",
            "review_opened",
            "approved"
        ]
    );
}

#[test]
fn rework_round_then_approve() {
    let mut s = svc();
    let id = start_with_reviewer(&mut s, 100);
    s.claim_task(&id, "dev1", None, 200).unwrap();

    let ev = Evidence::new()
        .summary("v1")
        .unwrap()
        .pr_url("https://example.com/pr/1")
        .unwrap();
    s.submit_work(&id, "dev1", ev, Fence::new(), 300).unwrap();

    let r1 = review_subtask(&s);
    s.claim_task(&r1, "rev1", None, 400).unwrap();
    s.submit_verdict(
        &r1,
        "rev1",
        Verdict::ChangesRequested,
        Some("补错误态"),
        Fence::new(),
        500,
    )
    .unwrap();

    let parent = s.get(&id).unwrap();
    assert_eq!(parent.state(), State::Queued);
    assert_eq!(parent.round(), 2);
    assert_eq!(parent.reserved_for_id(), Some("dev1"));

    // Original claimer re-claims inside the reservation window.
    s.claim_task(&id, "dev1", None, 600).unwrap();
    let ev = Evidence::new()
        .summary("v2")
        .unwrap()
        .pr_url("https://example.com/pr/2")
        .unwrap();
    s.submit_work(&id, "dev1", ev, Fence::new(), 700).unwrap();

    let r2 = s
        .list_all()
        .into_iter()
        .rfind(|t| t.kind() == Kind::Review && t.state() == State::Queued)
        .unwrap()
        .task_id()
        .to_string();
    assert_ne!(r1, r2);
    s.claim_task(&r2, "rev1", None, 800).unwrap();
    s.submit_verdict(&r2, "rev1", Verdict::Approve, None, Fence::new(), 900)
        .unwrap();
    assert_eq!(s.get(&id).unwrap().state(), State::Approved);
    assert_eq!(s.get(&id).unwrap().round(), 2);
}

#[test]
fn lease_expiry_allows_reclaim_by_assignee() {
    let mut s = svc();
    let id = start_with_reviewer(&mut s, 100);
    s.claim_task(&id, "dev1", None, 200).unwrap();

    // Sweep after expiry returns it to queued; assignee can claim again.
    let later = 200 + LEASE_SECONDS + 10;
    let mine = s.list_my_tasks("dev1", later);
    assert!(mine.contains(&id));
    assert_eq!(s.get(&id).unwrap().state(), State::Queued);
    assert!(s.event_kinds(&id).contains(&"lease_expired"));

    s.claim_task(&id, "dev1", None, later + 10).unwrap();
    assert_eq!(s.get(&id).unwrap().state(), State::Claimed);
}

#[test]
fn dispatch_idempotency_survives_replay_but_not_conflict() {
    let mut s = svc();
    let build = |goal: &str| {
        StartTask::new("dev1", goal, "proj1")
            .unwrap()
            .channel("ch1")
            .unwrap()
            .idempotency_key("dispatch-1")
            .unwrap()
    };
    let a = s.start_task(build("目标"), 100).unwrap();
    let b = s.start_task(build("目标"), 200).unwrap();
    assert_eq!(a, b);
    let err = s.start_task(build("别的目标"), 300).unwrap_err();
    assert_eq!(err.code(), "idempotency_conflict");
}

#[test]
fn withdraw_then_reopen_starts_fresh_epoch() {
    let mut s = svc();
    let id = start_with_reviewer(&mut s, 100);
    s.withdraw_task(&id, Some("暂停"), 200).unwrap();
    assert_eq!(s.get(&id).unwrap().state(), State::Cancelled);
    assert_eq!(s.get(&id).unwrap().epoch(), 1);

    s.reopen_task(&id, 300).unwrap();
    let t = s.get(&id).unwrap();
    assert_eq!(t.state(), State::Queued);
    assert_eq!(t.epoch(), 2);
    assert_eq!(t.round(), 1);
    assert_eq!(t.reviewer_id(), Some("rev1"));
    assert_eq!(t.channel_id(), Some("ch1"));
}

#[test]
fn pack_timeout_constant_matches_contract() {
    assert_eq!(PACK_TIMEOUT_SECONDS, 1800);
    assert_eq!(LEASE_SECONDS, 7200);
}

#[test]
fn error_status_mapping_follows_contract() {
    let mut s = svc();
    let id = start_with_reviewer(&mut s, 100);
    // Invisible task -> 404.
    let err = s.claim_task(&id, "dev2", None, 200).unwrap_err();
    assert_eq!((err.status(), err.code()), (404, "task_not_found"));
    // Missing task -> 404.
    let err = s.claim_task("task_999999", "dev1", None, 200).unwrap_err();
    assert_eq!(err.status(), 404);
    // Evidence gate -> 422.
    s.claim_task(&id, "dev1", None, 200).unwrap();
    let err = s
        .submit_work(&id, "dev1", Evidence::new(), Fence::new(), 300)
        .unwrap_err();
    assert_eq!((err.status(), err.code()), (422, "evidence_required"));
}

#[test]
fn claim_replay_requires_original_caller() {
    let mut s = svc();
    let id = start_with_reviewer(&mut s, 100);
    s.claim_task(&id, "dev1", Some("a1"), 200).unwrap();
    let lease = s.get(&id).unwrap().lease_until();
    let version = s.get(&id).unwrap().version();

    // Same caller replaying the same attempt_id is an idempotent no-op:
    // no lease renewal, no version bump.
    assert_eq!(s.claim_task(&id, "dev1", Some("a1"), 300).unwrap(), id);
    assert_eq!(s.get(&id).unwrap().lease_until(), lease);
    assert_eq!(s.get(&id).unwrap().version(), version);

    // A different caller holding the same attempt_id must not replay the
    // recorded success; the task stays invisible (404) and unchanged.
    for foreign in ["dev2", "rev1"] {
        let err = s.claim_task(&id, foreign, Some("a1"), 300).unwrap_err();
        assert_eq!((err.status(), err.code()), (404, "task_not_found"));
    }
    let t = s.get(&id).unwrap();
    assert_eq!(t.state(), State::Claimed);
    assert_eq!(t.claimed_by_id(), Some("dev1"));
    assert_eq!(t.lease_until(), lease);
    assert_eq!(t.version(), version);
}
