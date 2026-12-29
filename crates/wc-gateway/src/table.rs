//! 用户规则表：按规范化后缀去重。

use std::collections::HashMap;

use crate::rule::Rule;
use crate::suffix::normalize_suffix;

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
    use crate::{RuleAction, RuleSource};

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
