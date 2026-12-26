//! UniFFI 双端绑定门面骨架（零依赖，仅 std）。

/// TaskState：未来通过 UniFFI `enum TaskState` 导出（自动映射为各端枚举）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Pending = 0,
    Running = 1,
    Succeeded = 2,
    Failed = 3,
    Cancelled = 4,
}

impl TaskState {
    /// to_i32：UniFFI 中可作为普通方法导出（method on TaskState）。
    pub fn to_i32(self) -> i32 {
        self as i32
    }

    /// from_i32：UniFFI 中导出为返回 Result<Self, String> 的关联函数；
    /// 非法判别值将返回 Err。
    pub fn from_i32(v: i32) -> Result<Self, String> {
        match v {
            0 => Ok(TaskState::Pending),
            1 => Ok(TaskState::Running),
            2 => Ok(TaskState::Succeeded),
            3 => Ok(TaskState::Failed),
            4 => Ok(TaskState::Cancelled),
            other => Err(format!("invalid TaskState discriminant: {other}")),
        }
    }
}

/// CoreHandle：未来通过 UniFFI `object CoreHandle` 导出为引用计数对象。
#[derive(Debug, Default)]
pub struct CoreHandle;

impl CoreHandle {
    /// new：UniFFI 导出为构造函数（constructor）。
    pub fn new() -> Self {
        Self
    }

    /// health_check：UniFFI 导出为普通方法，返回 String。
    pub fn health_check(&self) -> String {
        format!("wc-bindings v{}", env!("CARGO_PKG_VERSION"))
    }

    /// echo_task_state：UniFFI 导出为返回 Result<i32, String> 的方法；
    /// 内部做 TaskState 合法性校验后原样回显。
    pub fn echo_task_state(&self, state: i32) -> Result<i32, String> {
        TaskState::from_i32(state).map(|s| s.to_i32())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_check_contains_name_and_version() {
        let handle = CoreHandle::new();
        let msg = handle.health_check();
        assert!(msg.contains("wc-bindings"));
        assert!(msg.contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn roundtrip_valid_discriminants() {
        for v in 0..=4 {
            let state = TaskState::from_i32(v).expect("valid discriminant");
            assert_eq!(state.to_i32(), v);
            assert_eq!(handle_echo(v), Ok(v));
        }
    }

    #[test]
    fn invalid_discriminant_is_error() {
        assert!(TaskState::from_i32(-1).is_err());
        assert!(TaskState::from_i32(5).is_err());
        assert!(TaskState::from_i32(999).is_err());
        assert!(CoreHandle::new().echo_task_state(42).is_err());
    }

    fn handle_echo(v: i32) -> Result<i32, String> {
        CoreHandle::new().echo_task_state(v)
    }
}
