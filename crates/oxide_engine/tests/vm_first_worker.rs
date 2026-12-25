//! Vm 先行时序回归：同进程先建裸 Vm 再建 Engine，注册表由 `register_builtin_specs`
//! 构造，Worker 全局仍须绑定（spec 表在两条构造路径都追加）。本测试为独立
//! 二进制进程内首次注册，不复用其他测试的注册表。

use oxide_engine::Engine;
use oxide_kernel::kernel::KernelConfig;
use oxide_vm::vm::Vm;

#[test]
fn vm_before_engine_binds_worker() {
    let _vm = Vm::new();
    let engine = Engine::new(KernelConfig::minimal());
    let value = engine.eval("typeof Worker === \"function\" ? 1 : 0").expect("执行应成功");
    assert_eq!(value.as_int(), 1, "Vm 先行时 Worker 全局应已绑定");
}
