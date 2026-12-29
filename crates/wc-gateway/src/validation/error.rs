//! 校验错误类型。

/// 校验错误
#[derive(Debug, Clone, PartialEq, Eq)]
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
