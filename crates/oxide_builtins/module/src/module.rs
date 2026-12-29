//! 模块命名空间与求值辅助（import 实现内部用，非 JS 可见标准 API）。
//!
//! 命名约定 `__module*`：由编译器模块 prelude 发出（`lookup_or_builtin` 解析为全局槽，
//! VM 在 frame push 时从 global 对象取回 native 函数）。依赖模块先整体求值并返回
//! 命名空间对象，导入方从中读取导出值；依赖含可重赋导出时命名/默认导入经
//! `__moduleGet` 活读，被捕获导出由 `__moduleSetCell` 挂共享 cell。
//! source-phase / defer 语义留待后续轮次。

use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api::error::BuiltinError;
use oxide_runtime_api::module_ns::{
    entry_index, install_ns_table, ns_attrs, ns_table_ptr, push_entry, push_uninitialized_entry,
    push_var_initialized_entry, DeferredNsState, ModuleNsOrigin, ModuleNsState, ModuleNsTable, TO_STRING_TAG_SYMBOL_ID,
};
use oxide_runtime_api::{recv_reg, to_string, ModuleRecord, ModuleStatus, NativeResult, VmHost};
use oxide_types::object::{JsObject, PropAttributes, PropMetaEntry};
use oxide_types::private_key::encode_symbol_key;
use oxide_types::value::JsValue;

fn type_error<H: VmHost>(vm: &mut H, msg: &str) -> NativeResult {
    NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, msg))
}

/// `__modulePreRegister(ns, name, var_like)`：live 模块在 body 求值前预注册静态导出名。
///
/// # 步骤
/// 1. 校验 ns 为 module namespace 对象，取导出名的 interned 键。
/// 2. 无表时分配；键已有条目时 no-op（幂等）。
/// 3. 经瞬态可扩展窗口在 ns 上定义真实数据属性 `undefined`（可写可枚举不可配置）。
/// 4. 追加条目：`var_like` 为真（var/函数类导出，属 `VarScopedDeclarations`）时
///    初始化为 undefined；否则保持未初始化（lexical/class 的 TDZ）。随后按规范顺序
///    重排导出键。
///
/// # 副作用
/// - 在 ns 上定义真实属性槽、挂载/扩展条目表，并重排 `[[OwnPropertyKeys]]` 顺序。
pub fn module_pre_register<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 4 {
        return type_error(vm, "__modulePreRegister: 3 arguments required");
    }
    let ns_val = vm.reg(args[1]);
    let ns_ptr = match vm.checked_object_ptr(ns_val, "__modulePreRegister: target is not an object") {
        Ok(Some(p)) => p,
        Ok(None) => return type_error(vm, "__modulePreRegister: target is not an object"),
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    let name_val = vm.reg(args[2]);
    let name_si = vm.property_key_si(name_val);
    let var_like = oxide_runtime_api::to_boolean(vm.reg(args[3]));
    let obj = unsafe { &mut *ns_ptr };
    if !obj.is_module_namespace() {
        return type_error(vm, "__modulePreRegister: target is not a module namespace");
    }
    match prereg_entry(vm, obj, name_si, var_like) {
        Ok(()) => NativeResult::Ok(JsValue::undefined()),
        Err(e) => NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    }
}

/// 预注册单名：幂等（已有条目 no-op），瞬态可扩展窗口定义真实槽并追加条目。
fn prereg_entry<H: VmHost>(vm: &mut H, obj: &mut JsObject, name_si: u32, var_like: bool) -> Result<(), BuiltinError> {
    // 幂等：同名条目已存在时不再定义真实槽或重复入表。
    let existing = ns_table_ptr(obj);
    let eidx = if existing.is_null() {
        None
    } else {
        unsafe { entry_index(&*existing, name_si) }
    };
    if eidx.is_some() {
        return Ok(());
    }

    // 导出定义窗口：同 module_set，窗口内不运行 JS，错误路径先复位扩展性。
    obj.set_extensible(true);
    let result = vm.define_data_property(obj, name_si, JsValue::undefined(), ns_attrs());
    obj.set_extensible(false);
    result?;

    let table = if existing.is_null() { install_ns_table(obj) } else { existing };
    if var_like {
        push_var_initialized_entry(table, name_si);
    } else {
        push_uninitialized_entry(table, name_si);
    }
    oxide_builtins_core::object::sort_namespace_exports(vm, obj);
    Ok(())
}

/// `__moduleObject()`：创建模块命名空间对象（null 原型，带 @@toStringTag Symbol 键）。
///
/// # 副作用
/// - 对象创建起即标记 module namespace exotic 并置 non-extensible：导出定义由
///   `module_set`/`module_star` 的瞬态可扩展窗口旁路，其余写/定义一律拒绝。
pub fn module_object<H: VmHost>(vm: &mut H, _args: &[u8]) -> NativeResult {
    let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::null()));
    let tag_si = encode_symbol_key(vm.realm_id(), TO_STRING_TAG_SYMBOL_ID);
    let tag_val = vm.new_string("Module");
    let obj_ref = unsafe { &mut *obj };
    if let Err(e) = vm.define_data_property(obj_ref, tag_si, tag_val, PropAttributes::new(false, false, false)) {
        return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string()));
    }
    obj_ref.set_module_namespace(true);
    obj_ref.set_extensible(false);
    NativeResult::Ok(JsValue::from_js_object(obj))
}

/// 写入命名空间导出：命中条目则更新活值、真实属性槽与来源身份；否则经瞬态可扩展
/// 窗口定义真实属性槽，并在 ns 有条目表时追加条目。
///
/// # 边界与前提
/// - `Cell` 条目 no-op：被捕获导出的活值由共享 cell 承载，直接写槽会与 cell 分裂。
/// - 条目存在但真实槽缺失（歧义省略后显式导出重新定义）：落新键定义路径补回槽。
///
/// # 副作用
/// - 修改条目表状态/来源身份与 ns 属性槽；新键或删槽重定义时重排
///   `[[OwnPropertyKeys]]` 顺序。
fn set_export<H: VmHost>(
    vm: &mut H, obj: &mut JsObject, name_si: u32, value: JsValue, origin: ModuleNsOrigin,
) -> Result<(), BuiltinError> {
    let table = ns_table_ptr(obj);
    let existing = if table.is_null() {
        None
    } else {
        // SAFETY: table 归本 ns 对象持有，生命周期见 `module_ns_export`。
        unsafe { entry_index(&*table, name_si) }
    };

    // Cell 条目 no-op：被捕获导出的活值由共享 cell 承载，写槽会与 cell 分裂。
    if let Some(idx) = existing {
        // SAFETY: idx 来自刚完成的表内查找，仍在界内。
        if matches!(unsafe { &(&(*table).entries)[idx].state }, ModuleNsState::Cell(_)) {
            return Ok(());
        }
    }

    // 条目已存在且真实槽仍在：原地更新活值/来源，键集不变无需重排。
    if let Some(idx) = existing {
        if let Some(pos) = vm.get_own_property_slot(obj, name_si) {
            obj.set_prop_at(pos, value);
            // SAFETY: idx 来自刚完成的表内查找，仍在界内。
            unsafe {
                (&mut (*table).entries)[idx].origin = origin;
                (&mut (*table).entries)[idx].state = ModuleNsState::Value { value, initialized: true };
            }
            return Ok(());
        }
        // 歧义省略删槽后显式导出重新定义：落下方定义路径补回真实槽。
    }

    // 导出定义窗口：命名空间创建起不可扩展，定义新导出须瞬态放开扩展性。窗口内
    // 不运行 JS，无可观察副作用；错误路径先复位以维持 non-extensible 不变式。
    obj.set_extensible(true);
    let result = vm.define_data_property(obj, name_si, value, ns_attrs());
    obj.set_extensible(false);
    result?;

    let mut table = ns_table_ptr(obj);
    if table.is_null() {
        table = install_ns_table(obj);
    }
    if let Some(idx) = existing {
        // SAFETY: idx 来自刚完成的表内查找；重定义后同步条目，勿重复入表。
        unsafe {
            (&mut (*table).entries)[idx].origin = origin;
            (&mut (*table).entries)[idx].state = ModuleNsState::Value { value, initialized: true };
        }
    } else {
        push_entry(table, name_si, origin, ModuleNsState::Value { value, initialized: true });
    }
    // 每次键集变化后重排：自导入在 body 内即可见有序的 [[OwnPropertyKeys]]。
    oxide_builtins_core::object::sort_namespace_exports(vm, obj);
    Ok(())
}

/// 从命名空间属性表移除一个导出槽（歧义省略用），保留其余字符串与 Symbol 键及其
/// 描述符。
///
/// # 注意事项
/// - 命名空间导出属性为 non-configurable，本函数不经 `[[Delete]]`，直接重建属性表
///   以同时保住 `@@toStringTag` Symbol 键。
fn remove_export_slot<H: VmHost>(vm: &mut H, obj: &mut JsObject, name_si: u32) {
    let mut retained: Vec<(u32, JsValue, Option<PropMetaEntry>)> = oxide_builtins_core::object::walk_own_keys(vm, obj)
        .into_iter()
        .filter(|(si, _)| *si != name_si)
        .map(|(si, pos)| (si, obj.get_prop_at(pos), obj.prop_meta_at(pos)))
        .collect();
    let symbols: Vec<(u32, JsValue, Option<PropMetaEntry>)> =
        oxide_builtins_core::object::walk_own_symbol_keys(vm, obj)
            .into_iter()
            .map(|(si, pos)| (si, obj.get_prop_at(pos), obj.prop_meta_at(pos)))
            .collect();
    obj.set_shape_id(EMPTY_SHAPE_ID);
    obj.clear_props();
    for (si, value, meta) in retained.drain(..).chain(symbols) {
        let shape = vm.make_shape(obj.shape_id(), si);
        obj.set_shape_id(shape);
        let pos = obj.push_prop(value);
        if let Some(meta) = meta {
            if meta.is_accessor {
                obj.set_accessor_meta(pos, meta.get, meta.set, meta.attributes);
            } else {
                obj.set_data_meta(pos, meta.attributes);
            }
        }
    }
    obj.bump_generation();
}

/// `__moduleSet(ns, name, value)`：在命名空间上定义或更新本地导出属性。
///
/// # 副作用
/// - 同 `set_export`；本地导出来源身份恒为 `Local`，覆盖先前 star 条目时复位来源。
pub fn module_set<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    module_set_inner(vm, args, "__moduleSet")
}

/// `__moduleRegSet(ns, name, value)`：记录协议的导出注册，行为同 `module_set`。
pub fn module_reg_set<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    module_set_inner(vm, args, "__moduleRegSet")
}

fn module_set_inner<H: VmHost>(vm: &mut H, args: &[u8], label: &str) -> NativeResult {
    if args.len() < 4 {
        return type_error(vm, &format!("{label}: 3 arguments required"));
    }
    let ns_val = vm.reg(args[1]);
    let ns_ptr = match vm.checked_object_ptr(ns_val, &format!("{label}: target is not an object")) {
        Ok(Some(p)) => p,
        Ok(None) => return type_error(vm, &format!("{label}: target is not an object")),
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    let name_val = vm.reg(args[2]);
    let value = vm.reg(args[3]);
    let name_si = vm.property_key_si(name_val);
    let obj = unsafe { &mut *ns_ptr };
    if let Err(e) = set_export(vm, obj, name_si, value, ModuleNsOrigin::Local) {
        return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string()));
    }
    NativeResult::Ok(JsValue::undefined())
}

/// `__moduleSetCell(ns, name, cell_idx)`：把导出条目挂到模块顶层帧的共享 cell。
///
/// # 步骤
/// 1. 校验 ns 为 module namespace 且已有条目表与同名条目（预注册保证存在）。
/// 2. 取当前字节码帧第 `cell_idx` 个 cell（`VmHost::module_frame_cell`）。
/// 3. 条目状态置 `Cell`，并把真实槽值同步为 cell 当前值一次。
///
/// # 边界与前提
/// - 条目必须已预注册；无表、条目未命中或 cell 缺失均抛 TypeError，不静默退化。
/// - `cell_idx` 来自 emit 期捕获索引，同一模块顶层帧内稳定。
///
/// # 副作用
/// - 修改条目表状态与 ns 真实槽值；后续活值由共享 cell 承载。
pub fn module_set_cell<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    module_set_cell_inner(vm, args, "__moduleSetCell")
}

/// `__moduleRegSetCell(ns, name, cell_idx)`：记录协议的 cell 导出注册，行为同
/// `module_set_cell`。
pub fn module_reg_set_cell<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    module_set_cell_inner(vm, args, "__moduleRegSetCell")
}

fn module_set_cell_inner<H: VmHost>(vm: &mut H, args: &[u8], label: &str) -> NativeResult {
    if args.len() < 4 {
        return type_error(vm, &format!("{label}: 3 arguments required"));
    }
    let ns_val = vm.reg(args[1]);
    let ns_ptr = match vm.checked_object_ptr(ns_val, &format!("{label}: target is not an object")) {
        Ok(Some(p)) => p,
        Ok(None) => return type_error(vm, &format!("{label}: target is not an object")),
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    let name_val = vm.reg(args[2]);
    let name_si = vm.property_key_si(name_val);
    let cell_idx = oxide_runtime_api::to_int32(vm.reg(args[3])) as u32;
    let obj = unsafe { &mut *ns_ptr };
    if !obj.is_module_namespace() {
        return type_error(vm, &format!("{label}: target is not a module namespace"));
    }
    let table = ns_table_ptr(obj);
    if table.is_null() {
        return type_error(vm, &format!("{label}: export is not registered"));
    }
    // SAFETY: table 归本 ns 对象持有，生命周期见 `module_ns_export`。
    let Some(idx) = (unsafe { entry_index(&*table, name_si) }) else {
        return type_error(vm, &format!("{label}: export is not registered"));
    };
    let Some(cell) = vm.module_frame_cell(cell_idx) else {
        return type_error(vm, &format!("{label}: cell is not available"));
    };
    // SAFETY: cell 由 alloc_cell 分配并登记，参与 mark-sweep、full_reset 收尾兜底。
    let value = unsafe { (*cell).value };
    // SAFETY: idx 来自刚完成的表内查找，仍在界内。
    unsafe {
        (&mut (*table).entries)[idx].state = ModuleNsState::Cell(cell);
    }
    // 真实槽同步一次 cell 当前值：条目表是活值权威，槽仅保留存在性与占位。
    if let Some(pos) = vm.get_own_property_slot(obj, name_si) {
        obj.set_prop_at(pos, value);
    }
    NativeResult::Ok(JsValue::undefined())
}

/// `__moduleSetReexport(ns, name, value, dep_path, imported)`：注册显式再导出
/// （`export { x } from` / `export * as ns from` / 导入绑定再导出），记录跨模块
/// 来源身份 `(dep_path, imported)`，使同一绑定经不同路径转发时来源 token 相等。
///
/// # 副作用
/// - 同 `module_set`；ns 无条目表时惰性安装，来源标为 `direct` 再导出。
pub fn module_set_reexport<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    module_set_reexport_inner(vm, args, "__moduleSetReexport")
}

/// `__moduleRegSetReexport(ns, name, value, dep_path, imported)`：记录协议的再导出
/// 注册，行为同 `module_set_reexport`；依赖路径原样入池，不再次归一。
pub fn module_reg_set_reexport<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    module_set_reexport_inner(vm, args, "__moduleRegSetReexport")
}

fn module_set_reexport_inner<H: VmHost>(vm: &mut H, args: &[u8], label: &str) -> NativeResult {
    if args.len() < 6 {
        return type_error(vm, &format!("{label}: 5 arguments required"));
    }
    let ns_val = vm.reg(args[1]);
    let ns_ptr = match vm.checked_object_ptr(ns_val, &format!("{label}: target is not an object")) {
        Ok(Some(p)) => p,
        Ok(None) => return type_error(vm, &format!("{label}: target is not an object")),
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    let name_val = vm.reg(args[2]);
    let value = vm.reg(args[3]);
    let path_val = vm.reg(args[4]);
    let imported_val = vm.reg(args[5]);
    let name_si = vm.property_key_si(name_val);
    let Some(dep_path) = vm.lookup_str(path_val) else {
        return type_error(vm, &format!("{label}: module path is not a string"));
    };
    let Some(imported) = vm.lookup_str(imported_val) else {
        return type_error(vm, &format!("{label}: imported name is not a string"));
    };
    let obj = unsafe { &mut *ns_ptr };
    if !obj.is_module_namespace() {
        return type_error(vm, "__moduleSetReexport: target is not a module namespace");
    }
    if ns_table_ptr(obj).is_null() {
        install_ns_table(obj);
    }
    let path_id = vm.perm_intern(&dep_path);
    let binding_id = vm.perm_intern(&imported);
    let origin = ModuleNsOrigin::Reexport {
        path_id,
        binding_id,
        direct: true,
    };
    if let Err(e) = set_export(vm, obj, name_si, value, origin) {
        return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string()));
    }
    NativeResult::Ok(JsValue::undefined())
}

/// `__moduleAlias(ns, name, fallback)`：自别名收尾刷新用。命名空间存在该导出时
/// 返回其值，否则返回传入的 `fallback`（不抛错）：star 未提供该名时占位值原样
/// 保留，与现行「星号未提供该名时静默 undefined」行为一致。
///
/// # 边界与前提
/// - 命名空间无该导出时不抛错（区别于 `__moduleGet` 的 TypeError 与
///   `__moduleLinkGet` 的 SyntaxError），缺失臂返回 `fallback` 原值。
///
/// # 副作用
/// - 无：只读命名空间属性，不修改条目表。
pub fn module_alias<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 4 {
        return type_error(vm, "__moduleAlias: 3 arguments required");
    }
    let ns_val = vm.reg(args[1]);
    let ns_ptr = match vm.checked_object_ptr(ns_val, "__moduleAlias: target is not an object") {
        Ok(Some(p)) => p,
        Ok(None) => return type_error(vm, "__moduleAlias: target is not an object"),
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    let name_val = vm.reg(args[2]);
    let name_si = vm.property_key_si(name_val);
    let fallback = vm.reg(args[3]);
    let obj = unsafe { &*ns_ptr };
    if vm.get_own_property_slot(obj, name_si).is_some() {
        match vm.ordinary_get(obj, name_si, ns_val) {
            Ok(v) => NativeResult::Ok(v),
            Err(e) => NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
        }
    } else {
        NativeResult::Ok(fallback)
    }
}

/// `__moduleGet(ns, name)`：读取命名空间导出属性。
pub fn module_get<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return type_error(vm, "__moduleGet: 2 arguments required");
    }
    module_get_inner(vm, vm.reg(args[1]), vm.reg(args[2]))
}

/// `~source~` 哨兵读点的 ModuleSource 对象缓存：按来源模块路径查记录，未命中
/// 构造新对象并写回记录（记录缺失建 Linking 记录，与 `__moduleMeta` 同款），
/// 同一来源多次读取恒同对象。
fn cached_module_source_object<H: VmHost>(vm: &mut H, source_path: &str) -> NativeResult {
    if let Some(record) = vm.get_module_record(source_path) {
        if let Some(obj) = record.source_object {
            return NativeResult::Ok(obj);
        }
    }
    let obj = match module_source_object(vm, &[]) {
        NativeResult::Ok(v) => v,
        other => return other,
    };
    let mut record = vm.get_module_record(source_path).unwrap_or(ModuleRecord {
        namespace: JsValue::undefined(),
        error: None,
        export_names: Vec::new(),
        status: ModuleStatus::Linking,
        import_meta: None,
        source_object: None,
        declared_exports: Vec::new(),
    });
    record.source_object = Some(obj);
    vm.set_module_record(source_path, record);
    NativeResult::Ok(obj)
}

/// `__moduleGetPath(path, name)`：按模块路径活读导出。声明表链解析到属主后
/// 读属主命名空间条目：未初始化按 TDZ 抛 ReferenceError，无命中 SyntaxError；
/// 属主命名空间无槽（未建或条目表无名）时按声明表判定，声明过即 TDZ。
/// 嵌套函数帧与顶层活读共用此入口。
pub fn module_get_path<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return type_error(vm, "__moduleGetPath: 2 arguments required");
    }
    let path = to_string(vm.reg(args[1]));
    let name = to_string(vm.reg(args[2]));
    let owner = match resolve_declared_chain(vm, &path, &name, &mut Vec::new()) {
        Ok(Some(owner)) => owner,
        Ok(None) => {
            // `~source~` 哨兵名链无解析：来源模块自身即绑定目标，返回其 ModuleSource 对象。
            if name == oxide_types::MODULE_SOURCE_BINDING {
                return cached_module_source_object(vm, &path);
            }
            return NativeResult::Err(oxide_runtime_api::error::create_syntax_error(
                vm,
                "requested module export is not exported",
            ));
        }
        Err(e) => return NativeResult::Err(e),
    };
    // source-phase `~source~` 绑定：值为来源模块的 ModuleSource 对象。读导入方
    // （原 path）命名空间槽，与命名空间 [[Get]] 读同一对象（保身份相等）；
    // 槽缺失按来源模块路径缓存兜底，同一来源多次读取恒同对象。
    if owner.1 == oxide_types::MODULE_SOURCE_BINDING {
        if let Some(record) = vm.get_module_record(&path) {
            if record.namespace.is_object() {
                let obj = unsafe { &*record.namespace.as_js_object_ptr() };
                let name_val = vm.new_string(&name);
                let name_si = vm.property_key_si(name_val);
                if let Some(pos) = vm.get_own_property_slot(obj, name_si) {
                    return NativeResult::Ok(obj.get_prop_at(pos));
                }
            }
        }
        return cached_module_source_object(vm, &owner.0);
    }
    // star-as `~namespace~` 绑定：值为来源模块的命名空间对象。
    if owner.1 == oxide_types::MODULE_NAMESPACE_BINDING {
        if let Some(rec) = vm.get_module_record(&owner.0) {
            if rec.namespace.is_object() {
                return NativeResult::Ok(rec.namespace);
            }
        }
    }
    let Some(record) = vm.get_module_record(&owner.0) else {
        return NativeResult::Err(oxide_runtime_api::error::create_syntax_error(
            vm,
            "requested module export is not exported",
        ));
    };
    let ns = record.namespace;
    if !ns.is_object() {
        return NativeResult::Err(module_tdz_or_missing(vm, &record, &owner));
    }
    let obj = unsafe { &*ns.as_js_object_ptr() };
    let name_val = vm.new_string(&owner.1);
    let name_si = vm.property_key_si(name_val);
    match oxide_runtime_api::module_ns::module_ns_export(obj, name_si) {
        Some(oxide_runtime_api::module_ns::ModuleNsQuery::Initialized(v)) => NativeResult::Ok(v),
        Some(oxide_runtime_api::module_ns::ModuleNsQuery::Uninitialized) => {
            NativeResult::Err(oxide_runtime_api::error::create_from_text(
                vm,
                &format!("ReferenceError: {}", oxide_runtime_api::module_ns::NS_UNINITIALIZED_MESSAGE),
            ))
        }
        None => match vm.get_own_property_slot(obj, name_si) {
            Some(pos) => NativeResult::Ok(obj.get_prop_at(pos)),
            None => NativeResult::Err(module_tdz_or_missing(vm, &record, &owner)),
        },
    }
}

/// 命名空间无槽（记录在场但命名空间未建或条目表无名）时的判定：声明表命中属主
/// 绑定名（含 star 条目）按 TDZ 抛 ReferenceError（声明执行前读），否则按非导出
/// 抛 SyntaxError。
fn module_tdz_or_missing<H: VmHost>(vm: &mut H, record: &ModuleRecord, owner: &(String, String)) -> JsValue {
    let declared = record
        .declared_exports
        .iter()
        .any(|(exported, _, _, _)| exported == &owner.1 || exported == "*");
    if declared {
        oxide_runtime_api::error::create_from_text(
            vm,
            &format!("ReferenceError: {}", oxide_runtime_api::module_ns::NS_UNINITIALIZED_MESSAGE),
        )
    } else {
        oxide_runtime_api::error::create_syntax_error(vm, "requested module export is not exported")
    }
}

fn module_get_inner<H: VmHost>(vm: &mut H, ns_val: JsValue, name_val: JsValue) -> NativeResult {
    let ns_ptr = match vm.checked_object_ptr(ns_val, "__moduleGet: target is not an object") {
        Ok(Some(p)) => p,
        Ok(None) => return type_error(vm, "__moduleGet: target is not an object"),
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    let name_si = vm.property_key_si(name_val);
    let obj = unsafe { &*ns_ptr };
    // 模块命名空间 exotic Get：未导出属性抛 TypeError（而非 undefined）。
    if vm.get_own_property_slot(obj, name_si).is_none() {
        return type_error(vm, "__moduleGet: requested export is not exported");
    }
    match vm.ordinary_get(obj, name_si, ns_val) {
        Ok(v) => NativeResult::Ok(v),
        Err(e) => NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    }
}

/// `__moduleLinkGet(ns, name)`：import 绑定初始化（链接期语义）。
/// 与 `__moduleGet` 的区别：缺失导出抛 SyntaxError（模块声明实例化期的
/// 绑定解析错误），而非命名空间访问的 TypeError。命中时直读属性槽值，
/// 不走命名空间 exotic get：环回祖先的未初始化条目（TDZ）在链接期不抛，
/// 活值与 TDZ 语义由读取点（`__moduleGet`）承担。
pub fn module_link_get<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return type_error(vm, "__moduleLinkGet: 2 arguments required");
    }
    let ns_val = vm.reg(args[1]);
    let ns_ptr = match vm.checked_object_ptr(ns_val, "__moduleLinkGet: target is not an object") {
        Ok(Some(p)) => p,
        Ok(None) => return type_error(vm, "__moduleLinkGet: target is not an object"),
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    let name_val = vm.reg(args[2]);
    let name_si = vm.property_key_si(name_val);
    let obj = unsafe { &*ns_ptr };
    let Some(pos) = vm.get_own_property_slot(obj, name_si) else {
        // 条目缺失（star 歧义剔除、star 未复制等）：沿声明表链解析属主，读属主
        // 命名空间条目快照。第三参为所属模块路径（发射期已知）。
        if args.len() >= 4 {
            let path = to_string(vm.reg(args[3]));
            if let Ok(Some((owner_path, owner_name))) =
                resolve_declared_chain(vm, &path, &to_string(name_val), &mut Vec::new())
            {
                if let Some(owner_record) = vm.get_module_record(&owner_path) {
                    let owner_ns = owner_record.namespace;
                    if owner_ns.is_object() {
                        let owner_obj = unsafe { &*owner_ns.as_js_object_ptr() };
                        let owner_name_val = vm.new_string(&owner_name);
                        let owner_si = vm.property_key_si(owner_name_val);
                        if let Some(owner_pos) = vm.get_own_property_slot(owner_obj, owner_si) {
                            return NativeResult::Ok(owner_obj.get_prop_at(owner_pos));
                        }
                    }
                }
            }
        }
        return NativeResult::Err(oxide_runtime_api::error::create_syntax_error(
            vm,
            "requested module export is not exported",
        ));
    };
    let v = obj.get_prop_at(pos);
    NativeResult::Ok(v)
}

/// 取 src 命名空间某导出名的来源身份。
///
/// # 边界与前提
/// - src 条目表命中且来源为 `Reexport`：沿用其 `(模块, 绑定)`，`direct` 归一为
///   false（经 star 复制到 dst 的是间接提供）。
/// - 其余（无表 / `Local` / 条目缺失）：回退 `(src_path_id, name_si)`。只声明本地
///   导出的源不建条目表，回退 token 使不同源的同名本地导出身份不同。
fn star_source_origin(src: &JsObject, name_si: u32, src_path_id: u32) -> ModuleNsOrigin {
    let table = ns_table_ptr(src);
    if !table.is_null() {
        // SAFETY: table 归 src 持有，生命周期见 `module_ns_export`。
        if let Some(idx) = unsafe { entry_index(&*table, name_si) } {
            // SAFETY: idx 来自刚完成的表内查找，仍在界内。
            if let ModuleNsOrigin::Reexport { path_id, binding_id, .. } = unsafe { (&(*table).entries)[idx].origin } {
                return ModuleNsOrigin::Reexport {
                    path_id,
                    binding_id,
                    direct: false,
                };
            }
        }
    }
    ModuleNsOrigin::Reexport {
        path_id: src_path_id,
        binding_id: name_si,
        direct: false,
    }
}

/// `__moduleStar(dst, src, src_path)`：把 src 命名空间的可枚举导出（除 default）
/// 复制到 dst，并按来源身份解析同名冲突。
///
/// # 步骤
/// 1. 每个 src 导出名取来源 `(模块, 绑定)`；`default` 跳过。
/// 2. dst 条目为 `Ambiguous`：恒跳过（一旦歧义恒省略）。
/// 3. dst 条目为显式导出（`Local` / direct `Reexport`）：显式恒胜，跳过。
/// 4. dst 条目为间接 `Reexport`：`(模块, 绑定)` 相同则保留；不同则删槽并记
///    `Ambiguous`。
/// 5. dst 无条目：真实槽已存在视为显式导出跳过；否则复制槽并记间接来源。
///
/// # 副作用
/// - 在 dst 上定义/删除真实属性槽，惰性安装条目表，并按规范顺序重排导出键。
pub fn module_star<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 4 {
        return type_error(vm, "__moduleStar: 3 arguments required");
    }
    let dst_val = vm.reg(args[1]);
    let src_val = vm.reg(args[2]);
    let src_path_val = vm.reg(args[3]);
    let dst_ptr = match vm.checked_object_ptr(dst_val, "__moduleStar: target is not an object") {
        Ok(Some(p)) => p,
        Ok(None) => return type_error(vm, "__moduleStar: target is not an object"),
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    let src_ptr = match vm.checked_object_ptr(src_val, "__moduleStar: source is not an object") {
        Ok(Some(p)) => p,
        Ok(None) => return type_error(vm, "__moduleStar: source is not an object"),
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    let Some(src_path) = vm.lookup_str(src_path_val) else {
        return type_error(vm, "__moduleStar: source path is not a string");
    };
    let src_path_id = vm.perm_intern(&src_path);
    let src = unsafe { &*src_ptr };
    let default_si = vm.perm_intern("default");
    let keys = oxide_builtins_core::object::walk_own_keys(vm, src);
    let dst = unsafe { &mut *dst_ptr };
    for (name_si, pos) in keys {
        if name_si == default_si {
            continue;
        }
        let src_origin = star_source_origin(src, name_si, src_path_id);
        // live dst：star 复制的新导出名须一并入表，否则活值读/枚举看不到条目。
        let dst_table = ns_table_ptr(dst);
        let dst_idx = if dst_table.is_null() {
            None
        } else {
            unsafe { entry_index(&*dst_table, name_si) }
        };
        match dst_idx {
            Some(idx) => {
                // SAFETY: idx 来自刚完成的表内查找，仍在界内。
                let dst_entries: &[oxide_runtime_api::module_ns::ModuleNsEntry] = unsafe { &(*dst_table).entries };
                let dst_entry = unsafe { dst_entries.get_unchecked(idx) };
                let dst_origin = dst_entry.origin;
                let dst_uninit = matches!(&dst_entry.state, ModuleNsState::Value { initialized: false, .. });
                match dst_origin {
                    ModuleNsOrigin::Ambiguous => continue,
                    // 预注册占位的未初始化 Local 条目（环回 PreregPath / 环回模块
                    // 提前预注册）：star 来源填活值并记来源身份，读点经链解析。
                    ModuleNsOrigin::Local if dst_uninit => {
                        let value = src.get_prop_at(pos);
                        unsafe {
                            (&mut (*dst_table).entries)[idx].origin = src_origin;
                            (&mut (*dst_table).entries)[idx].state = ModuleNsState::Value { value, initialized: true };
                        }
                        if let Some(slot) = vm.get_own_property_slot(dst, name_si) {
                            dst.set_prop_at(slot, value);
                        }
                    }
                    ModuleNsOrigin::Local | ModuleNsOrigin::Reexport { direct: true, .. } => continue,
                    ModuleNsOrigin::Reexport { path_id, binding_id, .. } => {
                        let ModuleNsOrigin::Reexport {
                            path_id: sp, binding_id: sb, ..
                        } = src_origin
                        else {
                            continue;
                        };
                        if path_id == sp && binding_id == sb {
                            continue;
                        }
                        // 不同绑定同名：删除导出槽并记歧义哨兵，清空可回收的活值边。
                        remove_export_slot(vm, dst, name_si);
                        // SAFETY: idx 仍指向本表条目，删除槽不改动条目表。
                        unsafe {
                            (&mut (*dst_table).entries)[idx].origin = ModuleNsOrigin::Ambiguous;
                            (&mut (*dst_table).entries)[idx].state = ModuleNsState::Value {
                                value: JsValue::undefined(),
                                initialized: false,
                            };
                        }
                    }
                }
            }
            None => {
                // 真实槽已存在但无条目：视为先前显式导出（本地导出不建表），显式恒胜。
                if vm.get_own_property_slot(dst, name_si).is_some() {
                    continue;
                }
                let value = src.get_prop_at(pos);
                let table = if dst_table.is_null() { install_ns_table(dst) } else { dst_table };
                // star 导出同 module_set：定义新导出走瞬态可扩展窗口，错误路径先复位。
                dst.set_extensible(true);
                let result = vm.define_data_property(dst, name_si, value, ns_attrs());
                dst.set_extensible(false);
                if let Err(e) = result {
                    return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string()));
                }
                // 快照语义：star 名立即视为已初始化。
                push_entry(table, name_si, src_origin, ModuleNsState::Value { value, initialized: true });
            }
        }
    }
    // star 复制后重排：直接导出与 star 导出的合并键序保持规范顺序。
    oxide_builtins_core::object::sort_namespace_exports(vm, dst);
    NativeResult::Ok(JsValue::undefined())
}

/// `__moduleSeal(ns)`：封冻命名空间（不可扩展）。
pub fn module_seal<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return type_error(vm, "__moduleSeal: 1 argument required");
    }
    let ns_val = vm.reg(args[1]);
    let ns_ptr = match vm.checked_object_ptr(ns_val, "__moduleSeal: target is not an object") {
        Ok(Some(p)) => p,
        Ok(None) => return type_error(vm, "__moduleSeal: target is not an object"),
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    let obj = unsafe { &mut *ns_ptr };
    obj.set_extensible(false);
    NativeResult::Ok(ns_val)
}

/// 从模块命名空间条目表读取字符串导出名快照，歧义条目不计入。
fn export_name_snapshot(table: &ModuleNsTable, lookup: impl Fn(u32) -> Option<String>) -> Vec<String> {
    table
        .entries
        .iter()
        .filter(|entry| !matches!(entry.origin, ModuleNsOrigin::Ambiguous))
        .filter_map(|entry| lookup(entry.name_si))
        .collect()
}

/// 读取模块命名空间的字符串导出名快照。
pub fn module_ns_export_snapshot<H: VmHost>(vm: &mut H, namespace: JsValue) -> Vec<String> {
    if !namespace.is_object() {
        return Vec::new();
    }
    // SAFETY: 调用方传入命名空间对象，条目表归该对象的 native_data 持有。
    let obj = unsafe { &*namespace.as_js_object_ptr() };
    let table = ns_table_ptr(obj);
    if table.is_null() {
        return Vec::new();
    }
    // SAFETY: table 指向该命名空间对象的条目表，读取期间不搬移。
    export_name_snapshot(unsafe { &*table }, |si| vm.perm_lookup(si).map(str::to_string))
}

/// 记录替换时携带 `import_meta` 字段：`__moduleMeta` 已把元数据对象持久化进既有
/// 记录，Linking/Evaluated/Error 各臂重写记录不得因替换丢失。
fn carry_import_meta<H: VmHost>(vm: &H, path: &str) -> Option<JsValue> {
    vm.get_module_record(path).and_then(|r| r.import_meta)
}

/// 记录替换时携带 `source_object` 字段：`~source~` 哨兵读点已把 ModuleSource
/// 对象按来源路径持久化进既有记录，各臂重写记录不得因替换丢失缓存。
fn carry_source_object<H: VmHost>(vm: &H, path: &str) -> Option<JsValue> {
    vm.get_module_record(path).and_then(|r| r.source_object)
}

/// 记录改写时继承声明表：链接期写入的表在 body 求值后仍须可用于链解析。
fn carry_declared_exports<H: VmHost>(vm: &H, path: &str) -> Vec<(String, String, String, String)> {
    vm.get_module_record(path).map(|r| r.declared_exports).unwrap_or_default()
}

/// `__moduleMeta(path)`：模块规范路径的 `import.meta` 元数据对象读写。首次调用
/// 懒建普通可扩展对象（`url` 属性为路径字符串）并写回模块记录持久化，同模块
/// 后续调用返回同一对象；记录不存在时建 Linking 记录携带元数据。
///
/// # 副作用
/// - 首次调用分配对象、定义 `url` 数据属性并写回模块记录（键 = path）。
pub fn module_meta<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return type_error(vm, "__moduleMeta: 1 argument required");
    }
    let path = to_string(vm.reg(args[1]));
    let mut record = vm.get_module_record(&path).unwrap_or(ModuleRecord {
        namespace: JsValue::undefined(),
        error: None,
        export_names: Vec::new(),
        status: ModuleStatus::Linking,
        import_meta: None,
        source_object: None,
        declared_exports: Vec::new(),
    });
    if let Some(meta) = record.import_meta {
        return NativeResult::Ok(meta);
    }
    // 懒建元数据对象：普通可扩展对象，url = 模块规范路径。
    let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::null()));
    let url_si = vm.perm_intern("url");
    let url_val = vm.new_string(&path);
    // SAFETY: obj 为本入口 alloc_object 刚分配的指针，写入期间无重入。
    let obj_ref = unsafe { &mut *obj };
    if let Err(e) = vm.define_data_property(obj_ref, url_si, url_val, PropAttributes::new(true, true, true)) {
        return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string()));
    }
    let meta = JsValue::from_js_object(obj);
    record.import_meta = Some(meta);
    vm.set_module_record(&path, record);
    NativeResult::Ok(meta)
}

/// `__moduleEval(fn, path)`：求值依赖模块（fn 为编译期 CREATE_CLOSURE 的函数对象，
/// path 为模块规范路径），返回其命名空间。有状态：per-module 状态按 path 键防双求值。
///
/// # 步骤
/// 1. 查 per-module 状态（按 path 键）：已求值先查记录，Error 原值重抛（保
///    sameValue 身份），否则返缓存命名空间（no-op）；启动中（capability promise）
///    已结算取结算值返命名空间（拒绝补状态盒与记录 Error），未结算返 promise
///    本体（调用方聚合 gate 据 async 标志 await 之，不重跑、不抛错）。
/// 2. 未求值：启动模块（`call_function_sync`，TLA 模块挂起返 promise、同步模块
///    返命名空间），置状态（pending 载 promise / evaluated 载命名空间），同步
///    抛错写记录 Error 且状态盒 evaluated=true，返返值。
///
/// # 副作用
/// - 调用前置「正在求值模块」标记为 `Some(fn)`、返回后还原（save/restore，嵌套
///   `__moduleEval` 安全）：deferred namespace 求值触发的 cyclic 守卫据此判自求值。
/// - 写 per-module 状态与模块记录（键 = path）。
pub fn module_eval<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return type_error(vm, "__moduleEval: 2 arguments required");
    }
    let fn_val = vm.reg(args[1]);
    let path_val = vm.reg(args[2]);
    if !fn_val.is_object() {
        return type_error(vm, "__moduleEval: target is not a function");
    }
    let ptr = fn_val.as_js_object_ptr();
    if ptr.is_null() || !unsafe { (*ptr).is_function() } {
        return type_error(vm, "__moduleEval: target is not a function");
    }
    let path = to_string(path_val);
    // 已求值：直接返缓存命名空间（no-op，防 hoisted TLA 模块与 deferred 模块
    // prelude 的双求值）。
    if let Some(state) = vm.get_module_eval_state(&path) {
        if state.evaluated {
            // 记录已 Error：原错误值重抛（保 sameValue 身份），状态盒不再取。
            if let Some(record) = vm.get_module_record(&path) {
                if record.status == ModuleStatus::Error {
                    if let Some(err) = record.error {
                        return NativeResult::Err(err);
                    }
                }
            }
            return NativeResult::Ok(state.namespace);
        }
        // 启动中：capability promise 已结算（调用方在聚合 gate 之后），取结算值；
        // 未结算（提升 TLA 模块互为依赖，先启动者尚未被外层 gate 排空）返 promise
        // 本体，调用方聚合 gate 据 async 标志 await 之——不重跑、不抛错。
        let promise = state.namespace;
        return match vm.promise_settled_value(promise) {
            Some((true, value)) => {
                vm.set_module_eval_state(&path, true, value);
                let export_names = module_ns_export_snapshot(vm, value);
                vm.set_module_record(
                    &path,
                    ModuleRecord {
                        namespace: value,
                        error: None,
                        export_names,
                        status: ModuleStatus::Evaluated,
                        import_meta: carry_import_meta(vm, &path),
                        source_object: carry_source_object(vm, &path),
                        declared_exports: carry_declared_exports(vm, &path),
                    },
                );
                NativeResult::Ok(value)
            }
            Some((false, reason)) => {
                let text = to_string(reason);
                let error = oxide_runtime_api::error::create_from_text(vm, &text.to_string());
                // 拒绝补状态盒 evaluated=true：记录与状态盒同写 Error，二次导入
                // 走缓存分支原值重抛。
                vm.set_module_eval_state(&path, true, JsValue::undefined());
                vm.set_module_record(
                    &path,
                    ModuleRecord {
                        namespace: JsValue::undefined(),
                        error: Some(error),
                        export_names: Vec::new(),
                        status: ModuleStatus::Error,
                        import_meta: carry_import_meta(vm, &path),
                        source_object: carry_source_object(vm, &path),
                        declared_exports: carry_declared_exports(vm, &path),
                    },
                );
                NativeResult::Err(error)
            }
            None => NativeResult::Ok(promise),
        };
    }
    vm.set_module_record(
        &path,
        ModuleRecord {
            namespace: JsValue::undefined(),
            error: None,
            export_names: Vec::new(),
            status: ModuleStatus::Linking,
            import_meta: carry_import_meta(vm, &path),
            source_object: carry_source_object(vm, &path),
            declared_exports: Vec::new(),
        },
    );
    // 置位标记，调用返回后无条件还原（异常展开亦不残留）。
    let saved = vm.evaluating_module();
    vm.set_evaluating_module(Some(fn_val));
    let result = match vm.call_function_sync(fn_val, JsValue::undefined(), &[]) {
        Ok(v) => {
            // TLA 模块返 capability promise（挂起未结算），同步模块返命名空间。
            if vm.is_promise_value(v) {
                vm.set_module_eval_state(&path, false, v);
            } else {
                vm.set_module_eval_state(&path, true, v);
                let export_names = module_ns_export_snapshot(vm, v);
                vm.set_module_record(
                    &path,
                    ModuleRecord {
                        namespace: v,
                        error: None,
                        export_names,
                        status: ModuleStatus::Evaluated,
                        import_meta: carry_import_meta(vm, &path),
                        source_object: carry_source_object(vm, &path),
                        declared_exports: carry_declared_exports(vm, &path),
                    },
                );
            }
            NativeResult::Ok(v)
        }
        Err(e) => {
            let error = oxide_runtime_api::error::create_from_text(vm, &e.to_string());
            // 同步抛错补状态盒 evaluated=true：二次导入走缓存分支，
            // 记录 Error 原值重抛，Linking 重写不清错误。
            vm.set_module_eval_state(&path, true, JsValue::undefined());
            vm.set_module_record(
                &path,
                ModuleRecord {
                    namespace: JsValue::undefined(),
                    error: Some(error),
                    export_names: Vec::new(),
                    status: ModuleStatus::Error,
                    import_meta: carry_import_meta(vm, &path),
                    source_object: carry_source_object(vm, &path),
                    declared_exports: Vec::new(),
                },
            );
            NativeResult::Err(error)
        }
    };
    vm.set_evaluating_module(saved);
    result
}

/// `__dynamicImport(spec, options, phase, base_dir)`：动态 `import()` 表达式入口。
/// 说明符 ToString、options 校验、路径解析、读文件、编译求值与 Promise 装配全在
/// VM 入口完成：强转失败、options 校验失败、加载/编译/求值失败均转 Promise 拒绝，
/// 恒不抛同步异常，返回值恒为 Promise。`phase` 为 `default`/`source`/`defer`。
pub fn dynamic_import<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 5 {
        return type_error(vm, "__dynamicImport: 4 arguments required");
    }
    let spec = vm.reg(args[1]);
    let options = vm.reg(args[2]);
    let phase = to_string(vm.reg(args[3]));
    let base_dir = to_string(vm.reg(args[4]));
    match vm.dynamic_import(spec, options, &phase, &base_dir) {
        Ok(promise) => NativeResult::Ok(promise),
        Err(e) => NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    }
}

/// `__moduleBegin(path, ns)`：记录协议入口，按规范路径写 Linking 记录并登记
/// 命名空间（循环回边经 `__moduleNsByPath` 取该命名空间）。Evaluated 记录由
/// `__moduleEnd` 补写；与 `__moduleEval` 写的 Linking 记录同值，重复写入幂等。
/// 记录已 Error 或 Evaluated 时不覆盖：二次导入不得清掉错误状态与已求值结果。
///
/// # 副作用
/// - 写模块记录表（键 = path），仅当记录不存在或处于 Linking/Evaluating。
pub fn module_begin<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return type_error(vm, "__moduleBegin: 2 arguments required");
    }
    let path = to_string(vm.reg(args[1]));
    let ns = vm.reg(args[2]);
    if let Some(record) = vm.get_module_record(&path) {
        if matches!(record.status, ModuleStatus::Error | ModuleStatus::Evaluated) {
            return NativeResult::Ok(JsValue::undefined());
        }
    }
    vm.set_module_record(
        &path,
        ModuleRecord {
            namespace: ns,
            error: None,
            export_names: Vec::new(),
            status: ModuleStatus::Linking,
            import_meta: carry_import_meta(vm, &path),
            source_object: carry_source_object(vm, &path),
            declared_exports: Vec::new(),
        },
    );
    NativeResult::Ok(JsValue::undefined())
}

/// `__moduleNsByPath(path)`：取路径对应模块记录中的命名空间（循环回边用：
/// 祖先模块体已 `__moduleBegin` 登记，记录处于 Linking/Evaluating）。记录为
/// Error 时原错误值重抛（保 sameValue 身份）；记录缺失或命名空间未登记返回
/// undefined。
///
/// # 副作用
/// - 无：只读模块记录表。
pub fn module_ns_by_path<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return type_error(vm, "__moduleNsByPath: 1 argument required");
    }
    let path = to_string(vm.reg(args[1]));
    match vm.get_module_record(&path) {
        Some(record) if record.status == ModuleStatus::Error => match record.error {
            Some(err) => NativeResult::Err(err),
            None => NativeResult::Ok(JsValue::undefined()),
        },
        // deferred 同步求值中：环回依赖目标仍在求值（Linking/Evaluating），
        // ReadyForSyncExecution 为假，抛 cyclic TypeError。
        Some(record)
            if vm.deferred_sync_eval()
                && (record.status == ModuleStatus::Linking || record.status == ModuleStatus::Evaluating) =>
        {
            NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "cyclic module evaluation"))
        }
        Some(record) => NativeResult::Ok(record.namespace),
        None => NativeResult::Ok(JsValue::undefined()),
    }
}

/// `__moduleDeclareExports(path, exported0, source0, imported0, varlike0, ...)`：
/// 写模块导出声明表入记录（循环链接期解析用）。四元组源序原样落表：本地声明
/// 来源路径为空；star 来源导出名为 `"*"`；star-as 来源绑定为命名空间哨兵；
/// `varlike` 为 `"1"`/`"0"`（var/函数类导出实例化期即 undefined，其余 TDZ）。
///
/// # 副作用
/// - 写模块记录表（键 = path）的 `declared_exports`；记录缺失时建 Linking
///   记录携带声明表。
pub fn module_declare_exports<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return type_error(vm, "__moduleDeclareExports: path required");
    }
    let path = to_string(vm.reg(args[1]));
    let mut declared: Vec<(String, String, String, String)> = Vec::new();
    let mut i = 2;
    while i + 3 < args.len() {
        let exported = to_string(vm.reg(args[i]));
        let source = to_string(vm.reg(args[i + 1]));
        let imported = to_string(vm.reg(args[i + 2]));
        // varlike 归一为 "1"/"0"：发射侧布尔分支写 "true"/"false"。
        let var_like = match to_string(vm.reg(args[i + 3])).as_str() {
            "true" | "1" => "1".to_string(),
            _ => "0".to_string(),
        };
        declared.push((exported, source, imported, var_like));
        i += 4;
    }
    let mut record = vm.get_module_record(&path).unwrap_or(ModuleRecord {
        namespace: JsValue::undefined(),
        error: None,
        export_names: Vec::new(),
        status: ModuleStatus::Linking,
        import_meta: None,
        source_object: None,
        declared_exports: Vec::new(),
    });
    // 环回依赖的导入方对祖先声明表为空（发射期不可得）：空表不得抹掉祖先已登记的
    // 声明，否则活读链解析丢条目。
    if !declared.is_empty() || record.declared_exports.is_empty() {
        record.declared_exports = declared;
    }
    vm.set_module_record(&path, record);
    NativeResult::Ok(JsValue::undefined())
}

/// `__modulePreregPath(path, name)`：按路径模块的声明表预注册其本地导出名
/// （环回导入方在链接祖先命名空间前调用，幂等）。声明表无该本地名或记录
/// 缺失时 no-op；`varlike` 取声明表标记。
///
/// # 副作用
/// - 在祖先命名空间上定义真实槽并追加条目（同 `__modulePreRegister`）。
pub fn module_prereg_path<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return type_error(vm, "__modulePreregPath: 2 arguments required");
    }
    let path = to_string(vm.reg(args[1]));
    let name = to_string(vm.reg(args[2]));
    let Some(record) = vm.get_module_record(&path) else {
        return NativeResult::Ok(JsValue::undefined());
    };
    // 声明表任意来源（本地声明或再导出）都预注册：环回读取方在祖先 body
    // 执行前就要看到条目（值 undefined，body 求值后经链解析取活值）。
    // star-only 祖先（声明表无该名但有 star 条目）：名字经 star 链可达，直接
    // 预注册占位条目，链接读取命中后由读点链解析取活值。
    let has_star = record.declared_exports.iter().any(|(e, _, _, _)| e == "*");
    let var_like = match record.declared_exports.iter().find(|(e, _, _, _)| e == &name) {
        Some((_, _, _, v)) => v.clone(),
        None if has_star => "0".to_string(),
        None => return NativeResult::Ok(JsValue::undefined()),
    };
    let ns = record.namespace;
    if !ns.is_object() {
        return NativeResult::Ok(JsValue::undefined());
    }
    // SAFETY: ns 由记录持有，本调用期间不搬移。
    let obj = unsafe { &mut *ns.as_js_object_ptr() };
    if !obj.is_module_namespace() {
        return NativeResult::Ok(JsValue::undefined());
    }
    let name_val = vm.new_string(&name);
    let name_si = vm.property_key_si(name_val);
    match prereg_entry(vm, obj, name_si, var_like == "1") {
        Ok(()) => NativeResult::Ok(JsValue::undefined()),
        Err(e) => NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    }
}

/// `__modulePreregDeclared(path)`：按路径模块的声明表预注册全部本地导出名
/// （环回 star 在复制祖先命名空间前调用，幂等）。记录缺失或声明表为空
/// 时 no-op。
///
/// # 副作用
/// - 在祖先命名空间上逐名定义真实槽并追加条目（同 `__modulePreRegister`）。
pub fn module_prereg_declared<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return type_error(vm, "__modulePreregDeclared: 1 argument required");
    }
    let path = to_string(vm.reg(args[1]));
    let Some(record) = vm.get_module_record(&path) else {
        return NativeResult::Ok(JsValue::undefined());
    };
    let ns = record.namespace;
    if !ns.is_object() {
        return NativeResult::Ok(JsValue::undefined());
    }
    // SAFETY: ns 由记录持有，本调用期间不搬移。
    let obj = unsafe { &mut *ns.as_js_object_ptr() };
    if !obj.is_module_namespace() {
        return NativeResult::Ok(JsValue::undefined());
    }
    for (exported, _, _, var_like) in &record.declared_exports {
        if exported == "*" {
            continue;
        }
        let name_val = vm.new_string(exported);
        let name_si = vm.property_key_si(name_val);
        if let Err(e) = prereg_entry(vm, obj, name_si, var_like == "1") {
            return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string()));
        }
    }
    NativeResult::Ok(JsValue::undefined())
}

/// 导出声明表链解析（规范 ResolveExport 的记录协议等价）：返回属主
/// `(模块路径, 绑定名)`；环回（resolveSet 命中）解析为 `None`（规范
/// ResolveExport 环回返 null，调用方按无解析处理）。
///
/// # 步骤
/// 1. `(path, name)` 已在 resolveSet：环回，`None`。
/// 2. 记录 Error：原错误值重抛。记录缺失：SyntaxError（未导出）。
/// 3. 直接条目（`exported == name`）逐个解析：本地声明即属主；再导出递归
///    来源，`None` 跳过；多属主不同即歧义 SyntaxError。
/// 4. star 条目逐个递归（集合克隆），首个非 `None` 即返回；全无 `None`。
fn resolve_declared_chain<H: VmHost>(
    vm: &mut H, path: &str, name: &str, resolve_set: &mut Vec<(String, String)>,
) -> Result<Option<(String, String)>, JsValue> {
    if resolve_set.iter().any(|(p, n)| p == path && n == name) {
        return Ok(None);
    }
    resolve_set.push((path.to_string(), name.to_string()));
    // 记录缺失（依赖尚未求值登记）：该来源此链不可解析，跳过不抛。
    let Some(record) = vm.get_module_record(path) else {
        return Ok(None);
    };
    if record.status == ModuleStatus::Error {
        if let Some(err) = record.error {
            return Err(err);
        }
    }
    let mut first: Option<(String, String)> = None;
    for (exported, source, imported, _) in &record.declared_exports {
        if exported != name {
            continue;
        }
        let owner = if source.is_empty() {
            Some((path.to_string(), name.to_string()))
        } else {
            // 来源链解析无命中且来源记录在场但声明表为空（source-phase `~source~`
            // 哨兵绑定即来源模块自身，来源模块无常规导出声明）：回退来源模块同名
            // 绑定。环回（声明表非空但 resolve_set 命中）与常规缺名不回退。
            match resolve_declared_chain(vm, source, imported, resolve_set)? {
                Some(o) => Some(o),
                None if imported == oxide_types::MODULE_NAMESPACE_BINDING
                    || imported == oxide_types::MODULE_SOURCE_BINDING
                    || vm
                        .get_module_record(source)
                        .map(|r| r.declared_exports.is_empty())
                        .unwrap_or(false) =>
                {
                    Some((source.clone(), imported.clone()))
                }
                None => None,
            }
        };
        if let Some(owner) = owner {
            match &first {
                None => first = Some(owner),
                Some(prev) if prev != &owner => {
                    return Err(oxide_runtime_api::error::create_syntax_error(vm, "ambiguous module export resolution"))
                }
                Some(_) => {}
            }
        }
    }
    if first.is_some() {
        return Ok(first);
    }
    let mut star_first: Option<(String, String)> = None;
    // star 不转发 default：`export * from` 的命名空间无 default 条目，star 链
    // 解析 default 恒为 null（规范 StarExportEntries 不含 default）。
    if name != "default" {
        for (exported, source, _, _) in &record.declared_exports {
            if exported != "*" {
                continue;
            }
            let mut sub_set = resolve_set.clone();
            if let Some(owner) = resolve_declared_chain(vm, source, name, &mut sub_set)? {
                match &star_first {
                    None => star_first = Some(owner),
                    Some(prev) if prev != &owner => {
                        return Err(oxide_runtime_api::error::create_syntax_error(
                            vm,
                            "ambiguous module export resolution",
                        ))
                    }
                    Some(_) => {}
                }
            }
        }
    }
    Ok(star_first)
}

/// `__moduleResolveExport(path, name)`：链接期导出解析（规范 IndirectExportEntries
/// 校验与 ImportEntries 解析）。声明表链解析环回、歧义或无命中即抛 SyntaxError。
///
/// # 副作用
/// - 无：只读模块记录表。
pub fn module_resolve_export<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return type_error(vm, "__moduleResolveExport: 2 arguments required");
    }
    let path = to_string(vm.reg(args[1]));
    let name = to_string(vm.reg(args[2]));
    let rcheck = resolve_declared_chain(vm, &path, &name, &mut Vec::new());
    match rcheck {
        Ok(Some(_)) => NativeResult::Ok(JsValue::undefined()),
        Ok(None) => NativeResult::Err(oxide_runtime_api::error::create_syntax_error(
            vm,
            "requested module export is not exported",
        )),
        Err(e) => NativeResult::Err(e),
    }
}

/// `__moduleEnd(path, ns)`：记录协议收尾，按规范路径写 Evaluated 记录，导出名
/// 取命名空间条目表快照（歧义条目不计入）。
///
/// # 副作用
/// - 写模块记录表（键 = path），覆盖 `__moduleBegin` 的 Linking 记录。
pub fn module_end<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return type_error(vm, "__moduleEnd: 2 arguments required");
    }
    let path = to_string(vm.reg(args[1]));
    let ns = vm.reg(args[2]);
    let export_names = module_ns_export_snapshot(vm, ns);
    // 声明表沿记录继承：链接期写入的表在 body 求值后仍须可用于链解析。
    let declared_exports = carry_declared_exports(vm, &path);
    vm.set_module_record(
        &path,
        ModuleRecord {
            namespace: ns,
            error: None,
            export_names,
            status: ModuleStatus::Evaluated,
            import_meta: carry_import_meta(vm, &path),
            source_object: carry_source_object(vm, &path),
            declared_exports,
        },
    );
    NativeResult::Ok(ns)
}

/// `__moduleDeferObject(fn, real_ns, path)`：创建 deferred namespace 对象
/// （`import defer * as` 产物）。
///
/// # 步骤
/// 1. 校验 `fn` 为函数对象（依赖模块函数，编译期 CREATE_CLOSURE 的闭包对象）
///    或 undefined（哨兵：自导入/祖先引用，模块函数在导入方 prelude 期不可得）；
///    校验 `real_ns` 为对象（mixed：模块已急切求值）或 undefined。
/// 2. 建 null 原型对象，定义 `@@toStringTag` = "Deferred Module"（不可写不可枚举不可配置）。
/// 3. 置 module namespace + deferred 双标志，置 non-extensible。
/// 4. 安装条目表并写状态盒：`[[Module]]` = fn、`[[Evaluated]]` = `real_ns` 为对象、
///    `[[Namespace]]` = `real_ns`（或 undefined）、失败错误缓存恒 `None`、
///    `path` = 依赖模块规范路径（求值触发点查 per-module 状态防双求值）。
///
/// # 副作用
/// - 新对象创建起即标记 module namespace exotic 并置 non-extensible（同 `__moduleObject`）；
///   状态盒内部槽由本入口唯一安装。
pub fn module_defer_object<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 4 {
        return type_error(vm, "__moduleDeferObject: 3 arguments required");
    }
    let fn_val = vm.reg(args[1]);
    let ns_val = vm.reg(args[2]);
    let path = to_string(vm.reg(args[3]));
    // fn 为函数或 undefined（哨兵）；其余抛 TypeError。
    let fn_is_function = fn_val.is_object() && {
        let ptr = fn_val.as_js_object_ptr();
        !ptr.is_null() && unsafe { (*ptr).is_function() }
    };
    if !fn_is_function && !fn_val.is_undefined() {
        return type_error(vm, "__moduleDeferObject: first argument must be a function or undefined");
    }
    // real_ns 为对象（mixed 已求值态）或 undefined；其余抛 TypeError。
    if !ns_val.is_object() && !ns_val.is_undefined() {
        return type_error(vm, "__moduleDeferObject: second argument must be an object or undefined");
    }
    let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::null()));
    let tag_si = encode_symbol_key(vm.realm_id(), TO_STRING_TAG_SYMBOL_ID);
    let tag_val = vm.new_string("Deferred Module");
    let obj_ref = unsafe { &mut *obj };
    if let Err(e) = vm.define_data_property(obj_ref, tag_si, tag_val, PropAttributes::new(false, false, false)) {
        return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string()));
    }
    obj_ref.set_module_namespace(true);
    obj_ref.set_deferred(true);
    obj_ref.set_extensible(false);
    let table = install_ns_table(obj_ref);
    // SAFETY: table 由 install_ns_table 的 Box::into_raw 分配，本处恰好写入一次。
    unsafe {
        (*table).deferred = Some(DeferredNsState {
            module: fn_val,
            evaluated: ns_val.is_object(),
            namespace: ns_val,
            error: None,
            path,
        });
    }
    NativeResult::Ok(JsValue::from_js_object(obj))
}

/// `%AbstractModuleSource%` 构造器入口：被调用（含 `new`）恒抛 TypeError。
///
/// 规范 28.1.1.1：该内建不可被构造，实例只能由宿主（source-phase 导入的
/// ModuleSource 提供）产生。
pub fn abstract_module_source_ctor<H: VmHost>(vm: &mut H, _args: &[u8]) -> NativeResult {
    NativeResult::Err(oxide_runtime_api::error::create_type_error(
        vm,
        "AbstractModuleSource is not a constructor",
    ))
}

/// `%AbstractModuleSource%.prototype` 上 `Symbol.toStringTag` 访问器的 getter：
/// 返回实例的模块源类名，非实例（非对象 this 或无类名标记）返回 undefined。
///
/// # 步骤
/// 1. `this` 非对象 → undefined（规范 28.3.3.2 第 2 步）。
/// 2. 查全局符号注册表取类名符号键；未登记或 `this` 无该 own 属性 → undefined。
/// 3. 有类名标记 → 返回其值（宿主模块源类名，如 `AbstractModuleSource`）。
///
/// # 边界与前提
/// - 类名标记是 `__moduleSourceObject` 在实例上定义的符号键 own 属性（引擎内
///   表示宿主 `[[ModuleSourceClassName]]` 内部槽），非实例对象无此属性。
pub fn abstract_module_source_to_string_tag<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    // 访问器 getter 的 `this` 在 args[0]（receiver 槽 253），实参区从 args[1] 起。
    let this_val = recv_reg(vm, args);
    if !this_val.is_object() {
        return NativeResult::Ok(JsValue::undefined());
    }
    let Some(idx) = vm.symbol_lookup_global(MODULE_SOURCE_CLASS_NAME_SYMBOL_KEY) else {
        return NativeResult::Ok(JsValue::undefined());
    };
    let key = encode_symbol_key(vm.realm_id(), idx);
    let obj = unsafe { &*this_val.as_js_object_ptr() };
    if vm.get_own_property_slot(obj, key).is_none() {
        return NativeResult::Ok(JsValue::undefined());
    }
    match vm.ordinary_get(obj, key, this_val) {
        Ok(v) => NativeResult::Ok(v),
        Err(e) => NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    }
}

/// ModuleSource 类名符号的宿主注册表键（`Symbol.for` 全局注册表口径）。
const MODULE_SOURCE_CLASS_NAME_SYMBOL_KEY: &str = "oxide.moduleSourceClassName";

/// `__moduleSourceObject()`：返回一个 ModuleSource 对象（`%AbstractModuleSource%`
/// 实例），供 source-phase 导入的局部名绑定。
///
/// # 步骤
/// 1. 经 `$262.AbstractModuleSource.prototype` 取内建原型（宿主绑定在绑定期
///    安装）；宿主或内建缺失时抛 TypeError。
/// 2. 以该原型分配新对象。
/// 3. 定义类名符号 own 属性（非枚举），供 `@@toStringTag` getter 读回类名。
///
/// # 边界与前提
/// - 每次调用产生新实例：宿主对同一 `<module source>` 模块记录的 ModuleSource
///   身份由依赖求值缓存（per-module 状态）承载，对象本体不跨调用共享。
///
/// # 副作用
/// - 分配新对象并定义符号键属性；首次调用时登记类名符号入全局注册表。
pub fn module_source_object<H: VmHost>(vm: &mut H, _args: &[u8]) -> NativeResult {
    let global = vm.global_object();
    let global_val = JsValue::from_js_object(global.as_ptr() as *mut JsObject);
    let host_si = vm.perm_intern("$262");
    let host = match vm.ordinary_get(&global, host_si, global_val) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    if !host.is_object() {
        return type_error(vm, "__moduleSourceObject: $262 host is not bound");
    }
    let host_obj = unsafe { &*host.as_js_object_ptr() };
    let ctor_si = vm.perm_intern("AbstractModuleSource");
    let ctor = match vm.ordinary_get(host_obj, ctor_si, host) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    if !ctor.is_object() {
        return type_error(vm, "__moduleSourceObject: AbstractModuleSource is not bound");
    }
    let ctor_obj = unsafe { &*ctor.as_js_object_ptr() };
    let proto_si = vm.perm_intern("prototype");
    let proto = match vm.ordinary_get(ctor_obj, proto_si, ctor) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    if !proto.is_object() {
        return type_error(vm, "__moduleSourceObject: AbstractModuleSource.prototype is not an object");
    }

    let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, proto));
    let obj_ref = unsafe { &mut *obj };
    let idx = match vm.symbol_lookup_global(MODULE_SOURCE_CLASS_NAME_SYMBOL_KEY) {
        Some(idx) => idx,
        None => {
            let idx = vm.symbol_intern(Some(MODULE_SOURCE_CLASS_NAME_SYMBOL_KEY.to_string()));
            vm.symbol_register_global(MODULE_SOURCE_CLASS_NAME_SYMBOL_KEY.to_string(), idx);
            idx
        }
    };
    let key = encode_symbol_key(vm.realm_id(), idx);
    let class_name = vm.new_string("AbstractModuleSource");
    if let Err(e) = vm.define_data_property(obj_ref, key, class_name, PropAttributes::new(true, false, true)) {
        return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string()));
    }
    NativeResult::Ok(JsValue::from_js_object(obj))
}

#[cfg(test)]
mod tests {
    use super::{export_name_snapshot, ModuleNsOrigin, ModuleNsState, ModuleNsTable};
    use oxide_runtime_api::module_ns::ModuleNsEntry;
    use oxide_types::value::JsValue;

    #[test]
    fn export_name_snapshot_skips_ambiguous_entries() {
        let table = ModuleNsTable {
            entries: vec![
                ModuleNsEntry {
                    name_si: 7,
                    origin: ModuleNsOrigin::Local,
                    state: ModuleNsState::Value {
                        value: JsValue::undefined(),
                        initialized: true,
                    },
                },
                ModuleNsEntry {
                    name_si: 8,
                    origin: ModuleNsOrigin::Ambiguous,
                    state: ModuleNsState::Cell(std::ptr::null_mut()),
                },
            ],
            deferred: None,
        };

        assert_eq!(
            export_name_snapshot(&table, |si| (si == 7).then(|| si.to_string())),
            vec!["7".to_string()]
        );
    }
}
