//! 共享 KernelCore 的多线程并发执行测试。
//!
//! 全部线程共用一份 minimal 配置的 KernelCore，每线程自建池大小 1 的
//! VmPool（编译服务在池构造期注入），Barrier 让各线程逐轮同时进入执行段。
//! 每线程每轮执行不同脚本并断言返回值，覆盖多轮循环借用的结果稳定性。
//! 线程 join 后先 drop 各线程的池（Vm 随池归还内核计数），再断言
//! active_vms 归零；kernel 的 Arc 最后 drop，触发其 Drop 的零存活断言。

use std::sync::Arc;
use std::sync::Barrier;
use std::thread;

use oxide_bytecode::module::CompiledModule;
use oxide_compiler::compiler::Compiler;
use oxide_compiler::DefaultCompilerService;
use oxide_kernel::kernel::{KernelConfig, KernelCore};
use oxide_types::value::JsValue;
use oxide_vm::vm_pool::VmPool;

const THREADS: usize = 4;
const ROUNDS: usize = 8;

/// 把 JS 脚本编译成可执行的模块：解析与编译在同一解析上下文内完成。
fn compile_script(src: &str) -> Arc<CompiledModule> {
    oxide_parser::with_parse_allocator(|alloc| {
        let program = oxide_parser::parse(alloc, src).expect("测试脚本应解析通过");
        Arc::new(Compiler::new().compile(&program).expect("测试脚本应编译通过"))
    })
}

#[test]
fn test_shared_kernel_multithread_concurrent_runs() {
    let kernel = KernelCore::new(KernelConfig::minimal());
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for idx in 0..THREADS {
        let kernel = Arc::clone(&kernel);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let pool = VmPool::new(kernel, Arc::new(DefaultCompilerService), 1, Some(1));
            for round in 0..ROUNDS {
                barrier.wait();
                let lhs = idx + 1;
                let rhs = round + 1;
                let expected = lhs * rhs;
                // 各线程各轮脚本互不相同，避开 CodeForge 同键并发争用。
                let src = format!("var acc_{idx}_{round} = {lhs} * {rhs}; acc_{idx}_{round}");
                let module = compile_script(&src);
                let mut guard = pool.spawn();
                let result = guard.vm_mut().run(&module).expect("脚本执行失败");
                assert_eq!(result, JsValue::float(expected as f64));
                drop(guard);
            }
            pool
        }));
    }

    let pools: Vec<Arc<VmPool>> = handles.into_iter().map(|h| h.join().expect("工作线程 panic")).collect();
    drop(pools);
    assert_eq!(kernel.active_vms(), 0);
    drop(kernel);
}
