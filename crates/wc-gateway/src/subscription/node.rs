//! 订阅节点与选择策略。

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
