//! 订阅节点选择与故障转移：类型层实现，不做真实网络 IO。
//!
//! 核心概念：
//! - [`SubNode`]：一个订阅节点（名称、延迟、可用性）
//! - [`SelectorStrategy`]：选择策略（顺序 / 最快延迟 / 轮询加权）
//! - [`SubscriptionGroup`]：节点集合 + 策略 + 故障转移
//! - [`HealthState`]：节点健康状态，用于故障转移决策

/// 一个订阅节点
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubNode {
    /// 节点名称，如 "jp-01"
    pub name: String,
    /// 最近一次探测延迟（毫秒）；None = 未探测/不可测
    pub latency_ms: Option<u32>,
}

impl SubNode {
    pub fn new(name: &str, latency_ms: Option<u32>) -> Self {
        SubNode {
            name: name.trim().to_string(),
            latency_ms,
        }
    }

    /// 节点是否可用：有名字且（未探测 或 延迟在阈值内）
    pub fn is_available(&self, max_latency_ms: u32) -> bool {
        if self.name.is_empty() {
            return false;
        }
        match self.latency_ms {
            None => true,
            Some(l) => l <= max_latency_ms,
        }
    }
}

/// 节点选择策略
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectorStrategy {
    /// 固定顺序，取第一个可用节点
    Ordered,
    /// 取延迟最低的可用节点
    LowestLatency,
    /// 轮询（在可用节点间依次轮转）
    RoundRobin,
}

/// 节点健康状态：连续失败达到阈值视为不健康，触发故障转移
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthState {
    /// 连续失败次数
    pub consecutive_failures: u32,
    /// 判定不健康的失败阈值
    pub failure_threshold: u32,
}

impl HealthState {
    pub fn new(failure_threshold: u32) -> Self {
        HealthState {
            consecutive_failures: 0,
            failure_threshold: failure_threshold.max(1),
        }
    }

    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
    }

    pub fn record_failure(&mut self) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
    }

    pub fn is_healthy(&self) -> bool {
        self.consecutive_failures < self.failure_threshold
    }
}

/// 订阅节点组：节点列表 + 选择策略 + 故障转移
#[derive(Debug)]
pub struct SubscriptionGroup {
    pub name: String,
    pub nodes: Vec<SubNode>,
    pub strategy: SelectorStrategy,
    /// 延迟阈值（毫秒），超过视为不可用
    pub max_latency_ms: u32,
    /// 各节点健康状态，按 nodes 下标对应
    health: Vec<HealthState>,
    /// RoundRobin 游标
    rr_cursor: usize,
    /// 最近一次选中的节点下标（供故障转移时跳过）
    last_selected: Option<usize>,
}

impl SubscriptionGroup {
    pub fn new(
        name: &str,
        nodes: Vec<SubNode>,
        strategy: SelectorStrategy,
        max_latency_ms: u32,
    ) -> Self {
        let n = nodes.len();
        SubscriptionGroup {
            name: name.trim().to_string(),
            nodes,
            strategy,
            max_latency_ms,
            health: vec![HealthState::new(3); n],
            rr_cursor: 0,
            last_selected: None,
        }
    }

    /// 按策略选择一个可用节点；全部不可用时返回 None
    pub fn select(&mut self) -> Option<usize> {
        let n = self.nodes.len();
        if n == 0 {
            return None;
        }
        let available: Vec<usize> = (0..n)
            .filter(|&i| {
                self.nodes[i].is_available(self.max_latency_ms)
                    && self.health.get(i).map(|h| h.is_healthy()).unwrap_or(true)
            })
            .collect();
        if available.is_empty() {
            return None;
        }
        let idx = match self.strategy {
            SelectorStrategy::Ordered => available[0],
            SelectorStrategy::LowestLatency => available
                .iter()
                .copied()
                .min_by_key(|&i| self.nodes[i].latency_ms.unwrap_or(u32::MAX))
                .unwrap(),
            SelectorStrategy::RoundRobin => {
                // 从游标开始找第一个可用位置
                let pos = available
                    .iter()
                    .position(|&i| i >= self.rr_cursor)
                    .unwrap_or(0);
                available[pos]
            }
        };
        self.rr_cursor = (idx + 1) % n;
        self.last_selected = Some(idx);
        Some(idx)
    }

    /// 故障转移：排除最近一次选中的节点，再按策略选一个。
    ///
    /// 健康熔断是硬排除：unhealthy 节点不得被自动重选，包括
    /// “只剩 last_selected 且它已 unhealthy”时也返回 None，
    /// 不做无条件回退。选择策略与 select() 一致：
    /// Ordered 取第一个，LowestLatency 取延迟最低，
    /// RoundRobin 从游标位置起轮转。
    pub fn failover(&mut self) -> Option<usize> {
        let exclude = self.last_selected;
        let n = self.nodes.len();
        let available: Vec<usize> = (0..n)
            .filter(|&i| {
                Some(i) != exclude
                    && self.nodes[i].is_available(self.max_latency_ms)
                    && self.health.get(i).map(|h| h.is_healthy()).unwrap_or(true)
            })
            .collect();
        if available.is_empty() {
            return None;
        }
        let idx = match self.strategy {
            SelectorStrategy::Ordered => available[0],
            SelectorStrategy::LowestLatency => available
                .iter()
                .copied()
                .min_by_key(|&i| self.nodes[i].latency_ms.unwrap_or(u32::MAX))
                .unwrap(),
            SelectorStrategy::RoundRobin => {
                let pos = available
                    .iter()
                    .position(|&i| i >= self.rr_cursor)
                    .unwrap_or(0);
                available[pos]
            }
        };
        self.rr_cursor = (idx + 1) % n;
        self.last_selected = Some(idx);
        Some(idx)
    }

    /// 记录某节点探测成功
    pub fn mark_success(&mut self, idx: usize) {
        if let Some(h) = self.health.get_mut(idx) {
            h.record_success();
        }
    }

    /// 记录某节点探测失败
    pub fn mark_failure(&mut self, idx: usize) {
        if let Some(h) = self.health.get_mut(idx) {
            h.record_failure();
        }
    }

    /// 追加节点（订阅刷新）
    pub fn add_node(&mut self, node: SubNode) {
        self.health.push(HealthState::new(3));
        self.nodes.push(node);
    }
}

/// 校验订阅组配置（复用 validation 的错误类型）
pub fn validate_group(group: &SubscriptionGroup) -> Result<(), crate::validation::ValidationError> {
    use crate::validation::ValidationError;
    if group.name.trim().is_empty() {
        return Err(ValidationError::EmptyGroupName);
    }
    if group.nodes.is_empty() {
        return Err(ValidationError::EmptyNodeList {
            group: group.name.clone(),
        });
    }
    if group.max_latency_ms == 0 {
        return Err(ValidationError::ZeroMaxLatency {
            group: group.name.clone(),
        });
    }
    for node in &group.nodes {
        if node.name.trim().is_empty() {
            return Err(ValidationError::EmptyNodeName {
                group: group.name.clone(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes() -> Vec<SubNode> {
        vec![
            SubNode::new("jp-01", Some(80)),
            SubNode::new("us-01", Some(150)),
            SubNode::new("sg-01", Some(50)),
        ]
    }

    #[test]
    fn ordered_selects_first_available() {
        let mut g = SubscriptionGroup::new("g", nodes(), SelectorStrategy::Ordered, 500);
        assert_eq!(g.select(), Some(0));
    }

    #[test]
    fn lowest_latency_selects_fastest() {
        let mut g = SubscriptionGroup::new("g", nodes(), SelectorStrategy::LowestLatency, 500);
        assert_eq!(g.select(), Some(2));
    }

    #[test]
    fn latency_over_threshold_unavailable() {
        let mut g = SubscriptionGroup::new("g", nodes(), SelectorStrategy::LowestLatency, 100);
        // us-01 (150) 超阈值不可用
        assert_eq!(g.select(), Some(2));
        let mut g2 = SubscriptionGroup::new(
            "g",
            vec![SubNode::new("slow", Some(999))],
            SelectorStrategy::Ordered,
            100,
        );
        assert_eq!(g2.select(), None);
    }

    #[test]
    fn unprobed_node_is_available() {
        let mut g = SubscriptionGroup::new(
            "g",
            vec![SubNode::new("unknown", None)],
            SelectorStrategy::Ordered,
            100,
        );
        assert_eq!(g.select(), Some(0));
    }

    #[test]
    fn round_robin_rotates() {
        let mut g = SubscriptionGroup::new("g", nodes(), SelectorStrategy::RoundRobin, 500);
        let a = g.select();
        let b = g.select();
        let c = g.select();
        assert_ne!(a, b);
        assert_ne!(b, c);
        assert_ne!(a, c);
    }

    #[test]
    fn failover_skips_last_selected() {
        let mut g = SubscriptionGroup::new("g", nodes(), SelectorStrategy::Ordered, 500);
        let first = g.select().unwrap();
        let next = g.failover().unwrap();
        assert_ne!(first, next);
    }

    #[test]
    fn consecutive_failures_mark_unhealthy_then_trigger_failover() {
        let mut g = SubscriptionGroup::new("g", nodes(), SelectorStrategy::Ordered, 500);
        let idx = g.select().unwrap();
        for _ in 0..3 {
            g.mark_failure(idx);
        }
        assert!(!g.health[idx].is_healthy());
        let alt = g.failover().unwrap();
        assert_ne!(idx, alt);
    }

    #[test]
    fn success_resets_health() {
        let mut g = SubscriptionGroup::new("g", nodes(), SelectorStrategy::Ordered, 500);
        let idx = g.select().unwrap();
        g.mark_failure(idx);
        g.mark_failure(idx);
        g.mark_success(idx);
        assert!(g.health[idx].is_healthy());
    }

    #[test]
    fn empty_group_select_none() {
        let mut g = SubscriptionGroup::new("g", vec![], SelectorStrategy::Ordered, 500);
        assert_eq!(g.select(), None);
    }

    #[test]
    fn add_node_extends() {
        let mut g = SubscriptionGroup::new("g", vec![], SelectorStrategy::Ordered, 500);
        g.add_node(SubNode::new("x", None));
        assert_eq!(g.select(), Some(0));
    }

    #[test]
    fn validate_group_ok_and_errors() {
        let mut g = SubscriptionGroup::new("ok", nodes(), SelectorStrategy::Ordered, 500);
        assert!(validate_group(&g).is_ok());
        g.name = "  ".to_string();
        assert!(validate_group(&g).is_err());
        g.name = "empty".to_string();
        g.nodes.clear();
        assert!(validate_group(&g).is_err());
        g.nodes.push(SubNode::new("  ", None));
        assert!(validate_group(&g).is_err());
    }

    #[test]
    fn validate_group_rejects_zero_max_latency() {
        let g = SubscriptionGroup::new("g", nodes(), SelectorStrategy::Ordered, 0);
        assert_eq!(
            validate_group(&g),
            Err(crate::validation::ValidationError::ZeroMaxLatency {
                group: "g".to_string()
            })
        );
    }

    #[test]
    fn failover_never_reselects_unhealthy() {
        // 全部节点 unhealthy：返回 None，不回退重选熔断节点
        let mut g = SubscriptionGroup::new("g", nodes(), SelectorStrategy::Ordered, 500);
        let idx = g.select().unwrap();
        for i in 0..g.nodes.len() {
            for _ in 0..3 {
                g.mark_failure(i);
            }
        }
        assert!(!g.health[idx].is_healthy());
        assert_eq!(g.failover(), None);
    }

    #[test]
    fn failover_none_when_only_last_selected_unhealthy_remains() {
        // 仅剩 last_selected（其余延迟超阈值不可用）且它已 unhealthy：
        // 旧回退分支会重选它，现必须返回 None
        let mut g = SubscriptionGroup::new(
            "g",
            vec![
                SubNode::new("only", Some(10)),
                SubNode::new("slow", Some(999)),
            ],
            SelectorStrategy::Ordered,
            100,
        );
        let idx = g.select().unwrap();
        assert_eq!(idx, 0);
        for _ in 0..3 {
            g.mark_failure(idx);
        }
        assert_eq!(g.failover(), None);
    }

    #[test]
    fn round_robin_failover_follows_cursor() {
        let mut g = SubscriptionGroup::new("g", nodes(), SelectorStrategy::RoundRobin, 500);
        assert_eq!(g.select(), Some(0));
        // 游标在 1，failover 应顺游标取 1，而不是 available[0] 之外的固定值；
        // 连续 failover 依次轮转 1 -> 2 -> 0
        assert_eq!(g.failover(), Some(1));
        assert_eq!(g.failover(), Some(2));
        assert_eq!(g.failover(), Some(0));
    }

    #[test]
    fn round_robin_failover_skips_unhealthy_from_cursor() {
        let mut g = SubscriptionGroup::new("g", nodes(), SelectorStrategy::RoundRobin, 500);
        assert_eq!(g.select(), Some(0));
        for _ in 0..3 {
            g.mark_failure(1);
        }
        // 游标指向 1，但 1 已熔断，顺游标跳到 2
        assert_eq!(g.failover(), Some(2));
    }
}
