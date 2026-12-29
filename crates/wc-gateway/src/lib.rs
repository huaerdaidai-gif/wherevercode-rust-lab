//! 出站网关规则引擎：纯决策逻辑，不做真实网络 IO。
//!
//! 模块划分：
//! - 根模块：规则定义、匹配优先级、决策函数
//! - [`subscription`]：订阅节点选择与故障转移
//! - [`validation`]：规则与节点配置的校验
//!
//! # 规则匹配优先级（从高到低）
//! 1. 用户规则（后缀匹配，后添加的覆盖先添加的）
//! 2. 内置广告拦截（Reject）
//! 3. 内置国外域名（Node）
//! 4. 内置国内域名（Direct）
//! 5. 兜底：直连

pub mod subscription;
pub mod validation;

use std::collections::HashMap;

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

/// 决策结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub action: RuleAction,
    /// 命中的规则说明；无规则命中时为 None
    pub matched_rule: Option<String>,
}

/// 网关配置开关
#[derive(Debug, Clone, Copy)]
pub struct GatewayConfig {
    pub cn_direct_enabled: bool,
    pub foreign_node_enabled: bool,
    pub ad_block_enabled: bool,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        GatewayConfig {
            cn_direct_enabled: true,
            foreign_node_enabled: true,
            ad_block_enabled: true,
        }
    }
}

/// 规范化规则后缀：去掉前导点并小写。
/// 校验层接受 ".google.com" 形式，故匹配、去重、展示都必须先规范化，
/// 否则带前导点的后缀永远匹配不上 host。
pub(crate) fn normalize_suffix(suffix: &str) -> String {
    suffix.trim().trim_start_matches('.').to_lowercase()
}

/// 按后缀边界匹配域名：host == suffix 或 host 以 "." + suffix 结尾
pub(crate) fn suffix_matches(host: &str, suffix: &str) -> bool {
    let host = host.to_lowercase();
    let suffix = normalize_suffix(suffix);
    if suffix.is_empty() {
        return false;
    }
    if host == suffix {
        return true;
    }
    host.ends_with(&format!(".{}", suffix))
}

/// 决策函数：按模块文档所述优先级返回决策。
pub fn decide(host: &str, config: &GatewayConfig, user_rules: &[Rule]) -> Decision {
    let host_l = host.to_lowercase();

    // 1. 用户规则优先（后写覆盖先写）
    for rule in user_rules.iter().rev() {
        if suffix_matches(&host_l, &rule.suffix) {
            return Decision {
                action: rule.action.clone(),
                matched_rule: Some(format!("user rule: {}", normalize_suffix(&rule.suffix))),
            };
        }
    }

    // 2. 内置广告拦截
    if config.ad_block_enabled && BUILTIN_AD.iter().any(|s| suffix_matches(&host_l, s)) {
        return Decision {
            action: RuleAction::Reject,
            matched_rule: Some("builtin ad-block".to_string()),
        };
    }

    // 3. 国外节点
    if config.foreign_node_enabled && BUILTIN_FOREIGN.iter().any(|s| suffix_matches(&host_l, s)) {
        return Decision {
            action: RuleAction::Node,
            matched_rule: Some("builtin foreign -> node".to_string()),
        };
    }

    // 4. 国内直连
    if config.cn_direct_enabled && BUILTIN_CN.iter().any(|s| suffix_matches(&host_l, s)) {
        return Decision {
            action: RuleAction::Direct,
            matched_rule: Some("builtin cn -> direct".to_string()),
        };
    }

    // 5. 兜底直连
    Decision {
        action: RuleAction::Direct,
        matched_rule: None,
    }
}

static BUILTIN_AD: &[&str] = &["doubleclick.net", "ad.google.com", "baidu.hm", "cnzz.com"];
static BUILTIN_FOREIGN: &[&str] = &["google.com", "youtube.com", "github.com", "facebook.com"];
static BUILTIN_CN: &[&str] = &["baidu.com", "cn", "taobao.com", "qq.com"];

/// 用户规则表辅助类型：按 suffix 去重
pub struct UserRuleTable {
    map: HashMap<String, Rule>,
}

impl UserRuleTable {
    pub fn new() -> Self {
        UserRuleTable {
            map: HashMap::new(),
        }
    }

    pub fn add(&mut self, mut rule: Rule) {
        // 结构体字面量构造的规则可能带前导点/大写，入表前统一规范化，
        // 使 ".a.com" 与 "a.com" 视为同一后缀去重。
        rule.suffix = normalize_suffix(&rule.suffix);
        self.map.insert(rule.suffix.clone(), rule);
    }

    pub fn rules(&self) -> Vec<Rule> {
        let mut v: Vec<Rule> = self.map.values().cloned().collect();
        v.sort_by(|a, b| a.suffix.cmp(&b.suffix));
        v
    }
}

impl Default for UserRuleTable {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> GatewayConfig {
        GatewayConfig::default()
    }

    #[test]
    fn user_rule_overrides_builtin() {
        let users = vec![Rule::new(
            "google.com",
            RuleAction::Direct,
            RuleSource::User,
        )];
        let d = decide("mail.google.com", &cfg(), &users);
        assert_eq!(d.action, RuleAction::Direct);
        assert_eq!(d.matched_rule.as_deref(), Some("user rule: google.com"));
    }

    #[test]
    fn user_reject_beats_builtin_foreign() {
        let users = vec![Rule::new(
            "github.com",
            RuleAction::Reject,
            RuleSource::User,
        )];
        let d = decide("gist.github.com", &cfg(), &users);
        assert_eq!(d.action, RuleAction::Reject);
    }

    #[test]
    fn ad_reject_beats_builtin_foreign() {
        // ad.google.com 在广告表，也在 google.com 的国外表内
        let d = decide("ad.google.com", &cfg(), &[]);
        assert_eq!(d.action, RuleAction::Reject);
    }

    #[test]
    fn suffix_boundary_no_false_match() {
        let users = vec![Rule::new(
            "example.com",
            RuleAction::Reject,
            RuleSource::User,
        )];
        let d = decide("badexample.com", &cfg(), &users);
        assert_eq!(d.matched_rule, None);
        assert_eq!(d.action, RuleAction::Direct);
    }

    #[test]
    fn suffix_boundary_positive_match() {
        let users = vec![Rule::new(
            "example.com",
            RuleAction::Reject,
            RuleSource::User,
        )];
        assert_eq!(
            decide("www.example.com", &cfg(), &users).action,
            RuleAction::Reject
        );
        assert_eq!(
            decide("example.com", &cfg(), &users).action,
            RuleAction::Reject
        );
    }

    #[test]
    fn reject_builtin_ad_hit() {
        let d = decide("ads.doubleclick.net", &cfg(), &[]);
        assert_eq!(d.action, RuleAction::Reject);
        assert_eq!(d.matched_rule.as_deref(), Some("builtin ad-block"));
    }

    #[test]
    fn builtin_foreign_goes_node() {
        let d = decide("docs.google.com", &cfg(), &[]);
        assert_eq!(d.action, RuleAction::Node);
        assert_eq!(d.matched_rule.as_deref(), Some("builtin foreign -> node"));
    }

    #[test]
    fn builtin_cn_goes_direct() {
        let d = decide("www.baidu.com", &cfg(), &[]);
        assert_eq!(d.action, RuleAction::Direct);
        assert_eq!(d.matched_rule.as_deref(), Some("builtin cn -> direct"));
    }

    #[test]
    fn foreign_node_disabled_falls_back() {
        let c = GatewayConfig {
            foreign_node_enabled: false,
            ..GatewayConfig::default()
        };
        let d = decide("docs.google.com", &c, &[]);
        assert_eq!(d.action, RuleAction::Direct);
        assert_eq!(d.matched_rule, None);
    }

    #[test]
    fn ad_block_disabled_skips_reject() {
        // 新预期：ad_block_disabled 时 ad.google.com 不再 Reject，
        // 落到下一优先级——内置国外域名 google.com，走 Node。
        let c = GatewayConfig {
            ad_block_enabled: false,
            ..GatewayConfig::default()
        };
        let d = decide("ad.google.com", &c, &[]);
        assert_eq!(d.action, RuleAction::Node);
        assert_eq!(d.matched_rule.as_deref(), Some("builtin foreign -> node"));
    }

    #[test]
    fn reject_action_works_for_user_rule() {
        let users = vec![Rule::new(
            "example.com",
            RuleAction::Reject,
            RuleSource::User,
        )];
        let d = decide("www.example.com", &cfg(), &users);
        assert_eq!(d.action, RuleAction::Reject);
        assert_eq!(d.matched_rule.as_deref(), Some("user rule: example.com"));
    }

    #[test]
    fn cn_suffix_direct() {
        let d = decide("www.example.cn", &cfg(), &[]);
        assert_eq!(d.action, RuleAction::Direct);
        assert_eq!(d.matched_rule.as_deref(), Some("builtin cn -> direct"));
        let d = decide("example.cn", &cfg(), &[]);
        assert_eq!(d.action, RuleAction::Direct);
        assert_eq!(d.matched_rule.as_deref(), Some("builtin cn -> direct"));
    }

    #[test]
    fn cn_direct_disabled_falls_back() {
        let c = GatewayConfig {
            cn_direct_enabled: false,
            ..GatewayConfig::default()
        };
        let d = decide("www.baidu.com", &c, &[]);
        assert_eq!(d.action, RuleAction::Direct);
        assert_eq!(d.matched_rule, None);
        let d = decide("www.example.cn", &c, &[]);
        assert_eq!(d.action, RuleAction::Direct);
        assert_eq!(d.matched_rule, None);
    }

    #[test]
    fn leading_dot_suffix_matches() {
        // 校验层接受 ".google.com"，匹配层必须同样规范化后命中。
        assert!(suffix_matches("google.com", ".google.com"));
        assert!(suffix_matches("mail.google.com", ".google.com"));
        assert!(suffix_matches("mail.google.com", "google.com"));
        assert!(!suffix_matches("badgoogle.com", ".google.com"));
        // 结构体字面量绕过 Rule::new 时同样成立
        let users = vec![Rule {
            suffix: ".google.com".to_string(),
            action: RuleAction::Reject,
            source: RuleSource::User,
        }];
        assert_eq!(
            decide("mail.google.com", &cfg(), &users).action,
            RuleAction::Reject
        );
        assert_eq!(
            decide("google.com", &cfg(), &users).action,
            RuleAction::Reject
        );
    }

    #[test]
    fn unknown_host_defaults_direct() {
        let d = decide("some-unknown-host.example.org", &cfg(), &[]);
        assert_eq!(d.action, RuleAction::Direct);
        assert_eq!(d.matched_rule, None);
    }

    #[test]
    fn user_rule_table_dedups() {
        let mut t = UserRuleTable::new();
        t.add(Rule::new("a.com", RuleAction::Direct, RuleSource::User));
        t.add(Rule::new("a.com", RuleAction::Reject, RuleSource::User));
        assert_eq!(t.rules().len(), 1);
        assert_eq!(t.rules()[0].action, RuleAction::Reject);
    }

    #[test]
    fn user_rule_table_dedups_leading_dot() {
        let mut t = UserRuleTable::new();
        t.add(Rule {
            suffix: ".a.com".to_string(),
            action: RuleAction::Direct,
            source: RuleSource::User,
        });
        t.add(Rule::new("a.com", RuleAction::Reject, RuleSource::User));
        assert_eq!(t.rules().len(), 1);
        assert_eq!(t.rules()[0].suffix, "a.com");
        assert_eq!(t.rules()[0].action, RuleAction::Reject);
    }
}
