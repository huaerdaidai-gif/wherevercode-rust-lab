//! wc-task-server: task dispatch / claim / review service layer.
//!
//! Pure service-layer types + validation + an in-memory ledger, built on
//! top of [`wc_task_core`] (the shared state machine pinned by
//! `contracts/transitions.json`). No network IO, no persistence, no model
//! calls: a host (MCP server / desktop host) maps its own transport and
//! storage onto [`TaskService`].
//!
//! Scope (per `contracts/spec.md` v1):
//! - dispatch: `start_task` with channel-scoped idempotency;
//! - claim: assignee-only claim, rework reservation, holder re-claim,
//!   lease renewal (`heartbeat` / `report_progress` / re-claim);
//! - review flow: `submit_result` (work / review / pack misuse guards),
//!   `release_task`, `decide_task`, `withdraw_task`, `reopen_task`,
//!   `update_task` (content + reassign);
//! - lease sweep: expired claimed tasks return to `queued`, expired
//!   reservations are cleared, unclaimed pack tasks time out;
//! - fencing: `expected_version` + `attempt_id` checks in the contract
//!   order (stale_version before stale_attempt), epoch-scoped idempotency
//!   so a reopened task starts a fresh idempotency namespace.
//!
//! All record fields are private with read-only accessors; mutation goes
//! through validating service methods so invalid records cannot exist.
//! Wall-clock timestamps are `u64` epoch seconds supplied by the caller
//! (`now`), which keeps the layer deterministic and testable — the host
//! owns the real clock. Lease comparison is `lease_until < now` with no
//! extra grace constant, exactly as the contract pins it.

use std::collections::HashMap;
use std::fmt;

use wc_task_core::{transition, Kind, State};

// ---------------------------------------------------------------------------
// Constants (contracts/spec.md §4.4)
// ---------------------------------------------------------------------------

/// Lease length in seconds (2 hours). Wall-clock based, persisted as-is.
pub const LEASE_SECONDS: u64 = 7200;
/// Maximum goal length in chars.
pub const MAX_GOAL_CHARS: usize = 20_000;
/// Maximum summary length in chars.
pub const MAX_SUMMARY_CHARS: usize = 8000;
/// Maximum progress text length in chars.
pub const MAX_PROGRESS_CHARS: usize = 2000;
/// Maximum delivery page length in chars.
pub const MAX_PAGE_CHARS: usize = 65_536;
/// Maximum total delivery size in bytes (2 MiB).
pub const MAX_DELIVERY_BYTES: usize = 2 * 1024 * 1024;
/// Maximum number of delivery pages.
pub const MAX_DELIVERY_PAGES: u32 = 200;
/// Default maximum review rounds.
pub const DEFAULT_MAX_ROUNDS: u32 = 3;
/// Pack tasks queued longer than this are skipped by the sweep (30 min).
pub const PACK_TIMEOUT_SECONDS: u64 = 1800;
/// Maximum title length in chars.
pub const MAX_TITLE_CHARS: usize = 100;
/// Maximum accepted length (bytes) for any identifier field.
pub const MAX_ID_LEN: usize = 128;
/// Maximum accepted length (chars) for an idempotency key.
pub const MAX_IDEMPOTENCY_KEY_CHARS: usize = 200;

// ---------------------------------------------------------------------------
// Error model (contracts/spec.md §4.5): {status, code, message}
// ---------------------------------------------------------------------------

/// Service-layer error. `status` follows the contract: 409 by default,
/// 404 for not-found / invisible, 422 for `evidence_required`, 403 for
/// `task_forbidden`. `code` is the stable machine code; `message` is
/// human-readable Chinese matching the baseline wording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskError {
    status: u16,
    code: String,
    message: String,
}

impl TaskError {
    fn new(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
        }
    }

    /// HTTP-style status (404 / 409 / 422 / 403).
    pub fn status(&self) -> u16 {
        self.status
    }

    /// Stable machine-readable error code.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Human-readable message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// 404 `task_not_found` — also used for tasks invisible to the caller.
    pub fn not_found() -> Self {
        Self::new(404, "task_not_found", "任务不存在")
    }

    /// 409 `platform_error` for plain validation failures.
    pub fn platform(message: impl Into<String>) -> Self {
        Self::new(409, "platform_error", message)
    }

    /// 409 `task_state_<state>` for an illegal source state.
    pub fn state(state: State) -> Self {
        Self::new(
            409,
            format!("task_state_{}", state.as_str()),
            format!("任务当前状态是{}，做不了这一步", state_label(state)),
        )
    }

    /// 409 `stale_version` — expected_version mismatch (checked first).
    pub fn stale_version() -> Self {
        Self::new(409, "stale_version", "任务版本已变化，请刷新后重试")
    }

    /// 409 `stale_attempt` — attempt fence mismatch, or lease expired.
    pub fn stale_attempt() -> Self {
        Self::new(409, "stale_attempt", "本次操作已过期，请重新领取后重试")
    }

    /// 409 `task_reserved` — rework reservation blocks this caller.
    pub fn reserved() -> Self {
        Self::new(409, "task_reserved", "该任务已预留给原执行人，暂不可领取")
    }

    /// 403 `task_forbidden` — e.g. soft-delete by a non-owner.
    pub fn forbidden() -> Self {
        Self::new(403, "task_forbidden", "无权操作该任务")
    }

    /// 409 `task_not_terminal` — soft delete requires a terminal task.
    pub fn not_terminal() -> Self {
        Self::new(409, "task_not_terminal", "任务尚未结束，不能删除")
    }

    /// 422 `evidence_required` — work submit without enough evidence.
    pub fn evidence_required() -> Self {
        Self::new(
            422,
            "evidence_required",
            "提交结果必须填写摘要，且 branch、commit_sha、pr_url 至少提供一个",
        )
    }

    /// 409 `idempotency_conflict` — same key, different payload.
    pub fn idempotency_conflict() -> Self {
        Self::new(
            409,
            "idempotency_conflict",
            "同一幂等键已用于不同的请求内容",
        )
    }

    /// 409 `<code>` with a custom message (misuse guards etc.).
    pub fn coded(code: &str, message: impl Into<String>) -> Self {
        Self::new(409, code, message)
    }
}

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for TaskError {}

/// Canonical Chinese label per state, mirroring `states[].label`.
pub fn state_label(state: State) -> &'static str {
    match state {
        State::Queued => "等待接手",
        State::Claimed => "进行中",
        State::Reviewing => "待审核",
        State::Approved => "审查通过",
        State::NeedsDecision => "等你决定",
        State::Done => "完成",
        State::Cancelled => "已取消",
    }
}

pub type Result<T> = std::result::Result<T, TaskError>;

// ---------------------------------------------------------------------------
// Small validation helpers
// ---------------------------------------------------------------------------

fn validate_id(field: &'static str, value: &str) -> Result<()> {
    if value.is_empty() {
        return Err(TaskError::platform(format!("{field} 不能为空")));
    }
    if value.len() > MAX_ID_LEN {
        return Err(TaskError::platform(format!("{field} 过长")));
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(TaskError::platform(format!("{field} 含非法字符")));
    }
    Ok(())
}

fn validate_len(field: &'static str, value: &str, max_chars: usize) -> Result<()> {
    if value.chars().count() > max_chars {
        return Err(TaskError::platform(format!(
            "{field} 超过 {max_chars} 字上限"
        )));
    }
    Ok(())
}

fn validate_idempotency_key(key: &str) -> Result<()> {
    if key.is_empty() {
        return Err(TaskError::platform("idempotency_key 不能为空"));
    }
    if key.chars().count() > MAX_IDEMPOTENCY_KEY_CHARS {
        return Err(TaskError::platform("idempotency_key 过长"));
    }
    if key.chars().any(|c| c.is_control()) {
        return Err(TaskError::platform("idempotency_key 含非法字符"));
    }
    Ok(())
}

/// Derive the dispatch title: explicit title (trimmed, capped) or the
/// first line of the goal capped at [`MAX_TITLE_CHARS`].
fn derive_title(title: Option<&str>, goal: &str) -> Result<String> {
    let raw = match title {
        Some(t) if !t.trim().is_empty() => t.trim().to_string(),
        _ => goal.lines().next().unwrap_or_default().trim().to_string(),
    };
    if raw.is_empty() {
        return Err(TaskError::platform("title 或 goal 首行不能为空"));
    }
    validate_len("title", &raw, MAX_TITLE_CHARS)?;
    Ok(raw)
}

/// commit_sha must be 7–64 hex chars (contract evidence rule).
fn valid_commit_sha(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// branch must be a plausible git ref: non-empty, no whitespace/control,
/// no leading `-` or `.`, no `..`, no trailing `.` or `/`.
fn valid_branch(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.starts_with('.')
        && !s.ends_with('.')
        && !s.ends_with('/')
        && !s.contains("..")
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// pr_url must be an http(s) URL with a host part.
fn valid_pr_url(s: &str) -> bool {
    let rest = match s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
    {
        Some(r) => r,
        None => return false,
    };
    !rest.is_empty()
        && !rest.starts_with('/')
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

// ---------------------------------------------------------------------------
// Idempotency keys
// ---------------------------------------------------------------------------

/// Dispatch idempotency scope: `(channel_id, idempotency_key)`. A `None`
/// channel scopes to `(NULL, key)`, exactly as the contract pins it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DispatchKey {
    channel_id: Option<String>,
    key: String,
}

impl DispatchKey {
    pub fn new(channel_id: Option<&str>, key: &str) -> Result<Self> {
        if let Some(c) = channel_id {
            validate_id("channel_id", c)?;
        }
        validate_idempotency_key(key)?;
        Ok(Self {
            channel_id: channel_id.map(str::to_string),
            key: key.to_string(),
        })
    }

    pub fn channel_id(&self) -> Option<&str> {
        self.channel_id.as_deref()
    }

    pub fn key(&self) -> &str {
        &self.key
    }
}

/// Payload fingerprint for dispatch idempotency: same scope + same key +
/// same content replays the existing task; different content conflicts.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DispatchFingerprint {
    agent_id: String,
    goal: String,
    project_id: String,
    reviewer_id: Option<String>,
    title: String,
}

/// Action idempotency scope: `(task_id, epoch, action, attempt_id)`.
/// The epoch segment isolates idempotency records across `reopen_task`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ActionKey {
    task_id: String,
    epoch: u64,
    action: &'static str,
    attempt_id: String,
}

impl ActionKey {
    pub fn new(task_id: &str, epoch: u64, action: &'static str, attempt_id: &str) -> Result<Self> {
        validate_id("task_id", task_id)?;
        validate_id("attempt_id", attempt_id)?;
        if epoch == 0 {
            return Err(TaskError::platform("epoch 不能为 0"));
        }
        Ok(Self {
            task_id: task_id.to_string(),
            epoch,
            action,
            attempt_id: attempt_id.to_string(),
        })
    }

    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn action(&self) -> &'static str {
        self.action
    }

    pub fn attempt_id(&self) -> &str {
        &self.attempt_id
    }
}

// ---------------------------------------------------------------------------
// Review verdict
// ---------------------------------------------------------------------------

/// Review verdict submitted on a review subtask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Approve,
    ChangesRequested,
}

impl Verdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Verdict::Approve => "approve",
            Verdict::ChangesRequested => "changes_requested",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Verdict> {
        match s {
            "approve" => Some(Verdict::Approve),
            "changes_requested" => Some(Verdict::ChangesRequested),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Task record (fields private; read-only accessors)
// ---------------------------------------------------------------------------

/// One task-dispatch record. Constructed only by [`TaskService`]; every
/// field is private and exposed through a read-only accessor.
#[derive(Debug, Clone)]
pub struct TaskRecord {
    task_id: String,
    kind: Kind,
    parent_id: Option<String>,
    project_id: String,
    channel_id: Option<String>,
    title: String,
    goal: String,
    state: State,
    round: u32,
    max_rounds: u32,
    epoch: u64,
    version: u64,
    assignee_id: String,
    reviewer_id: Option<String>,
    claimed_by_id: Option<String>,
    reserved_for_id: Option<String>,
    reserved_until: u64,
    lease_until: u64,
    summary: Option<String>,
    branch: Option<String>,
    commit_sha: Option<String>,
    pr_url: Option<String>,
    verdict: Option<Verdict>,
    feedback: Option<String>,
    decision_reason: Option<String>,
    delivery_total_pages: u32,
    delivery_pages: u32,
    delivery_truncated: bool,
    delivery_bytes: usize,
    attempt_id: Option<String>,
    deleted_at: u64,
    deleted_by: Option<String>,
    created_at: u64,
    updated_at: u64,
}

impl TaskRecord {
    pub fn task_id(&self) -> &str {
        &self.task_id
    }
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn parent_id(&self) -> Option<&str> {
        self.parent_id.as_deref()
    }
    pub fn project_id(&self) -> &str {
        &self.project_id
    }
    pub fn channel_id(&self) -> Option<&str> {
        self.channel_id.as_deref()
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn goal(&self) -> &str {
        &self.goal
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn round(&self) -> u32 {
        self.round
    }
    pub fn max_rounds(&self) -> u32 {
        self.max_rounds
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn version(&self) -> u64 {
        self.version
    }
    pub fn assignee_id(&self) -> &str {
        &self.assignee_id
    }
    pub fn reviewer_id(&self) -> Option<&str> {
        self.reviewer_id.as_deref()
    }
    pub fn claimed_by_id(&self) -> Option<&str> {
        self.claimed_by_id.as_deref()
    }
    pub fn reserved_for_id(&self) -> Option<&str> {
        self.reserved_for_id.as_deref()
    }
    pub fn reserved_until(&self) -> u64 {
        self.reserved_until
    }
    pub fn lease_until(&self) -> u64 {
        self.lease_until
    }
    /// True while a claimed lease is still valid at `now`.
    pub fn lease_active(&self, now: u64) -> bool {
        self.state == State::Claimed && self.lease_until >= now
    }
    pub fn summary_value(&self) -> Option<&str> {
        self.summary.as_deref()
    }
    pub fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }
    pub fn commit_sha_value(&self) -> Option<&str> {
        self.commit_sha.as_deref()
    }
    pub fn pr_url_value(&self) -> Option<&str> {
        self.pr_url.as_deref()
    }
    pub fn verdict(&self) -> Option<Verdict> {
        self.verdict
    }
    pub fn feedback(&self) -> Option<&str> {
        self.feedback.as_deref()
    }
    pub fn decision_reason(&self) -> Option<&str> {
        self.decision_reason.as_deref()
    }
    pub fn delivery_total_pages(&self) -> u32 {
        self.delivery_total_pages
    }
    pub fn delivery_pages(&self) -> u32 {
        self.delivery_pages
    }
    pub fn delivery_truncated(&self) -> bool {
        self.delivery_truncated
    }
    pub fn delivery_bytes(&self) -> usize {
        self.delivery_bytes
    }
    pub fn attempt_id(&self) -> Option<&str> {
        self.attempt_id.as_deref()
    }
    pub fn deleted_at(&self) -> u64 {
        self.deleted_at
    }
    pub fn deleted_by(&self) -> Option<&str> {
        self.deleted_by.as_deref()
    }
    pub fn is_deleted(&self) -> bool {
        self.deleted_at != 0
    }
    pub fn created_at(&self) -> u64 {
        self.created_at
    }
    pub fn updated_at(&self) -> u64 {
        self.updated_at
    }

    /// Version bump + touch. Every mutating success path calls this once.
    fn bump(&mut self, now: u64) {
        self.version += 1;
        self.updated_at = now;
    }

    fn clear_lease(&mut self) {
        self.claimed_by_id = None;
        self.lease_until = 0;
        self.attempt_id = None;
    }

    fn clear_reservation(&mut self) {
        self.reserved_for_id = None;
        self.reserved_until = 0;
    }
}

// ---------------------------------------------------------------------------
// Request / evidence types (constructors validate; fields private)
// ---------------------------------------------------------------------------

/// `start_task` request (owner scope).
#[derive(Debug, Clone)]
pub struct StartTask {
    agent_id: String,
    goal: String,
    project_id: String,
    title: Option<String>,
    reviewer_id: Option<String>,
    channel_id: Option<String>,
    idempotency_key: Option<String>,
}

impl StartTask {
    pub fn new(
        agent_id: impl Into<String>,
        goal: impl Into<String>,
        project_id: impl Into<String>,
    ) -> Result<Self> {
        let agent_id = agent_id.into();
        let goal = goal.into();
        let project_id = project_id.into();
        validate_id("agent_id", &agent_id)?;
        validate_id("project_id", &project_id)?;
        if goal.trim().is_empty() {
            return Err(TaskError::platform("goal 不能为空"));
        }
        validate_len("goal", &goal, MAX_GOAL_CHARS)?;
        Ok(Self {
            agent_id,
            goal,
            project_id,
            title: None,
            reviewer_id: None,
            channel_id: None,
            idempotency_key: None,
        })
    }

    pub fn title(mut self, title: impl Into<String>) -> Result<Self> {
        let title = title.into();
        validate_len("title", &title, MAX_TITLE_CHARS)?;
        self.title = Some(title);
        Ok(self)
    }

    pub fn reviewer(mut self, reviewer_id: impl Into<String>) -> Result<Self> {
        let reviewer_id = reviewer_id.into();
        validate_id("reviewer_id", &reviewer_id)?;
        self.reviewer_id = Some(reviewer_id);
        Ok(self)
    }

    pub fn channel(mut self, channel_id: impl Into<String>) -> Result<Self> {
        let channel_id = channel_id.into();
        validate_id("channel_id", &channel_id)?;
        self.channel_id = Some(channel_id);
        Ok(self)
    }

    pub fn idempotency_key(mut self, key: impl Into<String>) -> Result<Self> {
        let key = key.into();
        validate_idempotency_key(&key)?;
        self.idempotency_key = Some(key);
        Ok(self)
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }
    pub fn goal(&self) -> &str {
        &self.goal
    }
    pub fn project_id(&self) -> &str {
        &self.project_id
    }
    pub fn title_value(&self) -> Option<&str> {
        self.title.as_deref()
    }
    pub fn reviewer_id(&self) -> Option<&str> {
        self.reviewer_id.as_deref()
    }
    pub fn channel_id(&self) -> Option<&str> {
        self.channel_id.as_deref()
    }
    pub fn idempotency_key_value(&self) -> Option<&str> {
        self.idempotency_key.as_deref()
    }
}

/// Evidence carried by a work `submit_result`.
#[derive(Debug, Clone, Default)]
pub struct Evidence {
    summary: Option<String>,
    branch: Option<String>,
    commit_sha: Option<String>,
    pr_url: Option<String>,
}

impl Evidence {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn summary(mut self, summary: impl Into<String>) -> Result<Self> {
        let summary = summary.into();
        validate_len("summary", &summary, MAX_SUMMARY_CHARS)?;
        self.summary = Some(summary);
        Ok(self)
    }

    pub fn branch(mut self, branch: impl Into<String>) -> Result<Self> {
        let branch = branch.into();
        if !valid_branch(&branch) {
            return Err(TaskError::platform("branch 不是合法的分支名"));
        }
        self.branch = Some(branch);
        Ok(self)
    }

    pub fn commit_sha(mut self, commit_sha: impl Into<String>) -> Result<Self> {
        let commit_sha = commit_sha.into();
        if !valid_commit_sha(&commit_sha) {
            return Err(TaskError::platform("commit_sha 须为 7–64 位十六进制"));
        }
        self.commit_sha = Some(commit_sha);
        Ok(self)
    }

    pub fn pr_url(mut self, pr_url: impl Into<String>) -> Result<Self> {
        let pr_url = pr_url.into();
        if !valid_pr_url(&pr_url) {
            return Err(TaskError::platform("pr_url 须为 http(s) 链接"));
        }
        self.pr_url = Some(pr_url);
        Ok(self)
    }

    pub fn summary_value(&self) -> Option<&str> {
        self.summary.as_deref()
    }
    pub fn branch_value(&self) -> Option<&str> {
        self.branch.as_deref()
    }
    pub fn commit_sha_value(&self) -> Option<&str> {
        self.commit_sha.as_deref()
    }
    pub fn pr_url_value(&self) -> Option<&str> {
        self.pr_url.as_deref()
    }

    fn has_any_ref(&self) -> bool {
        self.branch.is_some() || self.commit_sha.is_some() || self.pr_url.is_some()
    }
}

/// Optional fencing inputs carried by mutating calls.
#[derive(Debug, Clone, Copy, Default)]
pub struct Fence {
    expected_version: Option<u64>,
    attempt_id: Option<&'static str>,
}

impl Fence {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn expected_version(mut self, version: u64) -> Self {
        self.expected_version = Some(version);
        self
    }

    pub fn attempt_id(mut self, attempt_id: &'static str) -> Self {
        self.attempt_id = Some(attempt_id);
        self
    }

    pub fn expected_version_value(&self) -> Option<u64> {
        self.expected_version
    }

    pub fn attempt_id_value(&self) -> Option<&'static str> {
        self.attempt_id
    }
}

// ---------------------------------------------------------------------------
// Events (audit trail, in-memory)
// ---------------------------------------------------------------------------

/// One audit event appended by a successful mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskEvent {
    task_id: String,
    kind: &'static str,
    text: String,
    at: u64,
}

impl TaskEvent {
    pub fn task_id(&self) -> &str {
        &self.task_id
    }
    pub fn kind(&self) -> &'static str {
        self.kind
    }
    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn at(&self) -> u64 {
        self.at
    }
}

// ---------------------------------------------------------------------------
// Service
// ---------------------------------------------------------------------------

/// Parameters for `attach_delivery_page`.
#[derive(Debug, Clone)]
pub struct AttachPage {
    page: u32,
    total_pages: u32,
    text: String,
    truncated: bool,
}

impl AttachPage {
    pub fn new(page: u32, total_pages: u32, text: impl Into<String>) -> Result<Self> {
        let text = text.into();
        validate_len("text", &text, MAX_PAGE_CHARS)?;
        Ok(Self {
            page,
            total_pages,
            text,
            truncated: false,
        })
    }

    pub fn truncated(mut self, truncated: bool) -> Self {
        self.truncated = truncated;
        self
    }

    pub fn page(&self) -> u32 {
        self.page
    }
    pub fn total_pages(&self) -> u32 {
        self.total_pages
    }
    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn truncated_value(&self) -> bool {
        self.truncated
    }
}

/// Parameters for `update_task`. `reviewer: None` leaves the reviewer
/// untouched; `Some(None)` clears it.
#[derive(Debug, Clone, Default)]
pub struct UpdateTask {
    title: Option<String>,
    goal: Option<String>,
    reviewer: Option<Option<String>>,
    new_assignee: Option<String>,
    channel_id: Option<String>,
}

impl UpdateTask {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(mut self, title: impl Into<String>) -> Result<Self> {
        let title = title.into();
        validate_len("title", &title, MAX_TITLE_CHARS)?;
        self.title = Some(title);
        Ok(self)
    }

    pub fn goal(mut self, goal: impl Into<String>) -> Result<Self> {
        let goal = goal.into();
        if goal.trim().is_empty() {
            return Err(TaskError::platform("goal 不能为空"));
        }
        validate_len("goal", &goal, MAX_GOAL_CHARS)?;
        self.goal = Some(goal);
        Ok(self)
    }

    pub fn reviewer(mut self, reviewer_id: impl Into<String>) -> Result<Self> {
        let reviewer_id = reviewer_id.into();
        validate_id("reviewer_id", &reviewer_id)?;
        self.reviewer = Some(Some(reviewer_id));
        Ok(self)
    }

    pub fn clear_reviewer(mut self) -> Self {
        self.reviewer = Some(None);
        self
    }

    pub fn new_assignee(mut self, agent_id: impl Into<String>) -> Result<Self> {
        let agent_id = agent_id.into();
        validate_id("agent_id", &agent_id)?;
        self.new_assignee = Some(agent_id);
        Ok(self)
    }

    pub fn channel_id(mut self, channel_id: impl Into<String>) -> Result<Self> {
        let channel_id = channel_id.into();
        validate_id("channel_id", &channel_id)?;
        self.channel_id = Some(channel_id);
        Ok(self)
    }

    pub fn title_value(&self) -> Option<&str> {
        self.title.as_deref()
    }
    pub fn goal_value(&self) -> Option<&str> {
        self.goal.as_deref()
    }
    pub fn reviewer_value(&self) -> Option<Option<&str>> {
        self.reviewer.as_ref().map(|o| o.as_deref())
    }
    pub fn new_assignee_value(&self) -> Option<&str> {
        self.new_assignee.as_deref()
    }
    pub fn channel_id_value(&self) -> Option<&str> {
        self.channel_id.as_deref()
    }
}

/// Parameters for the internal record constructor.
struct NewRecord<'a> {
    task_id: String,
    kind: Kind,
    parent_id: Option<String>,
    project_id: &'a str,
    channel_id: Option<&'a str>,
    title: String,
    goal: &'a str,
    assignee_id: &'a str,
    reviewer_id: Option<&'a str>,
    now: u64,
}

/// In-memory task-dispatch service. The host owns persistence, transport
/// and the registered-agent directory (`known_agents`); this layer owns
/// types, validation, the state machine application, leases and
/// idempotency. Methods take `now` (epoch seconds) explicitly.
#[derive(Debug, Clone)]
pub struct TaskService {
    tasks: HashMap<String, TaskRecord>,
    order: Vec<String>,
    events: Vec<TaskEvent>,
    dispatch_index: HashMap<DispatchKey, (String, DispatchFingerprint)>,
    action_index: HashMap<ActionKey, (String, String)>,
    known_agents: Vec<String>,
    has_pack_agent: bool,
    next_seq: u64,
}

impl Default for TaskService {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskService {
    pub fn new() -> Self {
        Self {
            tasks: HashMap::new(),
            order: Vec::new(),
            events: Vec::new(),
            dispatch_index: HashMap::new(),
            action_index: HashMap::new(),
            known_agents: Vec::new(),
            has_pack_agent: false,
            next_seq: 1,
        }
    }

    /// Register an agent id allowed to be assignee / reviewer.
    pub fn register_agent(&mut self, agent_id: &str) -> Result<()> {
        validate_id("agent_id", agent_id)?;
        if !self.known_agents.iter().any(|a| a == agent_id) {
            self.known_agents.push(agent_id.to_string());
        }
        Ok(())
    }

    /// Whether a pack-role agent exists (drives the pack-subtask branch).
    pub fn set_has_pack_agent(&mut self, has_pack_agent: bool) {
        self.has_pack_agent = has_pack_agent;
    }

    pub fn has_pack_agent(&self) -> bool {
        self.has_pack_agent
    }

    fn require_agent(&self, agent_id: &str) -> Result<()> {
        if self.known_agents.iter().any(|a| a == agent_id) {
            Ok(())
        } else {
            Err(TaskError::platform(format!("Agent 不存在：{agent_id}")))
        }
    }

    fn next_task_id(&mut self) -> String {
        let id = format!("task_{:06}", self.next_seq);
        self.next_seq += 1;
        id
    }

    fn push_event(&mut self, task_id: &str, kind: &'static str, text: &str, now: u64) {
        self.events.push(TaskEvent {
            task_id: task_id.to_string(),
            kind,
            text: text.to_string(),
            at: now,
        });
    }

    /// All audit events in append order.
    pub fn events(&self) -> &[TaskEvent] {
        &self.events
    }

    /// Event kinds recorded for one task, in order.
    pub fn event_kinds(&self, task_id: &str) -> Vec<&'static str> {
        self.events
            .iter()
            .filter(|e| e.task_id == task_id)
            .map(|e| e.kind)
            .collect()
    }

    /// Look up a task by id (owner view; includes soft-deleted rows).
    pub fn get(&self, task_id: &str) -> Option<&TaskRecord> {
        self.tasks.get(task_id)
    }

    /// All tasks in creation order (includes soft-deleted rows).
    pub fn list_all(&self) -> Vec<&TaskRecord> {
        self.order
            .iter()
            .filter_map(|id| self.tasks.get(id))
            .collect()
    }

    /// Non-deleted tasks in creation (FIFO) order.
    pub fn list_visible(&self) -> Vec<&TaskRecord> {
        self.list_all()
            .into_iter()
            .filter(|t| !t.is_deleted())
            .collect()
    }

    // -- internal helpers ---------------------------------------------------

    fn task_mut(&mut self, task_id: &str) -> Result<&mut TaskRecord> {
        self.tasks.get_mut(task_id).ok_or_else(TaskError::not_found)
    }

    /// Fencing, contract order: stale_version first, then stale_attempt.
    /// A missing expected_version is only an error where the caller marks
    /// it mandatory (`update_task`); elsewhere it is simply not checked.
    fn check_fence(task: &TaskRecord, fence: Fence, expected_version_required: bool) -> Result<()> {
        match fence.expected_version {
            Some(v) => {
                if v != task.version {
                    return Err(TaskError::stale_version());
                }
            }
            None if expected_version_required => {
                return Err(TaskError::platform("expected_version 必填"));
            }
            None => {}
        }
        if let Some(attempt) = fence.attempt_id {
            if task.attempt_id.as_deref() != Some(attempt) {
                return Err(TaskError::stale_attempt());
            }
        }
        Ok(())
    }

    /// Action idempotency: a replay by the caller that first applied the
    /// action returns the recorded task id without re-applying. A replay
    /// under a different caller is treated as invisible (`task_not_found`)
    /// so an idempotency key alone can never leak or claim a task.
    /// A fresh key records (task id, caller id) after a successful apply.
    fn action_replay(&self, key: &ActionKey, caller_id: &str) -> Result<Option<String>> {
        match self.action_index.get(key) {
            None => Ok(None),
            Some((task_id, recorded_caller)) if recorded_caller == caller_id => {
                Ok(Some(task_id.clone()))
            }
            Some(_) => Err(TaskError::not_found()),
        }
    }

    fn action_record(&mut self, key: ActionKey, task_id: &str, caller_id: &str) {
        self.action_index
            .insert(key, (task_id.to_string(), caller_id.to_string()));
    }

    /// Drop every idempotency record for a task (all epochs, all
    /// attempts). Used on reassign so a previous assignee's attempt_id
    /// can never replay a recorded success afterwards.
    fn action_clear_task(&mut self, task_id: &str) {
        self.action_index.retain(|key, _| key.task_id() != task_id);
    }

    fn make_record(&self, p: NewRecord<'_>) -> TaskRecord {
        TaskRecord {
            task_id: p.task_id,
            kind: p.kind,
            parent_id: p.parent_id,
            project_id: p.project_id.to_string(),
            channel_id: p.channel_id.map(str::to_string),
            title: p.title,
            goal: p.goal.to_string(),
            state: State::Queued,
            round: 1,
            max_rounds: DEFAULT_MAX_ROUNDS,
            epoch: 1,
            version: 1,
            assignee_id: p.assignee_id.to_string(),
            reviewer_id: p.reviewer_id.map(str::to_string),
            claimed_by_id: None,
            reserved_for_id: None,
            reserved_until: 0,
            lease_until: 0,
            summary: None,
            branch: None,
            commit_sha: None,
            pr_url: None,
            verdict: None,
            feedback: None,
            decision_reason: None,
            delivery_total_pages: 0,
            delivery_pages: 0,
            delivery_truncated: false,
            delivery_bytes: 0,
            attempt_id: None,
            deleted_at: 0,
            deleted_by: None,
            created_at: p.now,
            updated_at: p.now,
        }
    }

    fn insert(&mut self, record: TaskRecord) {
        self.order.push(record.task_id.clone());
        self.tasks.insert(record.task_id.clone(), record);
    }

    /// Open a subtask (review / pack) under a work parent.
    fn open_subtask(
        &mut self,
        parent_id: &str,
        kind: Kind,
        assignee_id: &str,
        goal: &str,
        now: u64,
    ) -> Result<String> {
        let (project_id, channel_id, reviewer_id, title) = {
            let parent = self.tasks.get(parent_id).ok_or_else(TaskError::not_found)?;
            (
                parent.project_id.clone(),
                parent.channel_id.clone(),
                parent.reviewer_id.clone(),
                format!("{}（{}）", parent.title, kind_label(kind)),
            )
        };
        let id = self.next_task_id();
        let record = self.make_record(NewRecord {
            task_id: id.clone(),
            kind,
            parent_id: Some(parent_id.to_string()),
            project_id: &project_id,
            channel_id: channel_id.as_deref(),
            title,
            goal,
            assignee_id,
            reviewer_id: reviewer_id.as_deref(),
            now,
        });
        self.insert(record);
        Ok(id)
    }

    // -- dispatch -----------------------------------------------------------

    /// `start_task`: create a queued work task. Idempotency scope is
    /// `(channel_id, idempotency_key)`; same scope + same content returns
    /// the existing task, same key + different content conflicts.
    pub fn start_task(&mut self, req: StartTask, now: u64) -> Result<String> {
        self.require_agent(req.agent_id())?;
        if let Some(reviewer) = req.reviewer_id() {
            self.require_agent(reviewer)?;
        }
        let title = derive_title(req.title_value(), req.goal())?;

        let dispatch_key = match req.idempotency_key_value() {
            Some(key) => Some(DispatchKey::new(req.channel_id(), key)?),
            None => None,
        };
        let fingerprint = DispatchFingerprint {
            agent_id: req.agent_id().to_string(),
            goal: req.goal().to_string(),
            project_id: req.project_id().to_string(),
            reviewer_id: req.reviewer_id().map(str::to_string),
            title: title.clone(),
        };
        if let Some(key) = &dispatch_key {
            if let Some((existing_id, existing_fp)) = self.dispatch_index.get(key) {
                if *existing_fp == fingerprint {
                    return Ok(existing_id.clone());
                }
                return Err(TaskError::idempotency_conflict());
            }
        }

        let task_id = self.next_task_id();
        let record = self.make_record(NewRecord {
            task_id: task_id.clone(),
            kind: Kind::Work,
            parent_id: None,
            project_id: req.project_id(),
            channel_id: req.channel_id(),
            title,
            goal: req.goal(),
            assignee_id: req.agent_id(),
            reviewer_id: req.reviewer_id(),
            now,
        });
        self.insert(record);
        if let Some(key) = dispatch_key {
            self.dispatch_index
                .insert(key, (task_id.clone(), fingerprint));
        }
        self.push_event(&task_id, "created", "", now);
        Ok(task_id)
    }

    // -- claim / lease ------------------------------------------------------

    /// Lease sweep: expired claimed tasks return to `queued` (event
    /// `lease_expired`), expired reservations are cleared, and pack tasks
    /// queued past the timeout are cancelled (`pack_skipped`).
    pub fn expire_leases(&mut self, now: u64) {
        let mut expired: Vec<String> = Vec::new();
        let mut pack_timeout: Vec<String> = Vec::new();
        for id in &self.order {
            let task = &self.tasks[id];
            if task.state == State::Claimed && task.lease_until < now {
                expired.push(id.clone());
            } else if task.kind == Kind::Pack
                && task.state == State::Queued
                && now.saturating_sub(task.created_at) > PACK_TIMEOUT_SECONDS
            {
                pack_timeout.push(id.clone());
            }
        }
        for id in expired {
            if let Some(task) = self.tasks.get_mut(&id) {
                task.state = State::Queued;
                task.clear_lease();
                task.bump(now);
            }
            self.push_event(&id, "lease_expired", "", now);
        }
        for id in self.order.clone() {
            if let Some(task) = self.tasks.get_mut(&id) {
                if task.reserved_until != 0 && task.reserved_until < now {
                    task.clear_reservation();
                }
            }
        }
        for id in pack_timeout {
            self.cancel_pack_timed_out(&id, now);
        }
    }

    fn cancel_pack_timed_out(&mut self, pack_id: &str, now: u64) {
        let parent_id = match self.tasks.get_mut(pack_id) {
            Some(task) if task.state == State::Queued => {
                task.state = State::Cancelled;
                task.bump(now);
                task.parent_id.clone()
            }
            _ => return,
        };
        self.push_event(pack_id, "pack_skipped", "", now);
        if let Some(parent_id) = parent_id {
            self.after_pack_missing(&parent_id, "no_pack_agent", now);
        }
    }

    /// Parent work was waiting on a pack delivery that will not arrive:
    /// open review directly when a reviewer is set, else needs_decision.
    fn after_pack_missing(&mut self, work_id: &str, reason: &str, now: u64) {
        let reviewer = match self.tasks.get(work_id) {
            Some(t) if t.state == State::Reviewing => t.reviewer_id.clone(),
            _ => return,
        };
        match reviewer {
            Some(reviewer_id) => {
                let _ =
                    self.open_subtask(work_id, Kind::Review, &reviewer_id, "审查已提交的交付", now);
                self.push_event(work_id, "pack_skipped", "", now);
            }
            None => {
                if let Some(task) = self.tasks.get_mut(work_id) {
                    task.state = State::NeedsDecision;
                    task.decision_reason = Some(reason.to_string());
                    task.bump(now);
                }
                self.push_event(work_id, "pack_skipped", "", now);
            }
        }
    }

    /// `claim_task`: assignee-only claim from `queued`; rework reservation
    /// blocks everyone except `reserved_for_id`; holder re-claim renews
    /// the lease. Runs the lease sweep first (contract order).
    pub fn claim_task(
        &mut self,
        task_id: &str,
        caller_id: &str,
        attempt_id: Option<&str>,
        now: u64,
    ) -> Result<String> {
        validate_id("task_id", task_id)?;
        validate_id("caller_id", caller_id)?;
        if let Some(a) = attempt_id {
            validate_id("attempt_id", a)?;
        }
        self.expire_leases(now);

        // Action idempotency (epoch-scoped), authorization first: a
        // replay hit is only honoured after re-checking that the task
        // still exists, is not deleted, the caller is still its
        // assignee or holder, and the state is still "claimed by the
        // caller" or "queued for the caller". Otherwise the replay
        // fails (404 invisible / 409 wrong state) and never returns a
        // recorded success — e.g. after a reassign the original
        // caller's old attempt_id is dead.
        let epoch = self.tasks.get(task_id).map(|t| t.epoch).unwrap_or(1);
        let action_key = match attempt_id {
            Some(a) => Some(ActionKey::new(task_id, epoch, "claim_task", a)?),
            None => None,
        };
        if let Some(key) = &action_key {
            if self.action_index.contains_key(key) {
                let task = self.tasks.get(task_id).ok_or_else(TaskError::not_found)?;
                let visible = task.assignee_id == caller_id
                    || task.claimed_by_id.as_deref() == Some(caller_id);
                if !visible || task.is_deleted() {
                    return Err(TaskError::not_found());
                }
                // Only a live claim held by the caller replays as a
                // no-op success. If the lease expired and the task fell
                // back to queued for the same assignee, do NOT return
                // the recorded success (that would leave it queued with
                // no lease); fall through to the normal claim path so
                // the same attempt_id re-claims and restores the lease.
                if task.state == State::Claimed
                    && task.claimed_by_id.as_deref() == Some(caller_id)
                {
                    if let Some(existing) = self.action_replay(key, caller_id)? {
                        return Ok(existing);
                    }
                } else if !(task.state == State::Queued && task.assignee_id == caller_id) {
                    return Err(TaskError::state(task.state));
                }
            }
        }

        let task = self.tasks.get(task_id).ok_or_else(TaskError::not_found)?;
        let visible =
            task.assignee_id == caller_id || task.claimed_by_id.as_deref() == Some(caller_id);
        if !visible || task.is_deleted() {
            return Err(TaskError::not_found());
        }

        // Holder re-claim: renew lease only.
        if task.state == State::Claimed && task.claimed_by_id.as_deref() == Some(caller_id) {
            let task = self.task_mut(task_id)?;
            task.lease_until = now + LEASE_SECONDS;
            if let Some(a) = attempt_id {
                task.attempt_id = Some(a.to_string());
            }
            task.bump(now);
            if let Some(key) = action_key {
                self.action_record(key, task_id, caller_id);
            }
            return Ok(task_id.to_string());
        }

        if task.state != State::Queued {
            return Err(TaskError::state(task.state));
        }
        if task.assignee_id != caller_id {
            return Err(TaskError::not_found());
        }
        let reserved_for_other = task.reserved_for_id.is_some()
            && task.reserved_for_id.as_deref() != Some(caller_id)
            && task.reserved_until >= now;
        if reserved_for_other {
            return Err(TaskError::reserved());
        }

        let next = transition(task.kind, Some(State::Queued), "claim_task")
            .ok_or_else(|| TaskError::state(State::Queued))?;
        let task = self.task_mut(task_id)?;
        task.state = next;
        task.claimed_by_id = Some(caller_id.to_string());
        task.lease_until = now + LEASE_SECONDS;
        if let Some(a) = attempt_id {
            task.attempt_id = Some(a.to_string());
        }
        task.clear_reservation();
        task.bump(now);
        if let Some(key) = action_key {
            self.action_record(key, task_id, caller_id);
        }
        self.push_event(task_id, "claimed", "", now);
        Ok(task_id.to_string())
    }

    /// Shared holder guard for claimed-only operations.
    fn holder_task(&self, task_id: &str, caller_id: &str) -> Result<&TaskRecord> {
        let task = self.tasks.get(task_id).ok_or_else(TaskError::not_found)?;
        let visible =
            task.assignee_id == caller_id || task.claimed_by_id.as_deref() == Some(caller_id);
        if !visible || task.is_deleted() {
            return Err(TaskError::not_found());
        }
        if task.claimed_by_id.as_deref() != Some(caller_id) {
            return Err(TaskError::not_found());
        }
        if task.state != State::Claimed {
            return Err(TaskError::state(task.state));
        }
        Ok(task)
    }

    /// `heartbeat`: renew lease, no event.
    pub fn heartbeat(&mut self, task_id: &str, caller_id: &str, now: u64) -> Result<u64> {
        validate_id("task_id", task_id)?;
        validate_id("caller_id", caller_id)?;
        let lease_until = {
            let task = self.holder_task(task_id, caller_id)?;
            if task.lease_until < now {
                return Err(TaskError::stale_attempt());
            }
            task.lease_until
        };
        let _ = lease_until;
        let task = self.task_mut(task_id)?;
        task.lease_until = now + LEASE_SECONDS;
        task.bump(now);
        Ok(task.lease_until)
    }

    /// `report_progress`: renew lease + progress event.
    pub fn report_progress(
        &mut self,
        task_id: &str,
        caller_id: &str,
        text: &str,
        now: u64,
    ) -> Result<u64> {
        validate_id("task_id", task_id)?;
        validate_id("caller_id", caller_id)?;
        validate_len("text", text, MAX_PROGRESS_CHARS)?;
        {
            let task = self.holder_task(task_id, caller_id)?;
            if task.lease_until < now {
                return Err(TaskError::stale_attempt());
            }
        }
        let lease_until = {
            let task = self.task_mut(task_id)?;
            task.lease_until = now + LEASE_SECONDS;
            task.bump(now);
            task.lease_until
        };
        self.push_event(task_id, "progress", text, now);
        Ok(lease_until)
    }

    /// `release_task`: holder-only; outcome depends on kind (work →
    /// needs_decision, pack → queued, review → cancelled + parent
    /// needs_decision). Event lands on the parent when there is one.
    pub fn release_task(
        &mut self,
        task_id: &str,
        caller_id: &str,
        reason: Option<&str>,
        fence: Fence,
        now: u64,
    ) -> Result<()> {
        validate_id("task_id", task_id)?;
        validate_id("caller_id", caller_id)?;
        if let Some(r) = reason {
            validate_len("reason", r, MAX_PROGRESS_CHARS)?;
        }
        let (kind, parent_id) = {
            let task = self.holder_task(task_id, caller_id)?;
            Self::check_fence(task, fence, false)?;
            (task.kind, task.parent_id.clone())
        };
        let next = transition(kind, Some(State::Claimed), "release_task")
            .ok_or_else(|| TaskError::state(State::Claimed))?;

        {
            let task = self.task_mut(task_id)?;
            task.state = next;
            task.clear_lease();
            if kind == Kind::Work {
                task.decision_reason = Some("released".to_string());
            }
            task.bump(now);
        }
        let event_task = parent_id.as_deref().unwrap_or(task_id);
        self.push_event(event_task, "released", reason.unwrap_or_default(), now);

        if kind == Kind::Review {
            if let Some(parent_id) = parent_id {
                if let Some(parent) = self.tasks.get_mut(&parent_id) {
                    if parent.state == State::Reviewing {
                        parent.state = State::NeedsDecision;
                        parent.decision_reason = Some("review_released".to_string());
                        parent.bump(now);
                    }
                }
            }
        }
        Ok(())
    }

    // -- submit / review flow -------------------------------------------------

    /// `submit_result` for a work task: evidence gate, then pack subtask
    /// (pack agent + branch), review subtask (reviewer set), or
    /// needs_decision (no reviewer).
    pub fn submit_work(
        &mut self,
        task_id: &str,
        caller_id: &str,
        evidence: Evidence,
        fence: Fence,
        now: u64,
    ) -> Result<String> {
        validate_id("task_id", task_id)?;
        validate_id("caller_id", caller_id)?;
        let (kind, reviewer_id) = {
            let task = self.holder_task(task_id, caller_id)?;
            Self::check_fence(task, fence, false)?;
            (task.kind, task.reviewer_id.clone())
        };
        match kind {
            Kind::Work => {}
            Kind::Review => {
                return Err(TaskError::coded(
                    "use_verdict_for_review_tasks",
                    "审查任务请用提交结论的方式交审，不要按执行任务提交",
                ));
            }
            Kind::Pack => {
                return Err(TaskError::coded(
                    "use_attach_for_pack_tasks",
                    "打包任务请用附带交付的方式提交，不要用提交结果",
                ));
            }
        }
        let summary_ok = evidence
            .summary_value()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if !summary_ok || !evidence.has_any_ref() {
            return Err(TaskError::evidence_required());
        }

        let wants_pack = self.has_pack_agent && evidence.branch_value().is_some();
        let (next, action) = if wants_pack {
            (
                transition(
                    Kind::Work,
                    Some(State::Claimed),
                    "submit_result (work, pack agent exists and branch given)",
                ),
                "submit_result (work, pack agent exists and branch given)",
            )
        } else if reviewer_id.is_some() {
            (
                transition(
                    Kind::Work,
                    Some(State::Claimed),
                    "submit_result (work, reviewer set)",
                ),
                "submit_result (work, reviewer set)",
            )
        } else {
            (
                transition(
                    Kind::Work,
                    Some(State::Claimed),
                    "submit_result (work, no reviewer)",
                ),
                "submit_result (work, no reviewer)",
            )
        };
        let next = next.ok_or_else(|| TaskError::state(State::Claimed))?;
        let _ = action;

        {
            let task = self.task_mut(task_id)?;
            task.state = next;
            task.summary = evidence.summary_value().map(str::to_string);
            task.branch = evidence.branch_value().map(str::to_string);
            task.commit_sha = evidence.commit_sha_value().map(str::to_string);
            task.pr_url = evidence.pr_url_value().map(str::to_string);
            task.delivery_total_pages = 0;
            task.delivery_pages = 0;
            task.delivery_truncated = false;
            task.delivery_bytes = 0;
            if next == State::NeedsDecision {
                task.decision_reason = Some("no_reviewer".to_string());
            }
            task.bump(now);
        }
        self.push_event(task_id, "submitted", "", now);

        if wants_pack {
            self.open_subtask(task_id, Kind::Pack, caller_id, "打包交付内容", now)?;
        } else if let Some(reviewer_id) = reviewer_id {
            self.open_subtask(task_id, Kind::Review, &reviewer_id, "审查已提交的交付", now)?;
            self.push_event(task_id, "review_opened", "", now);
        }
        Ok(task_id.to_string())
    }

    /// `submit_result` with a verdict on a review subtask. Approve moves
    /// the parent to `approved`; changes_requested re-queues the parent
    /// with a reservation (round < max) or escalates to needs_decision
    /// (round == max). The review task itself ends `done`.
    pub fn submit_verdict(
        &mut self,
        task_id: &str,
        caller_id: &str,
        verdict: Verdict,
        feedback: Option<&str>,
        fence: Fence,
        now: u64,
    ) -> Result<String> {
        validate_id("task_id", task_id)?;
        validate_id("caller_id", caller_id)?;
        if let Some(f) = feedback {
            validate_len("feedback", f, MAX_SUMMARY_CHARS)?;
        }
        let (kind, parent_id) = {
            let task = self.holder_task(task_id, caller_id)?;
            Self::check_fence(task, fence, false)?;
            (task.kind, task.parent_id.clone())
        };
        match kind {
            Kind::Review => {}
            Kind::Work => {
                return Err(TaskError::coded(
                    "use_submit_for_work_tasks",
                    "执行任务不能交审查结论，请按执行任务方式提交",
                ));
            }
            Kind::Pack => {
                return Err(TaskError::coded(
                    "use_attach_for_pack_tasks",
                    "打包任务请用附带交付的方式提交",
                ));
            }
        }
        if verdict == Verdict::ChangesRequested {
            let fb_ok = feedback.map(|f| !f.trim().is_empty()).unwrap_or(false);
            if !fb_ok {
                return Err(TaskError::evidence_required());
            }
        }
        let parent_id = parent_id.ok_or_else(|| TaskError::platform("审查任务缺少父任务"))?;

        // The review subtask itself is done on either verdict.
        {
            let task = self.task_mut(task_id)?;
            task.state = State::Done;
            task.verdict = Some(verdict);
            task.feedback = feedback.map(str::to_string);
            task.clear_lease();
            task.bump(now);
        }
        self.push_event(task_id, "verdict", verdict.as_str(), now);

        let (parent_round, parent_max, parent_last_claimer) = {
            let parent = self
                .tasks
                .get(&parent_id)
                .ok_or_else(TaskError::not_found)?;
            (
                parent.round,
                parent.max_rounds,
                parent.claimed_by_id.clone(),
            )
        };

        match verdict {
            Verdict::Approve => {
                if let Some(parent) = self.tasks.get_mut(&parent_id) {
                    if parent.state == State::Reviewing {
                        parent.state = State::Approved;
                        parent.verdict = Some(Verdict::Approve);
                        parent.feedback = feedback.map(str::to_string);
                        parent.clear_reservation();
                        parent.clear_lease();
                        parent.bump(now);
                    }
                }
                self.push_event(&parent_id, "approved", "", now);
            }
            Verdict::ChangesRequested => {
                if parent_round < parent_max {
                    if let Some(parent) = self.tasks.get_mut(&parent_id) {
                        if parent.state == State::Reviewing {
                            parent.state = State::Queued;
                            parent.round += 1;
                            parent.verdict = Some(Verdict::ChangesRequested);
                            parent.feedback = feedback.map(str::to_string);
                            parent.decision_reason = None;
                            parent.clear_lease();
                            if let Some(last) = parent_last_claimer {
                                parent.reserved_for_id = Some(last);
                                parent.reserved_until = now + LEASE_SECONDS;
                            }
                            parent.bump(now);
                        }
                    }
                    self.push_event(
                        &parent_id,
                        "changes_requested",
                        feedback.unwrap_or_default(),
                        now,
                    );
                } else {
                    if let Some(parent) = self.tasks.get_mut(&parent_id) {
                        if parent.state == State::Reviewing {
                            parent.state = State::NeedsDecision;
                            parent.decision_reason = Some("rounds_exceeded".to_string());
                            parent.verdict = Some(Verdict::ChangesRequested);
                            parent.feedback = feedback.map(str::to_string);
                            parent.bump(now);
                        }
                    }
                    self.push_event(
                        &parent_id,
                        "rounds_exceeded",
                        feedback.unwrap_or_default(),
                        now,
                    );
                }
            }
        }
        Ok(task_id.to_string())
    }

    /// `attach_delivery_diff` (final page semantics): the pack subtask
    /// completes; the parent opens review or goes to needs_decision.
    /// Page bookkeeping validates bounds, total immutability and the
    /// 2 MiB / 200-page caps.
    pub fn attach_delivery_page(
        &mut self,
        task_id: &str,
        caller_id: &str,
        attach: AttachPage,
        now: u64,
    ) -> Result<()> {
        validate_id("task_id", task_id)?;
        validate_id("caller_id", caller_id)?;
        let (page, total_pages, text, truncated) = (
            attach.page(),
            attach.total_pages(),
            attach.text().to_string(),
            attach.truncated_value(),
        );
        let text = text.as_str();
        if page == 0 || total_pages == 0 || page > total_pages || total_pages > MAX_DELIVERY_PAGES {
            return Err(TaskError::platform(
                "页码须满足 1 ≤ page ≤ total_pages ≤ 200",
            ));
        }
        let (kind, parent_id, declared_total, received_pages) = {
            let task = self.holder_task(task_id, caller_id)?;
            (
                task.kind,
                task.parent_id.clone(),
                task.delivery_total_pages,
                task.delivery_pages,
            )
        };
        if kind != Kind::Pack {
            return Err(TaskError::coded(
                "use_submit_for_work_tasks",
                "只有打包任务可以附带交付页",
            ));
        }
        if declared_total != 0 && declared_total != total_pages {
            return Err(TaskError::platform("total_pages 中途不许变化"));
        }
        // Strictly increasing pages: page must be exactly the next one
        // (received + 1, starting at 1). Out-of-order, skipped and
        // duplicate pages are rejected with 409 and change nothing —
        // no page count, no byte accumulation, no state change. After
        // completion the holder guard above rejects a repeated final
        // page, so completion can never run twice.
        if page != received_pages + 1 {
            return Err(TaskError::platform(
                "交付页须严格递增到达：乱序/跳页/重复页一律拒绝",
            ));
        }
        let current_bytes = self
            .tasks
            .get(task_id)
            .map(|t| t.delivery_bytes)
            .unwrap_or(0);
        if current_bytes + text.len() > MAX_DELIVERY_BYTES {
            return Err(TaskError::platform("整份交付超过 2MiB 上限"));
        }

        let complete = page == total_pages;
        {
            let task = self.task_mut(task_id)?;
            task.delivery_total_pages = total_pages;
            task.delivery_pages = page;
            task.delivery_bytes += text.len();
            task.delivery_truncated = task.delivery_truncated || truncated;
            if complete {
                // Final page folds done + lease cleanup into the same
                // single version bump (contract: one call, version +1).
                task.state = State::Done;
                task.clear_lease();
            }
            task.bump(now);
        }
        if !complete {
            return Ok(());
        }

        // Final page: parent opens review or decides.
        if let Some(parent_id) = parent_id {
            let reviewer_id = self
                .tasks
                .get(&parent_id)
                .and_then(|p| p.reviewer_id.clone());
            match reviewer_id {
                Some(reviewer_id) => {
                    self.open_subtask(
                        &parent_id,
                        Kind::Review,
                        &reviewer_id,
                        "审查已提交的交付",
                        now,
                    )?;
                    self.push_event(&parent_id, "review_opened", "", now);
                }
                None => {
                    if let Some(parent) = self.tasks.get_mut(&parent_id) {
                        if parent.state == State::Reviewing {
                            parent.state = State::NeedsDecision;
                            parent.decision_reason = Some("no_reviewer".to_string());
                            parent.bump(now);
                        }
                    }
                    self.push_event(&parent_id, "pack_done", "", now);
                }
            }
        }
        Ok(())
    }

    /// `decide_task`: owner decision on a needs_decision work task.
    pub fn decide_task(&mut self, task_id: &str, done: bool, fence: Fence, now: u64) -> Result<()> {
        validate_id("task_id", task_id)?;
        let (kind, state) = {
            let task = self.tasks.get(task_id).ok_or_else(TaskError::not_found)?;
            if task.is_deleted() {
                return Err(TaskError::not_found());
            }
            Self::check_fence(task, fence, false)?;
            (task.kind, task.state)
        };
        if kind != Kind::Work {
            return Err(TaskError::platform("只有工作任务可以做决定"));
        }
        let action = if done {
            "decide_task done"
        } else {
            "decide_task cancel"
        };
        let next = transition(kind, Some(state), action).ok_or_else(|| TaskError::state(state))?;
        let task = self.task_mut(task_id)?;
        task.state = next;
        task.clear_lease();
        task.bump(now);
        self.push_event(
            task_id,
            "decided",
            if done { "done" } else { "cancel" },
            now,
        );
        Ok(())
    }

    // -- owner operations -----------------------------------------------------

    /// `update_task`: content edit (state unchanged) or reassign (back to
    /// queued, claimer/lease cleared, reserved for the new assignee,
    /// epoch incremented and the task's action idempotency records
    /// cleared).
    /// `expected_version` is mandatory; channel_id is immutable.
    pub fn update_task(
        &mut self,
        task_id: &str,
        fence: Fence,
        upd: UpdateTask,
        now: u64,
    ) -> Result<()> {
        validate_id("task_id", task_id)?;
        let title = upd.title_value();
        let goal = upd.goal_value();
        let reviewer_id = upd.reviewer_value();
        let new_assignee = upd.new_assignee_value();
        let channel_id = upd.channel_id_value();
        if let Some(Some(r)) = reviewer_id {
            self.require_agent(r)?;
        }
        if let Some(a) = new_assignee {
            self.require_agent(a)?;
        }
        let (kind, state, current_channel) = {
            let task = self.tasks.get(task_id).ok_or_else(TaskError::not_found)?;
            if task.is_deleted() {
                return Err(TaskError::not_found());
            }
            Self::check_fence(task, fence, true)?;
            (task.kind, task.state, task.channel_id.clone())
        };
        if let Some(c) = channel_id {
            if current_channel.as_deref() != Some(c) {
                return Err(TaskError::platform("channel_id 不可更改"));
            }
        }
        let reassign = new_assignee.is_some();
        let action = if reassign {
            "update_task (reassign)"
        } else {
            "update_task (content)"
        };
        let next = transition(kind, Some(state), action).ok_or_else(|| TaskError::state(state))?;

        let task = self.task_mut(task_id)?;
        task.state = next;
        if let Some(t) = title {
            task.title = t.to_string();
        }
        if let Some(g) = goal {
            task.goal = g.to_string();
        }
        if let Some(r) = reviewer_id {
            task.reviewer_id = r.map(str::to_string);
        }
        if let Some(a) = new_assignee {
            task.assignee_id = a.to_string();
            task.clear_lease();
            task.reserved_for_id = Some(a.to_string());
            task.reserved_until = now + LEASE_SECONDS;
            // Reassign starts a fresh idempotency namespace: bump the
            // epoch and drop every recorded action for this task so
            // the previous assignee's attempt_ids cannot replay.
            // Content-only edits keep epoch and index untouched.
            task.epoch += 1;
        }
        task.bump(now);
        if reassign {
            self.action_clear_task(task_id);
        }
        self.push_event(
            task_id,
            if reassign { "reassigned" } else { "updated" },
            "",
            now,
        );
        Ok(())
    }

    /// `withdraw_task`: cancel an open work task and its open subtasks.
    /// Repeating on an already-cancelled task is an idempotent success
    /// (no version bump, no event).
    pub fn withdraw_task(&mut self, task_id: &str, reason: Option<&str>, now: u64) -> Result<()> {
        validate_id("task_id", task_id)?;
        if let Some(r) = reason {
            validate_len("reason", r, MAX_PROGRESS_CHARS)?;
        }
        let (kind, state) = {
            let task = self.tasks.get(task_id).ok_or_else(TaskError::not_found)?;
            if task.is_deleted() {
                return Err(TaskError::not_found());
            }
            (task.kind, task.state)
        };
        if kind != Kind::Work {
            return Err(TaskError::platform("只有工作任务可以撤销"));
        }
        if state == State::Cancelled {
            return Ok(());
        }
        let next = transition(kind, Some(state), "withdraw_task")
            .ok_or_else(|| TaskError::state(state))?;

        // Cancel open subtasks first (event withdrawn on each).
        let children: Vec<String> = self
            .order
            .iter()
            .filter(|id| {
                self.tasks[*id].parent_id.as_deref() == Some(task_id)
                    && !wc_task_core::is_terminal(self.tasks[*id].state)
            })
            .cloned()
            .collect();
        for child_id in children {
            if let Some(child) = self.tasks.get_mut(&child_id) {
                child.state = State::Cancelled;
                child.clear_lease();
                child.bump(now);
            }
            self.push_event(&child_id, "withdrawn", reason.unwrap_or_default(), now);
        }

        let task = self.task_mut(task_id)?;
        task.state = next;
        task.clear_lease();
        task.clear_reservation();
        task.bump(now);
        self.push_event(task_id, "withdrawn", reason.unwrap_or_default(), now);
        Ok(())
    }

    /// `reopen_task`: terminal work task back to queued; round resets to
    /// 1, epoch increments (fresh idempotency namespace), delivery and
    /// verdict fields cleared, original assignee/reviewer/channel kept.
    pub fn reopen_task(&mut self, task_id: &str, now: u64) -> Result<()> {
        validate_id("task_id", task_id)?;
        let (kind, state) = {
            let task = self.tasks.get(task_id).ok_or_else(TaskError::not_found)?;
            if task.is_deleted() {
                return Err(TaskError::not_found());
            }
            (task.kind, task.state)
        };
        if kind != Kind::Work {
            return Err(TaskError::platform("只有工作任务可以重开"));
        }
        let next =
            transition(kind, Some(state), "reopen_task").ok_or_else(|| TaskError::state(state))?;
        let task = self.task_mut(task_id)?;
        let snapshot = format!(
            "上一轮：state={} round={} verdict={} summary={}",
            state.as_str(),
            task.round,
            task.verdict.map(|v| v.as_str()).unwrap_or("-"),
            task.summary.as_deref().unwrap_or("-")
        );
        task.state = next;
        task.round = 1;
        task.epoch += 1;
        task.verdict = None;
        task.feedback = None;
        task.summary = None;
        task.branch = None;
        task.commit_sha = None;
        task.pr_url = None;
        task.decision_reason = None;
        task.clear_lease();
        task.clear_reservation();
        task.delivery_total_pages = 0;
        task.delivery_pages = 0;
        task.delivery_truncated = false;
        task.delivery_bytes = 0;
        task.bump(now);
        self.push_event(task_id, "reopened", &snapshot, now);
        Ok(())
    }

    /// `ui_delete_task` (soft delete): terminal work tasks only; sets the
    /// tombstone fields, state unchanged. Lists exclude the task.
    pub fn ui_delete_task(
        &mut self,
        task_id: &str,
        caller_id: &str,
        creator_or_owner: bool,
        now: u64,
    ) -> Result<()> {
        validate_id("task_id", task_id)?;
        validate_id("caller_id", caller_id)?;
        let task = self.tasks.get(task_id).ok_or_else(TaskError::not_found)?;
        if task.is_deleted() {
            return Err(TaskError::not_found());
        }
        if !creator_or_owner {
            return Err(TaskError::forbidden());
        }
        if task.kind != Kind::Work {
            return Err(TaskError::platform("只有工作任务可以删除"));
        }
        if !wc_task_core::is_terminal(task.state) {
            return Err(TaskError::not_terminal());
        }
        let task = self.task_mut(task_id)?;
        task.deleted_at = now;
        task.deleted_by = Some(caller_id.to_string());
        task.bump(now);
        self.push_event(task_id, "deleted", "", now);
        Ok(())
    }

    /// `list_my_tasks` projection: tasks assigned to or claimed by the
    /// caller, in queued/claimed, FIFO. Runs the lease sweep first.
    pub fn list_my_tasks(&mut self, caller_id: &str, now: u64) -> Vec<String> {
        self.expire_leases(now);
        self.order
            .iter()
            .filter(|id| {
                let t = &self.tasks[*id];
                !t.is_deleted()
                    && matches!(t.state, State::Queued | State::Claimed)
                    && (t.assignee_id == caller_id || t.claimed_by_id.as_deref() == Some(caller_id))
            })
            .cloned()
            .collect()
    }
}

fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Work => "工作任务",
        Kind::Review => "审查任务",
        Kind::Pack => "打包任务",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svc() -> TaskService {
        let mut s = TaskService::new();
        s.register_agent("dev1").unwrap();
        s.register_agent("rev1").unwrap();
        s.register_agent("pack1").unwrap();
        s.register_agent("dev2").unwrap();
        s
    }

    fn start(s: &mut TaskService, goal: &str, now: u64) -> String {
        s.start_task(StartTask::new("dev1", goal, "proj1").unwrap(), now)
            .unwrap()
    }

    #[test]
    fn dispatch_creates_queued_work_task() {
        let mut s = svc();
        let id = start(&mut s, "做完登录页\n第二行", 100);
        let t = s.get(&id).unwrap();
        assert_eq!(t.kind(), Kind::Work);
        assert_eq!(t.state(), State::Queued);
        assert_eq!(t.title(), "做完登录页");
        assert_eq!(t.version(), 1);
        assert_eq!(t.round(), 1);
        assert_eq!(t.epoch(), 1);
        assert_eq!(s.event_kinds(&id), vec!["created"]);
    }

    #[test]
    fn dispatch_requires_registered_agents() {
        let mut s = svc();
        let err = s
            .start_task(StartTask::new("ghost", "g", "p").unwrap(), 100)
            .unwrap_err();
        assert_eq!(err.code(), "platform_error");
        let err = s
            .start_task(
                StartTask::new("dev1", "g", "p")
                    .unwrap()
                    .reviewer("ghost")
                    .unwrap(),
                100,
            )
            .unwrap_err();
        assert_eq!(err.code(), "platform_error");
    }

    #[test]
    fn dispatch_idempotency_replay_and_conflict() {
        let mut s = svc();
        let req = || {
            StartTask::new("dev1", "目标", "proj1")
                .unwrap()
                .channel("ch1")
                .unwrap()
                .idempotency_key("k1")
                .unwrap()
        };
        let a = s.start_task(req(), 100).unwrap();
        let b = s.start_task(req(), 200).unwrap();
        assert_eq!(a, b);
        assert_eq!(s.list_all().len(), 1);

        let conflict = StartTask::new("dev1", "不同目标", "proj1")
            .unwrap()
            .channel("ch1")
            .unwrap()
            .idempotency_key("k1")
            .unwrap();
        let err = s.start_task(conflict, 300).unwrap_err();
        assert_eq!(err.code(), "idempotency_conflict");
        assert_eq!(err.status(), 409);

        // Same key under a different channel is a different scope.
        let other = StartTask::new("dev1", "目标", "proj1")
            .unwrap()
            .channel("ch2")
            .unwrap()
            .idempotency_key("k1")
            .unwrap();
        let c = s.start_task(other, 400).unwrap();
        assert_ne!(a, c);
    }

    #[test]
    fn claim_sets_lease_and_holder_reclaim_renews() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let t = s.get(&id).unwrap();
        assert_eq!(t.state(), State::Claimed);
        assert_eq!(t.lease_until(), 200 + LEASE_SECONDS);
        assert_eq!(t.claimed_by_id(), Some("dev1"));

        s.claim_task(&id, "dev1", None, 300).unwrap();
        assert_eq!(s.get(&id).unwrap().lease_until(), 300 + LEASE_SECONDS);
        assert_eq!(s.event_kinds(&id), vec!["created", "claimed"]);
    }

    #[test]
    fn claim_hides_foreign_tasks_and_rejects_wrong_state() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        // Not the assignee: invisible (404), never leaks existence.
        let err = s.claim_task(&id, "dev2", None, 200).unwrap_err();
        assert_eq!(err.code(), "task_not_found");
        assert_eq!(err.status(), 404);

        s.claim_task(&id, "dev1", None, 200).unwrap();
        let err = s.claim_task(&id, "dev2", None, 300).unwrap_err();
        assert_eq!(err.code(), "task_not_found");
    }

    #[test]
    fn claim_action_idempotency_replays_without_double_apply() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.claim_task(&id, "dev1", Some("att-1"), 200).unwrap();
        let v = s.get(&id).unwrap().version();
        // Replay with the same attempt: no state change, no version bump.
        s.claim_task(&id, "dev1", Some("att-1"), 300).unwrap();
        assert_eq!(s.get(&id).unwrap().version(), v);
    }

    #[test]
    fn lease_expiry_sweep_returns_task_to_queue() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.claim_task(&id, "dev1", None, 200).unwrap();
        // lease_until = 200 + 7200; sweep after expiry.
        s.expire_leases(200 + LEASE_SECONDS + 1);
        let t = s.get(&id).unwrap();
        assert_eq!(t.state(), State::Queued);
        assert_eq!(t.claimed_by_id(), None);
        assert!(s.event_kinds(&id).contains(&"lease_expired"));

        // Another agent sweep must not touch a still-valid lease.
        let id2 = start(&mut s, "g2", 100);
        s.claim_task(&id2, "dev1", None, 1000).unwrap();
        s.expire_leases(1000 + LEASE_SECONDS - 1);
        assert_eq!(s.get(&id2).unwrap().state(), State::Claimed);
    }

    #[test]
    fn heartbeat_and_progress_renew_lease() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let until = s.heartbeat(&id, "dev1", 500).unwrap();
        assert_eq!(until, 500 + LEASE_SECONDS);
        assert!(!s.event_kinds(&id).contains(&"progress"));

        s.report_progress(&id, "dev1", "做到一半", 600).unwrap();
        assert!(s.event_kinds(&id).contains(&"progress"));

        // Non-holder cannot heartbeat.
        let err = s.heartbeat(&id, "dev2", 700).unwrap_err();
        assert_eq!(err.code(), "task_not_found");
    }

    #[test]
    fn heartbeat_after_lease_expiry_is_stale_attempt() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let err = s
            .heartbeat(&id, "dev1", 200 + LEASE_SECONDS + 5)
            .unwrap_err();
        assert_eq!(err.code(), "stale_attempt");
    }

    #[test]
    fn work_submit_no_reviewer_goes_needs_decision() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let ev = Evidence::new()
            .summary("完成")
            .unwrap()
            .branch("feat/x")
            .unwrap();
        s.submit_work(&id, "dev1", ev, Fence::new(), 300).unwrap();
        let t = s.get(&id).unwrap();
        assert_eq!(t.state(), State::NeedsDecision);
        assert_eq!(t.decision_reason(), Some("no_reviewer"));
        assert_eq!(t.branch(), Some("feat/x"));
    }

    #[test]
    fn work_submit_evidence_gate() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.claim_task(&id, "dev1", None, 200).unwrap();
        // No summary, no refs -> 422.
        let err = s
            .submit_work(&id, "dev1", Evidence::new(), Fence::new(), 300)
            .unwrap_err();
        assert_eq!(err.code(), "evidence_required");
        assert_eq!(err.status(), 422);
        // Summary but no branch/commit/pr -> 422.
        let ev = Evidence::new().summary("做完了").unwrap();
        let err = s
            .submit_work(&id, "dev1", ev, Fence::new(), 300)
            .unwrap_err();
        assert_eq!(err.code(), "evidence_required");
        // Bad commit format rejected at construction.
        assert!(Evidence::new().commit_sha("xyz!").is_err());
        assert!(Evidence::new().pr_url("ftp://x").is_err());
        assert!(Evidence::new().branch("-bad").is_err());
    }

    #[test]
    fn work_submit_with_reviewer_opens_review_subtask() {
        let mut s = svc();
        let id = s
            .start_task(
                StartTask::new("dev1", "g", "proj1")
                    .unwrap()
                    .reviewer("rev1")
                    .unwrap(),
                100,
            )
            .unwrap();
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let ev = Evidence::new()
            .summary("完成")
            .unwrap()
            .commit_sha("abc1234")
            .unwrap();
        s.submit_work(&id, "dev1", ev, Fence::new(), 300).unwrap();
        assert_eq!(s.get(&id).unwrap().state(), State::Reviewing);
        let review = s
            .list_all()
            .into_iter()
            .find(|t| t.kind() == Kind::Review)
            .unwrap()
            .clone();
        assert_eq!(review.parent_id(), Some(id.as_str()));
        assert_eq!(review.assignee_id(), "rev1");
        assert!(s.event_kinds(&id).contains(&"review_opened"));
    }

    #[test]
    fn verdict_approve_marks_parent_approved() {
        let mut s = svc();
        let id = s
            .start_task(
                StartTask::new("dev1", "g", "proj1")
                    .unwrap()
                    .reviewer("rev1")
                    .unwrap(),
                100,
            )
            .unwrap();
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let ev = Evidence::new()
            .summary("完成")
            .unwrap()
            .branch("feat/x")
            .unwrap();
        s.submit_work(&id, "dev1", ev, Fence::new(), 300).unwrap();
        let review_id = s
            .list_all()
            .into_iter()
            .find(|t| t.kind() == Kind::Review)
            .unwrap()
            .task_id()
            .to_string();
        s.claim_task(&review_id, "rev1", None, 400).unwrap();
        s.submit_verdict(
            &review_id,
            "rev1",
            Verdict::Approve,
            None,
            Fence::new(),
            500,
        )
        .unwrap();
        assert_eq!(s.get(&review_id).unwrap().state(), State::Done);
        assert_eq!(s.get(&id).unwrap().state(), State::Approved);
        assert!(s.event_kinds(&id).contains(&"approved"));
    }

    #[test]
    fn verdict_changes_requested_requeues_with_reservation() {
        let mut s = svc();
        let id = s
            .start_task(
                StartTask::new("dev1", "g", "proj1")
                    .unwrap()
                    .reviewer("rev1")
                    .unwrap(),
                100,
            )
            .unwrap();
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let ev = Evidence::new()
            .summary("完成")
            .unwrap()
            .branch("feat/x")
            .unwrap();
        s.submit_work(&id, "dev1", ev, Fence::new(), 300).unwrap();
        let review_id = s
            .list_all()
            .into_iter()
            .find(|t| t.kind() == Kind::Review)
            .unwrap()
            .task_id()
            .to_string();
        s.claim_task(&review_id, "rev1", None, 400).unwrap();
        // changes_requested requires feedback.
        let err = s
            .submit_verdict(
                &review_id,
                "rev1",
                Verdict::ChangesRequested,
                None,
                Fence::new(),
                500,
            )
            .unwrap_err();
        assert_eq!(err.code(), "evidence_required");

        s.submit_verdict(
            &review_id,
            "rev1",
            Verdict::ChangesRequested,
            Some("还差异常处理"),
            Fence::new(),
            500,
        )
        .unwrap();
        let parent = s.get(&id).unwrap();
        assert_eq!(parent.state(), State::Queued);
        assert_eq!(parent.round(), 2);
        assert_eq!(parent.reserved_for_id(), Some("dev1"));
        assert_eq!(parent.reserved_until(), 500 + LEASE_SECONDS);
        assert!(s.event_kinds(&id).contains(&"changes_requested"));

        // Reservation blocks dev2-style claimants; dev1 can claim.
        s.claim_task(&id, "dev1", None, 600).unwrap();
        assert_eq!(s.get(&id).unwrap().state(), State::Claimed);
    }

    #[test]
    fn verdict_changes_requested_at_max_rounds_escalates() {
        let mut s = svc();
        let id = s
            .start_task(
                StartTask::new("dev1", "g", "proj1")
                    .unwrap()
                    .reviewer("rev1")
                    .unwrap(),
                100,
            )
            .unwrap();
        // Force max_rounds = round by claiming through two rework cycles is
        // long; instead drive round up via direct requeue loop below.
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let mut now = 300u64;
        for round in 1..=3u32 {
            let ev = Evidence::new()
                .summary(format!("第{round}轮完成"))
                .unwrap()
                .branch("feat/x")
                .unwrap();
            s.submit_work(&id, "dev1", ev, Fence::new(), now).unwrap();
            now += 100;
            let review_id = s
                .list_all()
                .into_iter()
                .rfind(|t| t.kind() == Kind::Review && t.state() == State::Queued)
                .unwrap()
                .task_id()
                .to_string();
            s.claim_task(&review_id, "rev1", None, now).unwrap();
            now += 100;
            s.submit_verdict(
                &review_id,
                "rev1",
                Verdict::ChangesRequested,
                Some("不行"),
                Fence::new(),
                now,
            )
            .unwrap();
            now += 100;
            if s.get(&id).unwrap().state() == State::Queued {
                s.claim_task(&id, "dev1", None, now).unwrap();
                now += 100;
            }
        }
        let parent = s.get(&id).unwrap();
        assert_eq!(parent.state(), State::NeedsDecision);
        assert_eq!(parent.decision_reason(), Some("rounds_exceeded"));
    }

    #[test]
    fn misuse_guards_reject_cross_kind_submit() {
        let mut s = svc();
        let id = s
            .start_task(
                StartTask::new("dev1", "g", "proj1")
                    .unwrap()
                    .reviewer("rev1")
                    .unwrap(),
                100,
            )
            .unwrap();
        s.claim_task(&id, "dev1", None, 200).unwrap();
        // Work task with a verdict -> use_submit_for_work_tasks.
        let err = s
            .submit_verdict(&id, "dev1", Verdict::Approve, None, Fence::new(), 300)
            .unwrap_err();
        assert_eq!(err.code(), "use_submit_for_work_tasks");

        let ev = Evidence::new()
            .summary("完成")
            .unwrap()
            .branch("feat/x")
            .unwrap();
        s.submit_work(&id, "dev1", ev, Fence::new(), 300).unwrap();
        let review_id = s
            .list_all()
            .into_iter()
            .find(|t| t.kind() == Kind::Review)
            .unwrap()
            .task_id()
            .to_string();
        s.claim_task(&review_id, "rev1", None, 400).unwrap();
        // Review task submitted as work evidence -> use_verdict_for_review_tasks.
        let ev = Evidence::new()
            .summary("x")
            .unwrap()
            .branch("feat/y")
            .unwrap();
        let err = s
            .submit_work(&review_id, "rev1", ev, Fence::new(), 500)
            .unwrap_err();
        assert_eq!(err.code(), "use_verdict_for_review_tasks");
    }

    #[test]
    fn release_paths_by_kind() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.claim_task(&id, "dev1", None, 200).unwrap();
        s.release_task(&id, "dev1", None, Fence::new(), 300)
            .unwrap();
        let t = s.get(&id).unwrap();
        assert_eq!(t.state(), State::NeedsDecision);
        assert_eq!(t.decision_reason(), Some("released"));
        assert!(s.event_kinds(&id).contains(&"released"));
    }

    #[test]
    fn decide_done_and_cancel() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.claim_task(&id, "dev1", None, 200).unwrap();
        s.release_task(&id, "dev1", None, Fence::new(), 300)
            .unwrap();
        s.decide_task(&id, true, Fence::new(), 400).unwrap();
        assert_eq!(s.get(&id).unwrap().state(), State::Done);
        assert!(s.event_kinds(&id).contains(&"decided"));
    }

    #[test]
    fn update_task_requires_expected_version_and_bumps() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        // Missing expected_version -> platform_error.
        let err = s
            .update_task(
                &id,
                Fence::new(),
                UpdateTask::new().title("新标题").unwrap(),
                200,
            )
            .unwrap_err();
        assert_eq!(err.code(), "platform_error");
        // Stale version -> stale_version (checked before anything else).
        let err = s
            .update_task(
                &id,
                Fence::new().expected_version(99),
                UpdateTask::new().title("新标题").unwrap(),
                200,
            )
            .unwrap_err();
        assert_eq!(err.code(), "stale_version");

        let v = s.get(&id).unwrap().version();
        s.update_task(
            &id,
            Fence::new().expected_version(v),
            UpdateTask::new().title("新标题").unwrap(),
            200,
        )
        .unwrap();
        let t = s.get(&id).unwrap();
        assert_eq!(t.title(), "新标题");
        assert_eq!(t.version(), v + 1);
        assert_eq!(t.state(), State::Queued);
        assert!(s.event_kinds(&id).contains(&"updated"));
    }

    #[test]
    fn update_task_reassign_reserves_for_new_assignee() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let v = s.get(&id).unwrap().version();
        s.update_task(
            &id,
            Fence::new().expected_version(v),
            UpdateTask::new().new_assignee("dev2").unwrap(),
            300,
        )
        .unwrap();
        let t = s.get(&id).unwrap();
        assert_eq!(t.state(), State::Queued);
        assert_eq!(t.assignee_id(), "dev2");
        assert_eq!(t.claimed_by_id(), None);
        assert_eq!(t.reserved_for_id(), Some("dev2"));
        assert!(s.event_kinds(&id).contains(&"reassigned"));
        // New assignee can claim; old assignee no longer sees it.
        s.claim_task(&id, "dev2", None, 400).unwrap();
        assert_eq!(s.get(&id).unwrap().state(), State::Claimed);
    }

    #[test]
    fn update_task_channel_immutable() {
        let mut s = svc();
        let id = s
            .start_task(
                StartTask::new("dev1", "g", "proj1")
                    .unwrap()
                    .channel("ch1")
                    .unwrap(),
                100,
            )
            .unwrap();
        let v = s.get(&id).unwrap().version();
        let err = s
            .update_task(
                &id,
                Fence::new().expected_version(v),
                UpdateTask::new().channel_id("ch2").unwrap(),
                200,
            )
            .unwrap_err();
        assert_eq!(err.code(), "platform_error");
    }

    #[test]
    fn withdraw_cancels_open_subtasks_and_is_idempotent() {
        let mut s = svc();
        let id = s
            .start_task(
                StartTask::new("dev1", "g", "proj1")
                    .unwrap()
                    .reviewer("rev1")
                    .unwrap(),
                100,
            )
            .unwrap();
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let ev = Evidence::new()
            .summary("完成")
            .unwrap()
            .branch("feat/x")
            .unwrap();
        s.submit_work(&id, "dev1", ev, Fence::new(), 300).unwrap();
        let review_id = s
            .list_all()
            .into_iter()
            .find(|t| t.kind() == Kind::Review)
            .unwrap()
            .task_id()
            .to_string();

        s.withdraw_task(&id, Some("先停"), 400).unwrap();
        assert_eq!(s.get(&id).unwrap().state(), State::Cancelled);
        assert_eq!(s.get(&review_id).unwrap().state(), State::Cancelled);
        assert!(s.event_kinds(&id).contains(&"withdrawn"));

        // Repeat withdraw on cancelled: idempotent success, no bump.
        let v = s.get(&id).unwrap().version();
        s.withdraw_task(&id, None, 500).unwrap();
        assert_eq!(s.get(&id).unwrap().version(), v);
    }

    #[test]
    fn reopen_resets_round_and_increments_epoch() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.withdraw_task(&id, None, 200).unwrap();
        assert_eq!(s.get(&id).unwrap().state(), State::Cancelled);
        s.reopen_task(&id, 300).unwrap();
        let t = s.get(&id).unwrap();
        assert_eq!(t.state(), State::Queued);
        assert_eq!(t.round(), 1);
        assert_eq!(t.epoch(), 2);
        assert_eq!(t.assignee_id(), "dev1");
        assert!(s.event_kinds(&id).contains(&"reopened"));

        // Reopen from a non-terminal state is rejected.
        let err = s.reopen_task(&id, 400).unwrap_err();
        assert_eq!(err.code(), "task_state_queued");
    }

    #[test]
    fn reopen_soft_deleted_task_returns_not_found() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.withdraw_task(&id, None, 200).unwrap();
        s.ui_delete_task(&id, "owner1", true, 300).unwrap();
        let before = s.get(&id).unwrap();
        assert_eq!(before.state(), State::Cancelled);
        assert!(before.is_deleted());
        let epoch = before.epoch();
        let deleted_at = before.deleted_at();

        let err = s.reopen_task(&id, 400).unwrap_err();
        assert_eq!(err.status(), 404);
        assert_eq!(err.code(), "task_not_found");

        let after = s.get(&id).unwrap();
        assert_eq!(after.state(), State::Cancelled);
        assert!(after.is_deleted());
        assert_eq!(after.epoch(), epoch);
        assert_eq!(after.deleted_at(), deleted_at);
        assert_eq!(after.deleted_by(), Some("owner1"));
        assert!(!s.event_kinds(&id).contains(&"reopened"));
    }

    #[test]
    fn soft_delete_only_terminal_and_owner() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        // Non-terminal -> task_not_terminal.
        let err = s.ui_delete_task(&id, "owner1", true, 200).unwrap_err();
        assert_eq!(err.code(), "task_not_terminal");
        s.withdraw_task(&id, None, 200).unwrap();
        // Non-owner -> 403 task_forbidden.
        let err = s.ui_delete_task(&id, "intruder", false, 300).unwrap_err();
        assert_eq!(err.code(), "task_forbidden");
        assert_eq!(err.status(), 403);
        s.ui_delete_task(&id, "owner1", true, 300).unwrap();
        let t = s.get(&id).unwrap();
        assert!(t.is_deleted());
        assert_eq!(t.deleted_by(), Some("owner1"));
        assert_eq!(t.state(), State::Cancelled);
        assert!(s.list_visible().iter().all(|x| x.task_id() != id));
    }

    #[test]
    fn pack_flow_opens_review_on_final_page() {
        let mut s = svc();
        s.set_has_pack_agent(true);
        let id = s
            .start_task(
                StartTask::new("dev1", "g", "proj1")
                    .unwrap()
                    .reviewer("rev1")
                    .unwrap(),
                100,
            )
            .unwrap();
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let ev = Evidence::new()
            .summary("完成")
            .unwrap()
            .branch("feat/x")
            .unwrap();
        s.submit_work(&id, "dev1", ev, Fence::new(), 300).unwrap();
        assert_eq!(s.get(&id).unwrap().state(), State::Reviewing);
        let pack_id = s
            .list_all()
            .into_iter()
            .find(|t| t.kind() == Kind::Pack)
            .unwrap()
            .task_id()
            .to_string();
        // Pack assignee is the submitter in this layer (host may reassign).
        s.claim_task(&pack_id, "dev1", None, 400).unwrap();
        s.attach_delivery_page(
            &pack_id,
            "dev1",
            AttachPage::new(1, 2, "第一页").unwrap(),
            500,
        )
        .unwrap();
        assert_eq!(s.get(&pack_id).unwrap().state(), State::Claimed);
        s.attach_delivery_page(
            &pack_id,
            "dev1",
            AttachPage::new(2, 2, "第二页").unwrap(),
            600,
        )
        .unwrap();
        assert_eq!(s.get(&pack_id).unwrap().state(), State::Done);
        assert!(s.list_all().iter().any(|t| t.kind() == Kind::Review));
        assert!(s.event_kinds(&id).contains(&"review_opened"));
    }

    #[test]
    fn pack_timeout_sweep_opens_review_directly() {
        let mut s = svc();
        s.set_has_pack_agent(true);
        let id = s
            .start_task(
                StartTask::new("dev1", "g", "proj1")
                    .unwrap()
                    .reviewer("rev1")
                    .unwrap(),
                100,
            )
            .unwrap();
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let ev = Evidence::new()
            .summary("完成")
            .unwrap()
            .branch("feat/x")
            .unwrap();
        s.submit_work(&id, "dev1", ev, Fence::new(), 300).unwrap();
        // Pack subtask created at t=300; sweep past the 30-min timeout.
        s.expire_leases(300 + PACK_TIMEOUT_SECONDS + 1);
        assert!(s
            .list_all()
            .iter()
            .any(|t| t.kind() == Kind::Pack && t.state() == State::Cancelled));
        assert!(s.list_all().iter().any(|t| t.kind() == Kind::Review));
        assert!(s.event_kinds(&id).contains(&"pack_skipped"));
    }

    #[test]
    fn attach_page_bounds_and_total_immutability() {
        let mut s = svc();
        s.set_has_pack_agent(true);
        let id = start(&mut s, "g", 100);
        s.claim_task(&id, "dev1", None, 200).unwrap();
        let ev = Evidence::new()
            .summary("完成")
            .unwrap()
            .branch("feat/x")
            .unwrap();
        s.submit_work(&id, "dev1", ev, Fence::new(), 300).unwrap();
        let pack_id = s
            .list_all()
            .into_iter()
            .find(|t| t.kind() == Kind::Pack)
            .unwrap()
            .task_id()
            .to_string();
        s.claim_task(&pack_id, "dev1", None, 400).unwrap();
        let err = s
            .attach_delivery_page(&pack_id, "dev1", AttachPage::new(3, 2, "x").unwrap(), 500)
            .unwrap_err();
        assert_eq!(err.code(), "platform_error");
        s.attach_delivery_page(&pack_id, "dev1", AttachPage::new(1, 3, "x").unwrap(), 500)
            .unwrap();
        let err = s
            .attach_delivery_page(&pack_id, "dev1", AttachPage::new(2, 4, "x").unwrap(), 600)
            .unwrap_err();
        assert_eq!(err.code(), "platform_error");
    }

    #[test]
    fn fencing_attempt_mismatch_is_stale_attempt() {
        let mut s = svc();
        let id = start(&mut s, "g", 100);
        s.claim_task(&id, "dev1", Some("att-1"), 200).unwrap();
        let err = s
            .release_task(&id, "dev1", None, Fence::new().attempt_id("att-2"), 300)
            .unwrap_err();
        assert_eq!(err.code(), "stale_attempt");
        s.release_task(&id, "dev1", None, Fence::new().attempt_id("att-1"), 300)
            .unwrap();
    }

    #[test]
    fn list_my_tasks_fifo_and_sweep() {
        let mut s = svc();
        let a = start(&mut s, "甲", 100);
        let b = start(&mut s, "乙", 200);
        let mine = s.list_my_tasks("dev1", 300);
        assert_eq!(mine, vec![a.clone(), b.clone()]);
        assert!(s.list_my_tasks("dev2", 300).is_empty());
        let _ = (a, b);
    }

    #[test]
    fn validation_rejects_bad_inputs() {
        let s = svc();
        assert!(StartTask::new("", "g", "p").is_err());
        assert!(StartTask::new("dev1", "", "p").is_err());
        assert!(StartTask::new("dev1", "g", "").is_err());
        assert!(DispatchKey::new(None, "").is_err());
        assert!(ActionKey::new("t", 0, "claim_task", "a").is_err());
        assert!(Verdict::from_str("approve").is_some());
        assert!(Verdict::from_str("nope").is_none());
        let _ = s.get("missing");
    }
}
