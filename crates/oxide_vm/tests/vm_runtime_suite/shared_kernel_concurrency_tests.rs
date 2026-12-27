//! 共享 KernelCore 的多线程并发执行、并发编译、session 隔离与 panic 丢弃测试。
//!
//! 全部线程共用一份 minimal 配置的 KernelCore，每线程自建池大小 1 的
//! VmPool（编译服务在池构造期注入），Barrier 让各线程逐轮同时进入执行段。
//! 每线程每轮执行不同脚本并断言返回值，覆盖多轮循环借用的结果稳定性。
//! 并发编译用例走 eval 同款入口：parse 后经共享 CodeForge 的
//! `get_or_insert_with` 编译，覆盖同键预热命中、冷并发同键、异源并发、
//! 容量 1 淘汰与 PermInterner 并发 intern。lookup_id×intern 慢路径
//! 用例覆盖两路径并发不死锁且查询 id 与 intern id 一致。
//! session 隔离用例每轮两次借还：第一次写线程专属全局、原型属性与轮次
//! 标记并冻结、密封、关闭 Object.prototype 可扩展性，第二次断言归还触发的
//! selective_reset 清掉全部写入、邻线程 session 的全局互不可见。
//! panic 丢弃用例让一个线程在借出期触发 Rust panic 并由 catch_unwind 承接，
//! 断言池以新 Vm 替补、计数正确且其余线程同轮不受影响。
//! 线程 join 后先 drop 各线程的池（Vm 随池归还内核计数），再断言
//! active_vms 归零；kernel 的 Arc 最后 drop，触发其 Drop 的零存活断言。
//! 生命周期边界用例以两道 Barrier 对齐借出态 guard，安静期断言 active_vms
//! 等于各池总数之和、归还后不变、drop 池后归零并 sweep 成功；重建旋钮用例
//! 用带阈值配置的新 kernel 验证 should_rebuild_perm 触发与建议值，realm
//! 计数器随重建归零。

use std::process;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::sync::Barrier;
use std::thread;
use std::time::Duration;
use std::time::Instant;

use oxide_bytecode::module::CompiledModule;
use oxide_compiler::compiler::{compiled_module_cache_key, Compiler};
use oxide_compiler::DefaultCompilerService;
use oxide_kernel::kernel::{KernelConfig, KernelCore};
use oxide_types::value::JsValue;

/// session 隔离用例单轮断言：借出/总数/归还后空闲计数 + 写入与探针输出。
type SessionRound = (usize, usize, usize, String, String);
/// session 隔离用例单线程结果：池 + 各轮断言。
type SessionResult = (Arc<VmPool>, Vec<SessionRound>);
/// panic 丢弃用例单线程结果：池 + 首轮输出 + 借出/总数计数 + 邻线程写入。
type PanicResult = (Arc<VmPool>, String, usize, usize, Vec<String>);
use oxide_vm::vm_pool::{VmGuard, VmPool};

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

/// 并发 intern：各线程无锁并发首插同一批共享串，跨线程必须拿到同一
/// id 与哈希；线程独有串 id 互异；条目增量恰好等于唯一串数
/// （共享串 + 各线程独有串）。
#[test]
fn test_shared_kernel_concurrent_intern_same_strings() {
    let kernel = KernelCore::new(KernelConfig::minimal());
    let shared = ["intern_shared_alpha", "intern_shared_beta"];
    let before = kernel.perm_interner().entry_count();
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for idx in 0..THREADS {
        let kernel = Arc::clone(&kernel);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            let interner = kernel.perm_interner();
            let unique_id = interner.intern(&format!("intern_unique_{idx}")).0;
            let shared_ids: Vec<(u32, u64)> = shared.iter().map(|key| interner.intern(key)).collect();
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

/// 并发 session 隔离：4 线程各持池大小 1 的池共享 kernel 循环借还。
/// 每轮第一次借出写线程专属全局、原型属性与轮次标记，再对
/// Object.prototype 依次 freeze、seal、preventExtensions 各 bump 一次世代；
/// 第二次借出断言归还触发的 selective_reset 清掉全部写入，
/// 邻线程 session 写的全局互不可见，内置原型回到干净状态。
/// 工作线程只收集返回值，断言全部放在 join 之后，避免单线程失败
/// 让其余线程在 Barrier 永久等待。
#[test]
fn test_shared_kernel_concurrent_session_isolation() {
    let kernel = KernelCore::new(KernelConfig::minimal());
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for idx in 0..THREADS {
        let kernel = Arc::clone(&kernel);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let pool = VmPool::new(Arc::clone(&kernel), Arc::new(DefaultCompilerService), 1, Some(1));
            let nbr = (idx + 1) % THREADS;
            let mut rounds = Vec::with_capacity(ROUNDS);
            for round in 0..ROUNDS {
                barrier.wait();
                let g = format!("g{idx}_{round}");
                let p = format!("p{idx}_{round}");
                let write_src = format!(
                    "globalThis.{g} = {idx}; Object.prototype.{p} = {idx}; globalThis.w{idx} = {idx}; \
                     Object.freeze(Object.prototype); Object.seal(Object.prototype); Object.preventExtensions(Object.prototype); \
                     [typeof globalThis.{g}, typeof Object.prototype.{p}, typeof globalThis.w{idx}].join(',')"
                );
                let probe_src = format!(
                    "[typeof globalThis.{g}, typeof Object.prototype.{p}, typeof globalThis.w{idx}, typeof globalThis.w{nbr}, \
                     String(Object.isFrozen(Object.prototype)), String(Object.isSealed(Object.prototype)), String(Object.isExtensible(Object.prototype))].join(',')"
                );
                let module_write = compile_script(&write_src);
                let module_probe = compile_script(&probe_src);
                let mut guard = pool.spawn();
                let avail_borrowed = pool.available_count();
                let total = pool.total_count();
                let write_result = guard.vm_mut().run(&module_write).expect("写入脚本执行失败");
                let write_out = guard.vm().lookup_str(write_result).unwrap_or_default();
                drop(guard);
                let avail_idle = pool.available_count();
                let mut probe_guard = pool.spawn();
                let probe_result = probe_guard.vm_mut().run(&module_probe).expect("探测脚本执行失败");
                let probe_out = probe_guard.vm().lookup_str(probe_result).unwrap_or_default();
                drop(probe_guard);
                rounds.push((avail_borrowed, total, avail_idle, write_out, probe_out));
            }
            (pool, rounds)
        }));
    }

    let results: Vec<SessionResult> = handles.into_iter().map(|h| h.join().expect("工作线程 panic")).collect();
    for (idx, (_, rounds)) in results.iter().enumerate() {
        for (round, (avail_borrowed, total, avail_idle, write_out, probe_out)) in rounds.iter().enumerate() {
            let where_ = format!("线程 {idx} 第 {round} 轮");
            assert_eq!(*avail_borrowed, 0, "{where_}：借出后空闲应为 0");
            assert_eq!(*total, 1, "{where_}：池大小 1 总数应为 1");
            assert_eq!(*avail_idle, 1, "{where_}：归还后空闲应复原");
            assert_eq!(write_out, "number,number,number", "{where_}：本轮写入应立即可见");
            assert_eq!(
                probe_out, "undefined,undefined,undefined,undefined,false,false,true",
                "{where_}：重借应清掉全局写、原型写与轮次标记，邻线程全局互不可见，原型回到干净状态"
            );
        }
    }

    let pools: Vec<Arc<VmPool>> = results.into_iter().map(|(pool, _)| pool).collect();
    let total_sum: usize = pools.iter().map(|pool| pool.total_count()).sum();
    assert_eq!(kernel.active_vms(), total_sum, "安静态 active_vms 应等于各池总数之和");
    drop(pools);
    assert_eq!(kernel.active_vms(), 0, "drop 各池后 active_vms 应归零");
    drop(kernel);
}

/// 并发 panic 丢弃：第 0 轮线程 0 写全局与原型后触发 Rust panic，
/// catch_unwind 承接，VmGuard 在展开期走脏丢弃路径，池以新 Vm 替补；
/// 其余线程同轮正常借还。join 后断言被丢弃池 available 为 1、total 不变、
/// active_vms 等于各池总数之和，且各池重借不带被丢弃 Vm 写过的全局与原型。
#[test]
fn test_shared_kernel_concurrent_panic_discard_isolation() {
    let kernel = KernelCore::new(KernelConfig::minimal());
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for idx in 0..THREADS {
        let kernel = Arc::clone(&kernel);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let pool = VmPool::new(Arc::clone(&kernel), Arc::new(DefaultCompilerService), 1, Some(1));
            let round0 = if idx == 0 {
                let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let module =
                        compile_script("globalThis.panic_probe_0 = 0; Object.prototype.proto_probe_0 = 0; 'poisoned'");
                    let mut guard = pool.spawn();
                    guard.vm_mut().run(&module).expect("投毒脚本执行失败");
                    panic!("模拟 VM 损坏");
                }));
                format!("err={}", caught.is_err())
            } else {
                let src = format!(
                    "globalThis.panic_probe_{idx} = {idx}; Object.prototype.proto_probe_{idx} = {idx}; \
                     [typeof globalThis.panic_probe_{idx}, typeof Object.prototype.proto_probe_{idx}].join(',')"
                );
                let module = compile_script(&src);
                let mut guard = pool.spawn();
                let result = guard.vm_mut().run(&module).expect("投毒脚本执行失败");
                let out = guard.vm().lookup_str(result).unwrap_or_default();
                drop(guard);
                out
            };
            let avail = pool.available_count();
            let total = pool.total_count();
            let mut later = Vec::with_capacity(ROUNDS - 1);
            for round in 1..ROUNDS {
                barrier.wait();
                let src =
                    format!("globalThis.later_probe_{idx} = {round}; [typeof globalThis.later_probe_{idx}].join(',')");
                let module = compile_script(&src);
                let mut guard = pool.spawn();
                let result = guard.vm_mut().run(&module).expect("后续脚本执行失败");
                let out = guard.vm().lookup_str(result).unwrap_or_default();
                drop(guard);
                later.push(out);
            }
            (pool, round0, avail, total, later)
        }));
    }

    let results: Vec<PanicResult> = handles.into_iter().map(|h| h.join().expect("工作线程 panic")).collect();
    for (idx, (_, round0, avail, total, later)) in results.iter().enumerate() {
        if idx == 0 {
            assert_eq!(round0, "err=true", "线程 0 的 Rust panic 应被 catch_unwind 承接");
        } else {
            assert_eq!(round0, "number,number", "线程 {idx} 同轮写入应立即可见");
        }
        assert_eq!(*avail, 1, "线程 {idx}：panic 丢弃或干净归还后空闲应为 1（替补入空闲队列）");
        assert_eq!(*total, 1, "线程 {idx}：丢弃替补后总数应不变");
        for (round, out) in later.iter().enumerate() {
            assert_eq!(out, "number", "线程 {idx} 第 {round} 轮复用应正常");
        }
    }

    let total_sum: usize = results.iter().map(|(_, _, _, total, _)| *total).sum();
    assert_eq!(kernel.active_vms(), total_sum, "安静态 active_vms 应等于各池总数之和");
    for (idx, (pool, _, _, _, _)) in results.iter().enumerate() {
        let src = format!(
            "[typeof globalThis.panic_probe_{idx}, typeof Object.prototype.proto_probe_{idx}, typeof globalThis.later_probe_{idx}].join(',')"
        );
        let module = compile_script(&src);
        let mut guard = pool.spawn();
        let result = guard.vm_mut().run(&module).expect("回收检查脚本执行失败");
        let out = guard.vm().lookup_str(result).unwrap_or_default();
        drop(guard);
        assert_eq!(out, "undefined,undefined,undefined", "线程 {idx}：重借不应携带被丢弃 Vm 的写入");
    }

    let pools: Vec<Arc<VmPool>> = results.into_iter().map(|(pool, _, _, _, _)| pool).collect();
    drop(pools);
    assert_eq!(kernel.active_vms(), 0, "drop 各池后 active_vms 应归零");
    drop(kernel);
}

/// lookup_id×intern 慢路径并发死锁探针。两条 lookup 线程循环纯查询同一个
/// 已 intern 的键，两条 intern 线程循环首插大量唯一串（每次走慢路径：持
/// entries 写锁再取分片写锁）。lookup_id 持分片读引用等 entries 读锁，
/// intern 慢路径持 entries 写锁等同一分片写锁，形成 AB-BA 环。修复前紧
/// 循环下数秒内卡 futex；修复后 lookup_id 先拷候选 id 放分片引用再取
/// entries 读锁，两路并发不死锁。负载取检出死锁的下限：200k lookup ×
/// 2×50k intern，2×2 线程，单轮数秒。整套探针加 120 秒无进展看门狗：工作
/// 线程每轮推进共享进度计数，看门线程每 5 秒采样，连续 120 秒无进展判死锁
/// 并退出测试进程；探针正常结束即置完成标志，看门线程安静退出，不拖垮套件
/// 其余用例。join 后断言 lookup 恒返回
/// probe id，各唯一串 id 互异且与 lookup 查询一致。
#[test]
fn test_shared_kernel_concurrent_lookup_id_vs_intern_slow() {
    const PROBE_KEY: &str = "probe_lookup_key";
    const LOOKUP_ROUNDS: u64 = 200_000;
    const SLOW_ROUNDS: u64 = 50_000;
    const STALL_LIMIT: Duration = Duration::from_secs(120);
    const POLL_INTERVAL: Duration = Duration::from_secs(5);

    let progress = Arc::new(AtomicU64::new(0));
    let probe_done = Arc::new(AtomicBool::new(false));
    {
        let progress = Arc::clone(&progress);
        let probe_done = Arc::clone(&probe_done);
        thread::spawn(move || {
            let mut last_count = u64::MAX;
            let mut stalled_since = Instant::now();
            loop {
                thread::sleep(POLL_INTERVAL);
                if probe_done.load(Ordering::Relaxed) {
                    return;
                }
                let count = progress.load(Ordering::Relaxed);
                if count != last_count {
                    last_count = count;
                    stalled_since = Instant::now();
                } else if stalled_since.elapsed() >= STALL_LIMIT {
                    eprintln!("探针连续 120 秒无进展，疑似死锁，强制结束测试进程");
                    process::exit(1);
                }
            }
        });
    }
    let kernel = KernelCore::new(KernelConfig::minimal());
    let probe_id = kernel.perm_interner().intern(PROBE_KEY).0;

    let mut lookup_handles = Vec::new();
    for _ in 0..2 {
        let kernel = Arc::clone(&kernel);
        let progress = Arc::clone(&progress);
        lookup_handles.push(thread::spawn(move || {
            let interner = kernel.perm_interner();
            let mut hits = 0u64;
            for _ in 0..LOOKUP_ROUNDS {
                if interner.lookup_id(PROBE_KEY) == Some(probe_id) {
                    hits += 1;
                }
                progress.fetch_add(1, Ordering::Relaxed);
            }
            hits
        }));
    }
    let mut slow_handles = Vec::new();
    for lane in 0..2 {
        let kernel = Arc::clone(&kernel);
        let progress = Arc::clone(&progress);
        slow_handles.push(thread::spawn(move || {
            let interner = kernel.perm_interner();
            let mut ids = Vec::with_capacity(SLOW_ROUNDS as usize);
            for i in 0..SLOW_ROUNDS {
                ids.push(interner.intern(&format!("probe_slow_{lane}_{i}")).0);
                progress.fetch_add(1, Ordering::Relaxed);
            }
            ids
        }));
    }

    let lookup_hits: Vec<u64> = lookup_handles
        .into_iter()
        .map(|h| h.join().expect("lookup 线程 panic"))
        .collect();
    let slow_ids: Vec<Vec<u32>> = slow_handles.into_iter().map(|h| h.join().expect("intern 线程 panic")).collect();
    probe_done.store(true, Ordering::Relaxed);

    for hits in &lookup_hits {
        assert_eq!(*hits, LOOKUP_ROUNDS, "lookup_id 每轮都应命中预 intern 的 id");
    }
    let mut seen = std::collections::HashSet::new();
    for ids in &slow_ids {
        assert_eq!(ids.len(), SLOW_ROUNDS as usize, "每条 intern 线程应首插满额唯一串");
        for &id in ids {
            assert!(seen.insert(id), "各唯一串 id 必须互异");
        }
    }
    let interner = kernel.perm_interner();
    for (lane, ids) in slow_ids.iter().enumerate() {
        for (i, &id) in ids.iter().enumerate() {
            assert_eq!(
                interner.lookup_id(&format!("probe_slow_{lane}_{i}")),
                Some(id),
                "lookup_id 查询唯一串必须返回 intern 的 id"
            );
        }
    }
    drop(kernel);
}

/// 共享 kernel 生命周期边界：4 线程各建池大小 1 的池，借出 guard 后执行
/// 脚本，两道 Barrier 对齐（借出后一道、执行完一道），guard 与池回主线。
/// join 后安静期读借出态：active_vms 非零且等于各池总数之和，各池空闲
/// 为 0、在借数（总数减空闲）为 1、峰值为 1。逐个还 guard 后 Vm 回空闲
/// 队列，active_vms 含空闲保持不变；drop 各池后 active_vms 归零，
/// sweep_runner_forges 在 debug 构建下不 panic（其 debug_assert 要求无存活
/// Vm），最后 drop kernel Arc 由 KernelCore Drop 的零存活断言兜底。
#[test]
fn test_shared_kernel_concurrency_lifecycle_borrow_sweep_drop() {
    let kernel = KernelCore::new(KernelConfig::minimal());
    let borrow_barrier = Arc::new(Barrier::new(THREADS));
    let done_barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for idx in 0..THREADS {
        let kernel = Arc::clone(&kernel);
        let borrow_barrier = Arc::clone(&borrow_barrier);
        let done_barrier = Arc::clone(&done_barrier);
        handles.push(thread::spawn(move || {
            let pool = VmPool::new(Arc::clone(&kernel), Arc::new(DefaultCompilerService), 1, Some(1));
            let mut guard = pool.spawn();
            borrow_barrier.wait();
            let src = format!("var life_{idx} = {idx} + 1; life_{idx}");
            let module = compile_script(&src);
            let result = guard.vm_mut().run(&module).expect("借出态脚本执行失败");
            assert_eq!(result, JsValue::int(idx as i32 + 1), "借出态执行结果必须正确");
            done_barrier.wait();
            (pool, guard)
        }));
    }

    let held: Vec<(Arc<VmPool>, VmGuard)> = handles.into_iter().map(|h| h.join().expect("工作线程 panic")).collect();
    assert_eq!(held.len(), THREADS);

    // 借出态读数只在安静期做：所有线程已过两道 Barrier 并 join，计数不再变动。
    assert!(kernel.active_vms() > 0, "借出态 active_vms 必须非零");
    let total_sum: usize = held.iter().map(|(pool, _)| pool.total_count()).sum();
    assert_eq!(kernel.active_vms(), total_sum, "安静借出态 active_vms 应等于各池总数之和");
    for (idx, (pool, _)) in held.iter().enumerate() {
        assert_eq!(pool.total_count(), 1, "池 {idx}：大小 1 的池总数应为 1");
        assert_eq!(pool.available_count(), 0, "池 {idx}：借出态空闲应为 0");
        assert_eq!(pool.total_count() - pool.available_count(), 1, "池 {idx}：在借数应为 1");
        assert_eq!(pool.peak_count(), 1, "池 {idx}：借出峰值应为 1");
    }

    // 还 guard：Vm 回空闲队列，active_vms 含池内空闲，计数不变。
    let pools: Vec<Arc<VmPool>> = held
        .into_iter()
        .map(|(pool, guard)| {
            drop(guard);
            pool
        })
        .collect();
    assert_eq!(kernel.active_vms(), THREADS, "还 guard 后 active_vms 应保持不变（空闲 Vm 仍计数）");

    drop(pools);
    assert_eq!(kernel.active_vms(), 0, "drop 各池后 active_vms 应归零");
    kernel.sweep_runner_forges();
    drop(kernel);
}

/// 重建旋钮边界：旧 kernel 用阈值 4 的小配置，2 线程各建池大小 1 的池借出
/// guard 并执行脚本，Barrier 对齐后回主线。builtin 初始化已 intern 大量键，
/// 远超阈值，should_rebuild_perm 必触发且建议值为阈值取 2 的幂后加倍（4→8）。
/// 重建流程：还 guard → drop 各池 → 断言旧 kernel 无存活 Vm → drop 旧 kernel
/// Arc（KernelCore Drop 零存活兜底）→ 用建议值 8 新建 kernel。新 kernel 空
/// interner 不触发，realm 计数器归零（首个编号 0）；intern 恰满阈值不触发、
/// 超一个触发（8→16）；再建池借还一个 Vm 后 active_vms 归零，drop 收尾。
#[test]
fn test_shared_kernel_concurrency_rebuild_perm_knob() {
    const REBUILD_THREADS: usize = 2;
    let mut old_config = KernelConfig::minimal();
    old_config.perm_interner_max_entries = Some(4);
    let old_kernel = KernelCore::new(old_config);
    assert_eq!(old_kernel.should_rebuild_perm(), None, "空 interner 不得触发重建建议");

    let barrier = Arc::new(Barrier::new(REBUILD_THREADS));
    let mut handles = Vec::with_capacity(REBUILD_THREADS);
    for idx in 0..REBUILD_THREADS {
        let kernel = Arc::clone(&old_kernel);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let pool = VmPool::new(Arc::clone(&kernel), Arc::new(DefaultCompilerService), 1, Some(1));
            let mut guard = pool.spawn();
            let src = format!("var rebuild_{idx} = {idx}; rebuild_{idx}");
            let module = compile_script(&src);
            let result = guard.vm_mut().run(&module).expect("借出态脚本执行失败");
            assert_eq!(result, JsValue::int(idx as i32), "借出态执行结果必须正确");
            barrier.wait();
            (pool, guard)
        }));
    }

    let held: Vec<(Arc<VmPool>, VmGuard)> = handles.into_iter().map(|h| h.join().expect("工作线程 panic")).collect();
    assert_eq!(held.len(), REBUILD_THREADS);

    // builtin 初始化 intern 的键数必然超过阈值 4，借出态查询即触发。
    let builtin_entries = old_kernel.perm_interner().entry_count();
    assert!(builtin_entries > 4, "builtin 初始化键数应超过阈值 4，实际 {builtin_entries}");
    assert_eq!(old_kernel.should_rebuild_perm(), Some(8), "超阈值 4 的建议值应为阈值取 2 的幂后加倍");

    // 重建流程：还 guard → drop 各池 → 旧 kernel 无存活 Vm → drop 旧 Arc。
    let old_pools: Vec<Arc<VmPool>> = held
        .into_iter()
        .map(|(pool, guard)| {
            drop(guard);
            pool
        })
        .collect();
    drop(old_pools);
    assert_eq!(old_kernel.active_vms(), 0, "还 guard 并 drop 各池后旧 kernel 应无存活 Vm");
    drop(old_kernel);

    // 新 kernel 用建议值 8：空 interner 不触发，realm 计数器随重建归零。
    let mut new_config = KernelConfig::minimal();
    new_config.perm_interner_max_entries = Some(8);
    let new_kernel = KernelCore::new(new_config);
    assert_eq!(new_kernel.should_rebuild_perm(), None, "新 kernel 空 interner 不得触发");
    assert_eq!(new_kernel.alloc_realm_id(), 0, "重建后 realm 计数器应归零");
    for i in 0..8 {
        new_kernel.perm_interner().intern(&format!("rebuild_new_{i}"));
    }
    assert_eq!(new_kernel.should_rebuild_perm(), None, "键数恰满阈值不得触发");
    new_kernel.perm_interner().intern("rebuild_new_8");
    assert_eq!(new_kernel.should_rebuild_perm(), Some(16), "超阈值 8 的建议值应为 16");

    let pool = VmPool::new(Arc::clone(&new_kernel), Arc::new(DefaultCompilerService), 1, Some(1));
    let mut guard = pool.spawn();
    let module = compile_script("var rebuild_new = 1; rebuild_new");
    let result = guard.vm_mut().run(&module).expect("新 kernel 脚本执行失败");
    assert_eq!(result, JsValue::int(1), "新 kernel 脚本执行失败后的结果必须正确");
    drop(guard);
    drop(pool);
    assert_eq!(new_kernel.active_vms(), 0, "新 kernel 借还后 active_vms 应归零");
    drop(new_kernel);
}
