//! module_system_suite：模块系统测试。模块帧绑定在直接 eval 子帧的继承（var/let/
//! const/函数声明读取、遮蔽、两级 upvalue 链、TDZ、顶层哨兵与写侧快照），模块
//! 命名空间 @@toStringTag Symbol 键与自身键枚举口径，source-phase 导入的
//! %AbstractModuleSource% 实例与 `~source~` 来源身份，star 再导出的同名冲突省略，
//! 顶层完成值为空记录与依赖模块的命名空间对象，模块顶层直接 eval 的严格性传播，
//! 自导入的相对发现路径与绝对 resolve 同口径，test262 宿主对象 `$262` 的最小绑定。

#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod module_eval_env_tests;
mod module_namespace_tests;
mod module_source_phase_tests;
mod module_star_export_tests;
mod module_top_completion_tests;
mod module_top_eval_strict_tests;
mod self_import_path_tests;
mod test262_host_tests;
