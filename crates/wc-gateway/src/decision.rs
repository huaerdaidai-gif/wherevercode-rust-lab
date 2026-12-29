//! 决策结果类型。

use crate::rule::RuleAction;

/// 决策结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub action: RuleAction,
    /// 命中的规则说明；无规则命中时为 None
    pub matched_rule: Option<String>,
}
