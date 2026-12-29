use crate::props_api::SetContract;
use crate::vm::{Vm, MAX_PROTO_CHAIN_DEPTH};
use crate::PropOps;
use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api as coercion;
use oxide_runtime_api::{HostCalls, HostErrors, HostKernel, HostProperties};
use oxide_types::arguments_map::ArgumentsMapState;
use oxide_types::error::VmError;
use oxide_types::object::{JsObject, PropAttributes, PropMetaEntry};
use oxide_types::value::JsValue;

impl Vm {
    pub fn ordinary_get_inner(
        &mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue, target_reg: Option<u8>,
    ) -> Result<JsValue, VmError> {
        vm_trace!("ordinary_get_inner: shape={} prop_si={}", obj.shape_id(), prop_name_si);
        let length_si = self.length_si;
        let mut current = Some(obj);
        let mut depth = 0usize;
        while let Some(obj) = current {
            // Proxy [[Get]]：链上任意层（入口对象或原型链）为代理时，get trap
            // 权威（target、P、Receiver），trap 定义时其返回值即读结果；trap 缺失
            // 落穿 target 的 [[Get]]（receiver 不变）。target 本身可为代理（嵌套
            // 代理），逐层递归应用同一语义直至非代理对象，再落普通读路径从该对象
            // 继续。
            if obj.is_proxy_obj() {
                let mut chain = obj;
                loop {
                    let target = oxide_builtins_core::proxy::proxy_state_ref(chain).expect("状态盒").target;
                    let key = oxide_builtins_core::object::key_si_to_js_key(self, prop_name_si);
                    match crate::proxy::call_trap(self, chain, self.perm_intern("get"), &[target, key, receiver]) {
                        Ok(Some(v)) => {
                            // 不变量检查：target 自身属性不可配置时，不可写数据属性
                            // 的 trap 结果须与 target 值 SameValue，无 getter 的访问器
                            // 属性要求 trap 结果为 undefined。违反抛 TypeError：字节码
                            // 上下文就地展开到外围 catch（pc 已交处理器、regs[0] 持在途
                            // 异常），builtin 上下文返回格式化 Err 由调用边界恢复。
                            // 检查失败须立即返回，调用方不得再写结果寄存器或推进 pc。
                            self.proxy_get_invariant_check(target, prop_name_si, v, self.native_call_depth != 0)?;
                            return Ok(v);
                        }
                        Ok(None) => {
                            // SAFETY: target 由构造器校验为非空对象指针。
                            let target_obj = unsafe { &*target.as_js_object_ptr() };
                            if !target_obj.is_proxy_obj() {
                                current = Some(target_obj);
                                break;
                            }
                            chain = target_obj;
                        }
                        Err(e) => return self.proxy_trap_call_failure(e).map(|_| JsValue::undefined()),
                    }
                }
                continue;
            }
            // 模块命名空间 exotic [[Get]]：条目表是权威状态，预注册但未初始化的
            // 导出读抛 ReferenceError；非 live ns（无表）落普通属性路径零行为变化。
            if obj.is_module_namespace() {
                // deferred namespace 求值触发（symbol-like 键内部 no-op）；触发
                // 失败（cyclic / 失败缓存重抛）走可捕获异常展开，外围 try/catch
                // 可收到原错误值。
                if let Err(msg) = self.ensure_deferred_ns_evaluation(obj, Some(prop_name_si)) {
                    return self.raise_call_error(&msg);
                }
                // 求值后活值在真实 ns 条目表，deferred 对象自身槽位是预注册占位。
                let target = oxide_runtime_api::module_ns::deferred_ns_read_target(obj);
                if let Some(state) = oxide_runtime_api::module_ns::module_ns_export(target, prop_name_si) {
                    // 环回再导出/star 条目：来源记录未求值时沿声明表链读属主活值。
                    if let Some(chain) = self.ns_reexport_chain_read(target, prop_name_si) {
                        return chain;
                    }
                    return match state {
                        oxide_runtime_api::module_ns::ModuleNsQuery::Initialized(v) => Ok(v),
                        oxide_runtime_api::module_ns::ModuleNsQuery::Uninitialized => {
                            let msg = oxide_runtime_api::module_ns::NS_UNINITIALIZED_MESSAGE;
                            self.raise_error_kind("ReferenceError", msg)?;
                            Ok(JsValue::undefined())
                        }
                    };
                }
            }
            if obj.is_array() && prop_name_si == length_si {
                return Ok(obj.logical_len_value());
            }
            if obj.is_array() {
                if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                    // 数组元素区：hole（删除标记）视为不存在，落到原型链。
                    if index < obj.array_prop_count && !obj.prop_meta_at(index).is_some_and(|m| m.is_hole()) {
                        // 数组元素为访问器属性（defineProperty getter）时须触发
                        // getter，而非直接读数据槽。
                        if let Some(meta) = obj.prop_meta_at(index) {
                            if meta.is_accessor {
                                return if meta.get.is_undefined() {
                                    Ok(JsValue::undefined())
                                } else if let Some(tr) = target_reg {
                                    let getter = meta.get;
                                    let pushed = self.push_bytecode_getter_frame(getter, receiver, tr)?;
                                    if pushed {
                                        return Ok(JsValue::undefined());
                                    }
                                    Ok(self.regs[tr as usize])
                                } else {
                                    match self.call_function_sync(meta.get, receiver, &[]) {
                                        Ok(v) => Ok(v),
                                        Err(err) => Ok(self.raise_call_error(&err)?),
                                    }
                                };
                            }
                        }
                        return Ok(obj.get_prop_at(index));
                    }
                }
            }
            // 统一数值键门（exotic [[Get]]）：界内整数读底层 buffer；数字无效
            // 键（负/分数/±Infinity/NaN/越界，含 "-0" 特例）立即 undefined 不
            // 查自身命名属性也不走原型链；非规范数字串落下方普通属性路径。
            // 链上每层同口径：原型链上的 TA 亦按 exotic 语义判定。
            if obj.is_typed_array_obj() {
                match oxide_builtins_typed_arrays::typed_array::ta_index_gate(self, obj, prop_name_si) {
                    oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericValid(index) => {
                        return oxide_builtins_typed_arrays::typed_array::typed_array_element_get(self, obj, index)
                            .map_err(|e| e.to_string().into());
                    }
                    oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericInvalid => {
                        return Ok(JsValue::undefined());
                    }
                    oxide_builtins_typed_arrays::typed_array::TaIndexGate::Ordinary => {}
                }
            }
            if let Some(pos) = PropOps::get_own_property_slot(self, obj, prop_name_si) {
                if let Some(meta) = obj.prop_meta_at(pos) {
                    if meta.is_accessor {
                        return if meta.get.is_undefined() {
                            Ok(JsValue::undefined())
                        } else if let Some(tr) = target_reg {
                            let getter = meta.get;
                            let pushed = self.push_bytecode_getter_frame(getter, receiver, tr)?;
                            if pushed {
                                return Ok(JsValue::undefined());
                            }
                            Ok(self.regs[tr as usize])
                        } else {
                            match self.call_function_sync(meta.get, receiver, &[]) {
                                Ok(v) => Ok(v),
                                Err(err) => Ok(self.raise_call_error(&err)?),
                            }
                        };
                    }
                }
                let value = obj.get_prop_at(pos);
                // ES5.1 15.3.5.4：sloppy 函数的 own caller 数据属性保存调用方函数。
                // 调用方是严格 JS 函数（有严格子模块）时本次 [[Get]] 抛 TypeError；
                // native 调用方无子模块，不抛错，原样返回已存值。
                if obj.is_function() && prop_name_si == self.perm_intern("caller") && value.is_object() {
                    let caller = unsafe { &*value.as_js_object_ptr() };
                    if self.callee_module(caller).is_some_and(|m| m.is_strict) {
                        let msg = "function caller access from strict function";
                        if self.native_call_depth == 0 {
                            self.raise_error_kind("TypeError", msg)?;
                            return Ok(JsValue::undefined());
                        }
                        return Err(self.error_message_text("TypeError", msg).into());
                    }
                }
                return Ok(value);
            }
            // 从未调用的受限函数（严格、箭头、生成器/异步/异步生成器）落到原型链上
            // Function.prototype 的受限访问器抛 TypeError；其余 sloppy 函数无 own
            // caller 返回 null。
            if obj.is_function() && prop_name_si == self.perm_intern("caller") && !self.function_is_restricted(obj)? {
                return Ok(JsValue::null());
            }
            if depth >= MAX_PROTO_CHAIN_DEPTH {
                break;
            }
            depth += 1;
            // 原型链走查经 [[GetPrototypeOf]] 路由：代理层调 getPrototypeOf
            // trap，非代理对象零行为变化。
            let proto = self.get_prototype_of(obj)?;
            current = proto.is_object().then(|| unsafe { &*proto.as_js_object_ptr() });
            if let Some(proto_obj) = current {
                vm_trace!("ordinary_get proto step: depth={} shape={}", depth, proto_obj.shape_id());
            }
        }
        Ok(JsValue::undefined())
    }
    /// 环回再导出/star 读取时链解析：条目来源为 `Reexport` 时沿导出声明表链
    /// 走到属主命名空间读活值；属主条目未初始化按 TDZ 抛 ReferenceError（与本
    /// 地未初始化读同口径）。条目非再导出、链解析无命中或记录缺失返回 `None`，
    /// 调用方落普通快照读取。
    fn ns_reexport_chain_read(&mut self, target: &JsObject, name_si: u32) -> Option<Result<JsValue, VmError>> {
        use oxide_runtime_api::module_ns::{entry_index, ns_table_ptr, ModuleNsOrigin};
        let table = ns_table_ptr(target);
        if table.is_null() {
            return None;
        }
        // SAFETY: table 归 target 持有，读取期间不搬移。
        let idx = unsafe { entry_index(&*table, name_si) }?;
        // SAFETY: idx 来自刚完成的表内查找，仍在界内。
        let ModuleNsOrigin::Reexport { path_id, binding_id, .. } = (unsafe { (&(*table).entries)[idx].origin }) else {
            return None;
        };
        let path = self.perm_lookup(path_id)?.to_string();
        let binding = self.perm_lookup(binding_id)?.to_string();
        let record = self.get_module_record(&path)?;
        if record.status == oxide_runtime_api::ModuleStatus::Error {
            if let Some(err) = record.error {
                return Some(Err(VmError::Flattened(self.error_text(err))));
            }
        }
        // 链解析失败（来源未声明该名等）回退普通快照读取；TDZ 未初始化
        // 错误透传（属主条目未初始化是真实语义，不被快照掩盖）。
        match self.resolve_record_chain(&path, &binding, &mut Vec::new()) {
            Ok(Some((owner_path, owner_name))) => Some(self.read_record_ns_entry(&owner_path, &owner_name)),
            Ok(None) => None,
            Err(e) => {
                let text = e.to_string();
                if text.contains("before initialization") {
                    Some(Err(e))
                } else {
                    None
                }
            }
        }
    }
    /// 记录声明表链解析读活值：环回（resolveSet 命中）解析为 `None`；本地命中读
    /// 属主命名空间条目；直接条目多属主不同即歧义；star 来源逐个递归，首个
    /// 非 `None` 即返回；全无 `None`。
    fn resolve_record_chain(
        &mut self, path: &str, name: &str, set: &mut Vec<(String, String)>,
    ) -> Result<Option<(String, String)>, VmError> {
        let syntax = |vm: &mut Self, msg: &str| {
            let err = oxide_runtime_api::error::create_syntax_error(vm, msg);
            VmError::Flattened(vm.error_text(err))
        };
        if set.iter().any(|(p, n)| p == path && n == name) {
            return Ok(None);
        }
        set.push((path.to_string(), name.to_string()));
        let Some(record) = self.get_module_record(path) else {
            return Err(syntax(self, "requested module export is not exported"));
        };
        if record.status == oxide_runtime_api::ModuleStatus::Error {
            if let Some(err) = record.error {
                return Err(VmError::Flattened(self.error_text(err)));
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
                match self.resolve_record_chain(source, imported, set)? {
                    Some(o) => Some(o),
                    None if imported == oxide_types::MODULE_NAMESPACE_BINDING
                        || imported == oxide_types::MODULE_SOURCE_BINDING
                        || self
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
                    Some(prev) if prev != &owner => return Err(syntax(self, "ambiguous module export resolution")),
                    Some(_) => {}
                }
            }
        }
        if let Some(owner) = first {
            return Ok(Some(owner));
        }
        let mut star_first: Option<(String, String)> = None;
        // star 不转发 default：star 链解析 default 恒为 null。
        if name != "default" {
            for (exported, source, _, _) in &record.declared_exports {
                if exported != "*" {
                    continue;
                }
                let mut sub = set.clone();
                if let Some(owner) = self.resolve_record_chain(source, name, &mut sub)? {
                    match &star_first {
                        None => star_first = Some(owner),
                        Some(prev) if prev != &owner => return Err(syntax(self, "ambiguous module export resolution")),
                        Some(_) => {}
                    }
                }
            }
        }
        Ok(star_first)
    }
    /// 读属主命名空间条目的活值：未初始化按 TDZ 抛 ReferenceError。
    fn read_record_ns_entry(&mut self, path: &str, name: &str) -> Result<JsValue, VmError> {
        let not_exported = |vm: &mut Self| {
            let err = oxide_runtime_api::error::create_syntax_error(vm, "requested module export is not exported");
            VmError::Flattened(vm.error_text(err))
        };
        let Some(record) = self.get_module_record(path) else {
            return Err(not_exported(self));
        };
        // star-as `~namespace~` 绑定：值为来源模块的命名空间对象。
        if name == oxide_types::MODULE_NAMESPACE_BINDING && record.namespace.is_object() {
            return Ok(record.namespace);
        }
        let ns = record.namespace;
        if !ns.is_object() {
            return Err(not_exported(self));
        }
        // SAFETY: ns 由记录持有，求值期间不搬移。
        let obj = unsafe { &*ns.as_js_object_ptr() };
        let name_si = self.perm_intern(name);
        match oxide_runtime_api::module_ns::module_ns_export(obj, name_si) {
            Some(oxide_runtime_api::module_ns::ModuleNsQuery::Initialized(v)) => Ok(v),
            Some(oxide_runtime_api::module_ns::ModuleNsQuery::Uninitialized) => Err(VmError::Flattened(
                self.error_message_text("ReferenceError", oxide_runtime_api::module_ns::NS_UNINITIALIZED_MESSAGE),
            )),
            // 无条目表（非 live 命名空间）：落属性槽读取，槽缺失即未导出。
            None => match PropOps::get_own_property_slot(self, obj, name_si) {
                Some(pos) => Ok(obj.get_prop_at(pos)),
                None => Err(not_exported(self)),
            },
        }
    }
    pub fn inherited_property_meta(
        &mut self, obj: &JsObject, prop_name_si: u32,
    ) -> Result<Option<PropMetaEntry>, VmError> {
        vm_trace!("inherited_property_meta: shape={} prop_si={}", obj.shape_id(), prop_name_si);
        let mut proto = self.get_prototype_of(obj)?;
        let mut depth = 0usize;
        while proto.is_object() && depth < MAX_PROTO_CHAIN_DEPTH {
            depth += 1;
            let proto_obj = unsafe { &*proto.as_js_object_ptr() };
            // 代理层：无 getOwnPropertyDescriptor trap 时 [[GetOwnProperty]]
            // 落穿 target 的自身属性，故按 target 的自身槽位判定；链上续层经
            // [[GetPrototypeOf]] 路由取下一层（代理经 trap，非代理零行为变化）。
            let effective = if proto_obj.is_proxy_obj() {
                let target = oxide_builtins_core::proxy::proxy_state_ref(proto_obj).expect("状态盒").target;
                // SAFETY: target 由构造器校验为非空对象指针。
                unsafe { &*target.as_js_object_ptr() }
            } else {
                proto_obj
            };
            if let Some(pos) = PropOps::get_own_property_slot(self, effective, prop_name_si) {
                return Ok(effective.prop_meta_at(pos));
            }
            proto = self.get_prototype_of(proto_obj)?;
        }
        Ok(None)
    }
    pub fn ordinary_set_inner(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, contract: SetContract,
        depth: usize,
    ) -> Result<(), VmError> {
        let strict = contract.strict;
        let builtin = contract.builtin;
        let use_frame_push = contract.use_frame_push;
        vm_trace!(
            "ordinary_set_inner: shape={} prop_si={} frame_push={}",
            obj.shape_id(),
            prop_name_si,
            use_frame_push
        );
        // Proxy [[Set]]：set trap 以（target、P、Value、Receiver）调用；trap
        // 缺失落穿 target 的普通写路径（target 自身为代理时经递归再路由）；
        // trap 返回经 ToBoolean 投影：false 时 [[Set]] 返 false（严格抛错 /
        // sloppy 静默由调用方分派）；true 时检查 target 自身属性不变量。
        if obj.is_proxy_obj() {
            let target = oxide_builtins_core::proxy::proxy_state_ref(obj).expect("状态盒").target;
            let key = oxide_builtins_core::object::key_si_to_js_key(self, prop_name_si);
            let trap_result =
                match crate::proxy::call_trap(self, obj, self.perm_intern("set"), &[target, key, val, receiver]) {
                    Ok(r) => r,
                    Err(e) => return self.proxy_trap_call_failure(e),
                };
            if let Some(r) = trap_result {
                if crate::proxy::trap_bool_result(r, "set")? {
                    return self.proxy_set_invariant_check(target, prop_name_si, val, builtin);
                }
                // [[Set]] 返 false：严格抛 TypeError，sloppy 静默 no-op。
                if !strict {
                    return Ok(());
                }
                return self.write_protection_failure(builtin, "Proxy set trap reported false");
            }
            // SAFETY: target 由构造器校验为非空对象指针。
            return self.ordinary_set_inner(
                unsafe { &mut *target.as_js_object_ptr() },
                prop_name_si,
                val,
                receiver,
                contract,
                depth + 1,
            );
        }
        // 模块命名空间 exotic [[Set]] 恒 false（规范 10.4.6.8，deferred 形态同口径
        // 不触发求值）：严格抛 TypeError，sloppy 静默 no-op；Reflect.set 以
        // strict=true 调用并投影为 false。
        if obj.is_module_namespace() {
            if strict {
                return self.write_protection_failure(builtin, "Cannot assign to a module namespace export");
            }
            return Ok(());
        }
        // mapped arguments exotic [[Set]]：整数索引且映射存活时同步存储值（读路径
        // 权威源）并写参数寄存器；accessor 属性落穿普通 setter 路径。参数寄存器
        // 仅在创建帧为顶帧时写——嵌套调用期寄存器被被调方占用，写之串值，参数值
        // 在 save_stack。
        if obj.is_arguments_obj() {
            let state_ptr = obj.native_data() as *const ArgumentsMapState;
            if !state_ptr.is_null() {
                // SAFETY: native_data 由创建期 Box::into_raw 分配，生命周期与对象一致。
                let state = unsafe { &*state_ptr };
                if PropOps::arguments_mapping_alive(self, state) {
                    if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                        if (index as u16) < state.param_count && state.is_mapped(index as u16) {
                            let pos = PropOps::get_own_property_slot(self, obj, prop_name_si);
                            let meta = pos.and_then(|p| obj.prop_meta_at(p));
                            let is_accessor = meta.is_some_and(|m| m.is_accessor);
                            if !is_accessor {
                                let writable = meta.map(|m| m.attributes.writable()).unwrap_or(true);
                                if !writable {
                                    return self
                                        .write_protection_failure(builtin, "cannot assign to read-only property");
                                }
                                PropOps::set_or_create_prop_value(self, obj, prop_name_si, val);
                                if self.frames.len() == state.frame_depth as usize + 1 {
                                    let reg = state.param_base as usize + index as usize;
                                    self.regs[reg] = val;
                                }
                                return Ok(());
                            }
                        }
                    }
                }
            }
        }
        // 统一数值键门（exotic [[Set]]）：界内规范键写底层 buffer（自臂界内
        // 写 / 越界静默；他臂先按自身判界再按 receiver 分类）；数字无效键强转
        // （可抛、kind 保真）后丢弃、receiver 不 consult（detach 同臂：live 长
        // 0 时全数值键落此臂）；非规范数值串落下方普通属性路径。
        if obj.is_typed_array_obj() {
            let receiver_is_obj = std::ptr::eq(receiver.as_js_object_ptr(), obj as *mut JsObject);
            match oxide_builtins_typed_arrays::typed_array::ta_index_gate(self, obj, prop_name_si) {
                oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericValid(index) => {
                    if receiver_is_obj {
                        return oxide_builtins_typed_arrays::typed_array::typed_array_element_set(
                            self, obj, index, val,
                        )
                        .map_err(|e| e.to_string().into());
                    }
                    // 界判先于 receiver consult：越界直接返回零副作用（门
                    // 保证界内，此处为防御背板）。
                    let live = oxide_builtins_typed_arrays::typed_array::ta_view_length(self, obj);
                    if (index as usize) >= live {
                        return Ok(());
                    }
                    return self.set_to_receiver(prop_name_si, val, receiver, index as usize, builtin);
                }
                oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericInvalid => {
                    // 强转（副作用/抛错先触发）后按 live 复判落位；receiver
                    // 不 consult。整数键与规范越界串键携带索引：走元素写入口
                    // （强转后 live 复判——强转期 resize 可翻越界为界内）；
                    // 非规范数值串无索引可落，纯强转丢弃。
                    if receiver_is_obj {
                        if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                            return oxide_builtins_typed_arrays::typed_array::typed_array_element_set(
                                self, obj, index, val,
                            )
                            .map_err(|e| e.to_string().into());
                        }
                        return oxide_builtins_typed_arrays::typed_array::typed_array_numeric_key_convert_only(
                            self, obj, val,
                        )
                        .map_err(|e| e.to_string().into());
                    }
                    return Ok(());
                }
                oxide_builtins_typed_arrays::typed_array::TaIndexGate::Ordinary => {}
            }
        }
        // 数组 length 赋值：走 ArraySetLength 语义（两次数值强转、可写性判定与
        // 元素区调整），不得落影子命名属性——否则 prop_count / 迭代 / 内置方法
        // 看到的长度与元素区不一致。
        let length_si = self.length_si;
        if obj.is_array() && prop_name_si == length_si {
            return self.set_array_length_value(obj, val, strict, builtin);
        }
        // 字符串 exotic 的 length 是 [[Writable]]: false 的固有数据属性（规范
        // String exotic [[Set]]）：写不成立，严格抛 TypeError、sloppy 静默
        // no-op——不得落命名属性区。
        if obj.is_string_obj() && prop_name_si == length_si {
            if strict {
                return self.write_protection_failure(builtin, "cannot assign to read-only property");
            }
            return Ok(());
        }
        if let Some(pos) = PropOps::get_own_property_slot(self, obj, prop_name_si) {
            if let Some(meta) = obj.prop_meta_at(pos) {
                if meta.is_accessor {
                    if meta.set.is_undefined() {
                        // 无 setter：严格抛错，sloppy 静默 no-op。
                        if strict {
                            return self.write_protection_failure(builtin, "property has no setter");
                        }
                        return Ok(());
                    }
                    return self.call_or_push_setter(meta.set, receiver, val, use_frame_push);
                }
                if !meta.attributes.writable() {
                    // 只读数据属性：严格抛错，sloppy 静默 no-op。
                    if strict {
                        return self.write_protection_failure(builtin, "cannot assign to read-only property");
                    }
                    return Ok(());
                }
            }
            // own 可写数据属性：receiver 为其他对象时按 receiver 自身属性
            // 判定（规范步 2.c–h）——访问器 / 不可写数据使 [[Set]] 返 false；
            // 缺失走 CreateDataProperty（extensible 检查 + 数组 length 增长
            // 检查），可写数据走 receiver 部分定义；receiver 为代理时落其
            // getOwnPropertyDescriptor / defineProperty trap。receiver 即基
            // 对象时直写等价，走原路径。
            let receiver_ptr = receiver.as_js_object_ptr();
            if !receiver_ptr.is_null() && !std::ptr::eq(receiver_ptr, obj as *mut JsObject) {
                // SAFETY: receiver_ptr 为 receiver 值携带的非空对象指针，对象
                // 在本会话内存活；写路径不移动对象。
                let receiver_obj = unsafe { &*receiver_ptr };
                if receiver_obj.is_proxy_obj() {
                    let ok = PropOps::proxy_set_via_receiver(self, receiver_obj, prop_name_si, val, strict, builtin)?;
                    if !ok {
                        // [[Set]] 返 false：严格抛 TypeError，sloppy 静默 no-op。
                        if strict {
                            return self.write_protection_failure(builtin, "Proxy set failed");
                        }
                        return Ok(());
                    }
                    return Ok(());
                }
                // TypedArray receiver：写入路由到 receiver 的 [[Set]]（界内
                // 元素写 / 数字无效强转后丢弃），不写基对象。
                if receiver_obj.is_typed_array_obj() {
                    return oxide_builtins_typed_arrays::typed_array::typed_array_receiver_set(
                        self,
                        unsafe { &mut *receiver_ptr },
                        prop_name_si,
                        val,
                    )
                    .map_err(|e| e.to_string().into());
                }
                let existing_meta = PropOps::get_own_property_slot(self, receiver_obj, prop_name_si)
                    .and_then(|p| receiver_obj.prop_meta_at(p));
                if let Some(meta) = existing_meta {
                    if meta.is_accessor {
                        // receiver 自身访问器：[[Set]] 返 false（setter 不调用）。
                        if strict {
                            return self.write_protection_failure(builtin, "receiver property is an accessor");
                        }
                        return Ok(());
                    }
                    if !meta.attributes.writable() {
                        // receiver 自身不可写数据：[[Set]] 返 false。
                        if strict {
                            return self.write_protection_failure(builtin, "cannot assign to read-only property");
                        }
                        return Ok(());
                    }
                    // 可写数据：receiver 部分定义（属性在场，无 extensible 检查）。
                    PropOps::set_or_create_prop_value(self, unsafe { &mut *receiver_ptr }, prop_name_si, val);
                    return Ok(());
                }
                // 缺失：CreateDataProperty(receiver, P, V)——receiver 须可扩展。
                if !receiver_obj.is_extensible() {
                    if strict {
                        return self.write_protection_failure(builtin, "object is not extensible");
                    }
                    return Ok(());
                }
                // 数组索引增长（index >= 当前 length）过 length 可写性检查。
                if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                    if receiver_obj.is_array()
                        && index >= receiver_obj.logical_len()
                        && !receiver_obj.is_length_writable()
                    {
                        return self.array_length_write_failure(
                            strict,
                            builtin,
                            "Cannot add property, array length is not writable",
                        );
                    }
                }
                PropOps::set_or_create_prop_value(self, unsafe { &mut *receiver_ptr }, prop_name_si, val);
                return Ok(());
            }
            // pos 是存储索引（get_own_property_slot 对数组已加元素区偏移）。
            obj.set_prop_storage(pos as usize, val);
            PropOps::sync_global_builtin_mirror(self, obj, prop_name_si, val);
            return Ok(());
        }

        // ownDesc 缺失（OrdinarySetWithOwnDescriptor 步 1）：原型存在时路由
        // parent.[[Set]](P, V, Receiver)——继承访问器 / 只读属性 / 原型链上的
        // 代理层全部由父层自身 [[Set]] 判定（receiver 原样透传，setter 的 this
        // 即 receiver）；原型链走完（或深度到界）时 CreateDataProperty(Receiver,
        // P, V)。
        if depth < MAX_PROTO_CHAIN_DEPTH {
            // 经 [[GetPrototypeOf]] 路由取父层：代理父层经 trap 取原型，
            // 父层自身 [[Set]] 由递归入口判定。
            let parent = self.get_prototype_of(obj)?;
            if parent.is_object() {
                // SAFETY: parent 为值携带的非空对象指针，对象在本会话内存活；
                // 写路径不移动对象。
                return self.ordinary_set_inner(
                    unsafe { &mut *parent.as_js_object_ptr() },
                    prop_name_si,
                    val,
                    receiver,
                    contract,
                    depth + 1,
                );
            }
        }
        // CreateDataProperty：receiver 须为对象且可扩展。
        if !receiver.is_object() {
            if strict {
                return self.write_protection_failure(builtin, "receiver is not an object");
            }
            return Ok(());
        }
        let receiver_ptr = receiver.as_js_object_ptr();
        // SAFETY: receiver_ptr 为 receiver 值携带的非空对象指针，对象在本会话
        // 内存活；写路径不移动对象。
        let receiver_obj = unsafe { &*receiver_ptr };
        if !receiver_obj.is_extensible() {
            if strict {
                return self.write_protection_failure(builtin, "object is not extensible");
            }
            return Ok(());
        }
        // receiver 为代理：经 receiver 的 [[GetOwnProperty]]（gOPD trap）判既有
        // 描述符——缺失走 CreateDataProperty（完整描述符），可写数据走
        // Receiver[[DefineOwnProperty]](P, {value: V})（部分描述符）。
        if receiver_obj.is_proxy_obj() {
            let ok = PropOps::proxy_set_via_receiver(self, receiver_obj, prop_name_si, val, strict, builtin)?;
            if !ok {
                // [[Set]] 返 false：严格抛 TypeError，sloppy 静默 no-op。
                if strict {
                    return self.write_protection_failure(builtin, "Proxy set failed");
                }
                return Ok(());
            }
            return Ok(());
        }
        // receiver 为 TypedArray 且非基对象：写入路由到 receiver 的 [[Set]]
        // （数值键：界内元素写 / 数字无效强转后丢弃；非数字键：落 receiver
        // 属性），不在基对象上建影子属性。
        if !std::ptr::eq(receiver_ptr, obj as *mut JsObject) && receiver_obj.is_typed_array_obj() {
            return oxide_builtins_typed_arrays::typed_array::typed_array_receiver_set(
                self,
                unsafe { &mut *receiver_ptr },
                prop_name_si,
                val,
            )
            .map_err(|e| e.to_string().into());
        }
        // 数组索引增长（index >= 当前 length）过 length 可写性检查：与 define 侧
        // `define_array_index_element` 同序；length 不可写时严格抛 TypeError、
        // sloppy 静默。
        if let Some(index) = self.array_index_from_property_key(prop_name_si) {
            if receiver_obj.is_array() && index >= receiver_obj.logical_len() && !receiver_obj.is_length_writable() {
                return self.array_length_write_failure(
                    strict,
                    builtin,
                    "Cannot add property, array length is not writable",
                );
            }
        }
        PropOps::set_or_create_prop_value(self, unsafe { &mut *receiver_ptr }, prop_name_si, val);
        Ok(())
    }
    pub fn set_array_length_value(
        &mut self, obj: &mut JsObject, val: JsValue, strict: bool, builtin: bool,
    ) -> Result<(), VmError> {
        // 可写位判定先于 ArrayLength：入口即不可写时不执行强转——用户强转副作用
        // 不触发，强转期抛出的自定义错误也不得穿透 kind。
        if !obj.is_length_writable() {
            return self.array_length_write_failure(strict, builtin, "Cannot assign to read only property 'length'");
        }

        // ToNumber(BigInt) 抛 TypeError：在通用强转近似接受 BigInt 之前拦截。
        if val.is_bigint() {
            return self.write_protection_failure(builtin, "Cannot convert a BigInt value to a number");
        }

        let pc_before = self.pc;
        let new_len = self.coerce_uint32_bounded(val)?;
        // 强转抛错在主 dispatch 下已 unwind 到外围 catch，此时 opcode 不得继续，
        // 直接返回由 dispatch 执行 catch，避免二次抛错覆盖原异常。
        if self.pc != pc_before {
            return Ok(());
        }
        let number_len = self.coerce_number_bounded(val)?;
        if self.pc != pc_before {
            return Ok(());
        }
        if new_len as f64 != number_len {
            if builtin {
                return Err(self.error_message_text("RangeError", "Invalid array length").into());
            }
            return self.raise_range_error("Invalid array length");
        }

        // 两次强转后重新判定：强转期间用户代码可能已把 length 收窄为不可写。
        if !obj.is_length_writable() {
            return self.array_length_write_failure(strict, builtin, "Cannot assign to read only property 'length'");
        }

        let old_logical = obj.logical_len();
        let target_len = self.array_length_shrink_target(obj, new_len, old_logical);
        self.apply_array_length(obj, target_len);
        obj.bump_generation();

        if target_len != new_len {
            return self.array_length_write_failure(strict, builtin, "Cannot assign to read only property 'length'");
        }
        Ok(())
    }
    pub fn array_length_write_failure(&mut self, strict: bool, builtin: bool, msg: &str) -> Result<(), VmError> {
        if !strict {
            return Ok(());
        }
        self.write_protection_failure(builtin, msg)
    }
    pub fn write_protection_failure(&mut self, builtin: bool, msg: &str) -> Result<(), VmError> {
        if builtin {
            Err(self.error_message_text("TypeError", msg).into())
        } else {
            self.raise_type_error(msg)
        }
    }
    pub fn proxy_target_desc(
        &self, target: JsValue, prop_name_si: u32,
    ) -> Option<(JsValue, bool, PropAttributes, JsValue, JsValue)> {
        // SAFETY: target 由构造器校验为非空对象指针。
        let target_obj = unsafe { &*target.as_js_object_ptr() };
        // target 自身为代理时其存储恒空：沿代理链落到终极 target 读自身
        // 描述符（不变量检查与属性补全均按终极 target 口径）。
        let target_obj = Self::ultimate_proxy_target(target_obj);
        let pos = PropOps::get_own_property_slot(self, target_obj, prop_name_si)?;
        let meta = target_obj.prop_meta_at(pos)?;
        Some((target_obj.get_prop_at(pos), meta.is_accessor, meta.attributes, meta.get, meta.set))
    }
    pub fn proxy_set_invariant_check(
        &mut self, target: JsValue, prop_name_si: u32, val: JsValue, builtin: bool,
    ) -> Result<(), VmError> {
        let Some((target_val, is_accessor, attrs, _, set)) = self.proxy_target_desc(target, prop_name_si) else {
            return Ok(());
        };
        if !attrs.configurable() {
            if is_accessor {
                if set.is_undefined() {
                    return self.proxy_invariant_failure(
                        builtin,
                        "Proxy set trap reported true for a non-configurable target accessor without setter",
                    );
                }
            } else if !attrs.writable() && !oxide_runtime_api::same_value(val, target_val) {
                return self.proxy_invariant_failure(
                    builtin,
                    "Proxy set trap reported true for a non-writable target property",
                );
            }
        }
        Ok(())
    }
    pub fn proxy_get_invariant_check(
        &mut self, target: JsValue, prop_name_si: u32, trap_result: JsValue, builtin: bool,
    ) -> Result<(), VmError> {
        let Some((target_val, is_accessor, attrs, get, _)) = self.proxy_target_desc(target, prop_name_si) else {
            return Ok(());
        };
        if !attrs.configurable() {
            if is_accessor {
                if get.is_undefined() && !trap_result.is_undefined() {
                    return self.proxy_invariant_failure(
                        builtin,
                        "Proxy get trap returned a value for a non-configurable target accessor without getter",
                    );
                }
            } else if !attrs.writable() && !oxide_runtime_api::same_value(trap_result, target_val) {
                return self.proxy_invariant_failure(
                    builtin,
                    "Proxy get trap returned a different value for a non-writable target property",
                );
            }
        }
        Ok(())
    }
    pub fn proxy_invariant_failure(&mut self, builtin: bool, msg: &str) -> Result<(), VmError> {
        if builtin {
            let exc = oxide_runtime_api::error::create_type_error(self, msg);
            self.last_uncaught_value = Some(exc);
            Err(self.error_message_text("TypeError", msg).into())
        } else {
            self.raise_type_error(msg)
        }
    }
    pub fn proxy_define_invariant_check(
        &mut self, target: JsValue, prop_name_si: u32, attributes: PropAttributes, data: Option<(JsValue, bool)>,
        accessor: Option<(JsValue, JsValue)>,
    ) -> Result<(), VmError> {
        // SAFETY: target 由构造器校验为非空对象指针。
        let target_obj = unsafe { &*target.as_js_object_ptr() };
        let extensible = target_obj.is_extensible();
        let desc_configurable = attributes.configurable();
        let desc_enumerable = attributes.enumerable();
        let fail = |msg: &str| Err(self.error_message_text("TypeError", msg).into());
        match self.proxy_target_desc(target, prop_name_si) {
            None => {
                if !extensible {
                    return fail("Proxy defineProperty trap reported true for a non-extensible target");
                }
                if !desc_configurable {
                    return fail(
                        "Proxy defineProperty trap reported true for a non-configurable descriptor on a missing target property",
                    );
                }
                Ok(())
            }
            Some((cur_value, cur_accessor, cur_attrs, cur_get, cur_set)) => {
                if !cur_attrs.configurable() {
                    if desc_configurable {
                        return fail("Proxy defineProperty trap reported true for a non-configurable target property");
                    }
                    if cur_attrs.enumerable() != desc_enumerable {
                        return fail("Proxy defineProperty trap reported true for a non-configurable target property");
                    }
                    match (cur_accessor, data.is_some()) {
                        (false, true) => {
                            let (desc_value, desc_writable) = data.unwrap();
                            if !cur_attrs.writable() && desc_writable {
                                return fail(
                                    "Proxy defineProperty trap reported true for a non-writable target property",
                                );
                            }
                            if !oxide_runtime_api::same_value(cur_value, desc_value) {
                                return fail(
                                    "Proxy defineProperty trap reported true for a non-writable target property",
                                );
                            }
                        }
                        (false, false) | (true, true) => {
                            return fail(
                                "Proxy defineProperty trap reported true for a non-configurable target property",
                            );
                        }
                        (true, false) => {
                            let (get, set) = accessor.expect("访问器形态");
                            if !oxide_runtime_api::same_value(cur_get, get) {
                                return fail(
                                    "Proxy defineProperty trap reported true for a non-configurable target property",
                                );
                            }
                            if !oxide_runtime_api::same_value(cur_set, set) {
                                return fail(
                                    "Proxy defineProperty trap reported true for a non-configurable target property",
                                );
                            }
                        }
                    }
                }
                if !desc_configurable && cur_attrs.configurable() {
                    return fail("Proxy defineProperty trap reported true for a configurable target property");
                }
                if !cur_accessor && !cur_attrs.configurable() && cur_attrs.writable() {
                    if let Some((_, desc_writable)) = data {
                        if !desc_writable {
                            return fail(
                                "Proxy defineProperty trap reported true for a non-configurable writable target property",
                            );
                        }
                    }
                }
                Ok(())
            }
        }
    }
    pub fn proxy_receiver_own_descriptor(
        &mut self, receiver_proxy: &JsObject, prop_name_si: u32,
    ) -> Result<Option<JsValue>, VmError> {
        let target = oxide_builtins_core::proxy::proxy_state_ref(receiver_proxy)
            .expect("状态盒")
            .target;
        let key = oxide_builtins_core::object::key_si_to_js_key(self, prop_name_si);
        let trap_result = match crate::proxy::call_trap(
            self,
            receiver_proxy,
            self.perm_intern("getOwnPropertyDescriptor"),
            &[target, key],
        ) {
            Ok(r) => r,
            Err(e) => return self.proxy_trap_call_failure(e).map(|_| None),
        };
        if let Some(r) = trap_result {
            // gOPD trap 返 undefined 表示无属性（规范 [[GetOwnProperty]] 语义）；
            // 非对象结果同按缺失处理。
            return if r.is_object() { Ok(Some(r)) } else { Ok(None) };
        }
        // SAFETY: target 由构造器校验为非空对象指针。
        let target_obj = unsafe { &*target.as_js_object_ptr() };
        if target_obj.is_proxy_obj() {
            return self.proxy_receiver_own_descriptor(target_obj, prop_name_si);
        }
        // 普通 target：读自身描述符（缺失返 None）；deferred namespace 求值
        // 触发失败以异常值上抛，原值入 uncaught 侧通道由调用边界原值重抛。
        match oxide_builtins_core::object::own_descriptor_value(self, target_obj, prop_name_si) {
            Ok(desc) => Ok(desc),
            Err(exc) => {
                self.last_uncaught_value = Some(exc);
                Err(self.error_message_text("Error", "deferred namespace evaluation failed").into())
            }
        }
    }
    pub fn read_desc_form(&self, desc: JsValue) -> (bool, bool) {
        // SAFETY: desc 为值携带的非空对象指针。
        let desc_obj = unsafe { &*desc.as_js_object_ptr() };
        let is_accessor = PropOps::resolve_property(self, desc_obj, self.perm_intern("get")).is_some()
            || PropOps::resolve_property(self, desc_obj, self.perm_intern("set")).is_some();
        let writable = if is_accessor {
            true
        } else {
            PropOps::resolve_property(self, desc_obj, self.perm_intern("writable"))
                .map(oxide_runtime_api::to_boolean)
                .unwrap_or(true)
        };
        (is_accessor, writable)
    }
    pub fn is_extensible_through_proxy(&mut self, obj: &JsObject) -> Result<bool, VmError> {
        if !obj.is_proxy_obj() {
            return Ok(obj.is_extensible());
        }
        let target = oxide_builtins_core::proxy::proxy_state_ref(obj).expect("状态盒").target;
        match crate::proxy::call_trap(self, obj, self.perm_intern("isExtensible"), &[target]) {
            Ok(Some(r)) => Ok(oxide_runtime_api::to_boolean(r)),
            Ok(None) => {
                // SAFETY: target 由构造器校验为非空对象指针。
                let target_obj = unsafe { &*target.as_js_object_ptr() };
                self.is_extensible_through_proxy(target_obj)
            }
            Err(e) => self.proxy_trap_call_failure(e).map(|_| obj.is_extensible()),
        }
    }
    pub fn ultimate_proxy_target(obj: &JsObject) -> &JsObject {
        let mut cur = obj;
        while cur.is_proxy_obj() {
            // SAFETY: target 由构造器校验为非空对象指针。
            let target = oxide_builtins_core::proxy::proxy_state_ref(cur).expect("状态盒").target;
            cur = unsafe { &*target.as_js_object_ptr() };
        }
        cur
    }
    pub fn define_on_target_bool(
        &mut self, target: JsValue, prop_name_si: u32, val: JsValue, attrs: PropAttributes,
    ) -> Result<bool, VmError> {
        // SAFETY: target 由构造器校验为非空对象指针。
        let target_obj = unsafe { &*target.as_js_object_ptr() };
        match PropOps::define_data_property(self, unsafe { &mut *target.as_js_object_ptr() }, prop_name_si, val, attrs)
        {
            Ok(()) => Ok(true),
            Err(e) => {
                let ultimate = Self::ultimate_proxy_target(target_obj);
                let is_new = PropOps::get_own_property_slot(self, ultimate, prop_name_si).is_none();
                if !self.is_extensible_through_proxy(target_obj)? && is_new {
                    return Ok(false);
                }
                Err(e)
            }
        }
    }
    pub fn proxy_define_on_receiver(
        &mut self, receiver_proxy: &JsObject, prop_name_si: u32, val: JsValue, receiver_configurable: bool,
    ) -> Result<bool, VmError> {
        let target = oxide_builtins_core::proxy::proxy_state_ref(receiver_proxy)
            .expect("状态盒")
            .target;
        let key = oxide_builtins_core::object::key_si_to_js_key(self, prop_name_si);
        let desc = crate::proxy::set_partial_trap_desc(self, val);
        let trap_result = match crate::proxy::call_trap(
            self,
            receiver_proxy,
            self.perm_intern("defineProperty"),
            &[target, key, desc],
        ) {
            Ok(r) => r,
            Err(e) => return self.proxy_trap_call_failure(e).map(|_| false),
        };
        if let Some(r) = trap_result {
            if crate::proxy::trap_bool_result(r, "defineProperty")? {
                let completed = self.receiver_set_completed_attrs(target, prop_name_si, receiver_configurable);
                self.proxy_define_invariant_check(
                    target,
                    prop_name_si,
                    completed,
                    Some((val, completed.writable())),
                    None,
                )?;
                return self.define_on_target_bool(target, prop_name_si, val, completed);
            }
            return Ok(false);
        }
        // trap 缺失：落穿 target 的普通定义（同口径补全）。
        let completed = self.receiver_set_completed_attrs(target, prop_name_si, receiver_configurable);
        self.define_on_target_bool(target, prop_name_si, val, completed)
    }
    pub fn proxy_create_data_property(
        &mut self, receiver_proxy: &JsObject, prop_name_si: u32, val: JsValue,
    ) -> Result<bool, VmError> {
        let target = oxide_builtins_core::proxy::proxy_state_ref(receiver_proxy)
            .expect("状态盒")
            .target;
        let key = oxide_builtins_core::object::key_si_to_js_key(self, prop_name_si);
        let full = oxide_types::object::PropAttributes::DEFAULT_DATA;
        let desc =
            crate::proxy::define_trap_desc(self, Some((val, true)), JsValue::undefined(), JsValue::undefined(), full);
        let trap_result = match crate::proxy::call_trap(
            self,
            receiver_proxy,
            self.perm_intern("defineProperty"),
            &[target, key, desc],
        ) {
            Ok(r) => r,
            Err(e) => return self.proxy_trap_call_failure(e).map(|_| false),
        };
        if let Some(r) = trap_result {
            if crate::proxy::trap_bool_result(r, "defineProperty")? {
                self.proxy_define_invariant_check(target, prop_name_si, full, Some((val, true)), None)?;
                return self.define_on_target_bool(target, prop_name_si, val, full);
            }
            return Ok(false);
        }
        // trap 缺失：落穿 target 的普通定义。
        self.define_on_target_bool(target, prop_name_si, val, full)
    }
    pub fn read_desc_configurable(&self, desc: JsValue) -> bool {
        // SAFETY: desc 为值携带的非空对象指针。
        let desc_obj = unsafe { &*desc.as_js_object_ptr() };
        PropOps::resolve_property(self, desc_obj, self.perm_intern("configurable"))
            .map(oxide_runtime_api::to_boolean)
            .unwrap_or(false)
    }
    pub fn receiver_set_completed_attrs(
        &self, target: JsValue, prop_name_si: u32, receiver_configurable: bool,
    ) -> PropAttributes {
        if receiver_configurable {
            return oxide_types::object::PropAttributes::DEFAULT_DATA;
        }
        self.proxy_target_desc(target, prop_name_si)
            .map(|(_, _, attrs, _, _)| attrs)
            .unwrap_or(oxide_types::object::PropAttributes::DEFAULT_DATA)
    }
    pub fn set_to_receiver(
        &mut self, prop_name_si: u32, val: JsValue, receiver: JsValue, index: usize, builtin: bool,
    ) -> Result<(), VmError> {
        let receiver_ptr = receiver.as_js_object_ptr();
        if receiver_ptr.is_null() {
            return self.write_protection_failure(builtin, "Cannot set property on a primitive receiver");
        }
        // SAFETY: receiver_ptr 为 receiver 值携带的非空对象指针，对象在会话内
        // 存活；此处顺序读写，写路径不移动对象。
        let receiver_obj = unsafe { &*receiver_ptr };
        if receiver_obj.is_typed_array_obj() {
            let live = oxide_builtins_typed_arrays::typed_array::ta_view_length(self, receiver_obj);
            if index >= live {
                return self.write_protection_failure(builtin, "TypedArray receiver index out of bounds");
            }
            return oxide_builtins_typed_arrays::typed_array::typed_array_element_set(
                self,
                receiver_obj,
                index as u32,
                val,
            )
            .map_err(|e| e.to_string().into());
        }
        if let Some(pos) = PropOps::get_own_property_slot(self, receiver_obj, prop_name_si) {
            if let Some(meta) = receiver_obj.prop_meta_at(pos) {
                // own accessor（setter 不调用）与不可写数据均失败。
                if meta.is_accessor || !meta.attributes.writable() {
                    return self.write_protection_failure(builtin, "Cannot set property on the receiver");
                }
            }
            // SAFETY: 同 receiver_ptr 所指对象，写路径不移动对象。
            unsafe { (*receiver_ptr).set_prop_storage(pos as usize, val) };
            PropOps::sync_global_builtin_mirror(self, receiver_obj, prop_name_si, val);
            return Ok(());
        }
        if !receiver_obj.is_extensible() {
            return self.write_protection_failure(builtin, "The receiver is not extensible");
        }
        // SAFETY: 同 receiver_ptr 所指对象，写路径不移动对象。
        PropOps::set_or_create_prop_value(self, unsafe { &mut *receiver_ptr }, prop_name_si, val);
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn define_array_index_element(
        &mut self, obj: &mut JsObject, index: u32, val: JsValue, attributes: PropAttributes, is_accessor: bool,
        get: JsValue, set: JsValue,
    ) -> Result<(), VmError> {
        let pos = index as usize;
        if pos > oxide_types::object::MAX_DENSE_PROPS {
            return Err("array index out of dense range".to_string().into());
        }
        // 数组 exotic [[DefineOwnProperty]]：索引达到/超过当前 length 时须增长 length，
        // length 不可写则拒绝；索引小于 length 的元素重定义不受此限。
        if pos as u32 >= obj.logical_len() && !obj.is_length_writable() {
            return Err("cannot define property beyond non-writable length".to_string().into());
        }
        // 新元素（越界或 hole 空洞）要求对象可扩展；已有元素重定义不受限（走下方
        // non-configurable 校验）。
        let is_new = pos >= obj.array_prop_count as usize || obj.prop_meta_at(pos).is_some_and(|m| m.is_hole());
        if is_new && !obj.is_extensible() {
            return Err("object is not extensible".to_string().into());
        }
        let pos = pos as u32;
        if let Some(current) = obj.prop_meta_at(pos) {
            if !current.attributes.configurable() {
                if current.is_accessor != is_accessor {
                    return Err("cannot redefine non-configurable property".to_string().into());
                }
                if current.attributes.enumerable() != attributes.enumerable() {
                    return Err("cannot redefine non-configurable property".to_string().into());
                }
                if current.attributes.configurable() != attributes.configurable() {
                    return Err("cannot redefine non-configurable property".to_string().into());
                }
                if is_accessor {
                    if current.get != get || current.set != set {
                        return Err("cannot redefine non-configurable property".to_string().into());
                    }
                } else if !current.attributes.writable()
                    && (attributes.writable() || !coercion::same_value(obj.get_prop_at(pos), val))
                {
                    return Err("cannot redefine non-configurable property".to_string().into());
                }
            }
        }
        obj.set_prop_at(pos, val);
        if is_accessor {
            obj.set_accessor_meta(pos, get, set, attributes);
        } else {
            obj.set_data_meta(pos, attributes);
        }
        obj.bump_generation();
        Ok(())
    }
    pub fn define_array_length(
        &mut self, obj: &mut JsObject, val: JsValue, attributes: PropAttributes,
    ) -> Result<(), VmError> {
        // BigInt 无 ToNumber 语义（ToNumber(BigInt) 抛 TypeError）：在强转前拦截，
        // 避免通用 to_number 的近似分支把 1n 当作 1.0 接受。
        if val.is_bigint() {
            return Err(self
                .error_message_text("TypeError", "Cannot convert a BigInt value to a number")
                .into());
        }

        // [[Value]] 两次强转都要实际执行（可触发用户代码），且须早于描述符校验；
        // 两次强转之间用户代码可能把 length 收窄为不可写。清空未捕获槽后执行，
        // 槽内值必为本次强转产生；用户抛出时原值转存专用槽供入口原值重抛，
        // 引擎转换失败（如 Symbol）留空由消息前缀重建 TypeError。
        self.last_uncaught_value = None;
        let new_len = match self.coerce_uint32_bounded(val) {
            Ok(v) => v,
            Err(msg) => {
                self.pending_length_exception = self.last_uncaught_value.take();
                return Err(msg);
            }
        };
        let number_len = match self.coerce_number_bounded(val) {
            Ok(v) => v,
            Err(msg) => {
                self.pending_length_exception = self.last_uncaught_value.take();
                return Err(msg);
            }
        };
        if new_len as f64 != number_len {
            return Err(self.error_message_text("RangeError", "Invalid array length").into());
        }

        let old_logical = obj.logical_len();
        // 当前 length 是不可配置、不可枚举的数据属性；writable 由冻结标志与独立位决定。
        if attributes.configurable() || attributes.enumerable() {
            return Err("cannot redefine non-configurable property".to_string().into());
        }
        if !obj.is_length_writable() && (attributes.writable() || new_len != old_logical) {
            return Err("cannot redefine non-configurable property".to_string().into());
        }

        // 收缩按 ArraySetLength 删除循环语义求目标长度（部分截断 / 完整截断）。
        let target_len = self.array_length_shrink_target(obj, new_len, old_logical);

        self.apply_array_length(obj, target_len);
        obj.set_length_non_writable(!attributes.writable());
        obj.bump_generation();

        if target_len != new_len {
            return Err("cannot redefine non-configurable property".to_string().into());
        }
        Ok(())
    }
    pub fn array_length_shrink_target(&self, obj: &JsObject, new_len: u32, old_logical: u32) -> u32 {
        if new_len < old_logical {
            match self.highest_non_configurable_index(obj, new_len, old_logical) {
                Some(blocker) => blocker + 1,
                None => new_len,
            }
        } else {
            new_len
        }
    }
    pub fn highest_non_configurable_index(&self, obj: &JsObject, from: u32, old_len: u32) -> Option<u32> {
        // 稠密元素区降序扫描：首个不可配置索引即稠密区阻挡点。
        let scan_hi = (old_len as usize).min(obj.array_prop_count as usize);
        let mut dense_highest: Option<u32> = None;
        for idx in (from as usize..scan_hi).rev() {
            if obj.prop_meta_at(idx).is_some_and(|m| !m.attributes.configurable()) {
                dense_highest = Some(idx as u32);
                break;
            }
        }

        // 命名整数键区：取范围内不可配置键的最高索引。
        let mut named_highest: Option<u32> = None;
        for (index, meta) in self.named_int_keys_in_range(obj, from, old_len) {
            if meta.is_some_and(|m| !m.attributes.configurable())
                && (named_highest.is_none() || index > named_highest.unwrap())
            {
                named_highest = Some(index);
            }
        }

        dense_highest.max(named_highest)
    }
    /// shape 链命名槽定位：收集全部命名属性键表（根→叶序，即插入序；
    /// pos 计数含符号键，与物理存储对齐）。命名整数键范围查询与删除重建共用。
    fn named_prop_names(&self, obj: &JsObject) -> Vec<u32> {
        let mut names: Vec<u32> = Vec::new();
        let mut cursor = Some(obj.shape_id());
        while let Some(id) = cursor {
            if id == EMPTY_SHAPE_ID {
                break;
            }
            let Some(shape) = self.kernel_core.shape_forge().get_shape(id) else {
                break;
            };
            cursor = shape.parent;
            if shape.property_name != u32::MAX {
                names.push(shape.property_name);
            }
        }
        names.reverse();
        names
    }
    pub fn named_int_keys_in_range(&self, obj: &JsObject, from: u32, to: u32) -> Vec<(u32, Option<PropMetaEntry>)> {
        let names = self.named_prop_names(obj);
        let count = obj.array_prop_count as usize;
        names
            .iter()
            .enumerate()
            .filter_map(|(pos, &name)| {
                self.array_index_from_property_key(name)
                    .filter(|&index| index >= from && index < to)
                    .map(|index| (index, obj.prop_meta_at(count + pos)))
            })
            .collect()
    }
    pub fn delete_named_int_keys_in_range(&mut self, obj: &mut JsObject, from: u32, to: u32) {
        let names = self.named_prop_names(obj);
        let in_range = |name: u32| self.array_index_from_property_key(name).is_some_and(|i| i >= from && i < to);
        // 无命中键时零重建。
        if !names.iter().any(|&name| in_range(name)) {
            return;
        }
        let count = obj.array_prop_count as usize;
        let retained: Vec<(u32, JsValue, Option<PropMetaEntry>)> = names
            .iter()
            .enumerate()
            .filter(|&(_, &name)| !in_range(name))
            .map(|(pos, &name)| {
                let store = count + pos;
                (name, obj.get_prop_at(store), obj.prop_meta_at(store))
            })
            .collect();
        obj.set_shape_id(EMPTY_SHAPE_ID);
        obj.clear_named_props();
        for (si, value, meta) in retained {
            let shape = self.kernel_core.shape_forge().make_shape(obj.shape_id(), si);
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
    }
    pub fn apply_array_length(&mut self, obj: &mut JsObject, final_len: u32) {
        let old_logical = obj.logical_len();
        let old_count = obj.array_prop_count as usize;
        let new_phys = (final_len as usize).min(oxide_types::object::MAX_DENSE_PROPS);
        obj.set_prop_count(new_phys);

        // 扩出的槽是稀疏 hole：存在性检查与原型链读取须视同不存在。
        for idx in old_count..new_phys {
            obj.mark_hole_at(idx);
        }

        // 收缩：删除命名整数键 [final_len, old_logical)，防截断后稀疏键
        // 残留被读回。
        if final_len < old_logical {
            self.delete_named_int_keys_in_range(obj, final_len, old_logical);
        }

        if final_len as usize > oxide_types::object::MAX_DENSE_PROPS {
            obj.set_array_len_override(final_len);
        } else {
            obj.clear_array_len_override();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use oxide_runtime_api::NativeResult;
    use oxide_types::object::NativeFnPtr;

    fn native_return_7(_vm: &mut Vm, _args: &[u8]) -> NativeResult {
        NativeResult::Ok(JsValue::int(7))
    }

    fn native_get_marker(vm: &mut Vm, args: &[u8]) -> NativeResult {
        let this_val = vm.reg(args[0]);
        if !this_val.is_object() {
            return NativeResult::Ok(JsValue::undefined());
        }
        let marker_si = vm.kernel_core.perm_interner().intern("marker").0;
        let obj = unsafe { &*this_val.as_js_object_ptr() };
        NativeResult::Ok(PropOps::resolve_property(vm, obj, marker_si).unwrap_or(JsValue::undefined()))
    }

    fn native_set_marker(vm: &mut Vm, args: &[u8]) -> NativeResult {
        let this_val = vm.reg(args[0]);
        let value = vm.reg(args[1]);
        if !this_val.is_object() {
            return NativeResult::Ok(JsValue::undefined());
        }
        let marker_si = vm.kernel_core.perm_interner().intern("marker").0;
        let obj = unsafe { &mut *this_val.as_js_object_ptr() };
        PropOps::set_or_create_prop_value(vm, obj, marker_si, value);
        NativeResult::Ok(JsValue::undefined())
    }

    fn native_function(vm: &mut Vm, f: crate::native::NativeFn) -> JsValue {
        let proto = vm.realm.session.borrow().builtin_world().function_proto.as_ptr() as *mut JsObject;
        let mut obj = JsObject::new_empty(oxide_kernel::shape_forge::EMPTY_SHAPE_ID, JsValue::from_js_object(proto));
        obj.set_function(true);
        // SAFETY: f 是 NativeFn 函数项，可作为 NativeFnPtr 存储。
        obj.set_native_fn(Some(unsafe { NativeFnPtr::from_raw(f as *const ()) }));
        JsValue::object(vm.alloc_object(obj) as *mut u8)
    }

    fn plain_object(vm: &mut Vm) -> JsValue {
        let proto = vm.realm.session.borrow().builtin_world().object_proto.as_ptr() as *mut JsObject;
        let obj = JsObject::new_empty(oxide_kernel::shape_forge::EMPTY_SHAPE_ID, JsValue::from_js_object(proto));
        JsValue::object(vm.alloc_object(obj) as *mut u8)
    }

    fn add_accessor(vm: &mut Vm, obj_val: JsValue, name: &str, get: JsValue, set: JsValue) {
        let si = vm.kernel_core.perm_interner().intern(name).0;
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        let shape_id = vm.kernel_core.shape_forge().make_shape(obj.shape_id(), si);
        obj.set_shape_id(shape_id);
        let pos = obj.push_prop(JsValue::undefined());
        obj.set_accessor_meta(pos, get, set, PropAttributes::DEFAULT_DATA);
        obj.bump_generation();
    }

    fn set_data(vm: &mut Vm, obj_val: JsValue, name: &str, val: JsValue) {
        let si = vm.kernel_core.perm_interner().intern(name).0;
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        PropOps::set_or_create_prop_value(vm, obj, si, val);
    }

    #[test]
    fn ordinary_get_calls_own_native_getter() {
        let mut vm = Vm::new();
        let obj_val = plain_object(&mut vm);
        let getter = native_function(&mut vm, native_return_7);
        add_accessor(&mut vm, obj_val, "x", getter, JsValue::undefined());

        let x_si = vm.kernel_core.perm_interner().intern("x").0;
        let obj = unsafe { &*obj_val.as_js_object_ptr() };
        let value = PropOps::ordinary_get(&mut vm, obj, x_si, obj_val).expect("getter");
        assert_eq!(value, JsValue::int(7));
    }

    #[test]
    fn ordinary_set_calls_own_native_setter() {
        let mut vm = Vm::new();
        let obj_val = plain_object(&mut vm);
        let setter = native_function(&mut vm, native_set_marker);
        add_accessor(&mut vm, obj_val, "x", JsValue::undefined(), setter);

        let x_si = vm.kernel_core.perm_interner().intern("x").0;
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        PropOps::ordinary_set(&mut vm, obj, x_si, JsValue::int(9), obj_val, true).expect("setter");

        let marker_si = vm.kernel_core.perm_interner().intern("marker").0;
        let obj = unsafe { &*obj_val.as_js_object_ptr() };
        assert_eq!(PropOps::resolve_property(&vm, obj, marker_si), Some(JsValue::int(9)));
    }

    #[test]
    fn inherited_getter_uses_original_receiver() {
        let mut vm = Vm::new();
        let proto_val = plain_object(&mut vm);
        let child_val = plain_object(&mut vm);
        let getter = native_function(&mut vm, native_get_marker);
        add_accessor(&mut vm, proto_val, "x", getter, JsValue::undefined());
        set_data(&mut vm, child_val, "marker", JsValue::int(42));
        unsafe {
            (*child_val.as_js_object_ptr()).set_proto(proto_val).expect("proto");
        }

        let x_si = vm.kernel_core.perm_interner().intern("x").0;
        let child = unsafe { &*child_val.as_js_object_ptr() };
        let value = PropOps::ordinary_get(&mut vm, child, x_si, child_val).expect("getter");
        assert_eq!(value, JsValue::int(42));
    }

    #[test]
    fn inherited_setter_uses_original_receiver() {
        let mut vm = Vm::new();
        let proto_val = plain_object(&mut vm);
        let child_val = plain_object(&mut vm);
        let setter = native_function(&mut vm, native_set_marker);
        add_accessor(&mut vm, proto_val, "x", JsValue::undefined(), setter);
        unsafe {
            (*child_val.as_js_object_ptr()).set_proto(proto_val).expect("proto");
        }

        let x_si = vm.kernel_core.perm_interner().intern("x").0;
        let child = unsafe { &mut *child_val.as_js_object_ptr() };
        PropOps::ordinary_set(&mut vm, child, x_si, JsValue::int(12), child_val, true).expect("setter");

        let marker_si = vm.kernel_core.perm_interner().intern("marker").0;
        let child = unsafe { &*child_val.as_js_object_ptr() };
        let proto = unsafe { &*proto_val.as_js_object_ptr() };
        assert_eq!(PropOps::resolve_property(&vm, child, marker_si), Some(JsValue::int(12)));
        assert_eq!(PropOps::resolve_property(&vm, proto, marker_si), None);
    }

    #[test]
    fn deep_inherited_setter_uses_original_receiver() {
        let mut vm = Vm::new();
        let grand_proto_val = plain_object(&mut vm);
        let proto_val = plain_object(&mut vm);
        let child_val = plain_object(&mut vm);
        let setter = native_function(&mut vm, native_set_marker);
        add_accessor(&mut vm, grand_proto_val, "x", JsValue::undefined(), setter);
        unsafe {
            (*proto_val.as_js_object_ptr()).set_proto(grand_proto_val).expect("proto");
            (*child_val.as_js_object_ptr()).set_proto(proto_val).expect("proto");
        }

        let x_si = vm.kernel_core.perm_interner().intern("x").0;
        let child = unsafe { &mut *child_val.as_js_object_ptr() };
        PropOps::ordinary_set(&mut vm, child, x_si, JsValue::int(15), child_val, true).expect("setter");

        let marker_si = vm.kernel_core.perm_interner().intern("marker").0;
        let child = unsafe { &*child_val.as_js_object_ptr() };
        assert_eq!(PropOps::resolve_property(&vm, child, marker_si), Some(JsValue::int(15)));
    }

    #[test]
    fn ordinary_data_property_still_reads_and_writes_without_meta() {
        let mut vm = Vm::new();
        let obj_val = plain_object(&mut vm);
        set_data(&mut vm, obj_val, "x", JsValue::int(1));

        let x_si = vm.kernel_core.perm_interner().intern("x").0;
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        assert!(!obj.has_prop_meta());
        assert_eq!(PropOps::ordinary_get(&mut vm, obj, x_si, obj_val).expect("get"), JsValue::int(1));
        PropOps::ordinary_set(&mut vm, obj, x_si, JsValue::int(2), obj_val, true).expect("set");
        assert_eq!(PropOps::ordinary_get(&mut vm, obj, x_si, obj_val).expect("get"), JsValue::int(2));
    }

    // ===== 大索引（越稠密上限）写降级命名属性的行为钉 =====

    fn new_array_val(vm: &mut Vm, n: u32) -> JsValue {
        let proto = vm.realm.session.borrow().builtin_world().array_proto.as_ptr() as *mut JsObject;
        let arr =
            JsObject::new_array(oxide_kernel::shape_forge::EMPTY_SHAPE_ID, JsValue::from_js_object(proto), n as usize);
        JsValue::object(vm.alloc_object(arr) as *mut u8)
    }

    /// 数组下标键 si 推导，与写路径 `property_key_si` 同口径：小整数走整数键
    /// 区间，大整数走字符串键。
    fn array_index_si(vm: &mut Vm, index: u32) -> u32 {
        if index < oxide_types::private_key::INT_KEY_COUNT {
            oxide_types::private_key::make_int_key(index)
        } else {
            vm.kernel_core.perm_interner().intern(&index.to_string()).0
        }
    }

    #[test]
    fn large_index_write_extends_length_and_stays_named() {
        let mut vm = Vm::new();
        let a = new_array_val(&mut vm, 1);
        unsafe {
            (*a.as_js_object_ptr()).set_prop_at(0, JsValue::int(1));
        }
        let si = array_index_si(&mut vm, 2_000_000);
        PropOps::ordinary_set(&mut vm, unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(9), a, true)
            .expect("set");

        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 2_000_001, "length 扩到 index+1");
        assert_eq!(obj.array_prop_count, 1, "物理区不物化");
        assert_eq!(PropOps::ordinary_get(&mut vm, obj, si, a).expect("get"), JsValue::int(9));
        assert!(PropOps::has_property(&mut vm, obj, si).expect("has_property"), "in 为 true");
        let keys = oxide_builtins_core::object::walk_own_keys(&vm, obj);
        assert!(keys.iter().any(|(k, _)| *k == si), "枚举含大索引键");
    }

    #[test]
    fn max_uint32_index_write_is_named_and_length_unchanged() {
        let mut vm = Vm::new();
        let b = new_array_val(&mut vm, 0);
        let si = array_index_si(&mut vm, u32::MAX);
        PropOps::ordinary_set(&mut vm, unsafe { &mut *b.as_js_object_ptr() }, si, JsValue::int(9), b, true)
            .expect("set");

        let obj = unsafe { &*b.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 0, "2^32-1 不扩展 length");
        assert_eq!(PropOps::ordinary_get(&mut vm, obj, si, b).expect("get"), JsValue::int(9));
        assert!(PropOps::has_property(&mut vm, obj, si).expect("has_property"));
    }

    #[test]
    fn beyond_uint32_index_write_is_named_and_length_unchanged() {
        let mut vm = Vm::new();
        let c = new_array_val(&mut vm, 0);
        // "4294967296" 非规范数组下标（u32 解析失败），走字符串键路径。
        let si = vm.kernel_core.perm_interner().intern("4294967296").0;
        PropOps::ordinary_set(&mut vm, unsafe { &mut *c.as_js_object_ptr() }, si, JsValue::int(1), c, true)
            .expect("set");

        let obj = unsafe { &*c.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 0);
        assert_eq!(PropOps::ordinary_get(&mut vm, obj, si, c).expect("get"), JsValue::int(1));
    }

    #[test]
    fn length_shrink_deletes_named_large_index() {
        let mut vm = Vm::new();
        let d = new_array_val(&mut vm, 2);
        unsafe {
            let arr = d.as_js_object_ptr();
            (*arr).set_prop_at(0, JsValue::int(1));
            (*arr).set_prop_at(1, JsValue::int(2));
        }
        let si = array_index_si(&mut vm, 3_000_000);
        PropOps::ordinary_set(&mut vm, unsafe { &mut *d.as_js_object_ptr() }, si, JsValue::int(7), d, true)
            .expect("set");
        vm.set_array_length_value(unsafe { &mut *d.as_js_object_ptr() }, JsValue::int(5), true, true)
            .expect("length");

        let obj = unsafe { &*d.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 5);
        assert!(!PropOps::has_property(&mut vm, obj, si).expect("has_property"), "截断后 3000000 键被删");
        assert_eq!(PropOps::ordinary_get(&mut vm, obj, si, d).expect("get"), JsValue::undefined());
    }

    #[test]
    fn non_configurable_named_key_blocks_length_shrink() {
        let mut vm = Vm::new();
        let a = new_array_val(&mut vm, 1);
        unsafe {
            (*a.as_js_object_ptr()).set_prop_at(0, JsValue::int(1));
        }
        let si = array_index_si(&mut vm, 2_000_000);
        PropOps::ordinary_set(&mut vm, unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(9), a, true)
            .expect("set");

        // Object.defineProperty(a, "2000000", {value: 1, configurable: false})。
        let attrs = PropAttributes::new(true, true, false);
        PropOps::define_data_property(&mut vm, unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(1), attrs)
            .expect("define");

        // a.length = 1：截断被不可配置命名键阻挡，length 不变。
        let err = vm
            .set_array_length_value(unsafe { &mut *a.as_js_object_ptr() }, JsValue::int(1), true, true)
            .expect_err("截断被阻挡");
        assert!(err.to_string().starts_with("TypeError"), "阻挡截断须按 TypeError 失败，实际: {err}");
        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 2_000_001, "length 不变");
        assert_eq!(PropOps::ordinary_get(&mut vm, obj, si, a).expect("get"), JsValue::int(1));
    }

    #[test]
    fn dense_and_named_blockers_take_highest_on_shrink() {
        let mut vm = Vm::new();
        let a = new_array_val(&mut vm, 3);
        unsafe {
            let arr = a.as_js_object_ptr();
            (*arr).set_prop_at(0, JsValue::int(1));
            (*arr).set_prop_at(1, JsValue::int(2));
            (*arr).set_prop_at(2, JsValue::int(3));
        }
        let attrs = PropAttributes::new(true, true, false);
        // 稠密阻挡点 D=2：元素 2 改为不可配置。
        let dense_si = array_index_si(&mut vm, 2);
        PropOps::define_data_property(&mut vm, unsafe { &mut *a.as_js_object_ptr() }, dense_si, JsValue::int(3), attrs)
            .expect("define dense");

        // 命名阻挡点 N=2000000：大索引写后改为不可配置。
        let si = array_index_si(&mut vm, 2_000_000);
        PropOps::ordinary_set(&mut vm, unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(9), a, true)
            .expect("set");
        PropOps::define_data_property(&mut vm, unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(9), attrs)
            .expect("define named");

        // a.length = 1：截断被命名阻挡点 N 阻挡，最终长度取 N+1。
        let err = vm
            .set_array_length_value(unsafe { &mut *a.as_js_object_ptr() }, JsValue::int(1), true, true)
            .expect_err("截断被阻挡");
        assert!(err.to_string().starts_with("TypeError"), "阻挡截断须按 TypeError 失败，实际: {err}");
        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 2_000_001, "length 取命名阻挡点 + 1");
        assert_eq!(
            PropOps::ordinary_get(&mut vm, obj, si, a).expect("get"),
            JsValue::int(9),
            "命名不可配置键存活"
        );
        assert_eq!(
            PropOps::ordinary_get(&mut vm, obj, dense_si, a).expect("get"),
            JsValue::int(3),
            "稠密不可配置键存活"
        );
    }

    #[test]
    fn delete_named_large_index_succeeds_and_length_unchanged() {
        let mut vm = Vm::new();
        let a = new_array_val(&mut vm, 1);
        unsafe {
            (*a.as_js_object_ptr()).set_prop_at(0, JsValue::int(1));
        }
        let si = array_index_si(&mut vm, 2_000_000);
        PropOps::ordinary_set(&mut vm, unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(9), a, true)
            .expect("set");

        let outcome = oxide_builtins_core::object::delete_own_property_outcome(
            &mut vm,
            unsafe { &mut *a.as_js_object_ptr() },
            si,
        )
        .expect("delete");
        assert_eq!(outcome, oxide_builtins_core::object::DeleteOutcome::Deleted);
        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 2_000_001, "length 不变");
        assert!(!PropOps::has_property(&mut vm, obj, si).expect("has_property"));
    }

    #[test]
    fn repeated_large_index_write_is_idempotent() {
        let mut vm = Vm::new();
        let a = new_array_val(&mut vm, 1);
        unsafe {
            (*a.as_js_object_ptr()).set_prop_at(0, JsValue::int(1));
        }
        let si = array_index_si(&mut vm, 2_000_000);
        PropOps::ordinary_set(&mut vm, unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(5), a, true)
            .expect("set");
        PropOps::ordinary_set(&mut vm, unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(9), a, true)
            .expect("set");

        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 2_000_001);
        assert_eq!(obj.array_prop_count, 1, "物理区不物化");
        assert_eq!(obj.prop_vec_len(), 1, "命名区恰一个槽，复写不重复建槽");
        assert_eq!(PropOps::ordinary_get(&mut vm, obj, si, a).expect("get"), JsValue::int(9));
    }

    // ===== defineProperty 对 length 键的拦截语义钉 =====

    #[test]
    fn define_property_array_length_applies_array_set_length() {
        let mut vm = Vm::new();
        let a = new_array_val(&mut vm, 3);
        unsafe {
            let arr = a.as_js_object_ptr();
            (*arr).set_prop_at(0, JsValue::int(1));
            (*arr).set_prop_at(1, JsValue::int(2));
            (*arr).set_prop_at(2, JsValue::int(3));
        }
        let length_si = vm.kernel_core.perm_interner().intern("length").0;
        let si0 = array_index_si(&mut vm, 0);
        let si1 = array_index_si(&mut vm, 1);
        // 数组 length 一律 ArraySetLength 拦截：截断到 1，元素区同步收缩。
        // writable 保持 true，允许后续重定义再扩。
        let attrs = PropAttributes::new(true, false, false);
        PropOps::define_data_property(
            &mut vm,
            unsafe { &mut *a.as_js_object_ptr() },
            length_si,
            JsValue::int(1),
            attrs,
        )
        .expect("define length");
        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 1, "length 截断到 1");
        assert_eq!(PropOps::ordinary_get(&mut vm, obj, length_si, a).expect("get"), JsValue::int(1));
        assert_eq!(PropOps::ordinary_get(&mut vm, obj, si0, a).expect("get"), JsValue::int(1));
        assert_eq!(
            PropOps::ordinary_get(&mut vm, obj, si1, a).expect("get"),
            JsValue::undefined(),
            "元素 1 随截断删除"
        );
        // 扩到 5：首元素保留，新增元素区补 undefined。
        PropOps::define_data_property(
            &mut vm,
            unsafe { &mut *a.as_js_object_ptr() },
            length_si,
            JsValue::int(5),
            attrs,
        )
        .expect("define length");
        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 5, "length 扩到 5");
        assert_eq!(PropOps::ordinary_get(&mut vm, obj, length_si, a).expect("get"), JsValue::int(5));
        assert_eq!(PropOps::ordinary_get(&mut vm, obj, si0, a).expect("get"), JsValue::int(1), "首元素保留");
    }

    #[test]
    fn define_property_array_length_accessor_rejected() {
        let mut vm = Vm::new();
        let a = new_array_val(&mut vm, 1);
        let getter = native_function(&mut vm, native_return_7);
        let length_si = vm.kernel_core.perm_interner().intern("length").0;
        // 数组 length 为不可配置数据属性，禁止转访问器。
        let err = PropOps::define_accessor_property(
            &mut vm,
            unsafe { &mut *a.as_js_object_ptr() },
            length_si,
            getter,
            JsValue::undefined(),
            PropAttributes::new(false, false, false),
        )
        .expect_err("数组 length 禁转访问器");
        assert!(err.to_string().contains("cannot redefine"), "实际: {err}");
        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 1, "length 不变");
    }

    #[test]
    fn define_property_string_length_rejected() {
        let mut vm = Vm::new();
        let str_si = vm.kernel_core.perm_interner().intern("abcd").0;
        let str_val = JsValue::perm_string(vm.kernel_core.perm_interner().string_ptr(str_si));
        let boxed = coercion::to_object(str_val, &mut vm).expect("box");
        let length_si = vm.kernel_core.perm_interner().intern("length").0;
        // 字符串对象 length 不可写不可配置，重定义校验拒绝。
        let err = PropOps::define_data_property(
            &mut vm,
            unsafe { &mut *boxed.as_js_object_ptr() },
            length_si,
            JsValue::int(5),
            PropAttributes::new(false, false, false),
        )
        .expect_err("字符串 length 不可重定义");
        assert!(err.to_string().contains("cannot redefine"), "实际: {err}");
        let obj = unsafe { &*boxed.as_js_object_ptr() };
        assert_eq!(
            PropOps::ordinary_get(&mut vm, obj, length_si, boxed).expect("get"),
            JsValue::int(4),
            "length 不变"
        );
    }

    // ---- deferred namespace 求值触发测试 ----

    use std::sync::Arc;

    /// 建带编译服务的 VM 与一个依赖模块函数（deferred ns 的 `[[Module]]` 载荷）。
    fn deferred_vm_with_function() -> (Vm, JsValue) {
        let mut vm = Vm::new();
        vm.set_compiler_service(Arc::new(oxide_compiler::DefaultCompilerService));
        let fn_val = vm
            .create_dynamic_function(&[], "return 42;", false, false)
            .expect("create function");
        (vm, fn_val)
    }

    /// 建 deferred namespace 对象（`fn_val` 为依赖模块函数，未求值态）。
    fn make_deferred_ns(vm: &mut Vm, fn_val: JsValue) -> JsValue {
        vm.set_reg(1, fn_val);
        vm.set_reg(2, JsValue::undefined());
        let path_str = vm.new_string("p");
        vm.set_reg(3, path_str);
        oxide_builtins_module::module::module_defer_object(vm, &[0, 1, 2, 3]).unwrap()
    }

    #[test]
    fn deferred_ns_get_triggers_evaluation() {
        let (mut vm, fn_val) = deferred_vm_with_function();
        let ns_val = make_deferred_ns(&mut vm, fn_val);
        let ns_ptr = ns_val.as_js_object_ptr();
        // 未求值态。
        let ns = unsafe { &*ns_ptr };
        assert!(!oxide_runtime_api::module_ns::deferred_state(ns).unwrap().evaluated, "求值前应为 false");

        // 读属性触发求值（模块函数返回 42，非对象无妨，只求值完成）。
        let x_si = vm.kernel_core.perm_interner().intern("x").0;
        let ns = unsafe { &*ns_ptr };
        let _ = PropOps::ordinary_get(&mut vm, ns, x_si, ns_val);

        // 求值后 [[Evaluated]] 置真。
        let ns = unsafe { &*ns_ptr };
        assert!(oxide_runtime_api::module_ns::deferred_state(ns).unwrap().evaluated, "求值后应为 true");
    }

    #[test]
    fn deferred_ns_cyclic_get_throws_type_error() {
        let (mut vm, _fn_val) = deferred_vm_with_function();
        // 哨兵形态：[[Module]] = undefined（自导入/祖先 defer）。
        vm.set_reg(1, JsValue::undefined());
        vm.set_reg(2, JsValue::undefined());
        let path_str = vm.new_string("p");
        vm.set_reg(3, path_str);
        let ns_val = oxide_builtins_module::module::module_defer_object(&mut vm, &[0, 1, 2, 3]).unwrap();
        let ns_ptr = ns_val.as_js_object_ptr();

        // 模拟「正在求值模块」：置 cyclic 守卫标记。
        vm.set_evaluating_module(Some(JsValue::undefined()));

        // 读属性触发 cyclic 守卫 → TypeError（builtin 上下文返 Err）。
        let x_si = vm.kernel_core.perm_interner().intern("x").0;
        let ns = unsafe { &*ns_ptr };
        let result = PropOps::ordinary_get(&mut vm, ns, x_si, ns_val);
        assert!(result.is_err(), "cyclic 应抛 TypeError");
    }

    #[test]
    fn deferred_ns_failure_rethrows_same_error() {
        let (mut vm, _fn_val) = deferred_vm_with_function();
        // 模块函数抛错。
        let throwing_fn = vm
            .create_dynamic_function(&[], "throw new Error('boom');", false, false)
            .expect("create function");
        vm.set_reg(1, throwing_fn);
        vm.set_reg(2, JsValue::undefined());
        let path_str = vm.new_string("p");
        vm.set_reg(3, path_str);
        let ns_val = oxide_builtins_module::module::module_defer_object(&mut vm, &[0, 1, 2, 3]).unwrap();
        let ns_ptr = ns_val.as_js_object_ptr();
        let x_si = vm.kernel_core.perm_interner().intern("x").0;

        // 首次读：触发求值，模块函数抛错，缓存错误。
        let ns = unsafe { &*ns_ptr };
        assert!(PropOps::ordinary_get(&mut vm, ns, x_si, ns_val).is_err(), "首次读应抛错");
        let ns = unsafe { &*ns_ptr };
        let cached_err = oxide_runtime_api::module_ns::deferred_state(ns)
            .unwrap()
            .error
            .expect("失败应缓存错误");

        // 再读：重抛同一错误对象（sameValue 身份）。
        let ns = unsafe { &*ns_ptr };
        assert!(PropOps::ordinary_get(&mut vm, ns, x_si, ns_val).is_err(), "再读应再抛");
        // 重抛经 uncaught 侧通道还原，取回验证指针身份。
        let rethrown = vm.take_uncaught_value().expect("重抛应还原 uncaught 侧通道");
        assert!(
            std::ptr::eq(rethrown.as_js_object_ptr(), cached_err.as_js_object_ptr()),
            "再读应重抛同一错误对象"
        );
    }

    #[test]
    fn deferred_ns_symbol_like_key_does_not_trigger() {
        let (mut vm, fn_val) = deferred_vm_with_function();
        let ns_val = make_deferred_ns(&mut vm, fn_val);
        let ns_ptr = ns_val.as_js_object_ptr();

        // 读 "then" 键（deferred 的 symbol-like 键）不触发求值。
        let then_si = vm.kernel_core.perm_interner().intern("then").0;
        let ns = unsafe { &*ns_ptr };
        let _ = PropOps::ordinary_get(&mut vm, ns, then_si, ns_val);

        // 求值未触发：[[Evaluated]] 仍为 false。
        let ns = unsafe { &*ns_ptr };
        assert!(
            !oxide_runtime_api::module_ns::deferred_state(ns).unwrap().evaluated,
            "symbol-like 键不应触发求值"
        );
    }

    #[test]
    fn inline_bytecode_body_catch_captures_native_throw() {
        let (mut vm, _fn_val) = deferred_vm_with_function();
        // 字节码函数：try 体内调 native（JSON.parse 抛 SyntaxError），catch 捕获原值。
        // 经 call_function_sync（inline 路径，native_call_depth > 0）调用，钉住
        // raise_call_error 深度 >0 物化 + 内联体内 try 处理器捕获路径。
        let f = vm
            .create_dynamic_function(&[], "try { JSON.parse('not json'); } catch (e) { return e; }", false, false)
            .expect("create function");
        let result = vm.call_function_sync(f, JsValue::undefined(), &[]).expect("f 应正常返回");
        // 捕获值应为原 SyntaxError 对象（物化后由体内 catch 捕获，非空/非 undefined）。
        assert!(result.is_object(), "捕获值应为错误对象");
        let err_ptr = result.as_js_object_ptr();
        assert!(!err_ptr.is_null());
        let err = unsafe { &*err_ptr };
        let name_si = vm.kernel_core.perm_interner().intern("name").0;
        let name = PropOps::ordinary_get(&mut vm, err, name_si, result).expect("read name");
        let expected = JsValue::perm_string(
            vm.kernel_core
                .perm_interner()
                .string_ptr(vm.kernel_core.perm_interner().intern("SyntaxError").0),
        );
        assert_eq!(name, expected, "捕获值应为 SyntaxError");
    }
}
