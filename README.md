# WhereverCode Rust Lab

WhereverCode Rust 重构沙盒。产品仓：[wherevercode-agent](https://github.com/huaerdaidai-gif/wherevercode-agent)

总纲：能 Rust 全 Rust，壳只留系统强制层。核心/Hand/服务端五端共用（Android、iOS、macOS、Windows、Linux），界面薄壳无业务逻辑，WebSeat DOM 保持 JS。

- 阶段 1 ✅ `wc-task-core` 任务状态机，9 测试全过，PR #1 已合
- 阶段 2 ◐ 双端绑定（UniFFI）+ 异步探针
- CI：Linux/macOS/Windows 三系统

只放公开材料。契约以主仓 `contracts/task-dispatch/` 为准，哈希见 `contracts/CONTRACT_HASHES.txt`。过门才进主仓。

Apache-2.0
