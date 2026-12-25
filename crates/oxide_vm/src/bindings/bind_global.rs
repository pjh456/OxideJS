use oxide_runtime_api::NativeResult;
use oxide_types::object::JsObject;

use crate::bindings::{apply_binding_table, BindEnv};
use crate::vm::Vm;

/// `__moduleWaitAll` 原生入口：委托 `Vm::module_wait_all`（聚合 gate，见 promise 模块）。
fn module_wait_all(vm: &mut Vm, args: &[u8]) -> NativeResult {
    vm.module_wait_all(args)
}

/// 模块求值 / 命名空间内部辅助绑定表（import 实现；非 JS 标准全局，下划线开头避免撞名）。
///
/// 新建 Vm 路径（`bind_global`）与 global 脏重建路径（`bind_global_module_helpers`）
/// 共用本表。脏重建路径只补这张表：其余普通全局函数由 `bind_global_functions` 绑定，
/// 不在此重复，避免 global 上同名属性被 push 两次。
const MODULE_HELPER_BINDINGS: [(&str, *const (), u8); 15] = [
    ("__moduleObject", oxide_builtins::module::module_object::<crate::vm::Vm> as *const (), 0),
    (
        "__modulePreRegister",
        oxide_builtins::module::module_pre_register::<crate::vm::Vm> as *const (),
        3,
    ),
    ("__moduleSet", oxide_builtins::module::module_set::<crate::vm::Vm> as *const (), 3),
    (
        "__moduleSetCell",
        oxide_builtins::module::module_set_cell::<crate::vm::Vm> as *const (),
        3,
    ),
    (
        "__moduleSetReexport",
        oxide_builtins::module::module_set_reexport::<crate::vm::Vm> as *const (),
        5,
    ),
    ("__moduleAlias", oxide_builtins::module::module_alias::<crate::vm::Vm> as *const (), 3),
    ("__moduleGet", oxide_builtins::module::module_get::<crate::vm::Vm> as *const (), 2),
    (
        "__moduleLinkGet",
        oxide_builtins::module::module_link_get::<crate::vm::Vm> as *const (),
        2,
    ),
    ("__moduleStar", oxide_builtins::module::module_star::<crate::vm::Vm> as *const (), 3),
    ("__moduleSeal", oxide_builtins::module::module_seal::<crate::vm::Vm> as *const (), 1),
    ("__moduleEval", oxide_builtins::module::module_eval::<crate::vm::Vm> as *const (), 1),
    (
        "__moduleDeferObject",
        oxide_builtins::module::module_defer_object::<crate::vm::Vm> as *const (),
        3,
    ),
    ("__moduleData", oxide_builtins::module::module_data::<crate::vm::Vm> as *const (), 2),
    (
        "__moduleSourceObject",
        oxide_builtins::module::module_source_object::<crate::vm::Vm> as *const (),
        0,
    ),
    ("__moduleWaitAll", module_wait_all as *const (), 0),
];

/// global 上 escape/URI 一族普通函数（`bind_global_functions` 也绑这 6 个，脏重建路径
/// 只走 `bind_global_functions`，新建 Vm 路径经 `bind_global` 绑定）。
const URI_ESCAPE_BINDINGS: [(&str, *const (), u8); 6] = [
    ("escape", oxide_builtins::global::js_escape::<crate::vm::Vm> as *const (), 1),
    ("unescape", oxide_builtins::global::js_unescape::<crate::vm::Vm> as *const (), 1),
    ("encodeURI", oxide_builtins::global::encode_uri::<crate::vm::Vm> as *const (), 1),
    ("decodeURI", oxide_builtins::global::decode_uri::<crate::vm::Vm> as *const (), 1),
    (
        "encodeURIComponent",
        oxide_builtins::global::encode_uri_component::<crate::vm::Vm> as *const (),
        1,
    ),
    (
        "decodeURIComponent",
        oxide_builtins::global::decode_uri_component::<crate::vm::Vm> as *const (),
        1,
    ),
];

/// global 尾部普通函数（`bind_global_functions` 也绑这 2 个，同上）。
const GLOBAL_TAIL_BINDINGS: [(&str, *const (), u8); 2] = [
    ("eval", oxide_builtins::eval::eval::<crate::vm::Vm> as *const (), 1),
    (
        "structuredClone",
        oxide_builtins::structured_clone::structured_clone_entry::<crate::vm::Vm> as *const (),
        1,
    ),
];

/// 把模块求值辅助（`__module*`）绑定到 global。global 脏重建后 global 是空对象，
/// 这些辅助只在 `bind_global` 与本函数里，`bind_global_functions` 不覆盖，必须单独补绑。
pub fn bind_global_module_helpers(env: BindEnv<'_>, global: &mut JsObject) {
    apply_binding_table(env, global, &MODULE_HELPER_BINDINGS);
}

/// 把普通全局函数（`escape`、`eval`、`structuredClone` 等）与模块辅助绑定到 global。
///
/// 新建 Vm 路径专用：`bind_global_functions` 不在本路径调用，故 escape/URI/eval/
/// structuredClone 这 8 个名字在此绑定一次。属性顺序与历史一致：escape/URI 6 个、
/// 模块辅助 15 个、eval 与 structuredClone。
pub fn bind_global(env: BindEnv<'_>, global: &mut JsObject) {
    apply_binding_table(env, global, &URI_ESCAPE_BINDINGS);
    apply_binding_table(env, global, &MODULE_HELPER_BINDINGS);
    apply_binding_table(env, global, &GLOBAL_TAIL_BINDINGS);
}
