use crate::vm::{Completion, ConstructArgs, FrameArgs, FrameContinuation, PendingAsyncEscape, TryHandler, Vm};
use crate::vm_dispatch_misc::DisposePhase;
use crate::PropOps;
use oxide_bytecode::opcode;
use oxide_runtime_api::HostCalls;
use oxide_types::error::VmError;
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::private_key::make_private_name_id;
use oxide_types::value::JsValue;

/// 逃出关闭结果：`Done` = 全部关闭完成，调用方继续跳转/返回动作；
/// `Handled` = return() 抛错且异常已被外围 catch/finally 接管（unwind 已改写
/// pc），调用方须丢弃原完成动作；`Suspended` = 异步关闭已登记挂起，调用方
/// 须早退（由结算闭包续）。
pub enum CloseEscapeOutcome {
    Done,
    Handled,
    Suspended,
}

impl Vm {
    pub fn dispatch_call(&mut self, rd: usize, a: usize, b: usize) -> Result<bool, VmError> {
        let callee_reg = rd;
        let this_reg = a as u8;
        let first_arg_reg = b as u8;
        let callee = self.regs[callee_reg];

        if callee.is_object() {
            let obj_ptr = callee.as_js_object_ptr();
            if !obj_ptr.is_null() {
                let obj = unsafe { &*obj_ptr };
                if obj.is_function() {
                    if obj.is_class_constructor() {
                        return self
                            .raise_type_error("class constructor cannot be invoked without 'new'")
                            .map(|_| true);
                    }
                    let ext = self.bytecode[self.pc];
                    self.pc += 1;
                    let arg_count = (ext & 0xFF) as usize;
                    // ext 高 8 位 = 调用点存活上界（0 = 未编码/全量），压帧窗口按此截断。
                    let call_window = (ext >> 8) as u8;
                    vm_debug!("CALL rd={} this={} args={} depth={}", rd, this_reg, arg_count, self.frames.len());

                    // Proxy [[Call]]：apply trap 权威（target, thisArgument,
                    // argumentsList）；trap 缺失落穿 target 的普通调用路径。
                    if obj.is_proxy_obj() {
                        let this_value = self.regs[this_reg as usize];
                        let mut args = Vec::with_capacity(arg_count);
                        for i in 0..arg_count.min(256) {
                            args.push(self.regs[first_arg_reg.wrapping_add(i as u8) as usize]);
                        }
                        match <Vm as PropOps>::proxy_apply_call(self, obj, this_value, &args) {
                            Ok(v) => {
                                self.regs[0] = v;
                                return Ok(false);
                            }
                            Err(msg) => {
                                self.raise_call_error(&msg)?;
                                return Ok(true);
                            }
                        }
                    }

                    // 无本体函数对象（Function.prototype）：[[Call]] 接受任意实参
                    // 返回 undefined，不执行函数体。
                    if obj.native_fn().is_none() && obj.sub_module_index() == 0 {
                        self.regs[0] = JsValue::undefined();
                        return Ok(false);
                    }

                    if obj.native_fn().is_some() {
                        self.dispatch_native_call(obj, callee, this_reg, first_arg_reg, arg_count)?;
                        return Ok(true);
                    } else if obj.sub_module_index() > 0 {
                        let this_value = self.regs[this_reg as usize];
                        // 按函数对象自身记录的表代际解析（跨 run 调用旧代模块时
                        // 当前 run 平表不指其下标）。
                        let sub = self.callee_module(obj);
                        let is_generator = sub.map(|m| m.is_generator).unwrap_or(false);
                        let is_async = sub.map(|m| m.is_async).unwrap_or(false);
                        // 生成器/异步路径需把实参物化存进状态盒；普通字节码调用直接
                        // 引用寄存器连续区间，免临时堆 Vec（每次调用省 1 次分配）。
                        if is_generator || is_async {
                            let args: Vec<JsValue> = (0..arg_count)
                                .map(|i| self.regs[first_arg_reg.wrapping_add(i as u8) as usize])
                                .collect();
                            // 异步生成器函数调用返回异步生成器迭代器对象。
                            if is_generator && is_async {
                                let gen_pc = self.pc;
                                let gen = self.create_async_generator_object(callee, this_value, &args)?;
                                // 参数初始化抛错已就地展开（unwind 改写 pc 至 catch）：异常值已
                                // 写入 catch 参数，再写结果寄存器会覆盖之——仅在初始化成功（pc 未动）
                                // 时交付生成器对象。
                                if self.pc == gen_pc {
                                    self.regs[0] = gen;
                                }
                                return Ok(false);
                            }
                            // 生成器函数调用返回迭代器对象，不执行函数体。
                            if is_generator {
                                let gen_pc = self.pc;
                                let gen = self.create_generator_object(callee, this_value, &args)?;
                                // 参数初始化抛错已就地展开时不得覆盖 catch 参数（同上）。
                                if self.pc == gen_pc {
                                    self.regs[0] = gen;
                                }
                                return Ok(false);
                            }
                            // 异步函数调用返回 capability promise，立即同步执行 body 到首个 await。
                            let promise = self.create_async_object(callee, this_value, &args)?;
                            self.regs[0] = promise;
                            return Ok(false);
                        }
                        self.push_bytecode_frame(
                            callee,
                            this_value,
                            FrameArgs::RegRange {
                                first: first_arg_reg,
                                count: arg_count,
                            },
                            ConstructArgs::none(),
                            FrameContinuation::None,
                            call_window,
                        )?;
                        return Ok(true);
                    }
                }
            }
        }

        let fn_flag: u8 = if callee.is_object() {
            unsafe { (*callee.as_js_object_ptr()).is_function() as u8 }
        } else {
            2
        };
        vm_debug!(
            "CALL target not callable: rd={} a={} b={} callee={:?} fn_flag={}",
            rd,
            a,
            b,
            callee,
            fn_flag
        );
        self.raise_type_error("CALL target is not callable").map(|_| true)
    }

    pub fn dispatch_call_native(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        let callee_reg = rd;
        let this_reg = a as u8;
        let first_arg_reg = b as u8;
        let callee = self.regs[callee_reg];

        if !callee.is_object() {
            return self.raise_type_error("CALL_NATIVE target is not an object");
        }
        let obj_ptr = callee.as_js_object_ptr();
        if obj_ptr.is_null() {
            return self.raise_type_error("CALL_NATIVE target is null");
        }
        let obj = unsafe { &*obj_ptr };
        // 目标为普通 JS 函数（如用户覆盖了 builtin 名）：回退到通用调用路径，
        // 复用 dispatch_call 的 JS 函数调用逻辑而非强制走 native。
        // pc 此刻指向指令的扩展操作数字（ext 字，与 CALL 指令一致），dispatch_call 直接读取。
        if obj.is_function() && obj.native_fn().is_none() {
            return self.dispatch_call(rd, a, b).map(|_| ());
        }
        if !obj.is_function() || obj.native_fn().is_none() {
            return self.raise_type_error("CALL_NATIVE target is not a native function");
        }

        let ext = self.bytecode[self.pc];
        self.pc += 1;
        let arg_count = (ext & 0xFF) as usize;
        vm_debug!("CALL_NATIVE rd={} args={}", rd, arg_count);
        self.dispatch_native_call(obj, callee, this_reg, first_arg_reg, arg_count)
    }

    pub fn dispatch_define_accessor(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("DEFINE_ACCESSOR rd={} getter={} setter={}", rd, a, b);
        let prop_idx = self.bytecode[self.pc] as usize;
        self.pc += 1;
        if prop_idx >= self.immutables().len() {
            return self.raise_type_error("DEFINE_ACCESSOR constant index out of bounds");
        }
        let key_val = self.immutables()[prop_idx];
        // 私有访问器：key 常量编码为 Int（私有名局部 id），映射到私有键高半区；
        // 普通访问器 key 是字符串常量，走 interner 键。
        let prop_name_si = if key_val.is_int() {
            make_private_name_id(key_val.as_int().max(0) as u32)
        } else {
            self.property_key_si(key_val)?
        };
        // 对象字面量访问器：可枚举数据语义（DEFAULT_DATA）。
        self.dispatch_define_accessor_common(rd, a, b, prop_name_si, PropAttributes::DEFAULT_DATA)
    }

    /// 计算键访问器：ext[0] 高位标记 `0x8000_0000 | key_reg`，键值运行时从寄存器读取。
    pub fn dispatch_define_accessor_dynamic(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("DEFINE_ACCESSOR_DYNAMIC rd={} getter={} setter={}", rd, a, b);
        let key_word = self.bytecode[self.pc];
        self.pc += 1;
        let key_reg = (key_word & 0x7FFF_FFFF) as usize;
        let prop_name_si = self.property_key_si(self.regs[key_reg])?;
        // 对象字面量访问器：可枚举数据语义（DEFAULT_DATA）。
        self.dispatch_define_accessor_common(rd, a, b, prop_name_si, PropAttributes::DEFAULT_DATA)
    }

    /// 计算键访问器并指定描述符：ext = [key 寄存器（高位标记 `0x8000_0000 | key_reg`）,
    /// attrs]，attrs 位同 DEFINE_PROP_ATTRS（bit0=writable, bit1=enumerable,
    /// bit2=configurable）。发射方仅 class 体计算 get/set（规范 DefineMethod，
    /// enumerable=false）。
    pub fn dispatch_define_accessor_attrs_dynamic(
        &mut self, rd: usize, a: usize, b: usize, key_word: u32, attrs: u8,
    ) -> Result<(), VmError> {
        vm_trace!("DEFINE_ACCESSOR_ATTRS_DYNAMIC rd={} getter={} setter={} attrs={:#04b}", rd, a, b, attrs);
        let key_reg = (key_word & 0x7FFF_FFFF) as usize;
        let prop_name_si = self.property_key_si(self.regs[key_reg])?;
        self.dispatch_define_accessor_common(rd, a, b, prop_name_si, PropAttributes(attrs))
    }

    /// 访问器定义公共路径：读 get/set 槽、合并已有访问器、按 `attrs` 写属性。
    fn dispatch_define_accessor_common(
        &mut self, rd: usize, a: usize, b: usize, prop_name_si: u32, attrs: PropAttributes,
    ) -> Result<(), VmError> {
        let obj_val = self.regs[rd];
        if !obj_val.is_object() {
            return self.raise_type_error("DEFINE_ACCESSOR target is not object");
        }
        let getter = self.regs[a];
        let setter = self.regs[b];
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        let existing = self
            .get_own_property_slot(obj, prop_name_si)
            .and_then(|pos| obj.prop_meta_at(pos))
            .filter(|meta| meta.is_accessor);
        let get = if getter.is_undefined() {
            existing.map(|meta| meta.get).unwrap_or(JsValue::undefined())
        } else {
            getter
        };
        let set = if setter.is_undefined() {
            existing.map(|meta| meta.set).unwrap_or(JsValue::undefined())
        } else {
            setter
        };
        match self.define_accessor_property(obj, prop_name_si, get, set, attrs) {
            Ok(()) => Ok(()),
            Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
        }
    }

    /// define 数据属性：rd=目标对象，a=值，b=键。与 SET_PROP 不同，不触发原型链
    /// setter，走 `define_data_property`（默认属性 writable/enumerable/configurable）。
    pub fn dispatch_define_prop(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("DEFINE_PROP rd={} value={} key={}", rd, a, b);
        let obj_val = self.regs[rd];
        if !obj_val.is_object() {
            return self.raise_type_error("DEFINE_PROP target is not object");
        }
        let prop_name_si = self.property_key_si(self.regs[b])?;
        let value = self.regs[a];
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        // [[DefineOwnProperty]] 触发（类字段初始化 CreateDataPropertyOrThrow 路径）：
        // deferred namespace 先求值，触发失败走可捕获异常展开。
        if let Err(msg) = self.ensure_deferred_ns_evaluation(obj, Some(prop_name_si)) {
            self.raise_call_error(&msg)?;
            return Ok(());
        }
        match self.define_data_property(obj, prop_name_si, value, PropAttributes::DEFAULT_DATA) {
            Ok(()) => Ok(()),
            Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
        }
    }

    /// define 数据属性并指定描述符：ext 字为 attrs（bit0=writable, bit1=enumerable, bit2=configurable，与 PropAttributes 位一致）。
    pub fn dispatch_define_prop_attrs(&mut self, rd: usize, a: usize, b: usize, attrs: u8) -> Result<(), VmError> {
        vm_trace!("DEFINE_PROP_ATTRS rd={} value={} key={} attrs={:#04b}", rd, a, b, attrs);
        let obj_val = self.regs[rd];
        if !obj_val.is_object() {
            return self.raise_type_error("DEFINE_PROP_ATTRS target is not object");
        }
        let prop_name_si = self.property_key_si(self.regs[b])?;
        let value = self.regs[a];
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        // [[DefineOwnProperty]] 触发（同 `dispatch_define_prop`，带描述符形态）。
        if let Err(msg) = self.ensure_deferred_ns_evaluation(obj, Some(prop_name_si)) {
            self.raise_call_error(&msg)?;
            return Ok(());
        }
        match self.define_data_property(obj, prop_name_si, value, PropAttributes(attrs)) {
            Ok(()) => Ok(()),
            Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
        }
    }

    /// 定义访问器属性并指定描述符：ext = [key 常量下标, attrs]，key 编码同 DEFINE_ACCESSOR。
    pub fn dispatch_define_accessor_attrs(
        &mut self, rd: usize, a: usize, b: usize, key_word: u32, attrs: u8,
    ) -> Result<(), VmError> {
        vm_trace!("DEFINE_ACCESSOR_ATTRS rd={} getter={} setter={} attrs={:#04b}", rd, a, b, attrs);
        let prop_idx = key_word as usize;
        if prop_idx >= self.immutables().len() {
            return self.raise_type_error("DEFINE_ACCESSOR_ATTRS constant index out of bounds");
        }
        let key_val = self.immutables()[prop_idx];
        let prop_name_si = if key_val.is_int() {
            make_private_name_id(key_val.as_int().max(0) as u32)
        } else {
            self.property_key_si(key_val)?
        };
        let obj_val = self.regs[rd];
        if !obj_val.is_object() {
            return self.raise_type_error("DEFINE_ACCESSOR_ATTRS target is not object");
        }
        let getter = self.regs[a];
        let setter = self.regs[b];
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        // 类内 get x 与 set x 分两条指令定义同一属性：第二次到达时已存在访问器，
        // 未提供的半边（undefined）须继承既有值，否则后定义覆盖前定义的 get/set。
        let existing = self
            .get_own_property_slot(obj, prop_name_si)
            .and_then(|pos| obj.prop_meta_at(pos))
            .filter(|meta| meta.is_accessor);
        let get = if getter.is_undefined() {
            existing.map(|meta| meta.get).unwrap_or(JsValue::undefined())
        } else {
            getter
        };
        let set = if setter.is_undefined() {
            existing.map(|meta| meta.set).unwrap_or(JsValue::undefined())
        } else {
            setter
        };
        match self.define_accessor_property(obj, prop_name_si, get, set, PropAttributes(attrs)) {
            Ok(()) => Ok(()),
            Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
        }
    }

    /// 定义全局 var 绑定数据属性：rd=全局对象，a=值，b=键。
    ///
    /// 描述符语义（CreateGlobalVarBinding 写点，对照 node 锚定）：
    /// - 已有 accessor 属性（可配置或不可配置）：走 Set 语义——有 setter 以
    ///   全局对象为 receiver 调用之；无 setter strict 抛 TypeError、sloppy 静默
    ///   no-op（值与描述符均保持原样）。
    /// - 已有数据属性且不可写（可配置或不可配置）：strict 抛 TypeError、
    ///   sloppy 静默 no-op（规范不更新既有数据描述符，writable/enumerable/
    ///   configurable 与值均保持原样）。
    /// - 已有数据属性且可写（可配置或不可配置）：保 enumerable/configurable、
    ///   仅更新值。
    /// - 属性缺失：新建可写/可枚举/不可配置数据属性。
    ///
    /// # 边界与前提
    /// - rd 非对象（非对象 this）时按 no-op 处理，不抛错。
    pub fn dispatch_define_global_prop(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("DEFINE_GLOBAL_PROP rd={} value={} key={}", rd, a, b);
        let obj_val = self.regs[rd];
        if !obj_val.is_object() {
            return Ok(());
        }
        let prop_name_si = self.property_key_si(self.regs[b])?;
        let value = self.regs[a];
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        // 已有属性：accessor 形走 Set 语义（有 setter 调用之、无 setter strict
        // 抛、sloppy 静默 no-op）；数据属性不可写时 strict 抛 TypeError、sloppy
        // 静默 no-op；可写数据属性保 enumerable/configurable 仅更新值。
        if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), prop_name_si) {
            if let Some(current) = obj.prop_meta_at(pos) {
                // accessor 形：有 setter 以全局对象为 receiver 调用之；无 setter
                // strict 抛 TypeError、sloppy 静默 no-op（值与描述符均保持原样）。
                if current.is_accessor {
                    if current.set.is_undefined() {
                        return if self.current_strict() {
                            self.raise_error_kind("TypeError", "property has no setter")
                        } else {
                            Ok(())
                        };
                    }
                    return self.call_or_push_setter(current.set, obj_val, value, false);
                }
                // 既有数据属性不可写（可配置与不可配置同口径）：strict 抛
                // TypeError、sloppy 静默 no-op。
                if !current.attributes.writable() {
                    return if self.current_strict() {
                        self.raise_error_kind("TypeError", "cannot assign to read-only property")
                    } else {
                        Ok(())
                    };
                }
                // 可写数据属性：保 enumerable/configurable、仅更新值。
                let attrs =
                    PropAttributes::new(true, current.attributes.enumerable(), current.attributes.configurable());
                let _ = self.define_data_property(obj, prop_name_si, value, attrs);
                return Ok(());
            }
        }
        // 属性缺失：新建可写/可枚举/不可配置数据属性。
        let _ = self.define_data_property(obj, prop_name_si, value, PropAttributes::new(true, true, false));
        Ok(())
    }

    /// 定义隐式全局数据属性：ext 字 = 键常量池下标（u16），a 槽 = 值寄存器。
    /// 全局对象由 session 直接解析——函数体内隐式全局写不依赖 this（regs[254]
    /// 不一定是全局对象）。属性可写/可枚举/可配置（未声明标识符 PutValue 与
    /// eval 脚本 var/函数声明的属性描述符）。
    ///
    /// # 步骤
    /// 1. 全局词法镜像自有属性命中（顶层词法绑定在场）：写镜像槽位并返回，
    ///    不落全局对象（词法绑定遮蔽同名全局对象属性）。
    /// 2. 全局对象属性已存在：accessor 形走 Set 语义（有 setter 以全局对象为
    ///    receiver 调用之；无 setter strict 抛 TypeError、sloppy 静默 no-op）；
    ///    数据属性不可写时 strict 抛 TypeError、sloppy 静默 no-op；可写数据属性
    ///    保原描述符仅更新值。
    /// 3. 属性缺失：新建可写/可枚举/可配置属性；全局对象不可扩展 → TypeError
    ///    （两模式均抛，CreateGlobalVarBinding 语义）。
    ///
    /// # 边界与前提
    /// - 键常量必须是字符串（emit 侧保证）；非字符串按错误返回。
    pub fn dispatch_define_global_prop_c(&mut self, a: usize, key_idx: u16) -> Result<(), VmError> {
        let idx = key_idx as usize;
        vm_trace!("DEFINE_GLOBAL_PROP_C value={} idx={}", a, idx);
        let key_val = self.immutables().get(idx).copied().unwrap_or(JsValue::undefined());
        if !key_val.is_string() {
            return Err(VmError::Internal(format!(
                "DEFINE_GLOBAL_PROP_C constant index {idx} is not a string key"
            )));
        }
        let si = self.property_key_si(key_val)?;
        self.define_global_prop_c_body(a, si, key_val)
    }

    /// 严格模式隐式全局写：先绑定存在检查（全局环境记录绑定判定——全局对象自有
    /// 属性或全局词法镜像自有属性才是绑定，原型链上的名字不算；`toString = 1`
    /// 严格模式抛 ReferenceError）——绑定缺失抛 ReferenceError（未解析引用不可
    /// put）；存在时按 [`dispatch_define_global_prop_c`] 同形定义。
    ///
    /// # 步骤
    /// 1. 键常量解析为属性键 si（与 DEFINE_GLOBAL_PROP_C 同形）。
    /// 2. 绑定存在双源判定：镜像自有属性（顶层 let/const/class 绑定，经
    ///    resolve_own_property，与读路径同一 undefined 槽守卫）或全局对象自有
    ///    属性（shape 直查，不 walk 原型链，无抛出面）。
    /// 3. 镜像在场但未初始化（预声明占位，绑定处时间死区）抛 ReferenceError
    ///    （`Cannot access {name} before initialization`，与 V8 对齐）。
    /// 4. 双源均缺失抛 ReferenceError（`{name} is not defined`）；存在走定义体。
    ///
    /// # 边界与前提
    /// - 键常量必须是字符串（emit 侧保证）；非字符串按错误返回。
    pub fn dispatch_define_global_prop_c_strict(&mut self, a: usize, key_idx: u16) -> Result<(), VmError> {
        let idx = key_idx as usize;
        vm_trace!("DEFINE_GLOBAL_PROP_C_STRICT value={} idx={}", a, idx);
        let key_val = self.immutables().get(idx).copied().unwrap_or(JsValue::undefined());
        if !key_val.is_string() {
            return Err(VmError::Internal(format!(
                "DEFINE_GLOBAL_PROP_C_STRICT constant index {idx} is not a string key"
            )));
        }
        let si = self.property_key_si(key_val)?;
        let global_ptr = self.realm.session.borrow().global_object().as_ptr() as *mut JsObject;
        // SAFETY: 全局对象钉在 session 永久区，指针在 VM 生命周期内有效。
        let obj = unsafe { &*global_ptr };
        // 绑定存在双源：镜像自有（顶层词法绑定）或全局对象自有。镜像用
        // resolve_own_property 判定，与 LOAD_GLOBAL_LEX 读路径同一守卫。
        let lexical_hit = {
            let session = self.realm.session.borrow();
            self.resolve_own_property(session.global_lexical(), si).is_some()
        };
        // TDZ 判别：镜像在场但未初始化（预声明占位）→ 绑定处时间死区，严格写
        // 抛 ReferenceError；声明点初始化后集合移除，写恢复落镜像槽位。
        if lexical_hit && self.global_lexical_uninit.contains(&si) {
            // SAFETY: key_val 已校验为字符串值；错误消息走 lossy 文本。
            let name = unsafe { (*key_val.as_string_ptr()).as_lossy_str() };
            self.raise_error_kind("ReferenceError", &format!("Cannot access '{name}' before initialization"))?;
            return Ok(());
        }
        let exists = lexical_hit || self.resolve_own_property(obj, si).is_some();
        if !exists {
            // SAFETY: key_val 已校验为字符串值；错误消息走 lossy 文本。
            let name = unsafe { (*key_val.as_string_ptr()).as_lossy_str() };
            self.raise_error_kind("ReferenceError", &format!("{name} is not defined"))?;
            return Ok(());
        }
        self.define_global_prop_c_body(a, si, key_val)
    }

    /// sloppy eval 声明实例化 HasLexicalDeclaration 检查：imm16 键常量池下标，查全局
    /// 词法镜像（顶层 let/const/class 真源）自有属性。命中抛 SyntaxError（var/函数声明
    /// 名撞全局词法绑定，规范 EvalDeclarationInstantiation 的 HasLexicalDeclaration
    /// 检查）；未命中放行。镜像用 resolve_own_property 只查自身，原型链方法名不假命中。
    pub fn dispatch_check_var_lex_collision(&mut self, instr: u32) -> Result<(), VmError> {
        let idx = (instr >> 16) as usize;
        vm_trace!("CHECK_VAR_LEX_COLLISION idx={}", idx);
        let key_val = self.immutables().get(idx).copied().unwrap_or(JsValue::undefined());
        if !key_val.is_string() {
            return Err(VmError::Internal(format!(
                "CHECK_VAR_LEX_COLLISION constant index {idx} is not a string key"
            )));
        }
        let si = self.property_key_si(key_val)?;
        let lexical_hit = {
            let session = self.realm.session.borrow();
            self.resolve_own_property(session.global_lexical(), si).is_some()
        };
        if lexical_hit {
            // SAFETY: key_val 已校验为字符串值；错误消息走 lossy 文本。
            let name = unsafe { (*key_val.as_string_ptr()).as_lossy_str() };
            self.raise_error_kind("SyntaxError", &format!("Identifier '{name}' has already been declared"))?;
        }
        Ok(())
    }

    /// 带调用方词法环境的直接 eval HasLexicalDeclaration 检查：rd 寄存器 = 环境对象、
    /// imm16 = 键常量池下标。读环境对象 @@eval_lexical 名字集数组（调用方帧词法绑定的
    /// 物化快照），线性扫描键名，命中抛 SyntaxError（消息与 0xF6 逐字一致）；未命中
    /// 放行。属性缺失（旧编译产物的环境对象）与非数组值宽容放行。
    pub fn dispatch_check_var_lex_collision_env(&mut self, instr: u32) -> Result<(), VmError> {
        let env_reg = opcode::rd(instr) as usize;
        let idx = opcode::imm16(instr) as usize;
        vm_trace!("CHECK_VAR_LEX_COLLISION_ENV env={env_reg} idx={idx}");
        let key_val = self.immutables().get(idx).copied().unwrap_or(JsValue::undefined());
        if !key_val.is_string() {
            return Err(VmError::Internal(format!(
                "CHECK_VAR_LEX_COLLISION_ENV constant index {idx} is not a string key"
            )));
        }
        let env_val = self.regs[env_reg];
        if !env_val.is_object() {
            return Ok(());
        }
        let Some(env_ptr) = self.checked_object_ptr(env_val, "CHECK_VAR_LEX_COLLISION_ENV env")? else {
            return Ok(());
        };
        let lex_si = self.string_key_text(opcode::EVAL_LEXICAL_KEY);
        let Some(arr_val) = self.resolve_own_property(unsafe { &*env_ptr }, lex_si) else {
            return Ok(());
        };
        if !arr_val.is_object() {
            return Ok(());
        }
        let arr = unsafe { &*(arr_val.as_object_ptr() as *const JsObject) };
        if !arr.is_array() {
            return Ok(());
        }
        let Some(elems) = arr.array_elements_vec() else {
            return Ok(());
        };
        // 按 array_prop_count 取在位段扫描，非字符串元素跳过。
        let count = (arr.array_prop_count as usize).min(elems.len());
        // SAFETY: key_val 已校验为字符串值；扫描比较走 lossy 文本。
        let name = unsafe { (*key_val.as_string_ptr()).as_lossy_str() };
        let hit = elems[..count]
            .iter()
            .any(|v| v.is_string() && unsafe { (*v.as_string_ptr()).as_lossy_str() } == name);
        if hit {
            // SAFETY: key_val 已校验为字符串值；错误消息走 lossy 文本。
            self.raise_error_kind("SyntaxError", &format!("Identifier '{name}' has already been declared"))?;
        }
        Ok(())
    }

    /// 直接 eval 删除保护检查：rd = 结果寄存器、a = 环境对象寄存器、b = 键寄存器。
    /// 读环境对象隐藏属性 @@eval_no_del 的名字集数组（调用方帧绑定的物化快照），
    /// 线性扫描键名，命中写 true——eval 帧内 delete 命中名集时空操作返回 false 且
    /// 属性保留，写回读现值；未命中写 false。环境对象非对象、属性缺失（用户 with
    /// 对象或旧编译产物的环境对象）与非数组值宽容写 false。
    pub fn dispatch_check_eval_no_del(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        let obj_val = self.regs[a];
        let key_val = self.regs[b];
        if !obj_val.is_object() {
            self.regs[rd] = JsValue::bool(false);
            return Ok(());
        }
        let Some(obj_ptr) = self.checked_object_ptr(obj_val, "CHECK_EVAL_NO_DEL env")? else {
            self.regs[rd] = JsValue::bool(false);
            return Ok(());
        };
        let no_del_si = self.string_key_text(opcode::EVAL_NO_DEL_KEY);
        let Some(arr_val) = self.resolve_own_property(unsafe { &*obj_ptr }, no_del_si) else {
            self.regs[rd] = JsValue::bool(false);
            return Ok(());
        };
        if !arr_val.is_object() {
            self.regs[rd] = JsValue::bool(false);
            return Ok(());
        }
        let arr = unsafe { &*(arr_val.as_object_ptr() as *const JsObject) };
        if !arr.is_array() {
            self.regs[rd] = JsValue::bool(false);
            return Ok(());
        }
        let Some(elems) = arr.array_elements_vec() else {
            self.regs[rd] = JsValue::bool(false);
            return Ok(());
        };
        // 按 array_prop_count 取在位段扫描，非字符串元素跳过；键非字符串宽容未命中。
        let count = (arr.array_prop_count as usize).min(elems.len());
        let hit = if key_val.is_string() {
            // SAFETY: key_val 已校验为字符串值；扫描比较走 lossy 文本。
            let name = unsafe { (*key_val.as_string_ptr()).as_lossy_str() };
            elems[..count]
                .iter()
                .any(|v| v.is_string() && unsafe { (*v.as_string_ptr()).as_lossy_str() } == name)
        } else {
            false
        };
        self.regs[rd] = JsValue::bool(hit);
        Ok(())
    }

    /// 全局词法镜像成员探测：rd = 结果寄存器（布尔），imm16 = 键常量池下标。
    /// resolve_own_property 查镜像自有属性（顶层 let/const/class 真源），命中写
    /// true 未命中写 false。泄漏名撞全局词法的探测：命中时泄漏声明写跳过全局
    /// 属性落点（函数对象丢弃，镜像保留调用方词法值）。
    pub fn dispatch_check_var_lex_mirror_member(&mut self, rd: usize, instr: u32) -> Result<(), VmError> {
        let idx = (instr >> 16) as usize;
        vm_trace!("CHECK_VAR_LEX_MIRROR_MEMBER rd={rd} idx={idx}");
        let key_val = self.immutables().get(idx).copied().unwrap_or(JsValue::undefined());
        if !key_val.is_string() {
            return Err(VmError::Internal(format!(
                "CHECK_VAR_LEX_MIRROR_MEMBER constant index {idx} is not a string key"
            )));
        }
        let si = self.property_key_si(key_val)?;
        let lexical_hit = {
            let session = self.realm.session.borrow();
            self.resolve_own_property(session.global_lexical(), si).is_some()
        };
        self.regs[rd] = JsValue::bool(lexical_hit);
        Ok(())
    }

    /// 调用方词法快照成员探测：rd = 结果寄存器（布尔），a = 环境对象寄存器，
    /// b = 键寄存器。读环境对象 @@eval_lexical 名字集数组（调用方帧词法绑定的
    /// 物化快照），线性扫描键名，命中写 true 未命中写 false。泄漏名撞调用方
    /// 词法的探测：命中时声明写跳过环境同步（函数对象丢弃，写回保留调用方值）。
    /// 环境对象非对象、属性缺失（旧编译产物的环境对象）与非数组值宽容写 false。
    pub fn dispatch_check_var_lex_env_member(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("CHECK_VAR_LEX_ENV_MEMBER rd={rd} env={a} key={b}");
        let obj_val = self.regs[a];
        let key_val = self.regs[b];
        if !obj_val.is_object() {
            self.regs[rd] = JsValue::bool(false);
            return Ok(());
        }
        let Some(obj_ptr) = self.checked_object_ptr(obj_val, "CHECK_VAR_LEX_ENV_MEMBER env")? else {
            self.regs[rd] = JsValue::bool(false);
            return Ok(());
        };
        let lex_si = self.string_key_text(opcode::EVAL_LEXICAL_KEY);
        let Some(arr_val) = self.resolve_own_property(unsafe { &*obj_ptr }, lex_si) else {
            self.regs[rd] = JsValue::bool(false);
            return Ok(());
        };
        if !arr_val.is_object() {
            self.regs[rd] = JsValue::bool(false);
            return Ok(());
        }
        let arr = unsafe { &*(arr_val.as_object_ptr() as *const JsObject) };
        if !arr.is_array() {
            self.regs[rd] = JsValue::bool(false);
            return Ok(());
        }
        let Some(elems) = arr.array_elements_vec() else {
            self.regs[rd] = JsValue::bool(false);
            return Ok(());
        };
        // 按 array_prop_count 取在位段扫描，非字符串元素跳过；键非字符串宽容未命中。
        let count = (arr.array_prop_count as usize).min(elems.len());
        let hit = if key_val.is_string() {
            // SAFETY: key_val 已校验为字符串值；扫描比较走 lossy 文本。
            let name = unsafe { (*key_val.as_string_ptr()).as_lossy_str() };
            elems[..count]
                .iter()
                .any(|v| v.is_string() && unsafe { (*v.as_string_ptr()).as_lossy_str() } == name)
        } else {
            false
        };
        self.regs[rd] = JsValue::bool(hit);
        Ok(())
    }

    /// 全局对象属性定义体（DEFINE_GLOBAL_PROP_C 与严格变体共用）：全局词法镜像
    /// 自有属性命中时写镜像槽位并返回（顶层词法绑定遮蔽同名全局对象属性，词法
    /// 写的唯一真源是镜像）；未命中按描述符分流既有全局对象属性（accessor 走
    /// Set 语义、数据属性按可写性），缺失新建可写/可枚举/可配置属性。
    fn define_global_prop_c_body(&mut self, a: usize, si: u32, key_val: JsValue) -> Result<(), VmError> {
        let _ = key_val;
        let value = self.regs[a];
        // 镜像查询：顶层词法绑定（let/const/class）在镜像有自有属性时，写落镜像
        // 槽位，不落全局对象——词法绑定遮蔽全局对象属性，间接 eval 与直接 eval
        // 回退路径的裸写/严格写同经此处命中镜像。判定与 LOAD_GLOBAL_LEX 读路径
        // 同为 resolve_own_property（只查镜像自身，原型链上的方法名不假命中）。
        let lexical_ptr = self.realm.session.borrow().global_lexical().as_ptr() as *mut JsObject;
        // SAFETY: 镜像对象钉在 session 永久区，指针在 VM 生命周期内有效。
        let lexical_obj = unsafe { &mut *lexical_ptr };
        if self.resolve_own_property(lexical_obj, si).is_some() {
            // 顶层词法绑定 const 检查：名字在镜像隐藏 const 集（@@global_lex_const，
            // const/class 声明初始化经 STORE_GLOBAL_LEX const 登记标记挂出）内时，
            // 裸写撞顶层 const 在赋值点抛 TypeError（node 的 Assignment to constant
            // variable）。直接 eval 泄漏名撞顶层 const 经此拦截；let 不入集放行。
            let const_map_si = self.string_key_text(opcode::GLOBAL_LEX_CONST_KEY);
            if let Some(map_val) = self.resolve_own_property(lexical_obj, const_map_si) {
                if map_val.is_object() {
                    // SAFETY: map_val 经 is_object 判定，指针指向存活的 const 集对象。
                    let map_ref = unsafe { &*map_val.as_js_object_ptr() };
                    if self.resolve_own_property(map_ref, si).is_some() {
                        self.raise_error_kind("TypeError", "Assignment to constant variable.")?;
                        return Ok(());
                    }
                }
            }
            self.set_or_create_prop_value(lexical_obj, si, value);
            return Ok(());
        }
        let global_ptr = self.realm.session.borrow().global_object().as_ptr() as *mut JsObject;
        // SAFETY: 全局对象钉在 session 永久区，指针在 VM 生命周期内有效。
        let obj = unsafe { &mut *global_ptr };
        // 属性已存在：accessor 形走 Set 语义（有 setter 调用之、无 setter
        // strict 抛、sloppy 静默 no-op）；数据属性不可写时 strict 抛 TypeError、
        // sloppy 静默 no-op；可写数据属性保原描述符仅更新值。
        if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), si) {
            if let Some(current) = obj.prop_meta_at(pos) {
                // accessor 形：有 setter 以全局对象为 receiver 调用之；无 setter
                // strict 抛 TypeError、sloppy 静默 no-op（值与描述符均保持原样）。
                if current.is_accessor {
                    if current.set.is_undefined() {
                        return if self.current_strict() {
                            self.raise_error_kind("TypeError", "property has no setter")
                        } else {
                            Ok(())
                        };
                    }
                    let receiver = JsValue::from_js_object(global_ptr);
                    return self.call_or_push_setter(current.set, receiver, value, false);
                }
                // 既有数据属性不可写：strict 抛 TypeError、sloppy 静默 no-op。
                if !current.attributes.writable() {
                    return if self.current_strict() {
                        self.raise_error_kind("TypeError", "cannot assign to read-only property")
                    } else {
                        Ok(())
                    };
                }
                // 可写数据属性：保原描述符仅更新值。
                return self.define_data_property(obj, si, value, current.attributes);
            }
        }
        // 属性缺失：新建；唯一失败面是全局对象不可扩展（两模式均抛 TypeError）。
        match self.define_data_property(obj, si, value, PropAttributes::new(true, true, true)) {
            Ok(()) => Ok(()),
            Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
        }
    }

    /// 顶层 var 声明的全局属性 define-if-absent：rd=全局对象，a=值，b=键。
    ///
    /// CreateGlobalVarBinding 对既有属性零动作：属性已存在（数据或 accessor）直接
    /// 返回——可写/不可写/配置位与值均不更新。缺失新建可写/可枚举/不可配置数据
    /// 属性；全局对象不可扩展 → TypeError（两模式均抛，GDI CanDeclareGlobalVar
    /// 面，同形 eval 变体）。
    ///
    /// # 边界与前提
    /// - rd 槽固定为顶层 `this`：本形以所有脚本（含严格模式）顶层 this 即全局
    ///   对象为成立前提。
    /// - rd 非对象（非对象 this）时按 no-op 处理，不抛错。
    pub fn dispatch_define_global_prop_if_absent(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("DEFINE_GLOBAL_PROP_IF_ABSENT rd={} value={} key={}", rd, a, b);
        let obj_val = self.regs[rd];
        if !obj_val.is_object() {
            return Ok(());
        }
        let prop_name_si = self.property_key_si(self.regs[b])?;
        let value = self.regs[a];
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        // 既有属性（数据或 accessor）：CreateGlobalVarBinding 零动作。
        if self
            .kernel_core
            .shape_forge()
            .lookup_position(obj.shape_id(), prop_name_si)
            .is_some()
        {
            return Ok(());
        }
        // 缺失：新建可写/可枚举/不可配置；唯一失败面是全局对象不可扩展（两模式
        // 均抛 TypeError，GDI CanDeclareGlobalVar 面，同形 eval 变体）。
        match self.define_data_property(obj, prop_name_si, value, PropAttributes::new(true, true, false)) {
            Ok(()) => Ok(()),
            Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
        }
    }

    /// eval 脚本顶层 var 声明的全局属性 define-if-absent：ext 字 = 键常量池下标
    /// （u16），a 槽 = 值寄存器。全局对象由 session 解析（不依赖 this）。
    ///
    /// CreateGlobalVarBinding 对既有属性零动作：属性已存在直接返回。缺失新建
    /// 可写/可枚举/可配置属性；全局对象不可扩展 → TypeError（两模式均抛）。
    ///
    /// # 边界与前提
    /// - 键常量必须是字符串（emit 侧保证）；非字符串按错误返回。
    pub fn dispatch_define_global_prop_c_if_absent(&mut self, a: usize, key_idx: u16) -> Result<(), VmError> {
        let idx = key_idx as usize;
        vm_trace!("DEFINE_GLOBAL_PROP_C_IF_ABSENT value={} idx={}", a, idx);
        let key_val = self.immutables().get(idx).copied().unwrap_or(JsValue::undefined());
        if !key_val.is_string() {
            return Err(VmError::Internal(format!(
                "DEFINE_GLOBAL_PROP_C_IF_ABSENT constant index {idx} is not a string key"
            )));
        }
        let si = self.property_key_si(key_val)?;
        let value = self.regs[a];
        let global_ptr = self.realm.session.borrow().global_object().as_ptr() as *mut JsObject;
        // SAFETY: 全局对象钉在 session 永久区，指针在 VM 生命周期内有效。
        let obj = unsafe { &mut *global_ptr };
        // 既有属性：CreateGlobalVarBinding 零动作。
        if self.kernel_core.shape_forge().lookup_position(obj.shape_id(), si).is_some() {
            return Ok(());
        }
        // 缺失：新建；唯一失败面是全局对象不可扩展（两模式均抛 TypeError）。
        match self.define_data_property(obj, si, value, PropAttributes::new(true, true, true)) {
            Ok(()) => Ok(()),
            Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
        }
    }

    /// 顶层函数声明的全局绑定声明检查（GDI step 9，CanDeclareGlobalFunction）：
    /// rd=全局对象，b=声明名寄存器。
    ///
    /// 三臂判定（与规范同形，sloppy/strict 无区分）：
    /// - 属性缺失：全局对象不可扩展 → TypeError。
    /// - 既有可配置属性（数据或 accessor）：通过。
    /// - 既有不可配置属性：仅可写且可枚举的数据描述符通过，余（不可写数据 /
    ///   不可枚举数据 / accessor）抛 TypeError。
    ///
    /// # 边界与前提
    /// - rd 槽固定为顶层 `this`：本形以所有脚本（含严格模式）顶层 this 即全局
    ///   对象为成立前提。
    /// - rd 非对象（非对象 this）时按 no-op 处理，不抛错（同 0x99 族）。
    /// - 检查阶段发射于任何绑定实例化之前，抛错即整脚本无部分绑定。
    pub fn dispatch_can_declare_global_func(&mut self, rd: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("CAN_DECLARE_GLOBAL_FUNC rd={} key={}", rd, b);
        let obj_val = self.regs[rd];
        if !obj_val.is_object() {
            return Ok(());
        }
        let key_val = self.regs[b];
        if !key_val.is_string() {
            return Err(VmError::Internal(format!("CAN_DECLARE_GLOBAL_FUNC key register {b} is not a string")));
        }
        let si = self.property_key_si(key_val)?;
        // SAFETY: key_val 已校验为字符串值；错误消息走 lossy 文本（不可解析名
        // 含孤立 surrogate 时映射为 FFFD，仅为展示用途）。
        let name = unsafe { (*key_val.as_string_ptr()).as_lossy_str() };
        // SAFETY: rd 持当前帧存活对象值（顶层 this 为全局对象），指针在本指令
        // 派发期间有效。
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), si) {
            if let Some(current) = obj.prop_meta_at(pos) {
                if !current.attributes.configurable()
                    && (current.is_accessor || !current.attributes.writable() || !current.attributes.enumerable())
                {
                    return self.raise_error_kind(
                        "TypeError",
                        &format!("Cannot declare function '{name}': global property is not configurable"),
                    );
                }
            }
            // 无 meta 的 shape 槽按可配置缺省通过。
            return Ok(());
        }
        // 属性缺失：唯一失败面是全局对象不可扩展（两模式均抛 TypeError）。
        if !obj.is_extensible() {
            return self.raise_error_kind(
                "TypeError",
                &format!("Cannot declare function '{name}': global object is not extensible"),
            );
        }
        Ok(())
    }

    /// 创建全局函数绑定（CreateGlobalFunctionBinding，脚本面 deletable=false）：
    /// rd=全局对象，a=函数值，b=声明名寄存器。
    ///
    /// 三臂（与规范同形）：
    /// - 属性缺失：全局对象不可扩展 → TypeError（两模式均抛）；否则新建可写/
    ///   可枚举/不可配置数据属性。
    /// - 既有可配置属性（数据或 accessor）：全重配为 {value, 可写, 可枚举,
    ///   不可配置}（c:true 定义必成）。
    /// - 既有不可配置属性：可写数据属性仅更新值保描述符；不可写数据或 accessor
    ///   → TypeError（对称防御——正常面已由 0x9D 检查阶段预先排除）。
    ///
    /// # 边界与前提
    /// - rd 槽固定为顶层 `this`（同 0x99 族前提）；rd 非对象时 no-op。
    pub fn dispatch_define_global_func_bind(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("DEFINE_GLOBAL_FUNC_BIND rd={} value={} key={}", rd, a, b);
        let obj_val = self.regs[rd];
        if !obj_val.is_object() {
            return Ok(());
        }
        let key_val = self.regs[b];
        if !key_val.is_string() {
            return Err(VmError::Internal(format!("DEFINE_GLOBAL_FUNC_BIND key register {b} is not a string")));
        }
        let si = self.property_key_si(key_val)?;
        let value = self.regs[a];
        // SAFETY: key_val 已校验为字符串值；错误消息走 lossy 文本（不可解析名
        // 含孤立 surrogate 时映射为 FFFD，仅为展示用途）。
        let name = unsafe { (*key_val.as_string_ptr()).as_lossy_str() };
        // SAFETY: rd 持当前帧存活对象值（顶层 this 为全局对象），指针在本指令
        // 派发期间有效。
        let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
        if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), si) {
            if let Some(current) = obj.prop_meta_at(pos) {
                if current.attributes.configurable() {
                    // 既有可配置属性：全重配 {可写, 可枚举, 不可配置}。
                    return match self.define_data_property(obj, si, value, PropAttributes::new(true, true, false)) {
                        Ok(()) => Ok(()),
                        Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
                    };
                }
                if !current.is_accessor && current.attributes.writable() {
                    // 不可配置可写数据：保描述符仅更值（0x98 同形）。
                    return match self.define_data_property(obj, si, value, current.attributes) {
                        Ok(()) => Ok(()),
                        Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
                    };
                }
                // 不可写数据 / accessor：检查阶段后不可达，对称防御抛 TypeError。
                return self.raise_error_kind(
                    "TypeError",
                    &format!("Cannot declare function '{name}': global property is not writable"),
                );
            }
            // 无 meta 的 shape 槽按可配置缺省走全重配。
        }
        // 属性缺失：新建可写/可枚举/不可配置；唯一失败面是全局对象不可扩展。
        match self.define_data_property(obj, si, value, PropAttributes::new(true, true, false)) {
            Ok(()) => Ok(()),
            Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
        }
    }

    /// eval 脚本顶层函数声明的全局函数绑定（CreateGlobalFunctionBinding，eval 面
    /// deletable=true）：ext 字 = 键常量池下标（u16），a 槽 = 值寄存器；全局对象由
    /// session 解析（不依赖 this——eval 脚本顶层 this 不一定是全局对象）。
    ///
    /// # 步骤
    /// 1. 键常量解析为属性键 si（与 DEFINE_GLOBAL_PROP_C 同形）。
    /// 2. 既有可配置属性（数据或 accessor）：全重配为 {value, 可写, 可枚举,
    ///    可配置}——CreateGlobalFunctionBinding 第 5 步，替换既有描述符。
    /// 3. 既有不可配置可写数据属性：保描述符仅更新值（第 6 步 else 臂）。
    /// 4. 既有不可配置不可写数据或 accessor：TypeError（对称防御——正常面已由
    ///    检查阶段预排除）。
    /// 5. 属性缺失：新建可写/可枚举/可配置（deterministic=true）；全局对象不可
    ///    扩展 → TypeError。
    ///
    /// # 边界与前提
    /// - 键常量必须是字符串（emit 侧保证）；非字符串按错误返回。
    pub fn dispatch_define_global_func_bind_c(&mut self, a: usize, key_idx: u16) -> Result<(), VmError> {
        let idx = key_idx as usize;
        vm_trace!("DEFINE_GLOBAL_FUNC_BIND_C value={} idx={}", a, idx);
        let key_val = self.immutables().get(idx).copied().unwrap_or(JsValue::undefined());
        if !key_val.is_string() {
            return Err(VmError::Internal(format!(
                "DEFINE_GLOBAL_FUNC_BIND_C constant index {idx} is not a string key"
            )));
        }
        let si = self.property_key_si(key_val)?;
        // SAFETY: key_val 已校验为字符串值；错误消息走 lossy 文本（不可解析名
        // 含孤立 surrogate 时映射为 FFFD，仅为展示用途）。
        let name = unsafe { (*key_val.as_string_ptr()).as_lossy_str() };
        let global_ptr = self.realm.session.borrow().global_object().as_ptr() as *mut JsObject;
        // SAFETY: 全局对象钉在 session 永久区，指针在 VM 生命周期内有效。
        let obj = unsafe { &mut *global_ptr };
        let value = self.regs[a];
        if let Some(pos) = self.kernel_core.shape_forge().lookup_position(obj.shape_id(), si) {
            if let Some(current) = obj.prop_meta_at(pos) {
                if current.attributes.configurable() {
                    // 既有可配置属性：全重配 {可写, 可枚举, 可配置}（eval 面 c:true）。
                    return match self.define_data_property(obj, si, value, PropAttributes::new(true, true, true)) {
                        Ok(()) => Ok(()),
                        Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
                    };
                }
                if !current.is_accessor && current.attributes.writable() {
                    // 不可配置可写数据：保描述符仅更值（0x98 同形）。
                    return match self.define_data_property(obj, si, value, current.attributes) {
                        Ok(()) => Ok(()),
                        Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
                    };
                }
                // 不可写数据 / accessor：检查阶段后不可达，对称防御抛 TypeError。
                return self.raise_error_kind(
                    "TypeError",
                    &format!("Cannot declare function '{name}': global property is not writable"),
                );
            }
            // 无 meta 的 shape 槽按可配置缺省走全重配。
        }
        // 属性缺失：新建可写/可枚举/可配置；唯一失败面是全局对象不可扩展。
        match self.define_data_property(obj, si, value, PropAttributes::new(true, true, true)) {
            Ok(()) => Ok(()),
            Err(msg) => self.raise_error_kind("TypeError", &msg.to_string()),
        }
    }

    /// break 完成：`crossed`（rd 槽）为 emit 词法算出的逃出 finally 域数。
    /// 逐个穿越 finally 后跳转到目标；crossed 为 0 时直接跳转。
    /// ext 字携带逃出的迭代器层数：无 finally 穿越时立即关闭后跳转，有 finally
    /// 时计数随 Completion 悬挂，由 TRY_FINALLY_END 在穿越完成后消费。
    pub fn dispatch_break(&mut self, instr: u32) -> Result<(), VmError> {
        let (for_of_count, for_in_count, dispose_count) = self.read_escape_counts();
        let offset = opcode::offset16(instr) as isize;
        let target_pc = ((self.pc as isize) + offset - 1) as usize;
        let crossed = opcode::rd(instr) as usize;
        let completion = Completion::Break {
            target_pc,
            remaining_finally: crossed,
            for_of_count,
            for_in_count,
            dispose_count,
        };
        if let Some(finally_pc) = self.record_completion(completion) {
            self.pc = finally_pc;
        } else {
            // 无 finally 穿越：关闭逃出迭代器后跳转；return() 抛错被接管时
            // unwind 已设 pc，跳过跳转。
            match self.close_escaped_iters(completion) {
                Ok(CloseEscapeOutcome::Done) => self.pc = target_pc,
                Ok(CloseEscapeOutcome::Handled) => {}
                Ok(CloseEscapeOutcome::Suspended) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// continue 完成：同 break，目标为循环继续位置。
    pub fn dispatch_continue(&mut self, instr: u32) -> Result<(), VmError> {
        let (for_of_count, for_in_count, dispose_count) = self.read_escape_counts();
        let offset = opcode::offset16(instr) as isize;
        let target_pc = ((self.pc as isize) + offset - 1) as usize;
        let crossed = opcode::rd(instr) as usize;
        let completion = Completion::Continue {
            target_pc,
            remaining_finally: crossed,
            for_of_count,
            for_in_count,
            dispose_count,
        };
        if let Some(finally_pc) = self.record_completion(completion) {
            self.pc = finally_pc;
        } else {
            // 无 finally 穿越：关闭逃出迭代器后跳转；return() 抛错被接管时
            // unwind 已设 pc，跳过跳转。
            match self.close_escaped_iters(completion) {
                Ok(CloseEscapeOutcome::Done) => self.pc = target_pc,
                Ok(CloseEscapeOutcome::Handled) => {}
                Ok(CloseEscapeOutcome::Suspended) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// 读取 BREAK/CONTINUE/RETURN 的 ext 字逃出计数：第一字低 16 位 for-of、
    /// 高 16 位 for-in，第二字为 dispose_count（逃出资源条数）。调用时机：主循环
    /// 已把 pc 推进到 ext 字位置；两条跳转/返回路径都会覆盖 pc，此处无需再推进。
    ///
    /// # 边界与前提
    /// - 手工构造的 IR 可能让 RETURN/BREAK/CONTINUE 落在末位且无 ext 字（pc == len），
    ///   此时按 (0, 0, 0) 处理：无迭代器/资源逃出，语义正确。第二字缺失（pc+1 == len）
    ///   同样按 0 兜底。
    fn read_escape_counts(&self) -> (usize, usize, usize) {
        if self.pc >= self.bytecode.len() {
            return (0, 0, 0);
        }
        let packed = self.bytecode[self.pc];
        let dispose = self.bytecode.get(self.pc + 1).copied().unwrap_or(0) as usize;
        ((packed & 0xFFFF) as usize, (packed >> 16) as usize, dispose)
    }

    /// 记录一次控制流完成：穿越 `remaining_finally` 个 finally 体后执行完成本身。
    ///
    /// # 步骤
    /// 1. 新完成覆盖在途异常/完成（break/continue/return 是新的突然完成）。
    /// 2. 从栈顶向下扫描：逃出的 catch-only handler 弹出；正在执行的 finally 体
    ///    （`finally_active`）被覆盖弹出并计数；未进入的包裹 finally 计数后进入。
    /// 3. 计数耗尽（全部跨越的 finally 已进入或已覆盖）→ 返回 None（快速路径）。
    ///
    /// # 边界与前提
    /// - 只扫描当前帧深度（`frames.len()`）的 handler；调用者的 handler 不参与——
    ///   break/continue 词法不跨函数，return 也只逃出本函数 finally。
    ///
    /// # 副作用
    /// - 清空 `pending_exception`/`pending_completion`，弹出被逃出的 handler。
    pub fn record_completion(&mut self, c: Completion) -> Option<usize> {
        self.pending_exception = None;
        self.pending_error_kind = None;
        self.pending_completion = None;
        let depth = self.frames.len();
        let mut remaining = c.remaining_finally();
        loop {
            if remaining == 0 {
                return None;
            }
            let (frame_depth, finally_pc, finally_active) = {
                let h = self.try_stack.last()?;
                (h.frame_depth, h.finally_pc, h.finally_active)
            };
            if frame_depth != depth {
                return None;
            }
            let Some(fp) = finally_pc else {
                // 逃出的 catch-only handler：丢弃防泄漏。
                self.try_stack.pop();
                continue;
            };
            remaining -= 1;
            if finally_active {
                // 正在执行本 finally 体：本完成覆盖它，弹出。
                self.try_stack.pop();
                continue;
            }
            self.try_stack.last_mut().unwrap().finally_active = true;
            self.pending_completion = Some(c.with_remaining(remaining));
            return Some(fp);
        }
    }

    /// return 完成：`crossed` = 当前帧深度内全部 finally handler 数（return 逃出整个
    /// 函数，途中被覆盖的 finally 体也在内），穿越后实际返回。
    /// ext 字携带逃出的迭代器层数，由 TRY_FINALLY_END 在穿越完成后关闭。
    pub fn dispatch_return(&mut self, instr: u32) -> Result<Option<JsValue>, VmError> {
        let rd = opcode::rd(instr) as usize;
        let result = self.regs[rd];
        let (for_of_count, for_in_count, dispose_count) = self.read_escape_counts();
        vm_debug!(
            "RETURN depth={} saved_pc={}",
            self.frames.len(),
            self.frames.last().map(|f| f.return_addr).unwrap_or(0)
        );
        // 纯 catch handler 的清理延后到完成消费处：record_completion 在 finally
        // 穿越路径弹出逃出的 catch-only handler；无 finally 时 do_return 弹帧前
        // 兜底清理。若在此提前弹出，return() 抛错经 unwind 展开时将找不到
        // 外围 catch（规范要求新错误替代完成值继续被捕获）。
        let crossed = self
            .try_stack
            .iter()
            .filter(|h| h.frame_depth == self.frames.len() && h.finally_pc.is_some())
            .count();
        let completion = Completion::Return {
            value: result,
            remaining_finally: crossed,
            for_of_count,
            for_in_count,
            dispose_count,
        };
        if let Some(finally_pc) = self.record_completion(completion) {
            self.pc = finally_pc;
            return Ok(None);
        }
        // 无 finally 穿越：关闭逃出迭代器后返回；return() 抛错被接管时原完成值
        // 被新错误替代，跳过实际返回。
        match self.close_escaped_iters(completion) {
            Ok(CloseEscapeOutcome::Done) => self.do_return(result),
            Ok(CloseEscapeOutcome::Handled) => Ok(None),
            Ok(CloseEscapeOutcome::Suspended) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 弹出当前帧内所有残留的纯 catch handler（无 finally 域），供 return 逃出
    /// 本函数时清理。保留 finally handler（供完成穿越）与其它帧的 handler。
    ///
    /// # 边界与前提
    /// - 只处理 `frame_depth == frames.len()` 的 handler：return 只逃出本帧，
    ///   调用者的 handler 必须保留。
    /// - 纯 catch 判定为 `finally_pc.is_none()`（不携带 finally 的 TRY_BEGIN）。
    pub fn pop_frame_catch_handlers(&mut self) {
        let depth = self.frames.len();
        let mut kept = Vec::with_capacity(self.try_stack.len());
        for h in self.try_stack.drain(..) {
            if h.frame_depth == depth && h.finally_pc.is_none() {
                continue;
            }
            kept.push(h);
        }
        self.try_stack = kept;
    }

    /// 实际执行返回：弹出当前帧并交付返回值（供 dispatch_return 与 finally 完成
    /// 恢复共用）。
    pub fn do_return(&mut self, result: JsValue) -> Result<Option<JsValue>, VmError> {
        // 兜底：return 完成恢复路径（dispatch_try_finally_end 直达）也可能携带
        // 未清理的纯 catch handler，先弹出再弹帧。
        self.pop_frame_catch_handlers();
        if let Some(frame) = self.frames.pop() {
            self.record_popped_super_frame(&frame);
            self.cell_stack.pop();
            let construct_result_reg = frame.construct_result_reg;
            let constructed_this = if frame.has_constructed_this { Some(frame.constructed_this) } else { None };
            let is_derived_constructor = frame.is_derived_constructor;
            let super_called = frame.super_called;
            let continuation = frame.continuation;
            // 隐式返回交付当前 this 绑定：super() 已把 regs[254] 换为父构造器新建
            // 的实例，restore_frame 会把压帧期旧值回写 regs[254]，须先取。
            let current_this = self.regs[254];
            vm_trace!("RETURN frame: continuation={:?}, derived={}", continuation, is_derived_constructor);
            self.restore_frame(frame);
            if let (Some(target_reg), Some(constructed_this)) = (construct_result_reg, constructed_this) {
                // 规范 §9.2.2.2：derived 构造器返回对象时直接用该对象；返回
                // 其它原始值时抛 TypeError；返回 undefined 时回退当前 this，
                // 未调用 super() 则该回退按未初始化 this 抛 ReferenceError。
                if is_derived_constructor && !result.is_object() && !result.is_undefined() {
                    self.raise_error_kind("TypeError", "derived constructor return must be object or undefined")?;
                    return Ok(None);
                }
                if is_derived_constructor && result.is_undefined() && !super_called {
                    self.raise_error_kind("ReferenceError", "derived constructor must call super()")?;
                    return Ok(None);
                }
                self.regs[target_reg as usize] = if result.is_object() {
                    result
                } else if current_this.is_object() {
                    current_this
                } else {
                    constructed_this
                };
                self.regs[0] = self.regs[target_reg as usize];
                vm_trace!("RETURN constructor: target_reg={} regs[0]={:?}", target_reg, self.regs[0]);
            } else {
                match continuation {
                    FrameContinuation::None => self.regs[0] = result,
                    FrameContinuation::AccessorGet { target_reg } => {
                        self.regs[target_reg as usize] = result;
                        vm_trace!("RETURN accessor_get: target_reg={}", target_reg);
                    }
                    FrameContinuation::AccessorSet => {
                        vm_trace!("RETURN accessor_set");
                    }
                }
            }
            // 父构造器正常返回：super() 调用完成，置位调用方 derived 帧的 super_called。
            // 识别依据：construct_result_reg == Some(254) 仅 SUPER_CALL 压帧产生（emit
            // 从寄存器 ≥1 分配，254 保留给 this）；父构造器抛错走 unwind 弹帧不进
            // 本函数，不置位——后续 this 访问 / 再调 super 仍按未初始化报错。
            if construct_result_reg == Some(254) {
                if let Some(caller) = self.frames.last_mut() {
                    if caller.is_derived_constructor {
                        caller.super_called = true;
                    }
                }
                if self.arrow_super_post_call()? {
                    return Ok(None);
                }
            }
            // 生成器/异步/构造内嵌 dispatch：帧全部弹出后把结果交付恢复方，而非继续执行。
            // 三个调度标志经 InlineSyncState 在 state-swap 边界清零（嵌套内联调用不继承
            // 外层调度上下文），此处为真当且仅当本 dispatch 循环即标志的属主——嵌套
            // 调用内的构造帧弹出只会清帧、不触发交付，被调函数剩余字节码照常执行。
            if self.frames.is_empty() && (self.generator_dispatch || self.async_dispatch || self.construct_dispatch) {
                // 构造内嵌：弹帧已把构造结果（非对象回退 this）写入 regs[0]，直接交付。
                let delivered = if self.construct_dispatch { self.regs[0] } else { result };
                return Ok(Some(delivered));
            }
            Ok(None)
        } else {
            vm_trace!("RETURN top-level: regs[0]={:?}", result);
            Ok(Some(result))
        }
    }

    pub fn dispatch_throw(&mut self, rd: usize) -> Result<bool, VmError> {
        let exc_value = self.regs[rd];
        let kind = self.thrown_error_kind(exc_value);
        vm_trace!("THROW pc={} kind={}", self.pc, kind);
        self.exception_value = Some(exc_value);
        self.pending_error_kind = Some(kind);
        self.unwind().map(|_| true)
    }

    pub fn dispatch_try_begin(&mut self, instr: u32) {
        vm_trace!("TRY_BEGIN frame_depth={}", self.frames.len());
        let offset = opcode::offset16(instr) as isize;
        let catch_pc = if offset == 0 {
            None
        } else {
            Some(((self.pc as isize) + offset - 1) as usize)
        };
        self.try_stack.push(TryHandler {
            catch_pc,
            finally_pc: None,
            finally_active: false,
            frame_depth: self.frames.len(),
            for_of_depth: self.iters.for_of_iters.len(),
            dispose_depth: self.dispose_stack.len(),
        });
    }

    pub fn dispatch_try_end(&mut self) {
        vm_trace!("TRY_END");
        self.try_stack.pop();
    }

    pub fn dispatch_try_finally_begin(&mut self, instr: u32) {
        let offset = opcode::offset16(instr) as isize;
        let finally_pc = ((self.pc as isize) + offset - 1) as usize;
        vm_trace!("TRY_FINALLY_BEGIN finally_pc={}", finally_pc);
        self.try_stack.push(TryHandler {
            catch_pc: None,
            finally_pc: Some(finally_pc),
            finally_active: false,
            frame_depth: self.frames.len(),
            for_of_depth: self.iters.for_of_iters.len(),
            dispose_depth: self.dispose_stack.len(),
        });
    }

    /// finally 体入口标记：置位栈顶 try handler 的 `finally_active`。
    ///
    /// # 注意事项
    /// - 所有进入 finally 体的路径（try/catch 体 JMP、catch 体直落、异常 unwind、
    ///   完成穿越、生成器/async 恢复）都先执行本指令，统一完成置位，消除对跳转
    ///   目标匹配的依赖。栈顶在标记执行时必然是本 finally 的 handler。
    /// - 幂等：finally 体已置位（unwind/完成穿越路径先行置位）时重复置 true 无害。
    pub fn dispatch_try_finally_enter(&mut self) {
        vm_trace!("TRY_FINALLY_ENTER");
        if let Some(h) = self.try_stack.last_mut() {
            h.finally_active = true;
        }
    }

    /// finally 完成分发点：弹出当前 handler 后统一恢复在途异常或控制流完成。
    ///
    /// # 步骤
    /// 1. 弹出刚执行完的 finally handler。
    /// 2. 优先恢复在途异常（unwind 继续向外展开）。
    /// 3. 否则查 `pending_completion`：仍有剩余 finally 体则进入下一个（递减计数）；
    ///    耗尽则执行完成本身（break/continue 跳转目标，return 交付返回值）。
    ///
    /// # 返回值
    /// `Ok(Some(value))` = 函数返回；`Ok(None)` = 正常继续 dispatch。
    pub fn dispatch_try_finally_end(&mut self) -> Result<Option<JsValue>, VmError> {
        vm_trace!("TRY_FINALLY_END has_pending_exc={}", self.pending_exception.is_some());
        self.try_stack.pop();
        if self.pending_exception.is_some() && self.exception_value.is_none() {
            self.exception_value = self.pending_exception.take();
            self.unwind()?;
            return Ok(None);
        }
        self.pending_exception = None;
        let Some(c) = self.pending_completion.take() else {
            return Ok(None);
        };
        if c.remaining_finally() > 0 {
            let next = c.with_remaining(c.remaining_finally() - 1);
            if let Some(finally_pc) = self.find_next_finally() {
                self.pending_completion = Some(next);
                self.pc = finally_pc;
                return Ok(None);
            }
        }
        match c {
            Completion::Break { target_pc, .. } | Completion::Continue { target_pc, .. } => {
                // 全部 finally 穿越完成、真正跳转前关闭逃出迭代器——与规范顺序
                // （循环体完成值已含内部 try-finally 处理，IteratorClose 在后）一致。
                // return() 抛错被接管时 unwind 已设 pc，跳过跳转。
                match self.close_escaped_iters(c) {
                    Ok(CloseEscapeOutcome::Done) => self.pc = target_pc,
                    Ok(CloseEscapeOutcome::Handled) => {}
                    Ok(CloseEscapeOutcome::Suspended) => {}
                    Err(e) => return Err(e),
                }
                Ok(None)
            }
            Completion::Return { value, .. } => match self.close_escaped_iters(c) {
                Ok(CloseEscapeOutcome::Done) => self.do_return(value),
                Ok(CloseEscapeOutcome::Handled) => Ok(None),
                Ok(CloseEscapeOutcome::Suspended) => Ok(None),
                Err(e) => Err(e),
            },
        }
    }

    /// 逃出关闭：按 LIFO 弹出逃出的 for-in 迭代器（无 return() 语义），再关闭逃出的
    /// for-of 迭代器。同步迭代器同步关闭；异步迭代器（for-await-of）同步调 return()
    /// 得 promise，登记结算闭包后挂起，剩余异步条目入 remaining 逐层续关。逃出路径
    /// 非 suppress：return() 抛错经 raise_call_error 展开，剩余迭代器由 unwind 的
    /// close_for_of_above 以 suppress 继续关闭——新错误替代原完成值向外传播。
    ///
    /// # 返回值
    /// `Done` = 全部关闭完成，调用方继续跳转/返回动作；`Handled` = return() 抛错且
    /// 异常已被外围 catch/finally 接管（unwind 已改写 pc），调用方须丢弃原完成动作；
    /// `Suspended` = 异步关闭已登记挂起，调用方须早退（由结算闭包续）；`Err` = 无
    /// 处理器，异常逃逸。
    pub fn close_escaped_iters(&mut self, completion: Completion) -> Result<CloseEscapeOutcome, VmError> {
        let for_in_count = completion.for_in_count();
        let for_of_count = completion.for_of_count();
        for _ in 0..for_in_count {
            self.iters.pop_for_in();
        }
        // 多层路径：异步条目按 LIFO 收集（前元素先关），同步条目当场关闭。
        let mut async_iters: Vec<JsValue> = Vec::new();
        for _ in 0..for_of_count {
            let Some(entry) = self.iters.pop_for_of() else {
                break;
            };
            if entry.is_async {
                async_iters.push(entry.iterator);
                continue;
            }
            let pc_before = self.pc;
            match self.close_for_of_iterator(entry.iterator, false) {
                Ok(()) => {}
                Err(e) => return Err(e),
            }
            // return() 抛错被接管：unwind 把 pc 改写为 catch/finally 入口，或挂起
            // 在途异常等 finally 穿越。正常关闭时 pc 不变（call_function_sync 保存
            // 并恢复调用方 pc）。
            if self.pc != pc_before || self.pending_exception.is_some() {
                return Ok(CloseEscapeOutcome::Handled);
            }
        }
        // 逃出资源释放（规范序：IteratorClose 先、DisposeResources 后）：逆序释放
        // 顶部 dispose_count 条。释放方法抛错时新错误替代完成值，展开到外围处理器；
        // 异步释放挂起时登记在途状态并让出（结算闭包续）。
        match self.dispose_top_n(completion.dispose_count(), completion)? {
            DisposePhase::Threw => {
                self.unwind()?;
                return Ok(CloseEscapeOutcome::Handled);
            }
            DisposePhase::Suspended => return Ok(CloseEscapeOutcome::Suspended),
            DisposePhase::Clean => {}
        }
        // 异步条目逐层关闭：首个有 return 方法的登记挂起，其余入 remaining；无
        // return 方法时继续下一层。
        let mut remaining = async_iters;
        while let Some(iterator) = remaining.first().cloned() {
            remaining.remove(0);
            match self.register_async_escape_close(iterator, completion, remaining.clone()) {
                Ok(true) => return Ok(CloseEscapeOutcome::Suspended),
                Ok(false) => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(CloseEscapeOutcome::Done)
    }

    /// 登记逃出 for-await-of 的异步关闭：同步调 return() 得 promise，登记结算闭包，
    /// 置 pending_async_escape 与挂起信号。迭代器无 return 方法时不登记（完成直接
    /// 继续）。
    ///
    /// # 边界与前提
    /// - 异步生成器派发（`async_gen_dispatch`）走异步生成器状态盒与结算闭包，置
    ///   `async_gen_suspended`；普通异步函数走异步上下文，置 `async_suspended`。
    /// - 同步生成器无异步上下文：不登记挂起（完成直接继续）。
    ///
    /// # 返回值
    /// `Ok(true)` = 已登记挂起；`Ok(false)` = 无 return 方法，无需挂起；`Err` = 关闭
    /// 过程出错。
    pub fn register_async_escape_close(
        &mut self, iterator: JsValue, completion: Completion, remaining: Vec<JsValue>,
    ) -> Result<bool, VmError> {
        if !iterator.is_object() {
            return Ok(false);
        }
        let iter_obj = unsafe { &*iterator.as_js_object_ptr() };
        let return_si = self.kernel_core.perm_interner().intern("return").0;
        let return_fn = self.ordinary_get(iter_obj, return_si, iterator)?;
        if !return_fn.is_object() || !unsafe { &*return_fn.as_js_object_ptr() }.is_function() {
            return Ok(false);
        }
        let inner = match self.call_function_sync(return_fn, iterator, &[]) {
            Ok(v) => v,
            // return() 抛出：恢复原始异常值并展开，使外围 try/catch 可捕获。
            Err(e) => return self.raise_call_error(&e).map(|_| false),
        };
        let promise = if oxide_types::promise::PromiseVmExt::is_promise_value(self, inner) {
            inner
        } else {
            match self.promise_resolve(inner) {
                Ok(p) => p,
                Err(exc) => {
                    let (p, _, _) = self.new_promise_capability();
                    let _ = self.reject_promise(p, exc);
                    p
                }
            }
        };
        // 异步生成器派发：异步生成器状态盒与结算闭包，置 async_gen_suspended。
        if self.async_gen_dispatch {
            let Some(ctx) = self.async_gen_context else {
                return Ok(false);
            };
            let fulfill_fn = self.make_async_gen_escape_close_fn(ctx, promise, false);
            let reject_fn = self.make_async_gen_escape_close_fn(ctx, promise, true);
            let _ = self.perform_promise_then(promise, fulfill_fn, reject_fn);
            self.pending_async_escape = Some(PendingAsyncEscape {
                close_promise: promise,
                completion,
                remaining,
            });
            self.async_gen_suspended = true;
            return Ok(true);
        }
        // 普通异步函数：异步上下文与结算闭包，置 async_suspended。同步生成器无
        // 异步上下文：不登记挂起（完成直接继续）。
        let Some(ctx) = self.async_context else {
            return Ok(false);
        };
        let fulfill_fn = self.make_async_escape_close_fn(ctx, promise, false);
        let reject_fn = self.make_async_escape_close_fn(ctx, promise, true);
        let _ = self.perform_promise_then(promise, fulfill_fn, reject_fn);
        self.pending_async_escape = Some(PendingAsyncEscape {
            close_promise: promise,
            completion,
            remaining,
        });
        self.async_suspended = true;
        Ok(true)
    }

    /// 找下一个未被覆盖的包裹 finally 并进入（resume 路径用）：弹出途中被逃出的
    /// catch-only 与防御性的 active handler。无更多返回 None。
    fn find_next_finally(&mut self) -> Option<usize> {
        let depth = self.frames.len();
        loop {
            let (frame_depth, finally_pc, finally_active) = {
                let h = self.try_stack.last()?;
                (h.frame_depth, h.finally_pc, h.finally_active)
            };
            if frame_depth != depth {
                return None;
            }
            let Some(fp) = finally_pc else {
                self.try_stack.pop();
                continue;
            };
            if finally_active {
                self.try_stack.pop();
                continue;
            }
            self.try_stack.last_mut().unwrap().finally_active = true;
            return Some(fp);
        }
    }
}
