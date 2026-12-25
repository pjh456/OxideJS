//! 共享 KernelCore 的多线程并发执行与并发编译测试。
//!
//! 全部线程共用一份 minimal 配置的 KernelCore，每线程自建池大小 1 的
//! VmPool（编译服务在池构造期注入），Barrier 让各线程逐轮同时进入执行段。
//! 每线程每轮执行不同脚本并断言返回值，覆盖多轮循环借用的结果稳定性。
//! 并发编译用例走 eval 同款入口：parse 后经共享 CodeForge 的
//! `get_or_insert_with` 编译，覆盖同键预热命中、冷并发同键、异源并发、
//! 容量 1 淘汰与 PermInterner 并发 intern。
//! 线程 join 后先 drop 各线程的池（Vm 随池归还内核计数），再断言
//! active_vms 归零；kernel 的 Arc 最后 drop，触发其 Drop 的零存活断言。

use std::sync::Arc;
use std::sync::Barrier;
use std::sync::Mutex;
use std::thread;

use oxide_bytecode::module::CompiledModule;
use oxide_compiler::compiler::{compiled_module_cache_key, Compiler};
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

/// eval 同款编译入口：先解析，再经共享 CodeForge 按源码摘要缓存编译。
fn compile_via_forge(kernel: &Arc<KernelCore>, src: &str) -> Arc<CompiledModule> {
    let hash = compiled_module_cache_key(src);
    let code_forge = Arc::clone(kernel.code_forge());
    oxide_parser::with_parse_allocator(|alloc| {
        let program = oxide_parser::parse(alloc, src).expect("测试脚本应解析通过");
        let compiler = Compiler::new();
        code_forge
            .get_or_insert_with(hash, || compiler.compile(&program))
            .expect("测试脚本应编译通过")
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
            let pool = VmPool::new(Arc::clone(&kernel), Arc::new(DefaultCompilerService), 1, Some(1));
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

/// 同键指针同一只在命中路径成立：先单线程预热缓存，再让各线程命中，
/// 各线程必须拿到与预热条目同一的模块指针，并各自执行成功。
#[test]
fn test_shared_kernel_concurrent_compile_warm_hit_ptr_eq() {
    let kernel = KernelCore::new(KernelConfig::minimal());
    let src = "var warm_shared = 21 * 2; warm_shared";
    let warm = compile_via_forge(&kernel, src);
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for _ in 0..THREADS {
        let kernel = Arc::clone(&kernel);
        let warm = Arc::clone(&warm);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let pool = VmPool::new(Arc::clone(&kernel), Arc::new(DefaultCompilerService), 1, Some(1));
            barrier.wait();
            let module = compile_via_forge(&kernel, src);
            assert!(Arc::ptr_eq(&module, &warm), "预热命中必须复用同一模块指针");
            let mut guard = pool.spawn();
            let result = guard.vm_mut().run(&module).expect("脚本执行失败");
            assert_eq!(result, JsValue::float(42.0));
            drop(guard);
            (pool, module)
        }));
    }

    let results: Vec<(Arc<VmPool>, Arc<CompiledModule>)> =
        handles.into_iter().map(|h| h.join().expect("工作线程 panic")).collect();
    for (_, module) in &results {
        assert!(Arc::ptr_eq(module, &warm), "命中路径各线程指针必须与预热条目一致");
    }
    drop(results.into_iter().map(|(pool, _)| pool).collect::<Vec<_>>());
    assert_eq!(kernel.active_vms(), 0);
    drop(kernel);
}

/// 冷并发同键：未预热时多线程同时未命中，各自编译各得独立 Arc，
/// 后写者覆盖缓存条目；不承诺指针同一，只断言模块结构逐字段相等。
#[test]
fn test_shared_kernel_concurrent_compile_cold_same_key_structural_eq() {
    let kernel = KernelCore::new(KernelConfig::minimal());
    assert!(kernel.code_forge().is_empty(), "冷并发用例必须从不带预热条目开始");
    let src = "var cold_same = 6 * 7; cold_same";
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for _ in 0..THREADS {
        let kernel = Arc::clone(&kernel);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let pool = VmPool::new(Arc::clone(&kernel), Arc::new(DefaultCompilerService), 1, Some(1));
            barrier.wait();
            let module = compile_via_forge(&kernel, src);
            let mut guard = pool.spawn();
            let result = guard.vm_mut().run(&module).expect("脚本执行失败");
            assert_eq!(result, JsValue::float(42.0));
            drop(guard);
            (pool, module)
        }));
    }

    let results: Vec<(Arc<VmPool>, Arc<CompiledModule>)> =
        handles.into_iter().map(|h| h.join().expect("工作线程 panic")).collect();
    let modules: Vec<&CompiledModule> = results.iter().map(|(_, module)| module.as_ref()).collect();
    for (i, lhs) in modules.iter().enumerate() {
        for rhs in &modules[i + 1..] {
            assert_eq!(lhs, rhs, "同键并发编译的模块必须结构相等");
        }
    }
    drop(results.into_iter().map(|(pool, _)| pool).collect::<Vec<_>>());
    assert_eq!(kernel.active_vms(), 0);
    drop(kernel);
}

/// 异源并发编译并执行：各线程脚本互异，摘要键必须互异（debug 命中重编译
/// 以结构比较查碰撞，键撞而内容不同会直接断言失败），结果各自正确。
#[test]
fn test_shared_kernel_concurrent_compile_distinct_sources() {
    let kernel = KernelCore::new(KernelConfig::minimal());
    let src_a = "var distinct_a = 6 * 7; distinct_a";
    let src_b = "var distinct_b = 8 * 9; distinct_b";
    assert_ne!(compiled_module_cache_key(src_a), compiled_module_cache_key(src_b), "异源摘要键必须不同");
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for idx in 0..THREADS {
        let kernel = Arc::clone(&kernel);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let pool = VmPool::new(Arc::clone(&kernel), Arc::new(DefaultCompilerService), 1, Some(1));
            barrier.wait();
            let factor = idx + 2;
            let src = format!("var dist_{idx} = {factor} * {factor}; dist_{idx}");
            let module = compile_via_forge(&kernel, &src);
            let mut guard = pool.spawn();
            let result = guard.vm_mut().run(&module).expect("脚本执行失败");
            assert_eq!(result, JsValue::float((factor * factor) as f64));
            drop(guard);
            pool
        }));
    }

    let pools: Vec<Arc<VmPool>> = handles.into_iter().map(|h| h.join().expect("工作线程 panic")).collect();
    drop(pools);
    assert_eq!(kernel.active_vms(), 0);
    assert_eq!(kernel.code_forge().len(), THREADS, "四个异源条目应全部留在容量内");
    drop(kernel);
}

/// 容量 1 的 kernel 上并发编译异源脚本：后写者不断逐出，缓存条目始终
/// 不超过 1，各线程执行结果不受淘汰影响。
#[test]
fn test_shared_kernel_concurrent_compile_evicts_at_capacity_one() {
    let mut config = KernelConfig::minimal();
    config.max_cached_modules = 1;
    let kernel = KernelCore::new(config);
    assert_eq!(kernel.max_cached_modules(), 1);
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for idx in 0..THREADS {
        let kernel = Arc::clone(&kernel);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let pool = VmPool::new(Arc::clone(&kernel), Arc::new(DefaultCompilerService), 1, Some(1));
            barrier.wait();
            let factor = idx + 2;
            let src = format!("var evict_{idx} = {factor} * {factor}; evict_{idx}");
            let module = compile_via_forge(&kernel, &src);
            let mut guard = pool.spawn();
            let result = guard.vm_mut().run(&module).expect("脚本执行失败");
            assert_eq!(result, JsValue::float((factor * factor) as f64));
            drop(guard);
            pool
        }));
    }

    let pools: Vec<Arc<VmPool>> = handles.into_iter().map(|h| h.join().expect("工作线程 panic")).collect();
    drop(pools);
    assert_eq!(kernel.active_vms(), 0);
    assert!(kernel.code_forge().len() <= 1, "容量 1 下缓存条目不得超过 1");
    drop(kernel);
}

/// 并发 intern：同串跨线程必须拿到同一 id 与哈希，线程独有串 id 互异，
/// 条目增量恰好等于唯一串数（共享串 + 各线程独有串）。
/// 同串首插经逐串锁串行：PermInterner 慢路径在放掉写锁后才更新哈希表，
/// 两线程并发首插同一串会各得一个 id；独有串仍全程无锁并发。
#[test]
fn test_shared_kernel_concurrent_intern_same_strings() {
    let kernel = KernelCore::new(KernelConfig::minimal());
    let shared = ["intern_shared_alpha", "intern_shared_beta"];
    let locks = Arc::new(shared.iter().map(|_| Mutex::new(())).collect::<Vec<_>>());
    let before = kernel.perm_interner().entry_count();
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for idx in 0..THREADS {
        let kernel = Arc::clone(&kernel);
        let locks = Arc::clone(&locks);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            let interner = kernel.perm_interner();
            let unique_id = interner.intern(&format!("intern_unique_{idx}")).0;
            let mut shared_ids = Vec::with_capacity(shared.len());
            for (slot, key) in locks.iter().zip(shared.iter()) {
                let _guard = slot.lock().unwrap();
                shared_ids.push(interner.intern(key));
            }
            (shared_ids, unique_id)
        }));
    }

    let results: Vec<(Vec<(u32, u64)>, u32)> = handles.into_iter().map(|h| h.join().expect("工作线程 panic")).collect();
    for (shared_ids, _) in &results[1..] {
        assert_eq!(shared_ids, &results[0].0, "同串跨线程 intern 必须返回同一 id 与哈希");
    }
    let unique_ids: Vec<u32> = results.iter().map(|(_, id)| *id).collect();
    let distinct_unique: std::collections::HashSet<u32> = unique_ids.iter().copied().collect();
    assert_eq!(distinct_unique.len(), THREADS, "各线程独有串 id 必须互异");
    let after = kernel.perm_interner().entry_count();
    assert_eq!(after - before, shared.len() as u32 + THREADS as u32, "条目增量必须等于唯一串数");
    drop(kernel);
}
