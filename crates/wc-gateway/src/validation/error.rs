//! 校验错误类型。

use std::fmt;

/// 校验错误
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ValidationError {
    /// 规则后缀为空或全空白
    EmptyRuleSuffix,
    /// 规则后缀含非法字符（允许字母、数字、点、连字符）
    InvalidRuleSuffix { suffix: String },
    /// 规则后缀过长（> 253 字符，域名上限）
    RuleSuffixTooLong { suffix: String },
    /// 订阅组名为空
    EmptyGroupName,
    /// 订阅组节点列表为空
    EmptyNodeList { group: String },
    /// 订阅组内存在空节点名
    EmptyNodeName { group: String },
    /// 节点延迟阈值配置为 0（无意义）
    ZeroMaxLatency { group: String },
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyRuleSuffix => f.write_str("empty rule suffix"),
            Self::InvalidRuleSuffix { suffix } => {
                write!(f, "invalid rule suffix: {suffix:?}")
            }
            Self::RuleSuffixTooLong { suffix } => {
                write!(f, "rule suffix too long ({} bytes, max 253)", suffix.len())
            }
            Self::EmptyGroupName => f.write_str("empty subscription group name"),
            Self::EmptyNodeList { group } => {
                write!(f, "subscription group {group:?} has no nodes")
            }
            Self::EmptyNodeName { group } => {
                write!(
                    f,
                    "subscription group {group:?} contains an empty node name"
                )
            }
            Self::ZeroMaxLatency { group } => {
                write!(f, "subscription group {group:?} has zero max latency")
            }
        }
    }
}

impl std::error::Error for ValidationError {}

#[cfg(test)]
mod tests {
    use super::ValidationError;

    #[test]
    fn validation_error_is_std_error_with_display() {
        let err: Box<dyn std::error::Error> = Box::new(ValidationError::EmptyNodeList {
            group: "g1".to_owned(),
        });
        assert_eq!(err.to_string(), "subscription group \"g1\" has no nodes");
        assert_eq!(
            ValidationError::EmptyRuleSuffix.to_string(),
            "empty rule suffix"
        );
    }
}
