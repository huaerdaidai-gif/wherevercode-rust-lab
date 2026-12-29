//! 节点健康状态：连续失败熔断。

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
