//! 规则定义：动作、来源与一条规则。

use crate::suffix::normalize_suffix;

/// 规则命中后的动作
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleAction {
    /// 直连
    Direct,
    /// 走节点
    Node,
    /// 拒绝（如广告）
    Reject,
}

/// 规则来源
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleSource {
    Builtin,
    User,
}

/// 一条规则
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// 域名后缀，如 "google.com"
    pub suffix: String,
    pub action: RuleAction,
    pub source: RuleSource,
}

impl Rule {
    pub fn new(suffix: &str, action: RuleAction, source: RuleSource) -> Self {
        Rule {
            suffix: normalize_suffix(suffix),
            action,
            source,
        }
    }
}
