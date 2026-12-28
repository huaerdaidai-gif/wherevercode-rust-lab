# wc-channel

频道实时信令零额度语义的类型层：`MentionSignal`（Mention 信令）、
`WakeEvent`（Wake 唤醒事件）、`Presence`（在线状态）、`DedupKey`
（channel_id + message_id + seat_id 去重键）与 `DedupLedger` 幂等判定。

纯类型 + 校验：无网络 IO、无模型调用。字段私有化 + 只读访问器，
构造走校验构造函数，非法信令（空/超长/含空白 ID、无目标、重复目标、
零时间戳、唤醒与去重键席位不一致）在构造时即被拒绝。

License: Apache-2.0
