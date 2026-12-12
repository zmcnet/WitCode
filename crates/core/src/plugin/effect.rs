//! 可回卷的 effect 作用域。
//!
//! 插件激活过程中的每一次注册（工具、UI slot、hook、事件总线订阅）都对应
//! 一个回卷动作。`EffectScope` 按注册顺序收集动作，回卷时**逆序**执行，
//! 保证依赖关系（例如订阅先于注册）被正确拆除。
//!
//! 语义：
//! - 激活成功：调用 [`EffectScope::commit`]，取消“drop 即回卷”的兜底行为，
//!   但保留回卷动作供后续卸载使用。
//! - 激活失败：作用域析构时自动回卷；也可显式调用 [`EffectScope::rollback`]。
//! - 卸载：对已 commit 的作用域调用 `rollback`，逆序执行并清空动作。
//!
//! 回卷动作只执行一次；作用域为空时回卷是安全的空操作。

/// 回卷动作：拥有其捕获状态，可在任意线程执行一次。
pub type Rollback = Box<dyn FnOnce() + Send + 'static>;

/// 一次激活/卸载周期内的 effect 集合。
#[derive(Default)]
pub struct EffectScope {
    rollbacks: Vec<Rollback>,
    committed: bool,
}

impl EffectScope {
    /// 创建空作用域。
    pub fn new() -> Self {
        Self::default()
    }

    /// 追加一个回卷动作；动作按加入顺序的逆序执行。
    pub fn add(&mut self, rollback: Rollback) {
        self.rollbacks.push(rollback);
    }

    /// 追加一个回卷闭包（[`add`](Self::add) 的便利版本）。
    pub fn add_fn<F>(&mut self, rollback: F)
    where
        F: FnOnce() + Send + 'static,
    {
        self.add(Box::new(rollback));
    }

    /// 已收集但尚未执行的回卷动作数量。
    pub fn len(&self) -> usize {
        self.rollbacks.len()
    }

    /// 是否没有待执行的回卷动作。
    pub fn is_empty(&self) -> bool {
        self.rollbacks.is_empty()
    }

    /// 是否已提交（提交后析构不再自动回卷）。
    pub fn is_committed(&self) -> bool {
        self.committed
    }

    /// 提交作用域：保留回卷动作供卸载使用，取消析构时自动回卷。
    pub fn commit(&mut self) {
        self.committed = true;
    }

    /// 逆序执行全部回卷动作并清空；可重复调用，第二次为空操作。
    pub fn rollback(&mut self) {
        while let Some(rollback) = self.rollbacks.pop() {
            rollback();
        }
    }
}

impl Drop for EffectScope {
    fn drop(&mut self) {
        if !self.committed {
            self.rollback();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use pretty_assertions::assert_eq;

    use super::*;

    type Recorded = Arc<Mutex<Vec<&'static str>>>;

    fn recorder() -> (Recorded, Recorded) {
        let log = Arc::new(Mutex::new(Vec::new()));
        (Arc::clone(&log), log)
    }

    #[test]
    fn rollback_runs_in_reverse_order() {
        let (log, expected) = recorder();
        let mut scope = EffectScope::new();
        for label in ["first", "second", "third"] {
            let log = Arc::clone(&log);
            scope.add_fn(move || log.lock().expect("lock").push(label));
        }
        assert_eq!(scope.len(), 3);

        scope.rollback();
        assert_eq!(
            expected.lock().expect("lock").clone(),
            vec!["third", "second", "first"]
        );
        assert!(scope.is_empty());
    }

    #[test]
    fn commit_disarms_drop_but_allows_explicit_unload_rollback() {
        let (log, expected) = recorder();
        {
            let mut scope = EffectScope::new();
            let log_for_effect = Arc::clone(&log);
            scope.add_fn(move || log_for_effect.lock().expect("lock").push("effect"));
            scope.commit();
            assert!(scope.is_committed());
        }
        assert!(expected.lock().expect("lock").is_empty());

        let mut scope = EffectScope::new();
        let log_for_effect = Arc::clone(&log);
        scope.add_fn(move || log_for_effect.lock().expect("lock").push("effect"));
        scope.commit();
        scope.rollback();
        assert_eq!(expected.lock().expect("lock").clone(), vec!["effect"]);
    }

    #[test]
    fn uncommitted_scope_rolls_back_on_drop() {
        let (log, expected) = recorder();
        {
            let mut scope = EffectScope::new();
            let log_for_effect = Arc::clone(&log);
            scope.add_fn(move || log_for_effect.lock().expect("lock").push("dropped"));
        }
        assert_eq!(expected.lock().expect("lock").clone(), vec!["dropped"]);
    }

    #[test]
    fn empty_rollback_is_safe_and_repeatable() {
        let mut scope = EffectScope::new();
        assert!(scope.is_empty());
        scope.rollback();
        scope.rollback();
        scope.commit();
        scope.rollback();
        assert!(scope.is_empty());
    }

    #[test]
    fn effect_runs_exactly_once() {
        let calls = Arc::new(Mutex::new(0_u32));
        let mut scope = EffectScope::new();
        let calls_for_effect = Arc::clone(&calls);
        scope.add_fn(move || *calls_for_effect.lock().expect("lock") += 1);
        scope.rollback();
        scope.rollback();
        drop(scope);
        assert_eq!(*calls.lock().expect("lock"), 1);
    }
}
