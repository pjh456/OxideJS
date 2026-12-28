//! PropOps 单一实现块：五个模块的 trait 方法体汇聚于此（同 crate 同 trait 同
//! 类型只允许一个 impl 块）。私有辅助方法留在各自模块的 `impl Vm` 块。

use crate::vm::{
    canonical_index_of, canonical_index_units, ConstructArgs, FrameArgs, FrameContinuation, Vm, MAX_PROTO_CHAIN_DEPTH,
};
use crate::PropOps;
use crate::SetContract;
use oxide_bytecode::opcode::{Instr, OpCode};
use oxide_kernel::prop_forge::PropTemplate;
use oxide_runtime_api as coercion;
use oxide_runtime_api::{HostCalls, HostKernel, HostProperties};
use oxide_types::arguments_map::ArgumentsMapState;
use oxide_types::error::VmError;
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::private_key::{int_key_value, is_int_key, make_int_key, INT_KEY_COUNT};
use oxide_types::value::JsValue;

impl PropOps for Vm {
    fn arguments_mapping_alive(&self, state: &ArgumentsMapState) -> bool {
        let depth = state.frame_depth as usize;
        self.frames.len() > depth && self.frames[depth].frame_id == state.frame_id
    }
    fn is_top_frame(&self, frame_depth: u32) -> bool {
        self.frames.len() == frame_depth as usize + 1
    }
    fn ordinary_get(&mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue) -> Result<JsValue, VmError> {
        self.ordinary_get_inner(obj, prop_name_si, receiver, None)
    }
    fn ordinary_get_with_target(
        &mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue, target_reg: u8,
    ) -> Result<JsValue, VmError> {
        self.ordinary_get_inner(obj, prop_name_si, receiver, Some(target_reg))
    }
    fn push_bytecode_getter_frame(
        &mut self, getter: JsValue, receiver: JsValue, target_reg: u8,
    ) -> Result<bool, VmError> {
        vm_trace!(
            "push_bytecode_getter_frame: target_reg={} native={}",
            target_reg,
            getter.is_object() && unsafe { &*getter.as_js_object_ptr() }.native_fn().is_some()
        );
        if !getter.is_object() {
            return Err(self.error_message_text("TypeError", "getter is not callable").into());
        }
        let getter_obj = unsafe { &*getter.as_js_object_ptr() };
        if !getter_obj.is_function() {
            return Err(self.error_message_text("TypeError", "getter is not callable").into());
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
    fn sync_global_builtin_mirror(&mut self, obj: &JsObject, key_si: u32, val: JsValue) {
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
    fn sync_global_builtin_mirror_slot(&mut self, obj: &JsObject, shape_id: u32, slot: u32, depth: u8, val: JsValue) {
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
    fn reload_active_module_mirror_slots(&mut self, pack_end: usize) {
        let map = self.active_module().map(|m| m.builtin_reg_map.clone()).unwrap_or_default();
        self.reload_builtin_mirror_slots(&map, pack_end);
    }
    fn reload_builtin_mirror_slots(&mut self, map: &[(String, u32)], pack_end: usize) {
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
    fn ordinary_set(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, strict: bool,
    ) -> Result<(), VmError> {
        self.ordinary_set_inner(obj, prop_name_si, val, receiver, SetContract::bytecode(strict), 0)
    }
    fn ordinary_set_builtin(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, strict: bool,
    ) -> Result<(), VmError> {
        self.ordinary_set_inner(obj, prop_name_si, val, receiver, SetContract::builtin(strict), 0)
    }
    fn ordinary_set_dispatch(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, strict: bool,
    ) -> Result<(), VmError> {
        self.ordinary_set_inner(obj, prop_name_si, val, receiver, SetContract::dispatch(strict), 0)
    }
    fn proxy_trap_call_failure(&mut self, err: VmError) -> Result<(), VmError> {
        if self.native_call_depth == 0 {
            self.raise_call_error(&err).map(|_| ())
        } else {
            Err(err)
        }
    }
    fn proxy_set_via_receiver(
        &mut self, receiver_proxy: &JsObject, prop_name_si: u32, val: JsValue, strict: bool, builtin: bool,
    ) -> Result<bool, VmError> {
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
    fn call_or_push_setter(
        &mut self, setter: JsValue, receiver: JsValue, val: JsValue, use_frame_push: bool,
    ) -> Result<(), VmError> {
        vm_trace!("call_or_push_setter: frame_push={}", use_frame_push);
        // native setter 抛错经 call_function_sync 以 String 返回（未 unwind）——
        // 在此经 raise_call_error 恢复为可捕获的 JS 异常（与 getter 路径对称）。
        let call_native = |vm: &mut Self| -> Result<(), VmError> {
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
    fn read_member_prop(
        &mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue,
    ) -> Result<(JsValue, usize), VmError> {
        vm_trace!("read_member_prop: shape_id={} prop_name_si={}", obj.shape_id(), prop_name_si);
        let (cached_shape_id, cached_slot, cached_depth) =
            crate::ic_helper::read_ic_slot0(&self.bytecode, &mut self.pc);
        let ic_pc = self.pc;
        if obj.has_prop_meta() {
            return PropOps::ordinary_get(self, obj, prop_name_si, receiver).map(|v| (v, ic_pc));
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
    fn proto_chain_ic_get(&mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue) -> Result<JsValue, VmError> {
        let ic_pc = self.pc;
        let resolved = PropOps::ordinary_get(self, obj, prop_name_si, receiver)?;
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
    fn set_member_prop(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, ext_pc: usize,
    ) -> Result<(), VmError> {
        ic_trace!("set_member_prop: shape_id={} prop_name_si={}", obj.shape_id(), prop_name_si);
        // 写方即当前执行函数（赋值语义），strict/sloppy 判定取当前上下文。
        let strict = self.current_strict();
        // 代理对象恒走完整写路径：IC / meta / 快路径直写会绕过 set trap
        // （含 revoked 检查与不变量校验）。
        if obj.is_proxy_obj() {
            PropOps::ordinary_set(self, obj, prop_name_si, val, receiver, strict)?;
            return Ok(());
        }
        if obj.has_prop_meta() {
            PropOps::ordinary_set(self, obj, prop_name_si, val, receiver, strict)?;
            return Ok(());
        }
        if crate::ic_helper::ic_set_hit_own(obj, &self.bytecode, ext_pc, val) {
            self.profiling.record_ic_hit();
            // IC 写命中快路径防御：今日全局对象带 meta 不可达，防不变量被破坏
            // 后静默失步。
            PropOps::sync_global_builtin_mirror(self, obj, prop_name_si, val);
            return Ok(());
        }
        self.profiling.record_ic_miss();
        if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), prop_name_si) {
            obj.set_prop_shape(pos, val);
            PropOps::sync_global_builtin_mirror(self, obj, prop_name_si, val);
            crate::ic_helper::write_ic_back(self.bytecode_mut(), ext_pc, obj.shape_id(), pos, 0);
        } else if self.named_prop_create_needs_ordinary_set(obj, prop_name_si) {
            // 数组 length / 整数索引键写新属性：分流回 ordinary_set（ArraySetLength /
            // 元素区写），与 dispatch_ic_set_prop 对称，防快路径建影子槽破坏数组语义。
            PropOps::ordinary_set(self, obj, prop_name_si, val, receiver, strict)?;
        } else {
            self.create_named_prop_fast(obj, prop_name_si, val, receiver, ext_pc, SetContract::bytecode(strict))?;
        }
        Ok(())
    }
    fn create_named_prop_fast(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, ext_pc: usize,
        contract: SetContract,
    ) -> Result<(), VmError> {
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
        PropOps::sync_global_builtin_mirror(self, obj, prop_name_si, val);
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
    fn named_prop_create_needs_ordinary_set(&self, obj: &JsObject, prop_name_si: u32) -> bool {
        (obj.is_array() && prop_name_si == self.length_si)
            || (obj.is_typed_array_obj() || obj.is_array())
                && self.array_index_from_property_key(prop_name_si).is_some()
            || obj.is_typed_array_obj()
                && matches!(
                    oxide_builtins_typed_arrays::typed_array::ta_index_gate(self, obj, prop_name_si),
                    oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericValid(_)
                        | oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericInvalid,
                )
    }
    fn set_or_create_prop_value(&mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue) {
        vm_trace!("set_or_create_prop_value: shape_id={} prop_name_si={}", obj.shape_id(), prop_name_si);
        // 统一数值键门：界内规范键写 buffer（越界静默），数字无效键强转后
        // 丢弃（detach 同臂），不进入 shape/prop 槽；非规范数值串落形状路径。
        if obj.is_typed_array_obj() {
            match oxide_builtins_typed_arrays::typed_array::ta_index_gate(self, obj, prop_name_si) {
                oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericValid(index) => {
                    let _ = oxide_builtins_typed_arrays::typed_array::typed_array_element_set(self, obj, index, val);
                    return;
                }
                oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericInvalid => {
                    // 与 ordinary_set_inner 同臂：携带索引的键走元素写入口
                    // （强转后 live 复判），非规范数值串纯强转丢弃。
                    if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                        let _ =
                            oxide_builtins_typed_arrays::typed_array::typed_array_element_set(self, obj, index, val);
                    } else {
                        let _ = oxide_builtins_typed_arrays::typed_array::typed_array_numeric_key_convert_only(
                            self, obj, val,
                        );
                    }
                    return;
                }
                oxide_builtins_typed_arrays::typed_array::TaIndexGate::Ordinary => {}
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
            PropOps::sync_global_builtin_mirror(self, obj, prop_name_si, val);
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
            PropOps::sync_global_builtin_mirror(self, obj, prop_name_si, val);
        }
    }
    fn define_data_property(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, attributes: PropAttributes,
    ) -> Result<(), VmError> {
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
                return Err("Proxy defineProperty trap reported false".to_string().into());
            }
            // SAFETY: target 由构造器校验为非空对象指针。
            return PropOps::define_data_property(
                self,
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
            match oxide_builtins_typed_arrays::typed_array::ta_index_gate(self, obj, prop_name_si) {
                oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericValid(index) => {
                    return oxide_builtins_typed_arrays::typed_array::typed_array_element_define(self, obj, index, val)
                        .map_err(|e| e.to_string().into());
                }
                oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericInvalid => {
                    return Err("cannot define property: TypedArray index out of range".to_string().into());
                }
                oxide_builtins_typed_arrays::typed_array::TaIndexGate::Ordinary => {}
            }
        }
        if obj.is_array() {
            if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                if index as usize > oxide_types::object::MAX_DENSE_PROPS {
                    // 大索引越出稠密上限：降级为命名属性定义，逻辑长度按规范
                    // 扩展（2^32-1 不扩展 length）；length 不可写时与元素区
                    // 定义同口径拒绝，落穿下方通用命名属性定义路径。
                    if index >= obj.logical_len() && !obj.is_length_writable() {
                        return Err("cannot define property beyond non-writable length".to_string().into());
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
            return Err("object is not extensible".to_string().into());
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
                    return Err("cannot redefine non-configurable property".to_string().into());
                }
                if current.attributes.enumerable() != attributes.enumerable() {
                    return Err("cannot redefine non-configurable property".to_string().into());
                }
                if !current.attributes.writable()
                    && (attributes.writable() || !coercion::same_value(obj.get_prop_at(pos), val))
                {
                    return Err("cannot redefine non-configurable property".to_string().into());
                }
                if current.attributes.configurable() != attributes.configurable() {
                    return Err("cannot redefine non-configurable property".to_string().into());
                }
            }
        }
        obj.set_prop_storage(pos, val);
        obj.set_data_meta(pos, attributes);
        obj.bump_generation();
        PropOps::sync_global_builtin_mirror(self, obj, prop_name_si, val);
        Ok(())
    }
    fn define_accessor_property(
        &mut self, obj: &mut JsObject, prop_name_si: u32, get: JsValue, set: JsValue, attributes: PropAttributes,
    ) -> Result<(), VmError> {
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
                return Err("Proxy defineProperty trap reported false".to_string().into());
            }
            // SAFETY: target 由构造器校验为非空对象指针。
            return PropOps::define_accessor_property(
                self,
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
            match oxide_builtins_typed_arrays::typed_array::ta_index_gate(self, obj, prop_name_si) {
                oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericValid(_)
                | oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericInvalid => {
                    return Err("cannot define property: TypedArray index only accepts a data descriptor"
                        .to_string()
                        .into());
                }
                oxide_builtins_typed_arrays::typed_array::TaIndexGate::Ordinary => {}
            }
        }
        if obj.is_array() {
            if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                if index as usize > oxide_types::object::MAX_DENSE_PROPS {
                    // 大索引越出稠密上限：降级为命名访问器定义，逻辑长度按规范
                    // 扩展（2^32-1 不扩展 length）；length 不可写时与元素区
                    // 定义同口径拒绝，落穿下方通用命名属性定义路径。
                    if index >= obj.logical_len() && !obj.is_length_writable() {
                        return Err("cannot define property beyond non-writable length".to_string().into());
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
            return Err("cannot redefine non-configurable property".to_string().into());
        }
        // 新命名属性（shape 链 lookup miss）且对象不可扩展 → 拒绝定义。
        if self
            .kernel_core
            .shape_forge()
            .lookup_position(obj.shape_id(), prop_name_si)
            .is_none()
            && !obj.is_extensible()
        {
            return Err("object is not extensible".to_string().into());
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
                return Err("cannot redefine non-configurable property".to_string().into());
            }
        }
        obj.set_prop_storage(pos, JsValue::undefined());
        obj.set_accessor_meta(pos, get, set, attributes);
        obj.bump_generation();
        // accessor 化同步原始存储值（undefined），与入口预载读裸槽同不变式；
        // getter 穿透属镜像模型结构残面，不在本挂点扩面。
        PropOps::sync_global_builtin_mirror(self, obj, prop_name_si, JsValue::undefined());
        Ok(())
    }
    fn property_key_si(&mut self, val: JsValue) -> Result<u32, VmError> {
        if val.is_int() {
            let i = val.as_int();
            if i >= 0 && (i as u32) < INT_KEY_COUNT {
                return Ok(make_int_key(i as u32));
            }
        } else if val.is_double() {
            let d = val.as_double();
            if d >= 0.0 && d.fract() == 0.0 && d < INT_KEY_COUNT as f64 {
                return Ok(make_int_key(d as u32));
            }
        } else if val.is_string() {
            // SAFETY: val 是字符串值，按载荷形态桥接为永久 key id。
            let s = unsafe { &*val.as_string_ptr() };
            if s.is_flat() {
                // Flat：良形 UTF-8 文本，走与单元路径同口径的编码入键空间。
                return Ok(self.string_key_text(s.as_str()));
            }
            // 单元载荷：键推导同规范（见 string_key_units）。
            return Ok(self.string_key_units(&s.units()));
        }
        // Symbol 值直接编码为 Symbol 键（不进字符串 interner，键相互独立）；
        // realm 编号占高位、局部下标占低 20 位，realm 0 与旧编码逐字节一致。
        if val.is_symbol() {
            return Ok(self.symbol_value_key(val.as_symbol_local_index()));
        }
        if val.is_object() {
            // ToPropertyKey：对象经 ToPrimitive(string hint)，结果为 Symbol 时直接作键；
            // 其余字符串按单元序列推导键（避免 lossy 文本桥接破坏孤立 surrogate 键）。
            let prim = coercion::to_primitive(val, coercion::ToPrimitiveHint::String, self)?;
            if prim.is_symbol() {
                return Ok(self.symbol_value_key(prim.as_symbol_local_index()));
            }
            let units = oxide_runtime_api::to_units_full(prim, self)?;
            return Ok(self.string_key_units(&units));
        }
        // 其它原始值（BigInt 等）：ToPropertyKey 一律转字符串并走规范化，避免与
        // 数字键区间分裂（`o[5n]` 与 `o["5"]`/`o[5]` 必须同键）。
        let units = oxide_runtime_api::to_units_full(val, self)?;
        Ok(self.string_key_units(&units))
    }
    fn string_key_text(&self, text: &str) -> u32 {
        if let Some(i) = canonical_index_of(text) {
            return make_int_key(i);
        }
        if text.contains('\u{FFFD}') {
            let units: Vec<u16> = text.encode_utf16().collect();
            let key = oxide_kernel::string_forge::encode_key(&units);
            self.kernel_core.perm_interner().intern(&key).0
        } else {
            self.kernel_core.perm_interner().intern(text).0
        }
    }
    fn string_key_units(&self, units: &[u16]) -> u32 {
        if let Some(i) = canonical_index_units(units) {
            make_int_key(i)
        } else {
            let key = oxide_kernel::string_forge::encode_key(units);
            self.kernel_core.perm_interner().intern(&key).0
        }
    }
    fn array_index_from_property_key(&self, prop_name_si: u32) -> Option<u32> {
        if is_int_key(prop_name_si) {
            return Some(int_key_value(prop_name_si));
        }
        let key = self.kernel_core.perm_interner().lookup(prop_name_si)?;
        if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
            return None;
        }
        key.parse::<u32>().ok()
    }
    fn delete_prop_non_object_base(&mut self, base: JsValue, rd: usize, key_si: u32) -> Result<bool, VmError> {
        if base.is_null() || base.is_undefined() {
            self.raise_type_error("delete on non-object")?;
            return Ok(true);
        }
        let deleted = if base.is_string() {
            let len = unsafe { (*base.as_string_ptr()).units().len() };
            match self.array_index_from_property_key(key_si) {
                Some(i) if (i as usize) < len => false,
                Some(_) => true,
                None => key_si != self.length_si,
            }
        } else {
            true
        };
        // 删除失败即命中不可配置自身属性，严格模式下 delete 运算符须抛 TypeError。
        if !deleted && self.current_strict() {
            self.raise_type_error("Cannot delete property")?;
            return Ok(true);
        }
        self.regs[rd] = JsValue::bool(deleted);
        Ok(false)
    }
    fn resolve_property_getter(&self, obj: &JsObject, prop_name_si: u32) -> Option<JsValue> {
        if obj.is_proxy_obj() {
            return None;
        }
        if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), prop_name_si) {
            let val = obj.get_prop_at(pos);
            if !val.is_undefined() || obj.prop_vec_len() > pos as usize {
                return obj
                    .prop_meta_at(pos)
                    .filter(|m| m.is_accessor && !m.get.is_undefined())
                    .map(|m| m.get);
            }
        }
        let mut proto = obj.proto();
        let mut depth = 0usize;
        while proto.is_object() && depth < MAX_PROTO_CHAIN_DEPTH {
            depth += 1;
            let proto_obj = unsafe { &*proto.as_js_object_ptr() };
            if proto_obj.is_proxy_obj() {
                return None;
            }
            if let Some(pos) = self
                .kernel_core
                .shape_forge()
                .lookup_position(proto_obj.shape_id(), prop_name_si)
            {
                let val = proto_obj.get_prop_at(pos);
                if !val.is_undefined() || proto_obj.prop_vec_len() > pos as usize {
                    return proto_obj
                        .prop_meta_at(pos)
                        .filter(|m| m.is_accessor && !m.get.is_undefined())
                        .map(|m| m.get);
                }
            }
            proto = proto_obj.proto();
        }
        None
    }
    fn resolve_property(&self, obj: &JsObject, prop_name_si: u32) -> Option<JsValue> {
        vm_trace!("resolve_property: shape_id={} prop_name_si={}", obj.shape_id(), prop_name_si);
        // Proxy：本方法是不可变签名，无法同步调 get trap；代理无自身属性，
        // 保守返 None（get trap 是权威，须由可变签名入口承载）。
        if obj.is_proxy_obj() {
            return None;
        }
        let length_si = self.length_si;
        if obj.is_array() && prop_name_si == length_si {
            return Some(obj.logical_len_value());
        }
        if obj.is_array() {
            if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                // 数组元素区：hole（删除标记）视为不存在。
                if index < obj.array_prop_count && !obj.prop_meta_at(index).is_some_and(|m| m.is_hole()) {
                    return Some(obj.get_prop_at(index));
                }
            }
        }
        if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), prop_name_si) {
            let val = obj.get_prop_at(pos);
            if !val.is_undefined() || obj.prop_vec_len() > pos as usize {
                return Some(val);
            }
        }
        let mut proto = obj.proto();
        let mut depth = 0usize;
        while proto.is_object() && depth < MAX_PROTO_CHAIN_DEPTH {
            depth += 1;
            let proto_obj = unsafe { &*proto.as_js_object_ptr() };
            // 链上代理层：不可变签名无法同步调 get trap，保守返 None，
            // 与顶层代理口径一致（权威路径由可变签名入口承载）。
            if proto_obj.is_proxy_obj() {
                return None;
            }
            if let Some(pos) = self
                .kernel_core
                .shape_forge()
                .lookup_position(proto_obj.shape_id(), prop_name_si)
            {
                let val = proto_obj.get_prop_at(pos);
                if !val.is_undefined() || proto_obj.prop_vec_len() > pos as usize {
                    return Some(val);
                }
            }
            proto = proto_obj.proto();
        }
        None
    }
    fn resolve_own_property(&self, obj: &JsObject, prop_name_si: u32) -> Option<JsValue> {
        // Proxy：不可变签名无法同步调 get trap，代理无自身属性返 None（与 resolve_property 同口径）。
        if obj.is_proxy_obj() {
            return None;
        }
        if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), prop_name_si) {
            let val = obj.get_prop_at(pos);
            // 槽显式 undefined 且超出属性区长度视为缺失（与 resolve_property 同守卫）。
            if !val.is_undefined() || obj.prop_vec_len() > pos as usize {
                return Some(val);
            }
        }
        None
    }
    fn has_property(&mut self, obj: &JsObject, prop_name_si: u32) -> Result<bool, VmError> {
        // Proxy [[HasProperty]]：has trap 以（target、P）调用；trap 缺失落穿
        // target 的普通存在性判定（target 自身为代理时经递归再路由）；trap
        // 报 true 即存在；报 false 时 target 自身属性不可配置或 target 不可
        // 扩展抛 TypeError。
        if obj.is_proxy_obj() {
            let target = oxide_builtins_core::proxy::proxy_state_ref(obj).expect("状态盒").target;
            let key = oxide_builtins_core::object::key_si_to_js_key(self, prop_name_si);
            let trap_result = match crate::proxy::call_trap(self, obj, self.perm_intern("has"), &[target, key]) {
                Ok(r) => r,
                Err(e) => return self.proxy_trap_call_failure(e).map(|_| false),
            };
            if let Some(r) = trap_result {
                if crate::proxy::trap_bool_result(r, "has")? {
                    return Ok(true);
                }
                // SAFETY: target 由构造器校验为非空对象指针。
                let target_obj = unsafe { &*target.as_js_object_ptr() };
                if let Some(pos) = PropOps::get_own_property_slot(self, target_obj, prop_name_si) {
                    let meta = target_obj.prop_meta_at(pos);
                    if meta.is_some_and(|m| !m.attributes.configurable()) {
                        self.raise_call_error(
                            &self
                                .error_message_text(
                                    "TypeError",
                                    "Proxy has trap reported false for a non-configurable target property",
                                )
                                .into(),
                        )?;
                        return Ok(false);
                    }
                }
                // target 不可扩展：不变量检查在 targetDesc 判定之外恒执行
                // （规范步 11，targetDesc 缺失同样抛错）。
                if !target_obj.is_extensible() {
                    self.raise_call_error(
                        &self
                            .error_message_text(
                                "TypeError",
                                "Proxy has trap reported false for a non-extensible target",
                            )
                            .into(),
                    )?;
                    return Ok(false);
                }
                return Ok(false);
            }
            // SAFETY: target 由构造器校验为非空对象指针。
            return PropOps::has_property(self, unsafe { &*target.as_js_object_ptr() }, prop_name_si);
        }
        let length_si = self.length_si;
        let mut current = Some(obj);
        let mut depth = 0usize;
        while let Some(obj) = current {
            // 原型链上的代理层：HasProperty 逐层判定，代理层调自身
            // [[HasProperty]]（经入口守卫路由 trap）。
            if obj.is_proxy_obj() {
                return PropOps::has_property(self, obj, prop_name_si);
            }
            // deferred namespace 求值触发（symbol-like 键内部 no-op）：链上每层
            // 独立判定，`key in obj`（obj 原型为 deferred ns）在 ns 层触发。
            if let Err(msg) = self.ensure_deferred_ns_evaluation(obj, Some(prop_name_si)) {
                self.raise_call_error(&msg)?;
                return Ok(false);
            }
            if obj.is_array() && prop_name_si == length_si {
                return Ok(true);
            }
            // 统一数值键门（exotic [[HasProperty]]）：同 `ordinary_get_inner`
            // 的口径，链上每层同口径判定。
            if obj.is_typed_array_obj() {
                match oxide_builtins_typed_arrays::typed_array::ta_index_gate(self, obj, prop_name_si) {
                    oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericValid(_) => return Ok(true),
                    oxide_builtins_typed_arrays::typed_array::TaIndexGate::NumericInvalid => return Ok(false),
                    oxide_builtins_typed_arrays::typed_array::TaIndexGate::Ordinary => {}
                }
            }
            if PropOps::get_own_property_slot(self, obj, prop_name_si).is_some() {
                return Ok(true);
            }
            if depth >= MAX_PROTO_CHAIN_DEPTH {
                break;
            }
            depth += 1;
            // 链上续层经 [[GetPrototypeOf]] 路由：代理层经 trap 取原型，
            // 取到的代理层在下一轮循环经入口守卫路由 has trap。
            let proto = self.get_prototype_of(obj)?;
            current = proto.is_object().then(|| unsafe { &*proto.as_js_object_ptr() });
        }
        Ok(false)
    }
    fn get_own_property_slot(&self, obj: &JsObject, prop_name_si: u32) -> Option<u32> {
        let length_si = self.length_si;
        if obj.is_array() && prop_name_si == length_si {
            return None;
        }
        if obj.is_array() {
            if let Some(index) = self.array_index_from_property_key(prop_name_si) {
                // 数组元素区：hole（删除标记）视为不存在。
                if index < obj.array_prop_count && !obj.prop_meta_at(index).is_some_and(|m| m.is_hole()) {
                    return Some(index);
                }
            }
        }
        self.kernel_core
            .shape_forge()
            .lookup_position(obj.shape_id(), prop_name_si)
            .and_then(|pos| {
                if obj.is_array() {
                    // 数组属性存储索引 = array_prop_count + shape 槽位（与元素区分）。
                    // shape 槽命中即属性在场：删除重建保证槽随属性移除，
                    // 显式 undefined 值同样在场（规范存在性只看自身槽）。
                    Some(obj.array_prop_count + pos)
                } else {
                    let val = obj.get_prop_at(pos);
                    if !val.is_undefined() || obj.prop_vec_len() > pos as usize {
                        Some(pos)
                    } else {
                        None
                    }
                }
            })
    }
    fn dispatch_property_op(&mut self, op: OpCode, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("PROPERTY_OP {:?} rd={} a={} b={}", op, rd, a, b);
        match op {
            OpCode::IC_GET_PROP => self.dispatch_ic_get_prop(a, b),
            OpCode::IC_SET_PROP => self.dispatch_ic_set_prop(rd, a, b),
            OpCode::GET_PROP => self.dispatch_get_prop(rd, a, b),
            OpCode::SET_PROP => self.dispatch_set_prop(rd, a, b),
            OpCode::SET_PROP_BATCH => self.dispatch_set_prop_batch(rd, a, b),
            OpCode::GET_PROP_DYNAMIC => self.dispatch_get_prop_dynamic(rd, a, b),
            OpCode::SET_PROP_DYNAMIC => self.dispatch_set_prop_dynamic(rd, a, b),
            OpCode::SET_PROP_DYNAMIC_STRICT => self.dispatch_set_prop_dynamic_strict(rd, a, b),
            OpCode::TO_PROP_KEY => self.dispatch_to_prop_key(rd, a),
            OpCode::SET_ELEM => self.dispatch_set_elem(rd, a, b),
            OpCode::GET_PRIVATE => self.dispatch_get_private(rd, a, b),
            OpCode::SET_PRIVATE => self.dispatch_set_private(rd, a, b),
            OpCode::INIT_PRIVATE => self.dispatch_init_private(rd, a, b),
            OpCode::PRIVATE_BRAND_IN => self.dispatch_private_brand_in(rd, a, b),
            _ => unreachable!("non-property opcode passed to dispatch_property_op"),
        }
    }
    fn dispatch_delete_prop_static(&mut self, rd: usize) -> Result<bool, VmError> {
        vm_trace!("DELETE_PROP_STATIC rd={}", rd);
        let prop_idx = self.bytecode[self.pc] as usize;
        self.pc += 1;
        let key_val = self.immutables().get(prop_idx).copied().unwrap_or_else(JsValue::undefined);
        let prop_name_si = PropOps::property_key_si(self, key_val)?;
        if !self.regs[rd].is_object() {
            // 非对象基：ToObject 基求值——null/undefined 抛 TypeError，其余原始
            // 基装箱后按自身属性面判删除成败。
            return self.delete_prop_non_object_base(self.regs[rd], rd, prop_name_si);
        }
        let Some(obj_ptr) = self.checked_object_ptr(self.regs[rd], "delete on non-object")? else {
            return Ok(false);
        };
        let obj = unsafe { &mut *obj_ptr };
        // 统一走共享删除逻辑（与 Reflect.deleteProperty 同源）；严格模式分派见
        // finish_member_delete。
        let outcome = oxide_builtins_core::object::delete_own_property_outcome(self, obj, prop_name_si);
        match outcome {
            // deferred namespace 求值触发失败（cyclic / 失败缓存重抛）原值重抛。
            Err(exc) => self.raise_captured(exc).map(|_| true),
            Ok(outcome) => self.finish_member_delete(rd, outcome),
        }
    }
    fn dispatch_delete_prop_dynamic(&mut self, rd: usize, b: usize) -> Result<bool, VmError> {
        vm_trace!("DELETE_PROP_DYNAMIC rd={}", rd);
        let prop_name_si = PropOps::property_key_si(self, self.regs[b])?;
        if !self.regs[rd].is_object() {
            // 非对象基：ToObject 基求值——null/undefined 抛 TypeError，其余原始
            // 基装箱后按自身属性面判删除成败。
            return self.delete_prop_non_object_base(self.regs[rd], rd, prop_name_si);
        }
        let Some(obj_ptr) = self.checked_object_ptr(self.regs[rd], "delete on non-object")? else {
            return Ok(false);
        };
        let obj = unsafe { &mut *obj_ptr };
        // 统一走共享删除逻辑（与 Reflect.deleteProperty 同源）；严格模式分派见
        // finish_member_delete。
        let outcome = oxide_builtins_core::object::delete_own_property_outcome(self, obj, prop_name_si);
        match outcome {
            // deferred namespace 求值触发失败（cyclic / 失败缓存重抛）原值重抛。
            Err(exc) => self.raise_captured(exc).map(|_| true),
            Ok(outcome) => self.finish_member_delete(rd, outcome),
        }
    }
    fn dispatch_delete_global_prop_c(&mut self, rd: usize, slot: usize, key_idx: u16) -> Result<(), VmError> {
        vm_trace!("DELETE_GLOBAL_PROP_C slot={} idx={}", slot, key_idx);
        let idx = key_idx as usize;
        let key_val = self.immutables().get(idx).copied().unwrap_or(JsValue::undefined());
        if !key_val.is_string() {
            return Err(VmError::Internal(format!(
                "DELETE_GLOBAL_PROP_C constant index {idx} is not a string key"
            )));
        }
        let si = PropOps::property_key_si(self, key_val)?;
        // 全局词法环境绑定（顶层 let/const）不可删除：镜像命中恒 false 且属性保留。
        // 只查镜像自身属性——走原型链会让 Object.prototype 方法名假命中，误判为词法绑定。
        {
            let session = self.realm.session.borrow();
            if self.resolve_own_property(session.global_lexical(), si).is_some() {
                self.regs[rd] = JsValue::bool(false);
                return Ok(());
            }
        }
        let global_ptr = self.realm.session.borrow().global_object().as_ptr() as *mut JsObject;
        // SAFETY: 全局对象钉在 session 永久区，指针在 VM 生命周期内有效。
        let obj = unsafe { &mut *global_ptr };
        // 统一走共享删除逻辑（与 Reflect.deleteProperty 同源）；不可配置返回
        // false 且属性保留。全局对象非 deferred namespace，触发恒 no-op。
        let deleted = match oxide_builtins_core::object::delete_own_property(self, obj, si) {
            Ok(d) => d,
            Err(exc) => return self.raise_captured(exc),
        };
        // 仅删除成功才清镜像槽（无槽 0 不写，reg 0 是返回槽不可误写）。
        if deleted && slot > 0 {
            self.regs[slot] = JsValue::undefined();
        }
        self.regs[rd] = JsValue::bool(deleted);
        Ok(())
    }
    fn proxy_native_edges(obj: &JsObject) -> Vec<JsValue> {
        crate::proxy::proxy_native_edges(obj)
    }
    fn proxy_native_size(obj: &JsObject) -> u64 {
        crate::proxy::proxy_native_size(obj)
    }
    fn drop_proxy_native(obj: &JsObject) -> u64 {
        crate::proxy::drop_proxy_native(obj)
    }
    fn call_trap(
        vm: &mut Vm, proxy: &JsObject, trap_name_si: u32, args: &[JsValue],
    ) -> Result<Option<JsValue>, VmError> {
        crate::proxy::call_trap(vm, proxy, trap_name_si, args)
    }
    fn trap_bool_result(result: JsValue, trap_name: &str) -> Result<bool, VmError> {
        crate::proxy::trap_bool_result(result, trap_name)
    }
    fn proxy_apply_call(
        vm: &mut Vm, proxy: &JsObject, this_value: JsValue, args: &[JsValue],
    ) -> Result<JsValue, VmError> {
        crate::proxy::proxy_apply_call(vm, proxy, this_value, args)
    }
    fn proxy_construct_trap(
        vm: &mut Vm, proxy: &JsObject, args: &[JsValue], new_target: JsValue,
    ) -> Result<Option<JsValue>, VmError> {
        crate::proxy::proxy_construct_trap(vm, proxy, args, new_target)
    }
    fn clear_ic_caches(bytecode: &mut [Instr]) {
        crate::ic_helper::clear_ic_caches(bytecode)
    }
    fn read_ic_slot0(bytecode: &[Instr], pc: &mut usize) -> (u32, u32, u8) {
        crate::ic_helper::read_ic_slot0(bytecode, pc)
    }
}
