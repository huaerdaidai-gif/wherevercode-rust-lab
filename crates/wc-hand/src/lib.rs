// crates/wc-hand/src/lib.rs
//! wc-hand: Hand/ACP 客户端骨架类型层（不做真实 IO）。

use std::collections::HashMap;

/// Agent 基本信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentInfo {
    pub id: String,
    pub name: String,
    pub command: String,
}

impl AgentInfo {
    pub fn new(id: impl Into<String>, name: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            command: command.into(),
        }
    }
}

/// Agent 发现与注册表。
#[derive(Debug, Default, Clone)]
pub struct Discovery {
    agents: Vec<AgentInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryError {
    DuplicateId(String),
    NotFound(String),
}

impl std::fmt::Display for DiscoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiscoveryError::DuplicateId(id) => write!(f, "duplicate agent id: {id}"),
            DiscoveryError::NotFound(id) => write!(f, "agent not found: {id}"),
        }
    }
}

impl std::error::Error for DiscoveryError {}

impl Discovery {
    pub fn new() -> Self {
        Self::default()
    }

    /// 从一组 AgentInfo 构建，按 id 去重（保留首个）。
    pub fn from_list(infos: Vec<AgentInfo>) -> Self {
        let mut seen = std::collections::HashSet::new();
        let agents = infos
            .into_iter()
            .filter(|a| seen.insert(a.id.clone()))
            .collect();
        Self { agents }
    }

    /// 按 id 查找。
    pub fn find(&self, id: &str) -> Result<&AgentInfo, DiscoveryError> {
        self.agents
            .iter()
            .find(|a| a.id == id)
            .ok_or_else(|| DiscoveryError::NotFound(id.to_string()))
    }

    /// 注册新 agent，重复 id 返回错误。
    pub fn register(&mut self, info: AgentInfo) -> Result<(), DiscoveryError> {
        if self.agents.iter().any(|a| a.id == info.id) {
            return Err(DiscoveryError::DuplicateId(info.id));
        }
        self.agents.push(info);
        Ok(())
    }

    pub fn agents(&self) -> &[AgentInfo] {
        &self.agents
    }
}

/// 调用请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallRequest {
    pub agent_id: String,
    pub prompt: String,
    pub timeout_ms: u64,
}

impl CallRequest {
    pub fn new(agent_id: impl Into<String>, prompt: impl Into<String>, timeout_ms: u64) -> Self {
        Self {
            agent_id: agent_id.into(),
            prompt: prompt.into(),
            timeout_ms,
        }
    }
}

/// 调用状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallState {
    Pending,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl CallState {
    /// 是否为终态。
    pub fn is_terminal(self) -> bool {
        matches!(self, CallState::Done | CallState::Failed | CallState::Cancelled)
    }
}

/// 单条调用追踪记录。
#[derive(Debug, Clone)]
struct CallRecord {
    state: CallState,
    started_at_ms: Option<u64>,
    timeout_ms: u64,
}

/// 调用追踪器。
#[derive(Debug, Default)]
pub struct CallTracker {
    calls: HashMap<String, CallRecord>,
}

impl CallTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 开始一次调用：状态置 Running，记录开始时间。
    pub fn start(&mut self, req: &CallRequest, now_ms: u64) -> CallState {
        let record = CallRecord {
            state: CallState::Running,
            started_at_ms: Some(now_ms),
            timeout_ms: req.timeout_ms,
        };
        self.calls.insert(req.agent_id.clone(), record);
        CallState::Running
    }

    /// 完成一次调用。
    pub fn finish(&mut self, agent_id: &str, ok: bool) -> Result<CallState, DiscoveryError> {
        let record = self
            .calls
            .get_mut(agent_id)
            .ok_or_else(|| DiscoveryError::NotFound(agent_id.to_string()))?;
        record.state = if ok { CallState::Done } else { CallState::Failed };
        Ok(record.state)
    }

    /// 取消一次调用（仅非终态可取消）。
    pub fn cancel(&mut self, agent_id: &str) -> Result<CallState, DiscoveryError> {
        let record = self
            .calls
            .get_mut(agent_id)
            .ok_or_else(|| DiscoveryError::NotFound(agent_id.to_string()))?;
        if !record.state.is_terminal() {
            record.state = CallState::Cancelled;
        }
        Ok(record.state)
    }

    /// 超时清扫：把超过 timeout 的 Running 标为 Failed，返回受影响数量。
    pub fn timeout_sweep(&mut self, now_ms: u64) -> usize {
        let mut n = 0;
        for record in self.calls.values_mut() {
            if record.state == CallState::Running {
                if let Some(started) = record.started_at_ms {
                    if now_ms.saturating_sub(started) >= record.timeout_ms {
                        record.state = CallState::Failed;
                        n += 1;
                    }
                }
            }
        }
        n
    }

    /// 查询调用状态。
    pub fn get(&self, agent_id: &str) -> Option<CallState> {
        self.calls.get(agent_id).map(|r| r.state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_register_and_find() {
        let mut d = Discovery::new();
        d.register(AgentInfo::new("a1", "Alpha", "alpha-bin")).unwrap();
        d.register(AgentInfo::new("a2", "Beta", "beta-bin")).unwrap();
        assert_eq!(d.find("a1").unwrap().name, "Alpha");
        assert!(matches!(d.find("zz"), Err(DiscoveryError::NotFound(_))));
    }

    #[test]
    fn discovery_duplicate_and_dedup() {
        let mut d = Discovery::new();
        d.register(AgentInfo::new("a1", "Alpha", "x")).unwrap();
        assert!(matches!(
            d.register(AgentInfo::new("a1", "Again", "y")),
            Err(DiscoveryError::DuplicateId(_))
        ));
        let d2 = Discovery::from_list(vec![
            AgentInfo::new("k", "First", "x"),
            AgentInfo::new("k", "Second", "y"),
        ]);
        assert_eq!(d2.agents().len(), 1);
        assert_eq!(d2.find("k").unwrap().name, "First");
    }

    #[test]
    fn call_state_terminal() {
        assert!(!CallState::Pending.is_terminal());
        assert!(!CallState::Running.is_terminal());
        assert!(CallState::Done.is_terminal());
        assert!(CallState::Failed.is_terminal());
        assert!(CallState::Cancelled.is_terminal());
    }

    #[test]
    fn tracker_start_finish_and_get() {
        let mut t = CallTracker::new();
        let req = CallRequest::new("a1", "hello", 1000);
        assert_eq!(t.start(&req, 0), CallState::Running);
        assert_eq!(t.get("a1"), Some(CallState::Running));
        assert_eq!(t.finish("a1", true).unwrap(), CallState::Done);
        assert_eq!(t.get("a1"), Some(CallState::Done));
        assert!(matches!(t.finish("zz", true), Err(DiscoveryError::NotFound(_))));
    }

    #[test]
    fn tracker_timeout_sweep_marks_failed() {
        let mut t = CallTracker::new();
        let req = CallRequest::new("a1", "p", 500);
        t.start(&req, 1000);
        // 未超时
        assert_eq!(t.timeout_sweep(1400), 0);
        assert_eq!(t.get("a1"), Some(CallState::Running));
        // 超时
        assert_eq!(t.timeout_sweep(1501), 1);
        assert_eq!(t.get("a1"), Some(CallState::Failed));
        // 终态不再变
        assert_eq!(t.timeout_sweep(9999), 0);
    }
}
