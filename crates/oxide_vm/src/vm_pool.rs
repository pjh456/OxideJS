use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::vm::Vm;
use crate::{vm_debug, vm_trace, vm_warn};
use oxide_kernel::kernel::KernelCore;
use oxide_runtime_api::CompilerService;

struct VmPoolInner {
    available: Vec<Vm>,
    total_count: usize,
}

/// 池状态计数器：空闲数、在借数、峰值借出数与已创建总数的跨线程可读快照。
///
/// 池本体是 Send/Sync（Vm 经 unsafe impl Send 跨线程移动，VmGuard 独占借出
/// 不共享 &Vm），状态接口经独立原子暴露，与队列变更同步更新；
/// 空闲数恒不大于总数（总数只增不减）。
/// 安静态（无并发借出归还）下在借数恒等于总数减空闲数；峰值是每次
/// 借出后精确在借数的最大值，单调不降。
pub struct PoolCounters {
    available: AtomicUsize,
    total: AtomicUsize,
    in_use: AtomicUsize,
    peak: AtomicUsize,
}

impl PoolCounters {
    /// 创建新的聚合计数器（零初始化），供多个池共享。
    ///
    /// 共享后各池的原子增减自然累加到同一聚合，读取方拿到的是全体池的合计。
    pub fn shared() -> Arc<Self> {
        Arc::new(PoolCounters {
            available: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
            in_use: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        })
    }

    /// 读取空闲队列长度。
    pub fn available(&self) -> usize {
        self.available.load(Ordering::Relaxed)
    }

    /// 读取已创建 VM 总数（含借出中的）。
    pub fn total(&self) -> usize {
        self.total.load(Ordering::Relaxed)
    }

    /// 读取历史峰值借出数（高水位，单调不降）。
    pub fn peak(&self) -> usize {
        self.peak.load(Ordering::Relaxed)
    }

    /// 记录一次借出：在借数加一，并抬高历史峰值。
    ///
    /// 峰值取借出后精确在借数的最大值，单调不降；归还路径不触碰峰值。
    /// 诊断计数器，`Relaxed` 序，不参与同步语义。
    fn record_borrow(&self) {
        let in_use = self.in_use.fetch_add(1, Ordering::Relaxed) + 1;
        self.peak.fetch_max(in_use, Ordering::Relaxed);
    }

    /// 记录一次归还：在借数减一。
    fn record_return(&self) {
        self.in_use.fetch_sub(1, Ordering::Relaxed);
    }
}

/// 共享 `Vm` 实例池：按需创建并复用 VM，避免每次执行重建 kernel 共享状态。
///
/// 空闲 VM 存放在 `available` 队列；达到 `max_size` 上限时 `spawn` 会阻塞等待
/// 归还（带 5 秒超时强制扩容兜底）。线程安全，可供多线程并发领取。
pub struct VmPool {
    kernel_core: Arc<KernelCore>,
    /// 动态编译服务句柄：构造期定、此后不可变，`new_vm` 逐个注入每个 Vm
    /// （预热与增长路径同口径，无「预热后补注入」时序问题）。
    compiler: Arc<dyn CompilerService>,
    inner: Mutex<VmPoolInner>,
    condvar: Condvar,
    max_size: Option<usize>,
    counters: Arc<PoolCounters>,
}

/// 从池中借出的 VM 独占句柄（RAII）。
///
/// 持有期间独占访问 [`VmGuard::vm`] / [`VmGuard::vm_mut`]；`Drop` 时归还池：
/// 干净 VM 执行 `full_reset` 后复用，被标记 dirty 的 VM 直接丢弃并新建替补。
pub struct VmGuard {
    vm: Option<Vm>,
    pool: Arc<VmPool>,
    dirty: bool,
}

impl VmPool {
    /// 创建 VM 池并同步预热 `min_size` 个 Vm（数量受 `max_size` 钳制），
    /// 首次 `spawn` 直接命中池。`max_size` 为池上限，`None` 表示不限。
    ///
    /// `compiler` 为池内全部 Vm 的动态编译服务（构造期定、此后不可变）。
    /// 计数器为本池私有（不与其他池共享）。
    pub fn new(
        kernel_core: Arc<KernelCore>, compiler: Arc<dyn CompilerService>, min_size: usize, max_size: Option<usize>,
    ) -> Arc<Self> {
        Self::with_counters(kernel_core, compiler, min_size, max_size, PoolCounters::shared())
    }

    /// 创建共享外部聚合计数器的 VM 池：多个池的原子增减累加到同一聚合，
    /// 读取方（如 server 的状态响应）拿到的是全体池的合计。
    ///
    /// # 步骤
    /// 1. 以给定计数器建池结构。
    /// 2. 同步预热 `min_size` 个 Vm（受 `max_size` 钳制），计数器以累加方式同步
    ///    （共享聚合上不得覆盖写，各池各自累加）。
    ///
    /// # 边界与前提
    /// - 计数器通常经 `PoolCounters::shared` 跨线程共享；池本体可跨线程移动
    ///   （Send/Sync），worker 经 spawn 独占借出 Vm。
    /// - `compiler` 在构造期固化：预热与增长路径经 `new_vm` 逐个注入同一服务。
    ///
    /// # 副作用
    /// - 同步创建 `min_size` 个 Vm。
    pub fn with_counters(
        kernel_core: Arc<KernelCore>, compiler: Arc<dyn CompilerService>, min_size: usize, max_size: Option<usize>,
        counters: Arc<PoolCounters>,
    ) -> Arc<Self> {
        let warm = min_size.min(max_size.unwrap_or(min_size));
        let pool = Arc::new(Self {
            kernel_core: Arc::clone(&kernel_core),
            compiler: Arc::clone(&compiler),
            inner: Mutex::new(VmPoolInner {
                available: Vec::new(),
                total_count: 0,
            }),
            condvar: Condvar::new(),
            max_size,
            counters: Arc::clone(&counters),
        });
        let mut inner = pool.inner.lock().unwrap();
        for _ in 0..warm {
            inner.available.push(pool.new_vm());
            inner.total_count += 1;
        }
        drop(inner);
        counters.available.fetch_add(warm, Ordering::Relaxed);
        counters.total.fetch_add(warm, Ordering::Relaxed);
        pool
    }

    /// 新建一个 Vm 并注入本池的动态编译服务（预热与增长路径共用）。
    fn new_vm(&self) -> Vm {
        let mut vm = Vm::with_kernel_core(Arc::clone(&self.kernel_core));
        vm.set_compiler_service(Arc::clone(&self.compiler));
        vm
    }

    fn replace_vm(&self) -> Vm {
        self.new_vm()
    }

    /// 从池中借出一个 VM：优先复用空闲实例，否则在池未满时新建，池满则阻塞等待归还。
    pub fn spawn(self: &Arc<Self>) -> VmGuard {
        loop {
            let mut inner = self.inner.lock().unwrap();

            if let Some(vm) = inner.available.pop() {
                vm_trace!("pool: reused vm, {} available", inner.available.len());
                self.counters.available.fetch_sub(1, Ordering::Relaxed);
                self.counters.record_borrow();
                return VmGuard {
                    vm: Some(vm),
                    pool: Arc::clone(self),
                    dirty: false,
                };
            }

            let can_grow = match self.max_size {
                Some(max) => inner.total_count < max,
                None => true,
            };

            if can_grow {
                inner.total_count += 1;
                vm_debug!("pool: growing to {} vms", inner.total_count);
                drop(inner);
                self.counters.total.fetch_add(1, Ordering::Relaxed);
                self.counters.record_borrow();
                let vm = self.new_vm();
                return VmGuard {
                    vm: Some(vm),
                    pool: Arc::clone(self),
                    dirty: false,
                };
            }

            let (guard, wait) = self.condvar.wait_timeout(inner, Duration::from_secs(5)).unwrap();
            inner = guard;
            if wait.timed_out() {
                vm_warn!("pool: wait timeout, force-growing to {} vms", inner.total_count + 1);
                inner.total_count += 1;
                drop(inner);
                self.counters.total.fetch_add(1, Ordering::Relaxed);
                self.counters.record_borrow();
                let vm = self.new_vm();
                return VmGuard {
                    vm: Some(vm),
                    pool: Arc::clone(self),
                    dirty: false,
                };
            }
        }
    }

    /// 读取空闲队列长度（当前可借出的 VM 数）。
    ///
    /// 读原子快照，不锁池内互斥锁；与队列变更同步更新，
    /// 恒不大于总数。
    pub fn available_count(&self) -> usize {
        self.counters.available()
    }

    /// 读取已创建 VM 总数（含借出中的）。
    ///
    /// 读原子快照，不锁池内互斥锁；总数只增不减。
    pub fn total_count(&self) -> usize {
        self.counters.total()
    }

    /// 读取历史峰值借出数（高水位）。
    ///
    /// 读原子快照，不锁池内互斥锁；峰值单调不降。
    pub fn peak_count(&self) -> usize {
        self.counters.peak()
    }

    /// 跨线程可读的池状态句柄（原子快照，无锁）。
    pub fn counters(&self) -> Arc<PoolCounters> {
        Arc::clone(&self.counters)
    }

    /// 对池内全体空闲 VM 执行一次完整 session GC，返回收集的 VM 数。
    ///
    /// # 边界与前提
    /// - 只触及空闲队列（available）；在借 VM（在途 eval）不在范围（非安全点）。
    /// - 锁池内互斥锁，与 spawn 原子互斥，无竞态。
    ///
    /// # 副作用
    /// - 各空闲 VM 的 session_bytes_allocated 重置为清扫后存活字节。
    pub fn collect_idle_gc(&self) -> usize {
        let mut inner = self.inner.lock().unwrap();
        let n = inner.available.len();
        for vm in inner.available.iter_mut() {
            vm.collect_session_gc();
        }
        n
    }
}

impl VmGuard {
    /// 只读访问被借出的 VM。
    pub fn vm(&self) -> &Vm {
        self.vm.as_ref().expect("VmGuard has no VM")
    }

    /// 可变访问被借出的 VM。
    pub fn vm_mut(&mut self) -> &mut Vm {
        self.vm.as_mut().expect("VmGuard has no VM")
    }

    /// 显式标记被借出的 VM 为 dirty：`Drop` 时丢弃该 VM 并新建替补，
    /// 不对其执行 `full_reset`。供并发与未来显式弃用场景使用。
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }
}

impl Drop for VmGuard {
    fn drop(&mut self) {
        let Some(mut vm) = self.vm.take() else {
            return;
        };

        let mut inner = self.pool.inner.lock().unwrap();

        // panic 展开期（thread::panicking 为真）被 drop 的 VM 一律按 dirty 丢弃：
        // 损坏 VM 上执行 full_reset 可能二次 panic，unwind 中二次 panic 即 abort。
        if self.dirty || std::thread::panicking() {
            vm_debug!("pool: discarding dirty vm");
            let new_vm = self.pool.replace_vm();
            inner.available.push(new_vm);
        } else {
            vm.full_reset();
            inner.available.push(vm);
            vm_trace!("pool: recycled clean vm, {} available", inner.available.len());
        }

        self.pool.counters.available.fetch_add(1, Ordering::Relaxed);
        self.pool.counters.record_return();
        self.pool.condvar.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_bytecode::module::CompiledModule;
    use oxide_compiler::compiler::Compiler;
    use oxide_compiler::DefaultCompilerService;
    use oxide_kernel::kernel::KernelConfig;

    fn test_kernel() -> Arc<KernelCore> {
        KernelCore::new(KernelConfig::minimal())
    }

    /// 测试池的编译服务：与生产同口径的缺省实现，
    /// eval 与 Function 构造器的动态编译走它。
    fn test_compiler() -> Arc<dyn CompilerService> {
        Arc::new(DefaultCompilerService)
    }

    /// 把 JS 脚本编译成可执行的模块：解析与编译在同一解析上下文内完成，
    /// AST 不逃逸闭包边界。
    fn compile_script(src: &str) -> Arc<CompiledModule> {
        oxide_parser::with_parse_allocator(|alloc| {
            let program = oxide_parser::parse(alloc, src).expect("测试脚本应解析通过");
            Arc::new(Compiler::new().compile(&program).expect("测试脚本应编译通过"))
        })
    }

    /// 从池借出 Vm 同步执行脚本，返回完成值的字符串形态；
    /// 归还时走 drop 的干净重置路径。
    fn run_script(pool: &Arc<VmPool>, src: &str) -> String {
        let module = compile_script(src);
        let mut guard = pool.spawn();
        let vm = guard.vm_mut();
        let result = vm.run(&module).unwrap_or_else(|e| panic!("脚本执行失败：{e}"));
        let text = vm.lookup_str(result).unwrap_or_default();
        drop(guard);
        text
    }

    #[test]
    fn test_pool_spawn_returns_guard() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 1, None);
        let guard = pool.spawn();
        drop(guard);
    }

    #[test]
    fn test_pool_recycle_on_drop() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 1, None);
        let guard = pool.spawn();
        drop(guard);
        let guard2 = pool.spawn();
        drop(guard2);
    }

    #[test]
    fn test_pool_grows_if_empty() {
        let kernel = test_kernel();
        let pool = VmPool::new(Arc::clone(&kernel), test_compiler(), 1, Some(3));
        let g1 = pool.spawn();
        let g2 = pool.spawn();
        drop(g1);
        drop(g2);
    }

    #[test]
    fn test_pool_warms_min_size_on_new() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 2, None);
        {
            let inner = pool.inner.lock().unwrap();
            assert_eq!(inner.available.len(), 2);
            assert_eq!(inner.total_count, 2);
        }
        let g1 = pool.spawn();
        let g2 = pool.spawn();
        {
            let inner = pool.inner.lock().unwrap();
            assert_eq!(inner.total_count, 2);
        }
        drop(g1);
        drop(g2);
    }

    #[test]
    fn test_pool_warmup_clamped_by_max_size() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 2, Some(1));
        let inner = pool.inner.lock().unwrap();
        assert_eq!(inner.available.len(), 1);
        assert_eq!(inner.total_count, 1);
    }

    #[test]
    fn test_with_counters_shared_aggregate() {
        let kernel = test_kernel();
        let counters = PoolCounters::shared();
        let pool_a = VmPool::with_counters(Arc::clone(&kernel), test_compiler(), 1, Some(4), Arc::clone(&counters));
        let pool_b = VmPool::with_counters(Arc::clone(&kernel), test_compiler(), 2, Some(4), Arc::clone(&counters));

        // 预热后聚合等于两池之和：总数 1 + 2 = 3，全部空闲。
        assert_eq!(counters.total(), 3, "聚合总数应为两池预热之和");
        assert_eq!(counters.available(), 3, "聚合空闲数应为两池预热之和");

        // 各池借出再归还：聚合空闲数与总数等于两池之和。
        let g1 = pool_a.spawn();
        let g2 = pool_b.spawn();
        let g3 = pool_b.spawn();
        assert_eq!(counters.available(), 0, "三笔借出后聚合空闲数应为零");
        drop(g1);
        drop(g2);
        drop(g3);
        assert_eq!(counters.available(), 3, "全部归还后聚合空闲数应复原");
        assert_eq!(counters.total(), 3, "聚合总数应不变");

        // 各池的读取面读同一聚合，两池读数一致。
        assert_eq!(pool_a.available_count(), counters.available());
        assert_eq!(pool_b.available_count(), counters.available());
    }

    #[test]
    fn test_peak_count_single_thread_exact() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 2, None);
        assert_eq!(pool.peak_count(), 0, "从未借出的池峰值应为零");

        let g1 = pool.spawn();
        let g2 = pool.spawn();
        assert_eq!(pool.peak_count(), 2, "连续借出两个后峰值应为 2");
        drop(g1);
        drop(g2);

        let g3 = pool.spawn();
        assert_eq!(pool.peak_count(), 2, "归还后再借一个峰值不回落");
        drop(g3);
    }

    #[test]
    fn test_peak_count_shared_aggregate() {
        let kernel = test_kernel();
        let counters = PoolCounters::shared();
        let pool_a = VmPool::with_counters(Arc::clone(&kernel), test_compiler(), 1, Some(4), Arc::clone(&counters));
        let pool_b = VmPool::with_counters(Arc::clone(&kernel), test_compiler(), 1, Some(4), Arc::clone(&counters));

        let g1 = pool_a.spawn();
        let g2 = pool_b.spawn();
        assert_eq!(counters.peak(), 2, "两池各借出一个后聚合峰值应为 2");
        drop(g1);
        drop(g2);

        let g3 = pool_a.spawn();
        assert_eq!(counters.peak(), 2, "归还后再借一个聚合峰值不回落");
        drop(g3);
    }

    #[test]
    fn test_peak_count_concurrent_bounded() {
        let kernel = test_kernel();
        let counters = PoolCounters::shared();

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let kernel = Arc::clone(&kernel);
                let counters = Arc::clone(&counters);
                std::thread::spawn(move || {
                    // 每线程自建池、共享同一聚合计数器（Vm 经 unsafe impl Send 可
                    // 跨线程，本测试仍按每线程自有池验证计数器聚合）。
                    let pool = VmPool::with_counters(kernel, test_compiler(), 0, Some(8), counters);
                    for _ in 0..50 {
                        let guard = pool.spawn();
                        drop(guard);
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }

        // 并发下精确峰值是竞争结果，只断言界：4 线程各至多持 1 个在借。
        let peak = counters.peak();
        assert!((1..=4).contains(&peak), "并发峰值应落在 1 到 4 之间：{peak}");
    }

    #[test]
    fn test_collect_idle_gc_returns_idle_count() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 1, None);
        let guard = pool.spawn();
        drop(guard);
        assert_eq!(pool.collect_idle_gc(), 1, "归还一个空闲 VM 后收集数应为 1");
    }

    /// 连续复用隔离：首次借出的全局写与原型写，第二次借出全部不可见，
    /// 隔离由 drop 时的 full_reset 承担。
    #[test]
    fn test_pool_reuse_isolates_global_and_prototype_writes() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 1, None);

        let first =
            run_script(&pool, "globalThis.__reuse_probe = 'dirty'; Object.prototype.__proto_probe = 7; 'written'");
        assert_eq!(first, "written");

        let second = run_script(
            &pool,
            "[typeof globalThis.__reuse_probe, typeof Object.prototype.__proto_probe].join(',')",
        );
        assert_eq!(second, "undefined,undefined", "复用后全局写与原型写应全部清除");
    }

    /// 删除内置原型方法后 full_reset 恢复干净世界：第二次借出仍能看到内置。
    #[test]
    fn test_pool_reuse_restores_deleted_builtin() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 1, None);

        let first = run_script(&pool, "delete Object.prototype.hasOwnProperty; typeof Object.prototype.hasOwnProperty");
        assert_eq!(first, "undefined", "同一 Vm 内删除后应立即不可见");

        let second = run_script(&pool, "typeof Object.prototype.hasOwnProperty");
        assert_eq!(second, "function", "复用后内置原型方法应被 full_reset 恢复");
    }

    /// 展开期丢弃：借出期间 panic，VmGuard drop 走脏丢弃路径，
    /// 不在损坏 Vm 上执行 full_reset，池以新 Vm 替补且不 abort。
    #[test]
    fn test_pool_panic_during_unwind_replaces_vm() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 1, None);

        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut guard = pool.spawn();
            let module = compile_script("globalThis.__panic_probe = 1; 'ok'");
            guard.vm_mut().run(&module).unwrap();
            panic!("模拟 VM 损坏");
        }));
        assert!(caught.is_err(), "panic 应被 catch_unwind 捕获");

        assert_eq!(pool.available_count(), 1, "替补 Vm 应进入空闲队列");
        assert_eq!(pool.total_count(), 1, "丢弃替补后总数应不变");

        let after = run_script(&pool, "typeof globalThis.__panic_probe");
        assert_eq!(after, "undefined", "替补 Vm 不应携带损坏 Vm 写过的全局");
    }

    /// 借出与归还的计数一致：安静态在借数等于总数减空闲数，
    /// 总数只增不减，峰值反映实际借出数。
    #[test]
    fn test_pool_counters_track_reuse_cycle() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 1, None);
        assert_eq!(pool.available_count(), 1);
        assert_eq!(pool.total_count(), 1);

        {
            let module = compile_script("'borrowed'");
            let mut guard = pool.spawn();
            guard.vm_mut().run(&module).unwrap();
            assert_eq!(pool.available_count(), 0, "借出一个后空闲应为 0");
            assert_eq!(pool.total_count() - pool.available_count(), 1, "在借数应为 1");
            drop(guard);
        }
        assert_eq!(pool.available_count(), 1, "归还后空闲应复原");
        assert_eq!(pool.total_count(), 1, "总数应不变");
        assert_eq!(pool.peak_count(), 1, "峰值应为 1");
    }

    /// 动态编译路径跨复用可用：eval 与 Function 构造器经池注入的编译服务，
    /// full_reset 后两轮都可执行。
    #[test]
    fn test_pool_eval_and_function_survive_reuse() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 1, None);
        for round in 0..2 {
            let out = run_script(&pool, "String(eval('40') + new Function('return 2')())");
            assert_eq!(out, "42", "第 {round} 轮 eval 与 Function 应可用");
        }
    }

    /// 无依赖加载器：单模块测试无 import，resolve 不应被触达。
    struct NoopLoader;
    impl oxide_emit::module::ModuleSourceLoader for NoopLoader {
        fn resolve(
            &mut self, _base_dir: &str, specifier: &str, _attributes: &[(&str, &str)],
        ) -> Result<oxide_emit::module::ResolvedModule, String> {
            Err(format!("NoopLoader 无 {specifier}"))
        }
    }

    /// 把 ES module 源码编译成可执行模块（与 test262 runner 同口径：parse_module +
    /// compile_module，单模块无依赖）。
    fn compile_module_src(src: &str) -> Arc<CompiledModule> {
        let allocator = oxide_parser::Allocator::default();
        let program = oxide_parser::parse_module(&allocator, src).expect("模块应解析通过");
        let mut loader = NoopLoader;
        Arc::new(
            Compiler::new()
                .compile_module(&program, "./entry.js", &mut loader)
                .expect("模块应编译通过"),
        )
    }

    /// 借池 Vm 在原型方法被删后归还，full_reset 按 object 家族脏重建恢复方法：
    /// test262 verifyProperty 的 isConfigurable 会 `delete` 被检属性，借池下删除留在
    /// 保留原型上。Iterator/DisposableStack/AsyncDisposableStack 原型此前不在脏检查内，
    /// 删除后不重建、`use`/`map` 守卫又跳过重装，方法永久丢失。
    #[test]
    fn test_pool_reuse_restores_deleted_prototype_methods() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 1, None);

        // 第一轮：删除三个原型方法并写全局，归还时 object 家族脏重建。
        let first = run_script(
            &pool,
            "delete Iterator.prototype.map; delete DisposableStack.prototype.dispose; delete AsyncDisposableStack.prototype.adopt; globalThis.__dprobe = 1; 'deleted'",
        );
        assert_eq!(first, "deleted");

        // 第二轮：借出同一 Vm，方法应被 full_reset 恢复且可调用。
        let second = run_script(
            &pool,
            "[typeof Iterator.prototype.map, typeof DisposableStack.prototype.dispose, typeof AsyncDisposableStack.prototype.adopt, typeof Symbol.asyncDispose].join(',')",
        );
        assert_eq!(second, "function,function,function,symbol", "删除的原型方法应在脏重建后恢复");

        // 实际调用路径：Iterator.prototype.map 消费数组迭代器，资源栈 dispose 不报错。
        let call = run_script(
            &pool,
            "var it=[1,2,3][Symbol.iterator](); var m=Iterator.prototype.map.call(it,function(x){return x*2;}); var r=[]; var n; while(!(n=m.next()).done){r.push(n.value);} var s=new DisposableStack(); s.dispose(); r.join(',')+'/'+typeof s.dispose",
        );
        assert_eq!(call, "2,4,6/function", "恢复后的方法应可调用");
    }

    /// 借池 Vm 在 global 脏重建后 globalThis 无重复属性名：`bind_global_functions` 与
    /// `bind_global` 曾把 escape/URI/eval/structuredClone 这 8 个名字各 push 两次，
    /// 重复 shape 槽让 verifyProperty 的 delete/描述符校验失败。
    #[test]
    fn test_pool_reuse_global_has_no_duplicate_property_names() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 1, None);

        let first = run_script(&pool, "globalThis.__dprobe = 1; 'ok'");
        assert_eq!(first, "ok");

        // 第二轮：脏重建后 escape/eval 描述符 configurable，且 delete 一次即消失
        // （重复槽时 delete 只删其一，读仍命中残留槽）。
        let probe = run_script(
            &pool,
            "var d=Object.getOwnPropertyDescriptor(globalThis,'escape'); var e=Object.getOwnPropertyDescriptor(globalThis,'eval'); delete globalThis.escape; [d.configurable, e.configurable, typeof globalThis.escape].join(',')",
        );
        assert_eq!(probe, "true,true,undefined", "脏重建后全局属性应无重复槽、delete 一次即净");
    }

    /// 借池 Vm 在 global 脏重建后仍保留 `__module*` 模块求值辅助：第一轮脚本写全局
    /// 触发 dirty.global（归还时 global 被替换为空对象），第二轮 ES module 体经
    /// `__moduleObject` 建命名空间对象。若 full_reset 重建 global 后漏绑 `__module*`，
    /// 这里的 CALL_NATIVE 会拿到 undefined（"CALL_NATIVE target is not an object"）。
    #[test]
    fn test_pool_reuse_module_helpers_survive_global_rebuild() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 1, None);

        // 第一轮：写全局，归还时 global 走脏替换路径。
        let first = run_script(&pool, "globalThis.__mprobe = 1; 'ok'");
        assert_eq!(first, "ok");

        // 第二轮：借出同一 Vm 跑顶层 await-using 模块（test262 回归用例同形）。
        let module = compile_module_src("await using __z = { [Symbol.asyncDispose]() {} }; globalThis.__mran = 7;");
        let mut guard = pool.spawn();
        let vm = guard.vm_mut();
        let result = if module.is_async { vm.run_tla(&module) } else { vm.run(&module) };
        result.expect("借池 VM 跑模块应成功，__module* 辅助须在 global 重建后可用");
        // 同一次借出内探测：globalThis.__mran 应由模块 body 写入（drop 后 full_reset 会清）。
        let probe = compile_script("String(globalThis.__mran)");
        let out = vm.run(&probe).expect("探测脚本应执行");
        let text = vm.lookup_str(out).unwrap_or_default();
        drop(guard);

        assert_eq!(text, "7", "模块 body 应在借池 VM 上执行完成");
    }

    /// 借池 Vm 在冻结内建与删除构造器静态方法后归还，full_reset 恢复描述符与静态方法。
    /// Object.freeze 只改属性 meta 与可扩展位、不推进世代，删除 %TypedArray% 的 of 只动
    /// 构造器本体；冻结的 forEach wrapper 与 Iterator 原型、被删的 TypedArray.of 此前都
    /// 不在脏检查内，状态跨测试残留：forEach length/name 与 Iterator constructor 描述符
    /// 永久失去 configurable，Int8Array.of 经原型链拿不到被删的 of。
    #[test]
    fn test_pool_reuse_restores_frozen_builtins_and_deleted_statics() {
        let kernel = test_kernel();
        let pool = VmPool::new(kernel, test_compiler(), 1, None);

        // 第一轮：冻结 forEach wrapper 与 Iterator 原型，删除 TypedArray.of，归还时脏重建。
        let first = run_script(
            &pool,
            "Object.freeze(Array.prototype.forEach); Object.freeze(Iterator.prototype); delete TypedArray.of; 'poisoned'",
        );
        assert_eq!(first, "poisoned");

        // 第二轮：借出同一 Vm，四处路径应恢复（描述符 configurable、of 可经原型链调用）。
        let probe = run_script(
            &pool,
            "var f=Object.getOwnPropertyDescriptor(Array.prototype.forEach,'length');\
             var n=Object.getOwnPropertyDescriptor(Array.prototype.forEach,'name');\
             var c=Object.getOwnPropertyDescriptor(Iterator.prototype,'constructor');\
             var rab=new ArrayBuffer(3,{maxByteLength:4}); var ta=new Int8Array(rab);\
             Int8Array.of.call(function(){return ta;},{valueOf:function(){rab.resize(0);return 1;}},{valueOf:function(){rab.resize(4);return 2;}},3);\
             [f.configurable,f.value,n.configurable,c.configurable,typeof TypedArray.of,ta.length,ta[1],ta[2]].join(',')",
        );
        assert_eq!(
            probe, "true,1,true,true,function,4,2,3",
            "冻结的 forEach 描述符、Iterator constructor 访问器与被删的 TypedArray.of 应在脏重建后恢复"
        );
    }
}
