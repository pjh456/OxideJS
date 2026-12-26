#![allow(clippy::arc_with_non_send_sync)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;

mod chunked;
mod config;
mod discovery;
mod harness;
mod heartbeat;
mod judge;
mod meta;
mod report;
mod runner;
mod safe_supervise;
mod shard_protocol;
mod stats;
mod supervise;
mod tcp_window_transport;
mod test262_host;
mod test262_log;
mod window_transport;
mod worker;
use chunked::run_chunked;
use config::RunConfig;
use discovery::discover_tests;
use harness::{HarnessModuleCache, HarnessPrefixCache, HarnessSources, HARNESS};
use heartbeat::write_heartbeat;
use judge::{categorize_fail, TestOutcome, TestResult};
use oxide_engine::Engine;
use oxide_log::{Level, LogConfig, Output, SUBSYSTEM_COUNT};
use report::{append_fail_log, format_fail_categories, format_fail_groupings, format_fail_list, verbose_line};
use runner::{build_runner_engine, process_path, CURRENT_TEST_PATH};
use safe_supervise::run_safe;
use stats::RunStats;
use supervise::run_supervised;

/// kernel 重建批次的上界：realm 编号受属性键符号空间约束须小于 512，
/// 单个 kernel 生命周期至多创建 512 个 Vm；用户配置超此值时钳到该上界。
const MAX_KERNEL_BATCH: usize = 512;

/// 程序入口：安装带当前测试路径的 panic hook，并在大栈线程上运行测试。
fn main() {
    // 安装 panic hook，打印崩溃发生时正在运行的测试。
    // 覆盖 Rust panic；OS 级崩溃（ACCESS_VIOLATION）由测试前的 eprintln! 捕获——
    // 硬崩溃前打印的最后一行即标识文件。
    std::panic::set_hook(Box::new(|info| {
        let path = CURRENT_TEST_PATH.with(|p| p.borrow().clone());
        if !path.is_empty() {
            test262_error!("CRASH in test: {}", path);
            eprintln!("CRASH in test: {path}");
        }
        test262_error!("panic: {}", info);
        eprintln!("panic: {info}");
    }));

    let result = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .name("test262-runner".into())
        .spawn(run_tests)
        .expect("failed to spawn test262 runner thread")
        .join()
        .expect("test262 runner thread panicked");

    if !result {
        std::process::exit(1);
    }
}

/// 打印 `--- FAIL categories ---` 段（无类别时静默）；格式委托 report 模块。
fn print_fail_categories(stats: &RunStats, paths: &[PathBuf]) {
    let out = format_fail_categories(stats, paths);
    if !out.is_empty() {
        print!("{out}");
    }
}

/// 单 worker 窗口执行参数：路径清单、过滤器、各开关、kernel 批次与共享缓存。
/// `harness_cache` 与 `harness_module_cache` 在并行模式跨 worker 共享，
/// worker 模式单 worker 独享。
struct WorkerParams {
    paths: Vec<PathBuf>,
    filter: Option<String>,
    no_skip: bool,
    no_regalloc: bool,
    verbose: bool,
    log_running_tests: bool,
    kernel_batch: usize,
    harness_cache: Arc<ArcSwap<HarnessPrefixCache>>,
    harness_module_cache: Arc<ArcSwap<HarnessModuleCache>>,
    /// 进程启动时的初始工作目录，用于把相对测试路径解析成绝对路径。
    /// 必须在任何 worker 线程切换工作目录之前固定，否则不同 worker 会以
    /// 彼此测试目录为基准拼接相对路径，读文件报「不存在」而整窗被跳过。
    base_dir: PathBuf,
}

/// 把测试路径解析成绝对路径。
///
/// # 参数
/// - `base_dir`：进程启动时的初始工作目录，已在此之前固定。
/// - `path`：发现阶段得到的测试路径，可为绝对或相对。
///
/// # 返回值
/// 绝对测试路径；`path` 本身为绝对路径时原样克隆。
fn resolve_test_path(base_dir: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base_dir.join(path)
    }
}

/// 引擎跨线程句柄：`Engine` 含 `!Send` 会话状态（`JsObject` 持裸属性指针），
/// 看门狗线程需要持有它。同一引擎的并发写者只有当前测试线程与超时泄漏的挂起
/// 线程，kernel 重建换 `Arc` 后旧引擎由泄漏线程的 `Arc` 吊住，互不越界。
struct SendEngine(Arc<Engine>);
unsafe impl Send for SendEngine {}

/// 子进程 per-test 看门狗预算：非子进程返回 None（并行模式逐位不变）。
/// 预算上限 5 秒（再慢的测试没有测的意义），且不超过监督者同一
/// `OXIDE_TEST262_TIMEOUT_SECS`（默认 10）减 1 秒，保证子进程看门狗先于
/// 父进程超时触发：子进程记 timeout 跳过并续跑，父进程看到新心跳不杀进程，
/// 重启税归零。下限 1 秒。
fn watchdog_budget(timeout_secs: Option<u64>, child: bool) -> Option<Duration> {
    if !child {
        return None;
    }
    Some(Duration::from_secs(timeout_secs.unwrap_or(10).saturating_sub(1).clamp(1, 5)))
}

/// 在带超时的线程上跑一个测试：到期返回 None（调用方记 timeout 跳过续跑），
/// 线程不杀、不等回收，超时泄漏的线程自行烧完留在内核里。
fn run_with_watchdog<T: Send + 'static>(budget: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let _ = tx.send(f());
        })
        .expect("failed to spawn per-test watchdog thread");
    rx.recv_timeout(budget).ok()
}

/// 在窗口 `[start, end)` 上顺序执行测试，返回窗口聚合统计。
///
/// 窗口区间是测试下标范围；引擎参数经 `WorkerParams` 传入；心跳回调在每个测试
/// 完成后（`stats.record` 之后）调用，返回需累加到 `hb_write_errors` 的写失败数。
/// kernel 重建与批内 sweep 时机与并行模式逐位一致（每 `kernel_batch` 测试重建，
/// 批内每 500 测试 sweep）。子进程（`OXIDE_TEST262_CHILD_CHUNK` 已设）内每个
/// 测试另跑在 `watchdog_budget` 超时的线程上，超时记 timeout 跳过续跑。
fn run_worker_window(
    start: usize, end: usize, params: &WorkerParams,
    on_heartbeat: &mut impl FnMut(usize, &TestResult, &RunStats) -> usize,
) -> RunStats {
    let mut engine = Arc::new(build_runner_engine());
    let harness_sources = HARNESS.get_or_init(HarnessSources::new);
    let mut stats = RunStats::default();
    let mut tests_since_kernel_reset = 0usize;
    let child = std::env::var_os("OXIDE_TEST262_CHILD_CHUNK").is_some();
    let timeout_secs = std::env::var("OXIDE_TEST262_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok());
    let watchdog = watchdog_budget(timeout_secs, child);

    for i in start..end {
        let path_str = params.paths[i].display().to_string();
        // 始终记录当前测试路径，使 panic hook 能标识 Rust panic。
        // 诊断需要最后一行 stderr 的 OS 级崩溃时设置 OXIDE_TEST262_RUNNING_LOG=1。
        CURRENT_TEST_PATH.with(|p| *p.borrow_mut() = path_str.clone());
        // test262 宿主约定：每测试以测试文件所在目录为工作目录（importValue 等
        // 按相对路径解析 fixture 的 API 依赖此约定）。相对路径以 params.base_dir
        // 为基准转绝对：该基准在 worker 线程启动前固定，不随 cwd 切换漂移。
        let test_path = resolve_test_path(&params.base_dir, &params.paths[i]);
        if let Some(dir) = test_path.parent() {
            let _ = std::env::set_current_dir(dir);
        }
        if params.log_running_tests {
            test262_debug!("running: {}", path_str);
            eprintln!("  [worker] running: {path_str}");
        }

        let result = match watchdog {
            Some(budget) => {
                let engine = SendEngine(Arc::clone(&engine));
                let filter = params.filter.clone();
                let harness_cache = params.harness_cache.clone();
                let harness_module_cache = params.harness_module_cache.clone();
                let no_skip = params.no_skip;
                let no_regalloc = params.no_regalloc;
                let watchdog_path = test_path.clone();
                let watchdog_path_str = path_str.clone();
                run_with_watchdog(budget, move || {
                    CURRENT_TEST_PATH.with(|p| *p.borrow_mut() = watchdog_path_str.clone());
                    process_path(
                        &watchdog_path,
                        &filter,
                        no_skip,
                        no_regalloc,
                        &engine.0,
                        harness_sources,
                        &harness_cache,
                        &harness_module_cache,
                    )
                })
                .unwrap_or_else(|| {
                    let msg = format!("per-test watchdog timeout ({}s)", budget.as_secs());
                    eprintln!("  [watchdog] timeout ({}s) on test: {path_str}", budget.as_secs());
                    if no_skip {
                        TestResult::fail(test_path.clone(), budget.as_millis() as u64, msg)
                    } else {
                        TestResult::skip(test_path.clone(), msg)
                    }
                })
            }
            None => process_path(
                &test_path,
                &params.filter,
                params.no_skip,
                params.no_regalloc,
                &engine,
                harness_sources,
                &params.harness_cache,
                &params.harness_module_cache,
            ),
        };
        stats.record(i, &result);
        // COMPLETED 心跳：先写心跳再追加旁路失败行（崩溃恢复
        // 无漏项、无双计的写序契约）。
        stats.hb_write_errors += on_heartbeat(i, &result, &stats);
        if params.verbose {
            println!("{}", verbose_line(&result.outcome, &params.paths[i]));
        }
        tests_since_kernel_reset += 1;

        if tests_since_kernel_reset >= params.kernel_batch {
            // 重建即全新 forge（结构性必清）：旧核连同其表整体丢弃，
            // 先 sweep 是对 doomed 核白做一次 O(50k) 清理。
            // 泄漏 VM 不断言：崩溃测试遗留的存活 VM 经 Arc 吊住旧核，
            // id 在旧核内仍有效，重建新核 id 空间独立，直接重建即可。
            engine = Arc::new(build_runner_engine());
            tests_since_kernel_reset = 0;
        } else if tests_since_kernel_reset % 500 == 0 {
            engine.kernel().sweep_runner_forges(); // 批内 50k 兜底（数据依赖）
        }
        let done = i - start + 1;
        let total = end - start;
        if done % 500 == 0 || done == total {
            test262_info!("progress: {}/{} ({}%)", done, total, done * 100 / total);
            eprintln!("  progress: {done}/{total} ({}%)", done * 100 / total);
        }
    }

    stats
}

/// 测试主流程：解析配置 → 发现测试 → 按 supervise/chunked/并行 三种模式执行 →
/// 汇总并打印统计；任何失败使返回值为 false（进程退出码 1）。
fn run_tests() -> bool {
    let args: Vec<String> = std::env::args().collect();
    // 帮助走 stdout 并成功退出，与错误路径（stderr + 退出码 1）分离。
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", RunConfig::usage());
        return true;
    }
    // 版本自报走 stdout 并成功退出；哈希由构建期注入，无 git 环境缺省 "unknown"。
    if args.iter().any(|a| a == "--version") {
        println!("test262-runner {} ({})", env!("CARGO_PKG_VERSION"), env!("GIT_COMMIT"));
        return true;
    }
    let config = match RunConfig::parse(&args) {
        Ok(config) => config,
        Err(msg) => {
            test262_error!("config error: {}", msg);
            eprintln!("{msg}");
            return false;
        }
    };

    let mut log_level = Level::Info;
    if let Ok(s) = std::env::var("OXIDE_TEST262_LOG_LEVEL") {
        if let Some(l) = oxide_log::subsystem::parse_level(&s) {
            log_level = l;
        }
    }
    eprintln!("[LOG] level={log_level:?}");
    // OXIDE_LOG_FILE 指向目录时日志按日滚动落盘该目录（同镜像 stderr），缺省仅 stderr。
    let output = match std::env::var("OXIDE_LOG_FILE") {
        Ok(dir) if !dir.is_empty() => Output::File(PathBuf::from(dir)),
        _ => Output::Stderr,
    };
    oxide_log::init(&LogConfig {
        output,
        levels: [log_level; SUBSYSTEM_COUNT],
    });

    // worker 模式：远程分片的执行半区，连监督者端点收窗口指派帧，in-process
    // 执行并发帧。不依赖本地 test262 根目录与路径发现（路径随指派帧携带）。
    if config.worker {
        test262_info!("worker mode enabled");
        eprintln!("worker mode enabled: remote shard worker, in-process window execution");
        return worker::run_worker(&config);
    }

    let test262_root = if let Some(root) = config.test262_root.clone() {
        root
    } else {
        let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        p.pop();
        p.pop();
        p.push("tests");
        p.push("test262");
        p.push("test");
        p
    };

    if !test262_root.exists() {
        test262_error!("test262 not found at {}", test262_root.display());
        eprintln!(
            "test262 not found at: {}\n\
             Run: git submodule add https://github.com/tc39/test262.git tests/test262\n\
             Then: cd tests/test262 && git checkout <tag>\n\
             Or pass path as argument: cargo run -- <path-to-test262/test>",
            test262_root.display()
        );
        std::process::exit(1);
    }

    let filter = config.filter.clone().map(|f| f.replace('\\', "/"));

    test262_info!("discovering tests in: {}", test262_root.display());
    eprintln!("discovering tests in: {}", test262_root.display());
    if config.no_skip {
        test262_info!("no-skip mode enabled");
        eprintln!("no-skip mode: capability filters disabled; unsupported results count as failures");
    }
    // 监督模式：监督者把全量路径清单（每行一路径，与父扫描同序）经
    // OXIDE_TEST262_PATHS_FILE 传下来，子进程读文件代替全量重扫目录。
    // 文件缺失或不可读时显式报错退出，不静默回退重扫——回退会让
    // 父扫描与子重扫之间的树变化造成下标错位静默复活。
    let paths = match std::env::var_os("OXIDE_TEST262_PATHS_FILE") {
        Some(list_path) => {
            let list_path = PathBuf::from(list_path);
            let content = match std::fs::read_to_string(&list_path) {
                Ok(content) => content,
                Err(err) => {
                    test262_error!("paths file unreadable: {}: {err}", list_path.display());
                    eprintln!("paths file unreadable: {}: {err}", list_path.display());
                    std::process::exit(1);
                }
            };
            content.lines().map(PathBuf::from).collect()
        }
        None => discover_tests(&test262_root),
    };
    test262_info!("found {} test files", paths.len());
    eprintln!("found {} test files", paths.len());

    let total = paths.len();

    // 确定 worker 数。session 状态是 `!Send`（`JsObject` 存裸属性指针），
    // 每个 worker 构建并拥有自己的引擎 + harness 源注册表 + 前缀缓存；
    // `KernelCore` 经 Arc 共享。只有 `PathBuf` 和
    // `TestResult`（均 `Send`）跨线程。worker 从共享原子游标取测试下标，
    // 实现动态负载均衡。
    let default_workers = if config.no_skip {
        4
    } else {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
    };
    let workers = std::env::var("OXIDE_TEST262_WORKERS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default_workers)
        .min(total.max(1));
    let log_running_tests = std::env::var_os("OXIDE_TEST262_RUNNING_LOG").is_some();
    let heartbeat_path: Option<PathBuf> = std::env::var_os("OXIDE_TEST262_HEARTBEAT").map(PathBuf::from);

    let skip_until = std::env::var("OXIDE_SKIP_UNTIL")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0)
        .min(total);
    let end_index = std::env::var("OXIDE_MAX_TESTS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .and_then(|n| skip_until.checked_add(n))
        .map(|n| n.min(total))
        .unwrap_or(total);
    // 缺省 256：每 kernel 生命周期 realm 计数不超 512 上界（属性键符号空间约束），
    // 留一倍余量防重建边界 off-by-one 触发 debug 断言；用户配置超上界时钳到
    // MAX_KERNEL_BATCH（断言要求编号 < 512，即每 kernel 生命周期至多 512 个 Vm）。
    let kernel_batch = std::env::var("OXIDE_TEST262_KERNEL_BATCH")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .map(|n| n.min(MAX_KERNEL_BATCH))
        .unwrap_or(256);
    let chunk_size = std::env::var("OXIDE_TEST262_CHUNK_SIZE")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0);
    let is_chunk_child = std::env::var_os("OXIDE_TEST262_CHILD_CHUNK").is_some();
    let allow_fail_exit = std::env::var_os("OXIDE_TEST262_ALLOW_FAIL_EXIT").is_some();

    if config.supervised(is_chunk_child) {
        test262_info!("supervised mode enabled");
        eprintln!("supervised mode enabled: child-window execution with per-test timeout + auto-resume");
        return run_supervised(&args, skip_until, end_index, config.no_skip, &paths, config.remote_supervise.clone());
    }

    // safe 模式：并行 worker 变派生进程（崩溃隔离），IPC 走 Unix socket 复用分片帧
    // 协议。缺省 off（unsafe 线程路径逐位不变）。
    if config.safe {
        test262_info!("safe mode enabled");
        eprintln!("safe mode enabled: worker processes with Unix socket IPC (crash isolation)");
        return run_safe(skip_until, end_index, config.no_skip, config.no_regalloc, &paths, workers);
    }

    if let Some(chunk_size) = chunk_size {
        if !is_chunk_child && filter.is_none() {
            test262_info!("chunked mode enabled: {} test(s) per child", chunk_size);
            eprintln!("chunked mode enabled: {chunk_size} test(s) per child process");
            return run_chunked(&args, skip_until, end_index, chunk_size);
        }
    }
    // 并行模式专属：监督/分块模式在此前已返回，不派生 worker 线程。
    test262_info!("running on {} worker thread(s)", workers);
    eprintln!("running on {workers} worker thread(s)");
    test262_info!("kernel reset batch: {} test(s)", kernel_batch);
    eprintln!("kernel reset batch: {kernel_batch} test(s)");

    let params = WorkerParams {
        paths: paths.clone(),
        filter: filter.clone(),
        no_skip: config.no_skip,
        no_regalloc: config.no_regalloc,
        verbose: config.verbose,
        log_running_tests,
        kernel_batch,
        harness_cache: Arc::new(ArcSwap::from_pointee(HarnessPrefixCache::new())),
        harness_module_cache: Arc::new(ArcSwap::from_pointee(HarnessModuleCache::new())),
        // 在派生 worker 前固定基准目录：worker 运行中会把 cwd 切到各测试目录。
        base_dir: std::env::current_dir().unwrap_or_default(),
    };
    let heartbeat_ref = &heartbeat_path;

    // 静态窗口划分：把 [skip_until, end_index) 切成 workers 个连续窗口，
    // 每 worker 顺序处理一个窗口（动态负载均衡改静态窗口，测试结果不变）。
    let total_window = end_index - skip_until;
    let base = total_window / workers;
    let rem = total_window % workers;

    // 保持内存平稳：worker 只返回聚合统计。保留数万个 `TestResult` 会使
    // `--no-skip` 运行在套件末尾附近累积 path/error 字符串直至进程 OOM。
    let partials: Vec<RunStats> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|w| {
                let start = skip_until + w * base + w.min(rem);
                let end = start + base + if w < rem { 1 } else { 0 };
                let params_ref = &params;
                // 与 main() 的 16MB 栈一致：VM 在深层嵌套测试程序上递归，
                // 默认 worker 栈会溢出。
                std::thread::Builder::new()
                    .stack_size(16 * 1024 * 1024)
                    .spawn_scoped(scope, move || {
                        let mut on_heartbeat = |i: usize, result: &TestResult, stats: &RunStats| -> usize {
                            let mut errors = 0;
                            if let Some(hb) = heartbeat_ref {
                                if let Err(e) = write_heartbeat(
                                    hb,
                                    "COMPLETED",
                                    i,
                                    stats.pass,
                                    stats.fail,
                                    stats.skip,
                                    &stats.fail_categories,
                                    stats.hb_write_errors,
                                ) {
                                    errors += 1;
                                    eprintln!("  [warn] heartbeat write failed at #{i}: {e}");
                                }
                                if let TestOutcome::Fail(msg) = &result.outcome {
                                    // 旁路行携带真 subkey，父进程并入 fail_records 后直接生效 subkey 分组。
                                    let (cat, subkey) = categorize_fail(msg);
                                    if let Err(e) = append_fail_log(&hb.with_extension("fails"), i, &cat, &subkey, msg)
                                    {
                                        errors += 1;
                                        eprintln!("  [warn] fail log append failed at #{i}: {e}");
                                    }
                                }
                            }
                            errors
                        };
                        run_worker_window(start, end, params_ref, &mut on_heartbeat)
                    })
                    .expect("failed to spawn test262 worker thread")
            })
            .collect();

        handles
            .into_iter()
            .map(|h| h.join().expect("test262 worker thread panicked"))
            .collect()
    });

    // 归约各 worker 的部分统计，不物化每个测试结果到内存。
    let mut stats = RunStats::default();
    for partial_stats in partials {
        stats.merge(partial_stats);
    }

    if let Some(hb) = &heartbeat_path {
        if let Err(e) = write_heartbeat(
            hb,
            "DONE",
            end_index,
            stats.pass,
            stats.fail,
            stats.skip,
            &stats.fail_categories,
            stats.hb_write_errors,
        ) {
            stats.hb_write_errors += 1;
            eprintln!("  [warn] final DONE heartbeat write failed: {e}");
        }
    }

    eprintln!();

    let ran = stats.pass + stats.fail;
    let executed_total = end_index.saturating_sub(skip_until);

    println!();
    println!("═══════════════════════════════════════");
    println!("  test262 results");
    println!("═══════════════════════════════════════");
    println!("  total  : {}", executed_total);
    let total = executed_total as f64;
    println!("  pass   : {} ({:.1}%)", stats.pass, stats.pass as f64 / total * 100.0);
    println!("  fail   : {} ({:.1}%)", stats.fail, stats.fail as f64 / total * 100.0);
    println!("  skip   : {} ({:.1}%)", stats.skip, stats.skip as f64 / total * 100.0);
    println!("  time   : {:?}", Duration::from_millis(stats.total_ms));
    println!(
        "  pass%  : {:.1}% (of ran: {:.1}%)",
        stats.pass as f64 / total * 100.0,
        if ran > 0 { stats.pass as f64 / ran as f64 * 100.0 } else { 0.0 }
    );
    print_fail_categories(&stats, &paths);
    if !config.no_fail_list {
        let fail_list = format_fail_list(&stats, &paths);
        if !fail_list.is_empty() {
            print!("{fail_list}");
        }
    }
    // 分组是聚合汇总段，恒打印（不受 --no-fail-list 控制）；无 fail 数据时静默。
    let groupings = format_fail_groupings(&stats, &paths);
    if !groupings.is_empty() {
        print!("{groupings}");
    }
    println!("═══════════════════════════════════════");

    // 无失败，或显式允许失败退出时，运行结果视为通过。
    stats.fail == 0 || allow_fail_exit
}

#[cfg(test)]
mod tests {
    use super::resolve_test_path;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    /// 相对路径必须以固定基准拼接，不受运行中工作目录切换影响。
    #[test]
    fn relative_test_path_joins_fixed_base() {
        let base = Path::new("/repo");
        assert_eq!(
            resolve_test_path(base, Path::new("tests/test262/test/a.js")),
            PathBuf::from("/repo/tests/test262/test/a.js")
        );
    }

    /// 绝对路径原样返回，不做二次拼接。
    #[test]
    fn absolute_test_path_is_kept() {
        let base = Path::new("/repo");
        assert_eq!(
            resolve_test_path(base, Path::new("/data/test262/test/a.js")),
            PathBuf::from("/data/test262/test/a.js")
        );
    }

    /// 看门狗预算：非子进程无看门狗；子进程取超时预算减 1 秒，下限 1 秒。
    #[test]
    fn watchdog_budget_rules() {
        assert_eq!(super::watchdog_budget(None, false), None);
        assert_eq!(super::watchdog_budget(None, true), Some(Duration::from_secs(5)));
        assert_eq!(super::watchdog_budget(Some(10), true), Some(Duration::from_secs(5)));
        assert_eq!(super::watchdog_budget(Some(4), true), Some(Duration::from_secs(3)));
        assert_eq!(super::watchdog_budget(Some(1), true), Some(Duration::from_secs(1)));
    }

    /// 看门狗执行：预算内完成返回结果，超期返回 None（调用方记 timeout 续跑）。
    #[test]
    fn run_with_watchdog_returns_result_or_none() {
        assert_eq!(super::run_with_watchdog(Duration::from_secs(5), || 42u8), Some(42));
        assert_eq!(
            super::run_with_watchdog(Duration::from_millis(50), || {
                std::thread::sleep(Duration::from_secs(2));
                7u8
            }),
            None
        );
    }
}
