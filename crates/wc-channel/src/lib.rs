use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: u64,
    pub channel_id: String,
    pub author: String,
    pub text: String,
    pub mentions: Vec<String>,
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub id: String,
    pub members: Vec<String>,
}

impl Channel {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            members: Vec::new(),
        }
    }

    pub fn add_member(&mut self, member: impl Into<String>) {
        let m = member.into();
        if !self.members.contains(&m) {
            self.members.push(m);
        }
    }

    pub fn remove_member(&mut self, member: &str) {
        self.members.retain(|m| m != member);
    }

    pub fn is_member(&self, member: &str) -> bool {
        self.members.iter().any(|m| m == member)
    }
}

fn is_mention_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// 解析文本中的 @seat-id，去重并保持首次出现顺序。
pub fn parse_mentions(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' && (i == 0 || !chars[i-1].is_ascii_alphanumeric()) {
            let start = i + 1;
            let mut end = start;
            while end < chars.len() && is_mention_char(chars[end]) {
                end += 1;
            }
            if end > start {
                let name: String = chars[start..end].iter().collect();
                if !out.contains(&name) {
                    out.push(name);
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// 计算应被唤醒的成员：被@且是成员、排除作者；@all 唤醒除作者外的全体成员。
pub fn route(channel: &Channel, msg: &Message) -> Vec<String> {
    let mut woken: Vec<String> = Vec::new();
    if msg.mentions.iter().any(|m| m == "all") {
        for m in &channel.members {
            if m != &msg.author && !woken.contains(m) {
                woken.push(m.clone());
            }
        }
        return woken;
    }
    for m in &msg.mentions {
        if m != &msg.author && channel.is_member(m) && !woken.contains(m) {
            woken.push(m.clone());
        }
    }
    woken
}

#[derive(Debug, Default)]
pub struct MessageStore {
    messages: Vec<Message>,
    next_id: u64,
}

impl MessageStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// 追加消息，自动分配 id。
    pub fn append(&mut self, mut msg: Message) -> u64 {
        self.next_id += 1;
        msg.id = self.next_id;
        self.messages.push(msg);
        self.next_id
    }

    /// 按频道列出最近 limit 条消息（旧→新）。
    pub fn list(&self, channel_id: &str, limit: usize) -> Vec<Message> {
        let start = self.messages.len().saturating_sub(limit);
        self.messages[start..]
            .iter()
            .filter(|m| m.channel_id == channel_id)
            .cloned()
            .collect()
    }

    /// 全量按频道列出（旧→新）。
    pub fn list_all(&self, channel_id: &str) -> Vec<Message> {
        self.list(channel_id, usize::MAX)
    }
}

/// 简单频道注册表。
#[derive(Debug, Default)]
pub struct ChannelRegistry {
    channels: HashMap<String, Channel>,
}

impl ChannelRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_channel(&mut self, channel: Channel) {
        self.channels.insert(channel.id.clone(), channel);
    }

    pub fn get(&self, id: &str) -> Option<&Channel> {
        self.channels.get(id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Channel> {
        self.channels.get_mut(id)
    }

    pub fn route(&self, msg: &Message) -> Vec<String> {
        match self.channels.get(&msg.channel_id) {
            Some(ch) => route(ch, msg),
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: u64, author: &str, text: &str, mentions: Vec<String>) -> Message {
        Message {
            id,
            channel_id: "ch1".to_string(),
            author: author.to_string(),
            text: text.to_string(),
            mentions,
            at: 1_700_000_000 + id,
        }
    }

    #[test]
    fn test_parse_mentions() {
        assert_eq!(parse_mentions("hi @alice and @bob-1 @_c_d"), vec!["alice", "bob-1", "_c_d"]);
        assert_eq!(parse_mentions("@alice @bob @alice"), vec!["alice", "bob"]);
        assert_eq!(parse_mentions("email a@b.com"), Vec::<String>::new());
        assert_eq!(parse_mentions("@"), Vec::<String>::new());
        assert_eq!(parse_mentions("中文@alice"), vec!["alice"]);
    }

    #[test]
    fn test_channel_membership() {
        let mut ch = Channel::new("ch1");
        ch.add_member("alice");
        ch.add_member("bob");
        ch.add_member("alice");
        assert_eq!(ch.members, vec!["alice", "bob"]);
        assert!(ch.is_member("alice"));
        assert!(!ch.is_member("carol"));
        ch.remove_member("alice");
        assert!(!ch.is_member("alice"));
    }

    #[test]
    fn test_route_mentions() {
        let mut ch = Channel::new("ch1");
        ch.add_member("alice");
        ch.add_member("bob");
        ch.add_member("carol");
        let m = msg(1, "alice", "ping @bob", vec!["bob".into()]);
        assert_eq!(route(&ch, &m), vec!["bob"]);
        let m2 = msg(2, "bob", "@alice @dave", vec!["alice".into(), "dave".into()]);
        assert_eq!(route(&ch, &m2), vec!["alice"]);
        let m3 = msg(3, "carol", "self @carol", vec!["carol".into()]);
        assert!(route(&ch, &m3).is_empty());
    }

    #[test]
    fn test_route_all() {
        let mut ch = Channel::new("ch1");
        ch.add_member("alice");
        ch.add_member("bob");
        ch.add_member("carol");
        let m = msg(4, "bob", "@all hands", vec!["all".into()]);
        assert_eq!(route(&ch, &m), vec!["alice", "carol"]);
        let m2 = msg(5, "dave", "@all", vec!["all".into()]);
        assert_eq!(route(&ch, &m2), vec!["alice", "bob", "carol"]);
    }

    #[test]
    fn test_store_append_list() {
        let mut store = MessageStore::new();
        let id1 = store.append(msg(0, "alice", "hello", vec![]));
        let id2 = store.append(msg(0, "bob", "hi", vec![]));
        assert_ne!(id1, id2);
        let listed = store.list("ch1", 1);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].author, "bob");
        let all = store.list_all("ch1");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, id1);
        assert!(store.list("ch2", 10).is_empty());
    }
}
