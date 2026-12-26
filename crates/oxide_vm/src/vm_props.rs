use crate::vm::{ConstructArgs, FrameArgs, FrameContinuation, Vm, MAX_PROTO_CHAIN_DEPTH};
use crate::{ic_trace, vm_trace};
use oxide_kernel::prop_forge::PropTemplate;
use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api as coercion;
use oxide_runtime_api::{HostCalls, HostKernel, HostProperties};
use oxide_types::arguments_map::ArgumentsMapState;
use oxide_types::object::{JsObject, PropAttributes, PropMetaEntry};
use oxide_types::value::JsValue;

/// 写路径三布尔调用契约：帧化（setter 压帧）、严格性、builtin 入口。
///
/// 按值传递的 Copy 结构体，字段数三；三个入口薄包装各给一个关联构造器，
/// 调用点整体传值，避免三布尔散参。
#[derive(Clone, Copy)]
pub(crate) struct SetContract {
    use_frame_push: bool,
    strict: bool,
    builtin: bool,
}

impl SetContract {
    /// 字节码入口（ordinary_set / member 写）：不帧化、非 builtin，严格性由调用点给。
    pub(crate) const fn bytecode(strict: bool) -> Self {
        Self {
            use_frame_push: false,
            strict,
            builtin: false,
        }
    }

    /// builtin 入口（ordinary_set_builtin）：不帧化、builtin，严格性由调用点给。
    pub(crate) const fn builtin(strict: bool) -> Self {
        Self {
            use_frame_push: false,
            strict,
            builtin: true,
        }
    }

    /// 分发入口（ordinary_set_dispatch / IC 写）：帧化、非 builtin，严格性由调用点给。
    pub(crate) const fn dispatch(strict: bool) -> Self {
        Self {
            use_frame_push: true,
            strict,
            builtin: false,
        }
    }
}

impl Vm {
    /// 判定 mapped arguments 映射是否存活：创建帧仍在帧栈上且帧身份匹配。
    ///
    /// # 边界与前提
    /// - `frame_depth` 为创建帧在帧栈中的下标；帧弹出后 `frames.len() <= frame_depth`，
    ///   映射失效（参数寄存器已被外层帧复用）。
    /// - 帧身份（`frame_id`）单调递增不复用，防帧下标复用误判。
    pub(crate) fn arguments_mapping_alive(&self, state: &ArgumentsMapState) -> bool {
        let depth = state.frame_depth as usize;
        self.frames.len() > depth && self.frames[depth].frame_id == state.frame_id
    }

    /// 判定帧栈下标 `frame_depth` 处的帧是否为顶帧（当前帧）。
    ///
    /// # 边界与前提
    /// - `frame_depth` 为创建帧在帧栈中的下标；帧弹出后下标越界返回 `false`。
    pub(crate) fn is_top_frame(&self, frame_depth: u32) -> bool {
        self.frames.len() == frame_depth as usize + 1
    }

    /// 属性读入口：解析 `obj[prop_name_si]`，依次尝试数组 length 虚拟属性、
    /// 数组元素区、TypedArray 整数索引、命名属性槽，最后沿原型链查找。
    ///
    /// # 步骤
    /// 1. 数组 length 键返回逻辑长度值，不落属性存储。
    /// 2. 数组整数索引在元素区命中且非 hole 时返回元素值；访问器元素触发 getter。
    /// 3. 顶层 TypedArray 经统一数值键门：界内整数读底层 buffer，数字无效键
    ///    立即 undefined，非规范数字串落普通路径。
    /// 4. 命名属性槽命中返回槽值；accessor 触发 getter。
    /// 5. 全部 miss 时沿原型链逐层查找，深度以 `MAX_PROTO_CHAIN_DEPTH` 为界。
    ///
    /// # 边界与前提
    /// - 元素区 hole（删除标记）与越界索引视同不存在，继续落原型链；
    /// - getter 未定义时返回 undefined；整条原型链 miss 返回 undefined。
    ///
    /// # 副作用
    /// - getter 经 `call_function_sync` 同步调用执行：native 直接调用，字节码
    ///   函数同 epoch 内联。
    ///
    /// # 注意事项
    /// - 本入口不带目标寄存器，字节码 getter 的帧化变体见
    ///   `ordinary_get_with_target`。
    pub fn ordinary_get(&mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue) -> Result<JsValue, String> {
        self.ordinary_get_inner(obj, prop_name_si, receiver, None)
    }

    /// 带目标寄存器的读入口：访问器 getter 为字节码函数时帧化执行，结果由
    /// `target_reg` 承接；其余解析逻辑同 `ordinary_get`。
    pub(crate) fn ordinary_get_with_target(
        &mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue, target_reg: u8,
    ) -> Result<JsValue, String> {
        self.ordinary_get_inner(obj, prop_name_si, receiver, Some(target_reg))
    }

    fn ordinary_get_inner(
        &mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue, target_reg: Option<u8>,
    ) -> Result<JsValue, String> {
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
                    return match state {
                        oxide_runtime_api::module_ns::ModuleNsQuery::Initialized(v) => Ok(v),
                        oxide_runtime_api::module_ns::ModuleNsQuery::Uninitialized => {
                            let msg = oxide_runtime_api::module_ns::NS_UNINITIALIZED_MESSAGE;
                            if self.native_call_depth == 0 {
                                self.raise_error_kind("ReferenceError", msg)?;
                            } else {
                                return Err(self.error_message_text("ReferenceError", msg));
                            }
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
                match oxide_builtins_primitives::typed_array::ta_index_gate(self, obj, prop_name_si) {
                    oxide_builtins_primitives::typed_array::TaIndexGate::NumericValid(index) => {
                        return oxide_builtins_primitives::typed_array::typed_array_element_get(self, obj, index);
                    }
                    oxide_builtins_primitives::typed_array::TaIndexGate::NumericInvalid => {
                        return Ok(JsValue::undefined());
                    }
                    oxide_builtins_primitives::typed_array::TaIndexGate::Ordinary => {}
                }
            }
            if let Some(pos) = self.get_own_property_slot(obj, prop_name_si) {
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
                return Ok(obj.get_prop_at(pos));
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

    /// 将访问器 getter 帧化执行：native getter 同步调用并写回 `target_reg`，
    /// 字节码 getter 压入 `AccessorGet` 帧由主循环执行。
    ///
    /// # 步骤
    /// 1. 校验 getter 为可调用函数对象，否则抛 TypeError。
    /// 2. native getter：同步调用 `call_function_sync`，结果写入 `target_reg`，
    ///    返回 `false`（调用方在当前帧继续）。
    /// 3. 字节码 getter：压入 `AccessorGet` 帧并记录目标寄存器，返回 `true`。
    ///
    /// # 边界与前提
    /// - `target_reg` 须在寄存器文件范围内；调用方按返回值区分「结果已写回」
    ///   与「帧化待执行」两种状态。
    ///
    /// # 副作用
    /// - native 路径写 `target_reg`；字节码路径改写帧栈与 pc，并设置
    ///   `accessor_frame_target_reg`。
    ///
    /// # 注意事项
    /// - native getter 抛错经 `raise_call_error` 恢复为可捕获的 JS 异常；
    ///   返回 `true` 时结果寄存器尚无值，调用方不得读取。
    pub(crate) fn push_bytecode_getter_frame(
        &mut self, getter: JsValue, receiver: JsValue, target_reg: u8,
    ) -> Result<bool, String> {
        vm_trace!(
            "push_bytecode_getter_frame: target_reg={} native={}",
            target_reg,
            getter.is_object() && unsafe { &*getter.as_js_object_ptr() }.native_fn().is_some()
        );
        if !getter.is_object() {
            return Err(self.error_message_text("TypeError", "getter is not callable"));
        }
        let getter_obj = unsafe { &*getter.as_js_object_ptr() };
        if !getter_obj.is_function() {
            return Err(self.error_message_text("TypeError", "getter is not callable"));
        }

        if getter_obj.native_fn().is_some() {
            let result = match self.call_function_sync(getter, receiver, &[]) {
                Ok(v) => v,
                Err(err) => self.raise_call_error(&err)?,
            };
            self.regs[target_reg as usize] = result;
            return Ok(false);
        }

        self.push_bytecode_frame(
            getter,
            receiver,
            FrameArgs::Slice(&[]),
            ConstructArgs::none(),
            FrameContinuation::AccessorGet { target_reg },
            0,
        )?;
        self.accessor_frame_target_reg = Some(target_reg);
        Ok(true)
    }

    fn inherited_property_meta(&mut self, obj: &JsObject, prop_name_si: u32) -> Result<Option<PropMetaEntry>, String> {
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
            if let Some(pos) = self.get_own_property_slot(effective, prop_name_si) {
                return Ok(effective.prop_meta_at(pos));
            }
            proto = self.get_prototype_of(proto_obj)?;
        }
        Ok(None)
    }

    /// 全局 builtin 属性在原始存储侧（全局对象自身属性槽，下文简称 A 侧）写成功后
    /// 反向同步当前帧镜像槽（成员写 / define / delete 成功后调用）。
    ///
    /// # 边界与前提
    /// - 仅当接收者为会话全局对象时生效：非全局写经指针判等短路（热路径成本
    ///   = 一次指针比较）。
    /// - 名集以活动模块 `builtin_reg_map` 为准（与编译期登记同源）：键不在表
    ///   内即无镜像槽，不写。
    /// # 副作用
    /// - 写当前帧寄存器文件镜像槽。
    /// # 注意事项
    /// - 只可挂在真实 A 侧写发生之后；写失败路径（只读 no-op / 抛错）不得
    ///   调用，否则污染镜像槽。
    pub(crate) fn sync_global_builtin_mirror(&mut self, obj: &JsObject, key_si: u32, val: JsValue) {
        if !std::ptr::eq(obj as *const JsObject, self.realm.session.borrow().global_object().as_ptr()) {
            return;
        }
        let Some(module) = self.active_module() else {
            return;
        };
        for (name, reg) in &module.builtin_reg_map {
            if self.kernel_core.perm_interner().intern(name.as_str()).0 == key_si {
                self.regs[*reg as usize] = val;
                return;
            }
        }
    }

    /// IC 命中快路径的防御变体（命中分支不解析键）：按 (shape, slot) 定位被
    /// 写属性，自镜像名集反查键后同步。
    ///
    /// # 边界与前提
    /// - 仅当写落在全局对象自身时生效：原型链目标命中（depth > 0）不改全局
    ///   自身属性，不同步。
    /// - 全局对象自构造起恒带 prop_meta，IC 命中分支对今日不可达；本挂点防
    ///   该不变量被未来优化破坏后镜像静默失步。
    pub(crate) fn sync_global_builtin_mirror_slot(
        &mut self, obj: &JsObject, shape_id: u32, slot: u32, depth: u8, val: JsValue,
    ) {
        if !std::ptr::eq(obj as *const JsObject, self.realm.session.borrow().global_object().as_ptr()) {
            return;
        }
        if depth != 0 || shape_id != obj.shape_id() {
            return;
        }
        let Some(module) = self.active_module() else {
            return;
        };
        for (name, reg) in &module.builtin_reg_map {
            let si = self.kernel_core.perm_interner().intern(name.as_str()).0;
            if self.kernel_core.shape_forge().lookup_position(shape_id, si) == Some(slot) {
                self.regs[*reg as usize] = val;
                return;
            }
        }
    }

    /// 重载活动帧模块（`active_flat_id`）的 builtin 镜像槽：先按值取出名集再
    /// 写寄存器，避免借用交叉。帧恢复 / 重执行边界调用；`pack_end` 为外层
    /// native pack 实参区上界（独占），落域镜像槽跳过。
    pub(crate) fn reload_active_module_mirror_slots(&mut self, pack_end: usize) {
        let map = self.active_module().map(|m| m.builtin_reg_map.clone()).unwrap_or_default();
        self.reload_builtin_mirror_slots(&map, pack_end);
    }

    /// 从全局对象 A 侧重载模块 builtin 名集的镜像槽：属性在位取原始存储值，
    /// 缺位写 undefined。
    ///
    /// # 边界与前提
    /// - 缺位臂语义为"写 undefined"，各入口（run / 帧 / inline / 恢复）统一；
    ///   裸读已路由 A 侧全局对象属性，槽为写侧/不变式维护（槽 = A 侧原始存储），
    ///   不再被读消费。
    /// - `pack_end` 为 native pack 实参区上界（独占）：落 [0, pack_end) 的镜像
    ///   槽跳过，实参值只存在于寄存器、无刷新源，窗口拷回负责其还原。
    /// # 副作用
    /// - 只写镜像槽寄存器（槽下标受编译期登记约束）。
    pub(crate) fn reload_builtin_mirror_slots(&mut self, map: &[(String, u32)], pack_end: usize) {
        if map.is_empty() {
            return;
        }
        let session = self.realm.session.borrow();
        let global = session.global_object();
        for (name, reg) in map {
            if (*reg as usize) < pack_end {
                continue;
            }
            let si = self.kernel_core.perm_interner().intern(name.as_str()).0;
            let val = self
                .kernel_core
                .shape_forge()
                .lookup_position(global.shape_id(), si)
                .map(|pos| global.get_prop_at(pos))
                .unwrap_or_else(JsValue::undefined);
            self.regs[*reg as usize] = val;
        }
    }

    /// `strict` 为写方（执行赋值的那个函数/脚本）的严格模式：写失败时严格抛
    /// TypeError，sloppy 静默 no-op（ECMA-262 OrdinarySetOwnProperty 失败分支）。
    pub(crate) fn ordinary_set(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, strict: bool,
    ) -> Result<(), String> {
        self.ordinary_set_inner(obj, prop_name_si, val, receiver, SetContract::bytecode(strict), 0)
    }

    /// builtin 内部写入口：失败一律返回格式化 `Err` 由调用边界恢复为异常对象，
    /// 不就地 `unwind`——builtin 执行在重入的字节码上下文中，就地展开会跳入
    /// 调用方 catch 并让 builtin 继续，随后覆盖异常寄存器。
    pub(crate) fn ordinary_set_builtin(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, strict: bool,
    ) -> Result<(), String> {
        self.ordinary_set_inner(obj, prop_name_si, val, receiver, SetContract::builtin(strict), 0)
    }

    /// 分发期入口：值直接落位。
    pub(crate) fn ordinary_set_dispatch(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, strict: bool,
    ) -> Result<(), String> {
        self.ordinary_set_inner(obj, prop_name_si, val, receiver, SetContract::dispatch(strict), 0)
    }

    fn ordinary_set_inner(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, contract: SetContract,
        depth: usize,
    ) -> Result<(), String> {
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
                if self.arguments_mapping_alive(state) {
                    if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                        if (index as u16) < state.param_count && state.is_mapped(index as u16) {
                            let pos = self.get_own_property_slot(obj, prop_name_si);
                            let meta = pos.and_then(|p| obj.prop_meta_at(p));
                            let is_accessor = meta.is_some_and(|m| m.is_accessor);
                            if !is_accessor {
                                let writable = meta.map(|m| m.attributes.writable()).unwrap_or(true);
                                if !writable {
                                    return self
                                        .write_protection_failure(builtin, "cannot assign to read-only property");
                                }
                                self.set_or_create_prop_value(obj, prop_name_si, val);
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
            match oxide_builtins_primitives::typed_array::ta_index_gate(self, obj, prop_name_si) {
                oxide_builtins_primitives::typed_array::TaIndexGate::NumericValid(index) => {
                    if receiver_is_obj {
                        return oxide_builtins_primitives::typed_array::typed_array_element_set(self, obj, index, val);
                    }
                    // 界判先于 receiver consult：越界直接返回零副作用（门
                    // 保证界内，此处为防御背板）。
                    let live = oxide_builtins_primitives::typed_array::ta_view_length(self, obj);
                    if (index as usize) >= live {
                        return Ok(());
                    }
                    return self.set_to_receiver(prop_name_si, val, receiver, index as usize, builtin);
                }
                oxide_builtins_primitives::typed_array::TaIndexGate::NumericInvalid => {
                    // 强转（副作用/抛错先触发）后按 live 复判落位；receiver
                    // 不 consult。整数键与规范越界串键携带索引：走元素写入口
                    // （强转后 live 复判——强转期 resize 可翻越界为界内）；
                    // 非规范数值串无索引可落，纯强转丢弃。
                    if receiver_is_obj {
                        if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                            return oxide_builtins_primitives::typed_array::typed_array_element_set(
                                self, obj, index, val,
                            );
                        }
                        return oxide_builtins_primitives::typed_array::typed_array_numeric_key_convert_only(
                            self, obj, val,
                        );
                    }
                    return Ok(());
                }
                oxide_builtins_primitives::typed_array::TaIndexGate::Ordinary => {}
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
        if let Some(pos) = self.get_own_property_slot(obj, prop_name_si) {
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
                    let ok = self.proxy_set_via_receiver(receiver_obj, prop_name_si, val, strict, builtin)?;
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
                    return oxide_builtins_primitives::typed_array::typed_array_receiver_set(
                        self,
                        unsafe { &mut *receiver_ptr },
                        prop_name_si,
                        val,
                    );
                }
                let existing_meta = self
                    .get_own_property_slot(receiver_obj, prop_name_si)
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
                    self.set_or_create_prop_value(unsafe { &mut *receiver_ptr }, prop_name_si, val);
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
                self.set_or_create_prop_value(unsafe { &mut *receiver_ptr }, prop_name_si, val);
                return Ok(());
            }
            // pos 是存储索引（get_own_property_slot 对数组已加元素区偏移）。
            obj.set_prop_storage(pos as usize, val);
            self.sync_global_builtin_mirror(obj, prop_name_si, val);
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
            let ok = self.proxy_set_via_receiver(receiver_obj, prop_name_si, val, strict, builtin)?;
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
            return oxide_builtins_primitives::typed_array::typed_array_receiver_set(
                self,
                unsafe { &mut *receiver_ptr },
                prop_name_si,
                val,
            );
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
        self.set_or_create_prop_value(unsafe { &mut *receiver_ptr }, prop_name_si, val);
        Ok(())
    }

    /// 数组 length 赋值路径：`a.length = v` 的 `[[Set]]`，按 ArraySetLength 语义
    /// 调整元素区（与 define 侧 [`Self::define_array_length`] 共用截断/扩洞逻辑）。
    ///
    /// # 步骤
    /// 1. 入口可写位检查：已不可写时按模式直接返回（严格抛 TypeError、sloppy 静默），
    ///    不执行强转——可写位判定先于 ArrayLength，用户 valueOf/toPrimitive 不触发。
    /// 2. `ToUint32` 与 `ToNumber` 两次强转各自执行一次（均可触发用户代码）。
    /// 3. 两次结果不等（非整数、负数、NaN/Infinity、2^32 等）抛 RangeError。
    /// 4. 强转完成后复查可写位：强转期用户代码可能已收窄 length；失败按模式返回
    ///    且不做任何截断（写不可写数据描述符先于 ArraySetLength 失败）。
    /// 5. 收缩求最高不可配置阻挡索引：有则以「阻挡索引 + 1」部分截断后按模式返回
    ///    失败；无则完整截断/扩 hole 到目标长度。
    ///
    /// # 边界与前提
    /// - 仅由 `ordinary_set_inner` 对 `is_array()` 对象且键为 length 时调用。
    /// - 两次强转之后须复查可写位：用户代码可能在强转期收窄 length 可写位。
    ///
    /// # 副作用
    /// - 修改元素区与元素元数据、可能置/清 `array_len_override`、bump 世代。
    fn set_array_length_value(
        &mut self, obj: &mut JsObject, val: JsValue, strict: bool, builtin: bool,
    ) -> Result<(), String> {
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
                return Err(self.error_message_text("RangeError", "Invalid array length"));
            }
            return self.raise_error_kind("RangeError", "Invalid array length");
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

    /// 属性写保护失败的 strict/sloppy 分派：严格模式抛 TypeError（非 builtin 就地
    /// 展开到最近 catch），sloppy 静默 no-op。
    fn array_length_write_failure(&mut self, strict: bool, builtin: bool, msg: &str) -> Result<(), String> {
        if !strict {
            return Ok(());
        }
        self.write_protection_failure(builtin, msg)
    }

    /// TypeError 的两态出口：非 builtin 就地抛可捕获异常并展开，builtin 内部返回
    /// 格式化 `Err` 由调用边界恢复为异常对象（builtin 在重入字节码上下文中，就地
    /// 展开会跳入调用方 catch 并让 builtin 继续，随后覆盖异常寄存器）。
    fn write_protection_failure(&mut self, builtin: bool, msg: &str) -> Result<(), String> {
        if builtin {
            Err(self.error_message_text("TypeError", msg))
        } else {
            self.raise_type_error(msg)
        }
    }

    /// Proxy trap 调用失败（revoked / 非可调用 / trap 抛异常）的两态出口：
    /// 顶层字节码上下文（`native_call_depth == 0`）就地物化原异常值并展开到
    /// 外围 try/catch（可捕获）；builtin 内部原样返回格式化 `Err`，uncaught
    /// 侧通道保留原异常值，由调用边界 `take_uncaught_value` 原值重抛。
    pub(crate) fn proxy_trap_call_failure(&mut self, err: String) -> Result<(), String> {
        if self.native_call_depth == 0 {
            self.raise_call_error(&err).map(|_| ())
        } else {
            Err(err)
        }
    }

    /// 读 target 自身属性描述符（Proxy trap 不变量检查共用）：返回
    /// （value、是否访问器、attributes、get、set）；属性缺失返 `None`。
    ///
    /// # 边界与前提
    /// - 只查 target 自身（不经原型链），口径与规范 `[[GetOwnProperty]]` 一致。
    fn proxy_target_desc(
        &self, target: JsValue, prop_name_si: u32,
    ) -> Option<(JsValue, bool, PropAttributes, JsValue, JsValue)> {
        // SAFETY: target 由构造器校验为非空对象指针。
        let target_obj = unsafe { &*target.as_js_object_ptr() };
        // target 自身为代理时其存储恒空：沿代理链落到终极 target 读自身
        // 描述符（不变量检查与属性补全均按终极 target 口径）。
        let target_obj = Self::ultimate_proxy_target(target_obj);
        let pos = self.get_own_property_slot(target_obj, prop_name_si)?;
        let meta = target_obj.prop_meta_at(pos)?;
        Some((target_obj.get_prop_at(pos), meta.is_accessor, meta.attributes, meta.get, meta.set))
    }

    /// Proxy [[Set]] trap 报 true 的不变量检查（规范 [[Set]] 步 8 形态）：
    /// target 自身属性不可配置时，不可写数据属性要求 SameValue(V,
    /// targetDesc.value)（值不等抛 TypeError；可写数据属性值不等不抛），
    /// 访问器属性要求有 setter；违反抛 TypeError（builtin 上下文物化原值入
    /// uncaught 侧通道，调用边界原值重抛，不得投影为写失败 false）。
    fn proxy_set_invariant_check(
        &mut self, target: JsValue, prop_name_si: u32, val: JsValue, builtin: bool,
    ) -> Result<(), String> {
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

    /// Proxy [[Get]] trap 返回值的不变量检查（规范 [[Get]] 步 9 形态）：target
    /// 自身属性不可配置时，不可写数据属性要求 trap 结果与 target 值
    /// SameValue，无 getter 的访问器属性要求 trap 结果为 undefined；违反抛
    /// TypeError（builtin 上下文物化原值入 uncaught 侧通道，调用边界原值
    /// 重抛，字节码上下文就地抛可捕获异常并展开）。
    fn proxy_get_invariant_check(
        &mut self, target: JsValue, prop_name_si: u32, trap_result: JsValue, builtin: bool,
    ) -> Result<(), String> {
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

    /// Proxy trap 不变量检查违反的两态出口：builtin 上下文物化 TypeError
    /// 写入 uncaught 侧通道（调用边界 `take_uncaught_value` 原值重抛），
    /// 字节码上下文就地抛可捕获异常并展开。
    fn proxy_invariant_failure(&mut self, builtin: bool, msg: &str) -> Result<(), String> {
        if builtin {
            let exc = oxide_runtime_api::error::create_type_error(self, msg);
            self.last_uncaught_value = Some(exc);
            Err(self.error_message_text("TypeError", msg))
        } else {
            self.raise_type_error(msg)
        }
    }

    /// Proxy [[DefineOwnProperty]] trap 报 true 的不变量检查：target 自身属性
    /// 缺失时 target 须可扩展且描述符不得不可配置；存在时逐项做兼容检查
    /// （可配置性 / 枚举性 / 数据与访问器形态互斥 / 值与 get-set 一致性），
    /// 不可配置 target 不得定义不可配置描述符，不可配置可写数据属性不得
    /// 重定义为不可写。违反以 `TypeError: ` 前缀 `Err` 返回（调用边界按
    /// kind 前缀恢复为 TypeError 异常对象，Reflect.defineProperty 不得投影
    /// 为 false）。
    fn proxy_define_invariant_check(
        &mut self, target: JsValue, prop_name_si: u32, attributes: PropAttributes, data: Option<(JsValue, bool)>,
        accessor: Option<(JsValue, JsValue)>,
    ) -> Result<(), String> {
        // SAFETY: target 由构造器校验为非空对象指针。
        let target_obj = unsafe { &*target.as_js_object_ptr() };
        let extensible = target_obj.is_extensible();
        let desc_configurable = attributes.configurable();
        let desc_enumerable = attributes.enumerable();
        let fail = |msg: &str| Err(self.error_message_text("TypeError", msg));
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

    /// Proxy receiver 的 `[[GetOwnProperty]]`（getOwnPropertyDescriptor trap）：
    /// trap 以（target、P）调用，返回值原样透传（描述符对象）；trap 缺失落穿
    /// target 的普通自身描述符（target 自身为代理时经递归再路由），缺失返 None。
    fn proxy_receiver_own_descriptor(
        &mut self, receiver_proxy: &JsObject, prop_name_si: u32,
    ) -> Result<Option<JsValue>, String> {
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
                Err(self.error_message_text("Error", "deferred namespace evaluation failed"))
            }
        }
    }

    /// 读描述符对象的形态与可写性：（是否访问器、是否可写）。访问器形态以
    /// get/set 字段在场判定；数据形态以 writable 字段（缺省视为可写）。
    fn read_desc_form(&self, desc: JsValue) -> (bool, bool) {
        // SAFETY: desc 为值携带的非空对象指针。
        let desc_obj = unsafe { &*desc.as_js_object_ptr() };
        let is_accessor = self.resolve_property(desc_obj, self.perm_intern("get")).is_some()
            || self.resolve_property(desc_obj, self.perm_intern("set")).is_some();
        let writable = if is_accessor {
            true
        } else {
            self.resolve_property(desc_obj, self.perm_intern("writable"))
                .map(oxide_runtime_api::to_boolean)
                .unwrap_or(true)
        };
        (is_accessor, writable)
    }

    /// `[[IsExtensible]]`（代理转发）：非代理对象读 header 位；代理对象先
    /// consult isExtensible trap（布尔投影），trap 缺失递归 target——代理自身
    /// header 位无扩展性语义。
    fn is_extensible_through_proxy(&mut self, obj: &JsObject) -> Result<bool, String> {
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

    /// 代理链的终极 target（沿 [[ProxyTarget]] 递归）。
    fn ultimate_proxy_target(obj: &JsObject) -> &JsObject {
        let mut cur = obj;
        while cur.is_proxy_obj() {
            // SAFETY: target 由构造器校验为非空对象指针。
            let target = oxide_builtins_core::proxy::proxy_state_ref(cur).expect("状态盒").target;
            cur = unsafe { &*target.as_js_object_ptr() };
        }
        cur
    }

    /// target 自身定义并投影为布尔：不可扩展对象的新属性定义返 `Ok(false)`
    /// （`[[DefineOwnProperty]]` 语义），其余失败原样上抛。target 为代理时
    /// 扩展性按 `[[IsExtensible]]`（isExtensible trap → target 位）判定，
    /// 「新属性」按终极 target 自身存储判定（代理自身存储恒空，直读会把
    /// 既有属性误判为新属性）。
    fn define_on_target_bool(
        &mut self, target: JsValue, prop_name_si: u32, val: JsValue, attrs: PropAttributes,
    ) -> Result<bool, String> {
        // SAFETY: target 由构造器校验为非空对象指针。
        let target_obj = unsafe { &*target.as_js_object_ptr() };
        match self.define_data_property(unsafe { &mut *target.as_js_object_ptr() }, prop_name_si, val, attrs) {
            Ok(()) => Ok(true),
            Err(e) => {
                let ultimate = Self::ultimate_proxy_target(target_obj);
                let is_new = self.get_own_property_slot(ultimate, prop_name_si).is_none();
                if !self.is_extensible_through_proxy(target_obj)? && is_new {
                    return Ok(false);
                }
                Err(e)
            }
        }
    }

    /// Proxy receiver 的 `[[DefineOwnProperty]]`（defineProperty trap）：trap
    /// 以（target、P、部分描述符 {value: V}）调用；报 true 时按
    /// `receiver_configurable` 补全属性（可配置按完整描述符全真、不可配置
    /// 保留 target 既有属性）、做不变量检查后写 target；trap 缺失落穿 target
    /// 的普通定义，同口径补全；报 false 或 target 不可扩展的新属性定义返
    /// `Ok(false)`（`[[Set]]` 投影为 false）。
    fn proxy_define_on_receiver(
        &mut self, receiver_proxy: &JsObject, prop_name_si: u32, val: JsValue, receiver_configurable: bool,
    ) -> Result<bool, String> {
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

    /// CreateDataProperty(Receiver, P, V)（Receiver 为代理）：defineProperty
    /// trap 携完整数据描述符 {value: V, writable/enumerable/configurable 全真}；
    /// 报 true 做不变量检查后写 target，报 false 或 target 不可扩展的新属性
    /// 定义返 `Ok(false)`。
    fn proxy_create_data_property(
        &mut self, receiver_proxy: &JsObject, prop_name_si: u32, val: JsValue,
    ) -> Result<bool, String> {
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

    /// Proxy receiver 的 `[[Set]]` 数据分支 consult（OrdinarySetWithOwnDescriptor
    /// 步 2.c–h）：先经 receiver 的 `[[GetOwnProperty]]`（gOPD trap）判既有
    /// 描述符——缺失走 CreateDataProperty（完整描述符）；访问器 / 不可写数据
    /// 使 `[[Set]]` 返 false（严格抛错 / sloppy 静默）；可写数据走
    /// Receiver[[DefineOwnProperty]](P, {value: V})（部分描述符）。返 `Ok(false)`
    /// 表示 `[[Set]]` 应返 false。
    pub(crate) fn proxy_set_via_receiver(
        &mut self, receiver_proxy: &JsObject, prop_name_si: u32, val: JsValue, strict: bool, builtin: bool,
    ) -> Result<bool, String> {
        let existing = self.proxy_receiver_own_descriptor(receiver_proxy, prop_name_si)?;
        match existing {
            None => self.proxy_create_data_property(receiver_proxy, prop_name_si, val),
            Some(desc) => {
                let (is_accessor, writable) = self.read_desc_form(desc);
                if is_accessor {
                    if strict {
                        return self
                            .write_protection_failure(builtin, "receiver property is an accessor")
                            .map(|_| false);
                    }
                    return Ok(false);
                }
                if !writable {
                    if strict {
                        return self
                            .write_protection_failure(builtin, "cannot assign to read-only property")
                            .map(|_| false);
                    }
                    return Ok(false);
                }
                // receiverDesc 为可写数据属性（规范步 7）：可配置按完整描述符
                // 重定义，不可配置按部分描述符 {value: V} 保留既有属性。
                let receiver_configurable = self.read_desc_configurable(desc);
                self.proxy_define_on_receiver(receiver_proxy, prop_name_si, val, receiver_configurable)
            }
        }
    }

    /// 读描述符对象的 configurable 字段（缺省视为 false：缺字段时无法确认
    /// 可配置，按不可配置分支保留既有属性，与部分描述符语义一致）。
    fn read_desc_configurable(&self, desc: JsValue) -> bool {
        // SAFETY: desc 为值携带的非空对象指针。
        let desc_obj = unsafe { &*desc.as_js_object_ptr() };
        self.resolve_property(desc_obj, self.perm_intern("configurable"))
            .map(oxide_runtime_api::to_boolean)
            .unwrap_or(false)
    }

    /// `[[Set]]` receiver 定义补全属性：可配置 receiverDesc 按完整描述符
    /// 重定义（全真，规范步 7.b）；不可配置 receiverDesc 保留 target 既有
    /// 属性（规范步 7.c 部分描述符 {value: V}），target 缺该属性时按新建
    /// 数据属性（全真）。
    fn receiver_set_completed_attrs(
        &self, target: JsValue, prop_name_si: u32, receiver_configurable: bool,
    ) -> PropAttributes {
        if receiver_configurable {
            return oxide_types::object::PropAttributes::DEFAULT_DATA;
        }
        self.proxy_target_desc(target, prop_name_si)
            .map(|(_, _, attrs, _, _)| attrs)
            .unwrap_or(oxide_types::object::PropAttributes::DEFAULT_DATA)
    }

    /// TypedArray 界内规范键在 `receiver` ≠ TA 时的 [[Set]] 语义：
    ///
    /// # 步骤
    /// 1. 基元 receiver：Set 失败（strict 抛 TypeError，sloppy 静默）。
    /// 2. TA receiver：按自身 live 长判界——界内强转后写元素（可抛、kind
    ///    保真）；越界失败，零强转。
    /// 3. 非 TA 对象 receiver：按自身属性层判——own accessor 失败（setter
    ///    不调用）；own 不可写数据失败；own 可写数据直写（零强转）；无 own
    ///    且可扩展建属性（值原样）；无 own 且不可扩展失败。
    ///
    /// # 边界与前提
    /// - 调用方须已判定键对 TA 自身界内（`ta_index_gate` NumericValid）。
    ///
    /// # 副作用
    /// - 可能写 receiver 的 buffer / 属性存储；强转副作用与自写臂同。
    fn set_to_receiver(
        &mut self, prop_name_si: u32, val: JsValue, receiver: JsValue, index: usize, builtin: bool,
    ) -> Result<(), String> {
        let receiver_ptr = receiver.as_js_object_ptr();
        if receiver_ptr.is_null() {
            return self.write_protection_failure(builtin, "Cannot set property on a primitive receiver");
        }
        // SAFETY: receiver_ptr 为 receiver 值携带的非空对象指针，对象在会话内
        // 存活；此处顺序读写，写路径不移动对象。
        let receiver_obj = unsafe { &*receiver_ptr };
        if receiver_obj.is_typed_array_obj() {
            let live = oxide_builtins_primitives::typed_array::ta_view_length(self, receiver_obj);
            if index >= live {
                return self.write_protection_failure(builtin, "TypedArray receiver index out of bounds");
            }
            return oxide_builtins_primitives::typed_array::typed_array_element_set(
                self,
                receiver_obj,
                index as u32,
                val,
            );
        }
        if let Some(pos) = self.get_own_property_slot(receiver_obj, prop_name_si) {
            if let Some(meta) = receiver_obj.prop_meta_at(pos) {
                // own accessor（setter 不调用）与不可写数据均失败。
                if meta.is_accessor || !meta.attributes.writable() {
                    return self.write_protection_failure(builtin, "Cannot set property on the receiver");
                }
            }
            // SAFETY: 同 receiver_ptr 所指对象，写路径不移动对象。
            unsafe { (*receiver_ptr).set_prop_storage(pos as usize, val) };
            self.sync_global_builtin_mirror(receiver_obj, prop_name_si, val);
            return Ok(());
        }
        if !receiver_obj.is_extensible() {
            return self.write_protection_failure(builtin, "The receiver is not extensible");
        }
        // SAFETY: 同 receiver_ptr 所指对象，写路径不移动对象。
        self.set_or_create_prop_value(unsafe { &mut *receiver_ptr }, prop_name_si, val);
        Ok(())
    }

    /// 调用或帧化访问器 setter：native（或禁止帧化的调用方）同步执行，
    /// 字节码 setter 压入 `AccessorSet` 帧。
    ///
    /// # 步骤
    /// 1. `use_frame_push=false`：直接同步调用 setter 并返回。
    /// 2. 校验 setter 为可调用函数对象，否则抛 TypeError。
    /// 3. native setter 同步调用；字节码 setter 压入 `AccessorSet` 帧并携带实参。
    ///
    /// # 边界与前提
    /// - 帧化路径要求 setter 为可调用对象；`use_frame_push` 由写入口按场景给出
    ///   （member 写传 false / IC 分发传 true）。
    ///
    /// # 副作用
    /// - 同步路径执行 setter 体；帧化路径改写帧栈与 pc。
    ///
    /// # 注意事项
    /// - native setter 抛错经 `call_function_sync` 以 `Err(String)` 返回，
    ///   此处经 `raise_call_error` 恢复为可捕获的 JS 异常（与 getter 路径对称）。
    pub(crate) fn call_or_push_setter(
        &mut self, setter: JsValue, receiver: JsValue, val: JsValue, use_frame_push: bool,
    ) -> Result<(), String> {
        vm_trace!("call_or_push_setter: frame_push={}", use_frame_push);
        // native setter 抛错经 call_function_sync 以 String 返回（未 unwind）——
        // 在此经 raise_call_error 恢复为可捕获的 JS 异常（与 getter 路径对称）。
        let call_native = |vm: &mut Self| -> Result<(), String> {
            if let Err(err) = vm.call_function_sync(setter, receiver, &[val]) {
                vm.raise_call_error(&err)?;
            }
            Ok(())
        };
        if !use_frame_push {
            return call_native(self);
        }
        if !setter.is_object() {
            return self.raise_type_error("setter is not callable");
        }
        let setter_obj = unsafe { &*setter.as_js_object_ptr() };
        if !setter_obj.is_function() {
            return self.raise_type_error("setter is not callable");
        }
        if setter_obj.native_fn().is_some() {
            return call_native(self);
        }
        self.push_bytecode_frame(
            setter,
            receiver,
            FrameArgs::Slice(&[val]),
            ConstructArgs::none(),
            FrameContinuation::AccessorSet,
            0,
        )?;
        Ok(())
    }

    /// 读取 member 复合操作数（obj.x / obj["x"]），返回 (值, IC 扩展字起始位置)。
    ///
    /// `ext_pc` 供同一指令的写侧 [`Self::set_member_prop`] 使用：读侧负责推进 pc
    /// 越过扩展字，写侧显式接收该位置、不再接触 pc，消除隐式 pc 契约。
    pub(crate) fn read_member_prop(
        &mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue,
    ) -> Result<(JsValue, usize), String> {
        vm_trace!("read_member_prop: shape_id={} prop_name_si={}", obj.shape_id(), prop_name_si);
        let (cached_shape_id, cached_slot, cached_depth) =
            crate::ic_helper::read_ic_slot0(&self.bytecode, &mut self.pc);
        let ic_pc = self.pc;
        if obj.has_prop_meta() {
            return self.ordinary_get(obj, prop_name_si, receiver).map(|v| (v, ic_pc));
        }

        let val = if let Some(v) = crate::ic_helper::ic_get_hit(obj, cached_shape_id, cached_slot, cached_depth) {
            v
        } else if let Some(v) =
            crate::ic_helper::ic_get_hit_poly(obj, &self.bytecode, ic_pc - oxide_bytecode::opcode::IC_EXT_WORDS)
        {
            v
        } else if let Some(template) = self.kernel_core.prop_forge().get_template(obj.shape_id()) {
            if template.prop_name != prop_name_si {
                self.proto_chain_ic_get(obj, prop_name_si, receiver)?
            } else if template.position < obj.prop_vec_len() as u32 {
                crate::ic_helper::write_ic_back(self.bytecode_mut(), ic_pc, obj.shape_id(), template.position, 0);
                obj.get_prop_shape(template.position)
            } else {
                self.proto_chain_ic_get(obj, prop_name_si, receiver)?
            }
        } else {
            self.proto_chain_ic_get(obj, prop_name_si, receiver)?
        };
        Ok((val, ic_pc))
    }

    /// 执行 ordinary_get 并把 IC 按原型链深度写回（own 属性 depth=0，原型链按层计数）。
    pub(crate) fn proto_chain_ic_get(
        &mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue,
    ) -> Result<JsValue, String> {
        let ic_pc = self.pc;
        let resolved = self.ordinary_get(obj, prop_name_si, receiver)?;
        // 快路径：自身属性（depth=0）。
        if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), prop_name_si) {
            if !obj.is_accessor_meta(pos) {
                crate::ic_helper::write_ic_back(self.bytecode_mut(), ic_pc, obj.shape_id(), pos, 0);
            }
            return Ok(resolved);
        }
        // 沿原型链查找继承属性（逐层经 [[GetPrototypeOf]] 路由，代理层经 trap）。
        let proto = self.get_prototype_of(obj)?;
        let mut cursor = proto.as_js_object_ptr();
        let mut depth = 1u8;
        while !cursor.is_null() {
            let co = unsafe { &*cursor };
            if let Some(pos) = self.kernel_core.shape_forge().lookup_position(co.shape_id(), prop_name_si) {
                if !co.is_accessor_meta(pos) {
                    crate::ic_helper::write_ic_back(self.bytecode_mut(), ic_pc, co.shape_id(), pos, depth);
                }
                break;
            }
            let next_proto = self.get_prototype_of(co)?;
            if !next_proto.is_object() {
                break;
            }
            cursor = next_proto.as_js_object_ptr();
            depth += 1;
        }
        Ok(resolved)
    }

    /// member 复合写（obj.x += 1 / obj.x++ 等）的写侧：优先 IC 写命中（depth==0 槽）
    /// 直写返回，miss 走查表/写新属性快路径。
    ///
    /// `ext_pc` 由调用方从 [`Self::read_member_prop`] 返回值带出（读侧已把 pc 推进
    /// 越过本 IC 指令扩展字后的位置）；写侧不再接触 pc，避免二次推进导致指令定位错位。
    pub(crate) fn set_member_prop(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, ext_pc: usize,
    ) -> Result<(), String> {
        ic_trace!("set_member_prop: shape_id={} prop_name_si={}", obj.shape_id(), prop_name_si);
        // 写方即当前执行函数（赋值语义），strict/sloppy 判定取当前上下文。
        let strict = self.current_strict();
        // 代理对象恒走完整写路径：IC / meta / 快路径直写会绕过 set trap
        // （含 revoked 检查与不变量校验）。
        if obj.is_proxy_obj() {
            self.ordinary_set(obj, prop_name_si, val, receiver, strict)?;
            return Ok(());
        }
        if obj.has_prop_meta() {
            self.ordinary_set(obj, prop_name_si, val, receiver, strict)?;
            return Ok(());
        }
        if crate::ic_helper::ic_set_hit_own(obj, &self.bytecode, ext_pc, val) {
            self.profiling.record_ic_hit();
            // IC 写命中快路径防御：今日全局对象带 meta 不可达，防不变量被破坏
            // 后静默失步。
            self.sync_global_builtin_mirror(obj, prop_name_si, val);
            return Ok(());
        }
        self.profiling.record_ic_miss();
        if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), prop_name_si) {
            obj.set_prop_shape(pos, val);
            self.sync_global_builtin_mirror(obj, prop_name_si, val);
            crate::ic_helper::write_ic_back(self.bytecode_mut(), ext_pc, obj.shape_id(), pos, 0);
        } else if self.named_prop_create_needs_ordinary_set(obj, prop_name_si) {
            // 数组 length / 整数索引键写新属性：分流回 ordinary_set（ArraySetLength /
            // 元素区写），与 dispatch_ic_set_prop 对称，防快路径建影子槽破坏数组语义。
            self.ordinary_set(obj, prop_name_si, val, receiver, strict)?;
        } else {
            self.create_named_prop_fast(obj, prop_name_si, val, receiver, ext_pc, SetContract::bytecode(strict))?;
        }
        Ok(())
    }

    /// 写新属性的 CreateDataProperty 快路径（shape 转换，IC 命中在数学上无法覆盖）：
    /// 原型链同名 accessor/只读检查后，一次 make_shape + 追加槽 + IC 写回 + 模板 upsert。
    ///
    /// # 边界与前提
    /// - 调用方已确认属性不存在于 shape 链（lookup_position miss）。
    /// - 数组 length / 数组与 TA 整数索引键不进入本路径（调用方先分流到 ordinary_set）。
    /// - `contract` 与 ordinary_set* 入口一致（member 写 bytecode / IC_SET 分发 dispatch）；
    ///   builtin 位恒 false，本路径不消费。
    /// - `strict` 为写方的严格模式：原型链只读/无 setter/不可扩展时严格抛错、sloppy 静默 no-op。
    pub(crate) fn create_named_prop_fast(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, ext_pc: usize,
        contract: SetContract,
    ) -> Result<(), String> {
        let strict = contract.strict;
        let use_frame_push = contract.use_frame_push;
        // 原型链同名 accessor 须触发 setter、只读 data 须报错（与 ordinary_set 一致），
        // 命中时不得创建 own 属性（规范 [[Set]] shadow 语义）。
        if let Ok(Some(meta)) = self.inherited_property_meta(obj, prop_name_si) {
            if meta.is_accessor {
                if meta.set.is_undefined() {
                    // 继承无 setter：严格抛错，sloppy 静默 no-op。
                    if strict {
                        return self.raise_type_error("property has no setter");
                    }
                    return Ok(());
                }
                return self.call_or_push_setter(meta.set, receiver, val, use_frame_push);
            }
            if !meta.attributes.writable() {
                // 继承只读数据属性：严格抛错，sloppy 静默 no-op（不遮蔽）。
                if strict {
                    return self.raise_type_error("cannot assign to read-only property");
                }
                return Ok(());
            }
        }
        // 新属性创建要求对象可扩展（规范 extensible 检查在原型链 setter/只读判定之后）。
        if !obj.is_extensible() {
            // 不可扩展：严格抛错，sloppy 静默 no-op。
            if strict {
                return self.raise_type_error("object is not extensible");
            }
            return Ok(());
        }
        // 新 shape 槽位 = 追加前命名属性数（与 push_prop 的追加位置一致）。
        let slot = obj.prop_vec_len() as u32;
        let new_shape_id = self.kernel_core.shape_forge().make_shape(obj.shape_id(), prop_name_si);
        obj.set_shape_id(new_shape_id);
        obj.push_prop(val);
        obj.bump_generation();
        self.sync_global_builtin_mirror(obj, prop_name_si, val);
        crate::ic_helper::write_ic_back(self.bytecode_mut(), ext_pc, new_shape_id, slot, 0);
        self.kernel_core.prop_forge().upsert(
            new_shape_id,
            PropTemplate {
                shape_id: new_shape_id,
                prop_name: prop_name_si,
                position: slot,
                generation: obj.generation(),
            },
        );
        Ok(())
    }

    /// 写新属性须分流到完整 ordinary_set 语义的场景：数组 length（ArraySetLength）与
    /// 数组/TA 整数索引键（元素区 / buffer 写）、TA 的统一数值键门两数值臂
    /// （[[Set]] 元素写 / 强转后丢弃，非规范数值串如 "1.1"/"-0" 不在 shape
    /// 链上，CreateDataProperty 快路径会错误地为其建命名属性）。
    pub(crate) fn named_prop_create_needs_ordinary_set(&self, obj: &JsObject, prop_name_si: u32) -> bool {
        (obj.is_array() && prop_name_si == self.length_si)
            || (obj.is_typed_array_obj() || obj.is_array())
                && self.array_index_from_property_key(prop_name_si).is_some()
            || obj.is_typed_array_obj()
                && matches!(
                    oxide_builtins_primitives::typed_array::ta_index_gate(self, obj, prop_name_si),
                    oxide_builtins_primitives::typed_array::TaIndexGate::NumericValid(_)
                        | oxide_builtins_primitives::typed_array::TaIndexGate::NumericInvalid,
                )
    }

    /// 值写入直调路径：REST / SPREAD / builtin 内部等已确定目标对象的场景，
    /// 跳过 `ordinary_set` 的严格模式、原型链 setter 与只读检查直接落值。
    ///
    /// # 步骤
    /// 1. TypedArray 整数索引写底层 buffer（越界静默忽略）。
    /// 2. 数组整数索引写元素区并维护 `array_prop_count`；新元素要求对象可扩展。
    /// 3. 命名属性槽命中直写槽值。
    /// 4. 命名属性 miss 且对象可扩展时 `make_shape` 追加新槽。
    ///
    /// # 边界与前提
    /// - 调用方须已确认接收者即目标对象（无原型链 setter / 只读遮蔽）。
    /// - 不可扩展对象的新属性写入静默忽略（常规入口已预先拦截，此处为兜底）。
    ///
    /// # 副作用
    /// - 写属性存储 / 元素区 / buffer；新增属性时修改 shape 与世代计数，
    ///   并同步全局 builtin 镜像槽。
    ///
    /// # 注意事项
    /// - 与 `ordinary_set` 的差异在于不做 writable / setter / 严格模式判定，
    ///   仅供语义已确定的内部调用方使用。
    pub(crate) fn set_or_create_prop_value(&mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue) {
        vm_trace!("set_or_create_prop_value: shape_id={} prop_name_si={}", obj.shape_id(), prop_name_si);
        // 统一数值键门：界内规范键写 buffer（越界静默），数字无效键强转后
        // 丢弃（detach 同臂），不进入 shape/prop 槽；非规范数值串落形状路径。
        if obj.is_typed_array_obj() {
            match oxide_builtins_primitives::typed_array::ta_index_gate(self, obj, prop_name_si) {
                oxide_builtins_primitives::typed_array::TaIndexGate::NumericValid(index) => {
                    let _ = oxide_builtins_primitives::typed_array::typed_array_element_set(self, obj, index, val);
                    return;
                }
                oxide_builtins_primitives::typed_array::TaIndexGate::NumericInvalid => {
                    // 与 ordinary_set_inner 同臂：携带索引的键走元素写入口
                    // （强转后 live 复判），非规范数值串纯强转丢弃。
                    if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                        let _ = oxide_builtins_primitives::typed_array::typed_array_element_set(self, obj, index, val);
                    } else {
                        let _ = oxide_builtins_primitives::typed_array::typed_array_numeric_key_convert_only(
                            self, obj, val,
                        );
                    }
                    return;
                }
                oxide_builtins_primitives::typed_array::TaIndexGate::Ordinary => {}
            }
        }
        // 数组下标键写入元素区（维护 array_prop_count），不进入 shape 链。
        if obj.is_array() {
            if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                if index as usize > oxide_types::object::MAX_DENSE_PROPS {
                    // 大索引越出稠密上限：降级为命名属性（shape 链，非物化），逻辑
                    // 长度按规范扩展（2^32-1 不扩展 length），落穿下方命名路径建槽。
                    if index < u32::MAX {
                        let new_len = index + 1;
                        if new_len > obj.logical_len() {
                            obj.set_array_len_override(new_len);
                        }
                    }
                } else {
                    // 新元素（越界或 hole 空洞）要求对象可扩展；已有元素覆盖不受限制。
                    // 常规入口（ordinary_set）已预先拦截，此处为 REST/SPREAD/builtin
                    // 内部等直调方的兜底。
                    let is_new = index >= obj.array_prop_count || obj.prop_meta_at(index).is_some_and(|m| m.is_hole());
                    if is_new && !obj.is_extensible() {
                        return;
                    }
                    obj.set_prop_at(index, val);
                    return;
                }
            }
        }
        if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), prop_name_si) {
            obj.set_prop_shape(pos, val);
            self.sync_global_builtin_mirror(obj, prop_name_si, val);
        } else {
            // 不可扩展对象禁止新增命名属性（兜底路径，常规入口已拦截）。
            if !obj.is_extensible() {
                return;
            }
            let new_shape_id = self.kernel_core.shape_forge().make_shape(obj.shape_id(), prop_name_si);
            obj.set_shape_id(new_shape_id);
            // 数组对象：属性追加到 hash_props 属性区（元素之后），array_prop_count 不变。
            obj.push_prop(val);
            obj.bump_generation();
            self.sync_global_builtin_mirror(obj, prop_name_si, val);
        }
    }

    /// `defineProperty` 数据属性共享路径：写入或重定义数据属性并施加给定
    /// attributes。
    ///
    /// # 步骤
    /// 1. TypedArray 整数索引分流到元素定义；数组整数索引分流到元素区定义。
    /// 2. 新命名属性（shape 链 miss）且对象不可扩展时拒绝定义。
    /// 3. 命中现有槽且属性不可配置时做重定义校验。
    /// 4. 写槽值、数据属性 meta 与世代计数，并同步全局 builtin 镜像槽。
    ///
    /// # 边界与前提
    /// - `attributes` 为最终属性描述符，调用方已按 `defineProperty` 规则填充缺省值。
    /// - 不可配置属性的校验：不可把 accessor 改为数据属性；枚举性、可配置性不得
    ///   放宽；只读属性不可改为可写，改值须满足 `same_value`。
    ///
    /// # 副作用
    /// - 写属性存储与 meta；可能新增 shape 槽并 bump 世代；同步镜像槽。
    ///
    /// # 注意事项
    /// - 错误以 `Err(String)` 返回，由 `Object.defineProperty` 转 TypeError、
    ///   `Reflect.defineProperty` 转 `false`。
    pub fn define_data_property(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, attributes: PropAttributes,
    ) -> Result<(), String> {
        vm_trace!("define_data_property: shape={} prop_si={}", obj.shape_id(), prop_name_si);
        // Proxy [[DefineOwnProperty]]：defineProperty trap 以（target、P、Desc）
        // 调用；trap 缺失落穿 target 的普通定义路径（target 自身为代理时经
        // 递归再路由）；trap 报 false 定义失败；trap 报 true 时检查 target
        // 自身属性不变量。
        if obj.is_proxy_obj() {
            let target = oxide_builtins_core::proxy::proxy_state_ref(obj).expect("状态盒").target;
            let key = oxide_builtins_core::object::key_si_to_js_key(self, prop_name_si);
            let desc = crate::proxy::define_trap_desc(
                self,
                Some((val, attributes.writable())),
                JsValue::undefined(),
                JsValue::undefined(),
                attributes,
            );
            let trap_result =
                match crate::proxy::call_trap(self, obj, self.perm_intern("defineProperty"), &[target, key, desc]) {
                    Ok(r) => r,
                    Err(e) => return self.proxy_trap_call_failure(e),
                };
            if let Some(r) = trap_result {
                if crate::proxy::trap_bool_result(r, "defineProperty")? {
                    return self.proxy_define_invariant_check(
                        target,
                        prop_name_si,
                        attributes,
                        Some((val, attributes.writable())),
                        None,
                    );
                }
                return Err("Proxy defineProperty trap reported false".to_string());
            }
            // SAFETY: target 由构造器校验为非空对象指针。
            return self.define_data_property(
                unsafe { &mut *target.as_js_object_ptr() },
                prop_name_si,
                val,
                attributes,
            );
        }
        // TypedArray 统一数值键门：界内规范键走元素定义（界内写 buffer）；
        // 规范越界键（含 detach：live 长 0）拒绝定义；非规范数值串
        // （"+1"/"1.0" 等，round-trip 不成）与 symbol 键落命名属性路径。
        if obj.is_typed_array_obj() {
            match oxide_builtins_primitives::typed_array::ta_index_gate(self, obj, prop_name_si) {
                oxide_builtins_primitives::typed_array::TaIndexGate::NumericValid(index) => {
                    return oxide_builtins_primitives::typed_array::typed_array_element_define(self, obj, index, val);
                }
                oxide_builtins_primitives::typed_array::TaIndexGate::NumericInvalid => {
                    return Err("cannot define property: TypedArray index out of range".to_string());
                }
                oxide_builtins_primitives::typed_array::TaIndexGate::Ordinary => {}
            }
        }
        if obj.is_array() {
            if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                if index as usize > oxide_types::object::MAX_DENSE_PROPS {
                    // 大索引越出稠密上限：降级为命名属性定义，逻辑长度按规范
                    // 扩展（2^32-1 不扩展 length）；length 不可写时与元素区
                    // 定义同口径拒绝，落穿下方通用命名属性定义路径。
                    if index >= obj.logical_len() && !obj.is_length_writable() {
                        return Err("cannot define property beyond non-writable length".to_string());
                    }
                    if index < u32::MAX {
                        let new_len = index + 1;
                        if new_len > obj.logical_len() {
                            obj.set_array_len_override(new_len);
                        }
                    }
                } else {
                    // 数组索引属性存元素区并维护 array_prop_count（元素数随索引增长）。
                    return self.define_array_index_element(
                        obj,
                        index,
                        val,
                        attributes,
                        false,
                        JsValue::undefined(),
                        JsValue::undefined(),
                    );
                }
            }
        }
        // 数组 length 是无 shape 槽的虚拟数据属性：按 ArraySetLength 语义应用，
        // 不得走通用命名属性路径建影子槽（会造成读写分叉）。
        if obj.is_array() && prop_name_si == self.length_si {
            return self.define_array_length(obj, val, attributes);
        }
        // 新命名属性（shape 链 lookup miss）且对象不可扩展 → 拒绝定义
        // （Object.defineProperty 抛 TypeError；Reflect.defineProperty 自动转 false）。
        if self
            .kernel_core
            .shape_forge()
            .lookup_position(obj.shape_id(), prop_name_si)
            .is_none()
            && !obj.is_extensible()
        {
            return Err("object is not extensible".to_string());
        }
        let pos = if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), prop_name_si) {
            // shape 槽位 → 存储索引（数组属性在元素区之后）。
            if obj.is_array() {
                obj.array_prop_count as usize + pos as usize
            } else {
                pos as usize
            }
        } else {
            let new_shape_id = self.kernel_core.shape_forge().make_shape(obj.shape_id(), prop_name_si);
            obj.set_shape_id(new_shape_id);
            obj.push_prop(JsValue::undefined()) as usize
        };
        if let Some(current) = obj.prop_meta_at(pos) {
            if !current.attributes.configurable() {
                if current.is_accessor {
                    return Err("cannot redefine non-configurable property".to_string());
                }
                if current.attributes.enumerable() != attributes.enumerable() {
                    return Err("cannot redefine non-configurable property".to_string());
                }
                if !current.attributes.writable()
                    && (attributes.writable() || !coercion::same_value(obj.get_prop_at(pos), val))
                {
                    return Err("cannot redefine non-configurable property".to_string());
                }
                if current.attributes.configurable() != attributes.configurable() {
                    return Err("cannot redefine non-configurable property".to_string());
                }
            }
        }
        obj.set_prop_storage(pos, val);
        obj.set_data_meta(pos, attributes);
        obj.bump_generation();
        self.sync_global_builtin_mirror(obj, prop_name_si, val);
        Ok(())
    }

    /// `defineProperty` 访问器属性共享路径：写入或重定义 getter/setter 并施加
    /// 给定 attributes。
    ///
    /// # 步骤
    /// 1. 数组整数索引分流到元素区访问器定义。
    /// 2. 新命名属性（shape 链 miss）且对象不可扩展时拒绝定义。
    /// 3. 命中现有槽且属性不可配置时做重定义校验。
    /// 4. 写空值槽、accessor meta 与世代计数，并同步全局 builtin 镜像槽。
    ///
    /// # 边界与前提
    /// - 不可配置 accessor 仅在 get/set 不变、枚举性与可配置性均不变时才允许
    ///   重定义；不可配置数据属性不可改为 accessor。
    ///
    /// # 副作用
    /// - 属性存储写 `undefined`，accessor meta 记录 get/set；可能新增 shape 槽
    ///   并 bump 世代；同步镜像槽。
    ///
    /// # 注意事项
    /// - 错误以 `Err(String)` 返回，由 `Object.defineProperty` 转 TypeError、
    ///   `Reflect.defineProperty` 转 `false`。
    pub(crate) fn define_accessor_property(
        &mut self, obj: &mut JsObject, prop_name_si: u32, get: JsValue, set: JsValue, attributes: PropAttributes,
    ) -> Result<(), String> {
        vm_trace!("define_accessor_property: shape={} prop_si={}", obj.shape_id(), prop_name_si);
        // Proxy [[DefineOwnProperty]]：访问器形态同 `define_data_property` 的
        // trap 路由（trap 缺失落穿 target，报 false 定义失败，报 true 做不变量
        // 检查）。
        if obj.is_proxy_obj() {
            let target = oxide_builtins_core::proxy::proxy_state_ref(obj).expect("状态盒").target;
            let key = oxide_builtins_core::object::key_si_to_js_key(self, prop_name_si);
            let desc = crate::proxy::define_trap_desc(self, None, get, set, attributes);
            let trap_result =
                match crate::proxy::call_trap(self, obj, self.perm_intern("defineProperty"), &[target, key, desc]) {
                    Ok(r) => r,
                    Err(e) => return self.proxy_trap_call_failure(e),
                };
            if let Some(r) = trap_result {
                if crate::proxy::trap_bool_result(r, "defineProperty")? {
                    return self.proxy_define_invariant_check(target, prop_name_si, attributes, None, Some((get, set)));
                }
                return Err("Proxy defineProperty trap reported false".to_string());
            }
            // SAFETY: target 由构造器校验为非空对象指针。
            return self.define_accessor_property(
                unsafe { &mut *target.as_js_object_ptr() },
                prop_name_si,
                get,
                set,
                attributes,
            );
        }
        // TA 数值索引臂：界内 / 数字无效索引不接受 accessor（false）；非规范数字
        // 串 / symbol 键落真实 accessor 属性。
        if obj.is_typed_array_obj() {
            match oxide_builtins_primitives::typed_array::ta_index_gate(self, obj, prop_name_si) {
                oxide_builtins_primitives::typed_array::TaIndexGate::NumericValid(_)
                | oxide_builtins_primitives::typed_array::TaIndexGate::NumericInvalid => {
                    return Err("cannot define property: TypedArray index only accepts a data descriptor".to_string());
                }
                oxide_builtins_primitives::typed_array::TaIndexGate::Ordinary => {}
            }
        }
        if obj.is_array() {
            if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                if index as usize > oxide_types::object::MAX_DENSE_PROPS {
                    // 大索引越出稠密上限：降级为命名访问器定义，逻辑长度按规范
                    // 扩展（2^32-1 不扩展 length）；length 不可写时与元素区
                    // 定义同口径拒绝，落穿下方通用命名属性定义路径。
                    if index >= obj.logical_len() && !obj.is_length_writable() {
                        return Err("cannot define property beyond non-writable length".to_string());
                    }
                    if index < u32::MAX {
                        let new_len = index + 1;
                        if new_len > obj.logical_len() {
                            obj.set_array_len_override(new_len);
                        }
                    }
                } else {
                    return self.define_array_index_element(
                        obj,
                        index,
                        JsValue::undefined(),
                        attributes,
                        true,
                        get,
                        set,
                    );
                }
            }
        }
        // 数组 length 当前为不可配置数据属性，禁止转为访问器属性。
        if obj.is_array() && prop_name_si == self.length_si {
            return Err("cannot redefine non-configurable property".to_string());
        }
        // 新命名属性（shape 链 lookup miss）且对象不可扩展 → 拒绝定义。
        if self
            .kernel_core
            .shape_forge()
            .lookup_position(obj.shape_id(), prop_name_si)
            .is_none()
            && !obj.is_extensible()
        {
            return Err("object is not extensible".to_string());
        }
        let pos = if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), prop_name_si) {
            // shape 槽位 → 存储索引（数组属性在元素区之后）。
            if obj.is_array() {
                obj.array_prop_count as usize + pos as usize
            } else {
                pos as usize
            }
        } else {
            let new_shape_id = self.kernel_core.shape_forge().make_shape(obj.shape_id(), prop_name_si);
            obj.set_shape_id(new_shape_id);
            obj.push_prop(JsValue::undefined()) as usize
        };
        if let Some(current) = obj.prop_meta_at(pos) {
            if !current.attributes.configurable()
                && (!current.is_accessor
                    || current.attributes.enumerable() != attributes.enumerable()
                    || current.attributes.configurable() != attributes.configurable()
                    || current.get != get
                    || current.set != set)
            {
                return Err("cannot redefine non-configurable property".to_string());
            }
        }
        obj.set_prop_storage(pos, JsValue::undefined());
        obj.set_accessor_meta(pos, get, set, attributes);
        obj.bump_generation();
        // accessor 化同步原始存储值（undefined），与入口预载读裸槽同不变式；
        // getter 穿透属镜像模型结构残面，不在本挂点扩面。
        self.sync_global_builtin_mirror(obj, prop_name_si, JsValue::undefined());
        Ok(())
    }

    /// 数组索引属性（`"0"`~`"4294967294"`）的 define 路径：存入元素区并维护
    /// `array_prop_count`（length 随最高索引增长），meta 与元素槽对齐。
    #[allow(clippy::too_many_arguments)]
    fn define_array_index_element(
        &mut self, obj: &mut JsObject, index: u32, val: JsValue, attributes: PropAttributes, is_accessor: bool,
        get: JsValue, set: JsValue,
    ) -> Result<(), String> {
        let pos = index as usize;
        if pos > oxide_types::object::MAX_DENSE_PROPS {
            return Err("array index out of dense range".to_string());
        }
        // 数组 exotic [[DefineOwnProperty]]：索引达到/超过当前 length 时须增长 length，
        // length 不可写则拒绝；索引小于 length 的元素重定义不受此限。
        if pos as u32 >= obj.logical_len() && !obj.is_length_writable() {
            return Err("cannot define property beyond non-writable length".to_string());
        }
        // 新元素（越界或 hole 空洞）要求对象可扩展；已有元素重定义不受限（走下方
        // non-configurable 校验）。
        let is_new = pos >= obj.array_prop_count as usize || obj.prop_meta_at(pos).is_some_and(|m| m.is_hole());
        if is_new && !obj.is_extensible() {
            return Err("object is not extensible".to_string());
        }
        let pos = pos as u32;
        if let Some(current) = obj.prop_meta_at(pos) {
            if !current.attributes.configurable() {
                if current.is_accessor != is_accessor {
                    return Err("cannot redefine non-configurable property".to_string());
                }
                if current.attributes.enumerable() != attributes.enumerable() {
                    return Err("cannot redefine non-configurable property".to_string());
                }
                if current.attributes.configurable() != attributes.configurable() {
                    return Err("cannot redefine non-configurable property".to_string());
                }
                if is_accessor {
                    if current.get != get || current.set != set {
                        return Err("cannot redefine non-configurable property".to_string());
                    }
                } else if !current.attributes.writable()
                    && (attributes.writable() || !coercion::same_value(obj.get_prop_at(pos), val))
                {
                    return Err("cannot redefine non-configurable property".to_string());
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

    /// 数组 length 虚拟属性的 define 路径：按 `ArraySetLength` 语义把描述符值
    /// 强转、校验并应用到元素区与逻辑长度。
    ///
    /// # 步骤
    /// 1. BigInt 值在强转前拦截为 TypeError；随后 `ToUint32` 与 `ToNumber` 两次
    ///    强转（均可触发用户代码），结果不等抛 RangeError，强转严格早于描述符校验。
    /// 2. 校验当前非可配置数据属性的收窄：configurable/enumerable 不得置真；
    ///    当前不可写时不得再请求 writable 或改动值。
    /// 3. 收缩时按规范删除循环语义求最高不可配置索引：存在则以「阻挡索引 + 1」
    ///    为最终长度部分截断（删除其上全部可配置元素），再返回失败；全部可配置
    ///    时完整截断到新长度。
    /// 4. 应用新逻辑长度（截断/扩 hole、dense 上限覆盖）并按描述符写可写位。
    ///
    /// # 边界与前提
    /// - 仅由 `define_data_property` 对 `is_array()` 对象且键为 `length_si` 时调用。
    /// - 描述符缺 `value` 时调用方以当前逻辑长度为哨兵值，数值强转为恒等无副作用
    ///   转换。
    ///
    /// # 副作用
    /// - 截断/扩展元素区与元素元数据、可能置/清 `array_len_override`、写 length
    ///   可写位、bump 世代。
    ///
    /// # 注意事项
    /// - 非法长度以 `"RangeError: "` 前缀标记 kind，强转失败以 `"TypeError: "`
    ///   前缀标记；用户代码抛出的原始异常值转存 VM 专用槽，由 Object/Reflect
    ///   入口取出并原值重抛。
    fn define_array_length(
        &mut self, obj: &mut JsObject, val: JsValue, attributes: PropAttributes,
    ) -> Result<(), String> {
        // BigInt 无 ToNumber 语义（ToNumber(BigInt) 抛 TypeError）：在强转前拦截，
        // 避免通用 to_number 的近似分支把 1n 当作 1.0 接受。
        if val.is_bigint() {
            return Err(self.error_message_text("TypeError", "Cannot convert a BigInt value to a number"));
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
            return Err(self.error_message_text("RangeError", "Invalid array length"));
        }

        let old_logical = obj.logical_len();
        // 当前 length 是不可配置、不可枚举的数据属性；writable 由冻结标志与独立位决定。
        if attributes.configurable() || attributes.enumerable() {
            return Err("cannot redefine non-configurable property".to_string());
        }
        if !obj.is_length_writable() && (attributes.writable() || new_len != old_logical) {
            return Err("cannot redefine non-configurable property".to_string());
        }

        // 收缩按 ArraySetLength 删除循环语义求目标长度（部分截断 / 完整截断）。
        let target_len = self.array_length_shrink_target(obj, new_len, old_logical);

        self.apply_array_length(obj, target_len);
        obj.set_length_non_writable(!attributes.writable());
        obj.bump_generation();

        if target_len != new_len {
            return Err("cannot redefine non-configurable property".to_string());
        }
        Ok(())
    }

    /// 数组 length 收缩的目标长度：`[new_len, old_len)` 内存在不可配置自身元素
    /// （稠密元素区或命名整数键）时取最高阻挡索引 + 1（部分截断，其上可配置
    /// 元素已删除），否则完整截断到 `new_len`。
    ///
    /// # 边界与前提
    /// - `new_len >= old_logical` 时直接返回 `new_len`（非收缩路径）。
    fn array_length_shrink_target(&self, obj: &JsObject, new_len: u32, old_logical: u32) -> u32 {
        if new_len < old_logical {
            match self.highest_non_configurable_index(obj, new_len, old_logical) {
                Some(blocker) => blocker + 1,
                None => new_len,
            }
        } else {
            new_len
        }
    }

    /// 返回 `[from, old_len)` 内最高的不可配置自身元素索引（稠密元素区与命名
    /// 整数键）；无则 `None`。
    ///
    /// # 边界与前提
    /// - 稠密区扫描上界取逻辑长度与稠密元素数的较小者；命名整数键区经 shape
    ///   链扫描，稠密上限之上的索引同样可阻挡。
    /// - 稠密区与命名区各自扫完取二者最大值：稠密阻挡点恒低于命名阻挡点，
    ///   不得遮蔽命名阻挡点。
    /// - hole 标记为可配置（删除成功），不计入阻挡。
    fn highest_non_configurable_index(&self, obj: &JsObject, from: u32, old_len: u32) -> Option<u32> {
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

    /// 收集命名区（shape 链）中值落在 `[from, to)` 的数组整数键，返回
    /// （索引，元素元数据）：长度截断阻挡扫描与命名键删除的共享来源。
    fn named_int_keys_in_range(&self, obj: &JsObject, from: u32, to: u32) -> Vec<(u32, Option<PropMetaEntry>)> {
        // 走 shape 链收集全部命名属性（pos 计数含符号键，与物理存储对齐）：
        // 链首为最新属性，物理下标自根部起算，故先收集再反转。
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

    /// 删除数组对象命名区（shape 链）中值落在 `[from, to)` 的整数键（length
    /// 收缩截断的命名稀疏键）：重排 shape 链与命名属性区，保留其余命名属性
    /// 的相对顺序。
    fn delete_named_int_keys_in_range(&mut self, obj: &mut JsObject, from: u32, to: u32) {
        // 走 shape 链收集全部命名属性（pos 计数含符号键，与物理存储对齐）。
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

    /// 把数组逻辑长度与物理元素区收敛到 `final_len`：截断/补齐稠密元素并维护
    /// `array_len_override`。
    ///
    /// # 边界与前提
    /// - 稠密物理槽以 `MAX_DENSE_PROPS` 封顶，超出部分仅记逻辑长度覆盖。
    /// - 不写 length 可写位、不 bump 世代，由调用方统一处理。
    fn apply_array_length(&mut self, obj: &mut JsObject, final_len: u32) {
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
        NativeResult::Ok(vm.resolve_property(obj, marker_si).unwrap_or(JsValue::undefined()))
    }

    fn native_set_marker(vm: &mut Vm, args: &[u8]) -> NativeResult {
        let this_val = vm.reg(args[0]);
        let value = vm.reg(args[1]);
        if !this_val.is_object() {
            return NativeResult::Ok(JsValue::undefined());
        }
        let marker_si = vm.kernel_core.perm_interner().intern("marker").0;
        let obj = unsafe { &mut *this_val.as_js_object_ptr() };
        vm.set_or_create_prop_value(obj, marker_si, value);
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
        vm.set_or_create_prop_value(obj, si, val);
    }

    #[test]
    fn ordinary_get_calls_own_native_getter() {
        let mut vm = Vm::new();
        let obj_val = plain_object(&mut vm);
        let getter = native_function(&mut vm, native_return_7);
        add_accessor(&mut vm, obj_val, "x", getter, JsValue::undefined());

        let x_si = vm.kernel_core.perm_interner().intern("x").0;
        let obj = unsafe { &*obj_val.as_js_object_ptr() };
        let value = vm.ordinary_get(obj, x_si, obj_val).expect("getter");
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
        vm.ordinary_set(obj, x_si, JsValue::int(9), obj_val, true).expect("setter");

        let marker_si = vm.kernel_core.perm_interner().intern("marker").0;
        let obj = unsafe { &*obj_val.as_js_object_ptr() };
        assert_eq!(vm.resolve_property(obj, marker_si), Some(JsValue::int(9)));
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
        let value = vm.ordinary_get(child, x_si, child_val).expect("getter");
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
        vm.ordinary_set(child, x_si, JsValue::int(12), child_val, true).expect("setter");

        let marker_si = vm.kernel_core.perm_interner().intern("marker").0;
        let child = unsafe { &*child_val.as_js_object_ptr() };
        let proto = unsafe { &*proto_val.as_js_object_ptr() };
        assert_eq!(vm.resolve_property(child, marker_si), Some(JsValue::int(12)));
        assert_eq!(vm.resolve_property(proto, marker_si), None);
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
        vm.ordinary_set(child, x_si, JsValue::int(15), child_val, true).expect("setter");

        let marker_si = vm.kernel_core.perm_interner().intern("marker").0;
        let child = unsafe { &*child_val.as_js_object_ptr() };
        assert_eq!(vm.resolve_property(child, marker_si), Some(JsValue::int(15)));
    }

    #[test]
    fn ordinary_data_property_still_reads_and_writes_without_meta() {
        let mut vm = Vm::new();
        let obj_val = plain_object(&mut vm);
        set_data(&mut vm, obj_val, "x", JsValue::int(1));

        let x_si = vm.kernel_core.perm_interner().intern("x").0;
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        assert!(!obj.has_prop_meta());
        assert_eq!(vm.ordinary_get(obj, x_si, obj_val).expect("get"), JsValue::int(1));
        vm.ordinary_set(obj, x_si, JsValue::int(2), obj_val, true).expect("set");
        assert_eq!(vm.ordinary_get(obj, x_si, obj_val).expect("get"), JsValue::int(2));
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
        vm.ordinary_set(unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(9), a, true)
            .expect("set");

        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 2_000_001, "length 扩到 index+1");
        assert_eq!(obj.array_prop_count, 1, "物理区不物化");
        assert_eq!(vm.ordinary_get(obj, si, a).expect("get"), JsValue::int(9));
        assert!(vm.has_property(obj, si).expect("has_property"), "in 为 true");
        let keys = oxide_builtins_core::object::walk_own_keys(&vm, obj);
        assert!(keys.iter().any(|(k, _)| *k == si), "枚举含大索引键");
    }

    #[test]
    fn max_uint32_index_write_is_named_and_length_unchanged() {
        let mut vm = Vm::new();
        let b = new_array_val(&mut vm, 0);
        let si = array_index_si(&mut vm, u32::MAX);
        vm.ordinary_set(unsafe { &mut *b.as_js_object_ptr() }, si, JsValue::int(9), b, true)
            .expect("set");

        let obj = unsafe { &*b.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 0, "2^32-1 不扩展 length");
        assert_eq!(vm.ordinary_get(obj, si, b).expect("get"), JsValue::int(9));
        assert!(vm.has_property(obj, si).expect("has_property"));
    }

    #[test]
    fn beyond_uint32_index_write_is_named_and_length_unchanged() {
        let mut vm = Vm::new();
        let c = new_array_val(&mut vm, 0);
        // "4294967296" 非规范数组下标（u32 解析失败），走字符串键路径。
        let si = vm.kernel_core.perm_interner().intern("4294967296").0;
        vm.ordinary_set(unsafe { &mut *c.as_js_object_ptr() }, si, JsValue::int(1), c, true)
            .expect("set");

        let obj = unsafe { &*c.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 0);
        assert_eq!(vm.ordinary_get(obj, si, c).expect("get"), JsValue::int(1));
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
        vm.ordinary_set(unsafe { &mut *d.as_js_object_ptr() }, si, JsValue::int(7), d, true)
            .expect("set");
        vm.set_array_length_value(unsafe { &mut *d.as_js_object_ptr() }, JsValue::int(5), true, true)
            .expect("length");

        let obj = unsafe { &*d.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 5);
        assert!(!vm.has_property(obj, si).expect("has_property"), "截断后 3000000 键被删");
        assert_eq!(vm.ordinary_get(obj, si, d).expect("get"), JsValue::undefined());
    }

    #[test]
    fn non_configurable_named_key_blocks_length_shrink() {
        let mut vm = Vm::new();
        let a = new_array_val(&mut vm, 1);
        unsafe {
            (*a.as_js_object_ptr()).set_prop_at(0, JsValue::int(1));
        }
        let si = array_index_si(&mut vm, 2_000_000);
        vm.ordinary_set(unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(9), a, true)
            .expect("set");

        // Object.defineProperty(a, "2000000", {value: 1, configurable: false})。
        let attrs = PropAttributes::new(true, true, false);
        vm.define_data_property(unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(1), attrs)
            .expect("define");

        // a.length = 1：截断被不可配置命名键阻挡，length 不变。
        let err = vm
            .set_array_length_value(unsafe { &mut *a.as_js_object_ptr() }, JsValue::int(1), true, true)
            .expect_err("截断被阻挡");
        assert!(err.starts_with("TypeError"), "阻挡截断须按 TypeError 失败，实际: {err}");
        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 2_000_001, "length 不变");
        assert_eq!(vm.ordinary_get(obj, si, a).expect("get"), JsValue::int(1));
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
        vm.define_data_property(unsafe { &mut *a.as_js_object_ptr() }, dense_si, JsValue::int(3), attrs)
            .expect("define dense");

        // 命名阻挡点 N=2000000：大索引写后改为不可配置。
        let si = array_index_si(&mut vm, 2_000_000);
        vm.ordinary_set(unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(9), a, true)
            .expect("set");
        vm.define_data_property(unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(9), attrs)
            .expect("define named");

        // a.length = 1：截断被命名阻挡点 N 阻挡，最终长度取 N+1。
        let err = vm
            .set_array_length_value(unsafe { &mut *a.as_js_object_ptr() }, JsValue::int(1), true, true)
            .expect_err("截断被阻挡");
        assert!(err.starts_with("TypeError"), "阻挡截断须按 TypeError 失败，实际: {err}");
        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 2_000_001, "length 取命名阻挡点 + 1");
        assert_eq!(vm.ordinary_get(obj, si, a).expect("get"), JsValue::int(9), "命名不可配置键存活");
        assert_eq!(vm.ordinary_get(obj, dense_si, a).expect("get"), JsValue::int(3), "稠密不可配置键存活");
    }

    #[test]
    fn delete_named_large_index_succeeds_and_length_unchanged() {
        let mut vm = Vm::new();
        let a = new_array_val(&mut vm, 1);
        unsafe {
            (*a.as_js_object_ptr()).set_prop_at(0, JsValue::int(1));
        }
        let si = array_index_si(&mut vm, 2_000_000);
        vm.ordinary_set(unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(9), a, true)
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
        assert!(!vm.has_property(obj, si).expect("has_property"));
    }

    #[test]
    fn repeated_large_index_write_is_idempotent() {
        let mut vm = Vm::new();
        let a = new_array_val(&mut vm, 1);
        unsafe {
            (*a.as_js_object_ptr()).set_prop_at(0, JsValue::int(1));
        }
        let si = array_index_si(&mut vm, 2_000_000);
        vm.ordinary_set(unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(5), a, true)
            .expect("set");
        vm.ordinary_set(unsafe { &mut *a.as_js_object_ptr() }, si, JsValue::int(9), a, true)
            .expect("set");

        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 2_000_001);
        assert_eq!(obj.array_prop_count, 1, "物理区不物化");
        assert_eq!(obj.prop_vec_len(), 1, "命名区恰一个槽，复写不重复建槽");
        assert_eq!(vm.ordinary_get(obj, si, a).expect("get"), JsValue::int(9));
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
        vm.define_data_property(unsafe { &mut *a.as_js_object_ptr() }, length_si, JsValue::int(1), attrs)
            .expect("define length");
        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 1, "length 截断到 1");
        assert_eq!(vm.ordinary_get(obj, length_si, a).expect("get"), JsValue::int(1));
        assert_eq!(vm.ordinary_get(obj, si0, a).expect("get"), JsValue::int(1));
        assert_eq!(vm.ordinary_get(obj, si1, a).expect("get"), JsValue::undefined(), "元素 1 随截断删除");
        // 扩到 5：首元素保留，新增元素区补 undefined。
        vm.define_data_property(unsafe { &mut *a.as_js_object_ptr() }, length_si, JsValue::int(5), attrs)
            .expect("define length");
        let obj = unsafe { &*a.as_js_object_ptr() };
        assert_eq!(obj.logical_len(), 5, "length 扩到 5");
        assert_eq!(vm.ordinary_get(obj, length_si, a).expect("get"), JsValue::int(5));
        assert_eq!(vm.ordinary_get(obj, si0, a).expect("get"), JsValue::int(1), "首元素保留");
    }

    #[test]
    fn define_property_array_length_accessor_rejected() {
        let mut vm = Vm::new();
        let a = new_array_val(&mut vm, 1);
        let getter = native_function(&mut vm, native_return_7);
        let length_si = vm.kernel_core.perm_interner().intern("length").0;
        // 数组 length 为不可配置数据属性，禁止转访问器。
        let err = vm
            .define_accessor_property(
                unsafe { &mut *a.as_js_object_ptr() },
                length_si,
                getter,
                JsValue::undefined(),
                PropAttributes::new(false, false, false),
            )
            .expect_err("数组 length 禁转访问器");
        assert!(err.contains("cannot redefine"), "实际: {err}");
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
        let err = vm
            .define_data_property(
                unsafe { &mut *boxed.as_js_object_ptr() },
                length_si,
                JsValue::int(5),
                PropAttributes::new(false, false, false),
            )
            .expect_err("字符串 length 不可重定义");
        assert!(err.contains("cannot redefine"), "实际: {err}");
        let obj = unsafe { &*boxed.as_js_object_ptr() };
        assert_eq!(vm.ordinary_get(obj, length_si, boxed).expect("get"), JsValue::int(4), "length 不变");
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
        let _ = vm.ordinary_get(ns, x_si, ns_val);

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
        let result = vm.ordinary_get(ns, x_si, ns_val);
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
        assert!(vm.ordinary_get(ns, x_si, ns_val).is_err(), "首次读应抛错");
        let ns = unsafe { &*ns_ptr };
        let cached_err = oxide_runtime_api::module_ns::deferred_state(ns)
            .unwrap()
            .error
            .expect("失败应缓存错误");

        // 再读：重抛同一错误对象（sameValue 身份）。
        let ns = unsafe { &*ns_ptr };
        assert!(vm.ordinary_get(ns, x_si, ns_val).is_err(), "再读应再抛");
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
        let _ = vm.ordinary_get(ns, then_si, ns_val);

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
        let name = vm.ordinary_get(err, name_si, result).expect("read name");
        let expected = JsValue::perm_string(
            vm.kernel_core
                .perm_interner()
                .string_ptr(vm.kernel_core.perm_interner().intern("SyntaxError").0),
        );
        assert_eq!(name, expected, "捕获值应为 SyntaxError");
    }
}
