use crate::PropOps;
use oxide_bytecode::opcode::OpCode;
use oxide_types::error::VmError;
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

use crate::vm::Vm;

impl Vm {
    pub fn dispatch_member_op(&mut self, op: OpCode, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("MEMBER_OP {:?} rd={} a={} b={}", op, rd, a, b);
        // 代理接收者统一走全路径：ordinary_get/ordinary_set 已带代理守卫，
        // 命中路径直读代理自身属性槽会绕过 get trap（member 读侧无入口守卫）。
        let receiver = self.regs[rd];
        if receiver.is_object() {
            let obj_ptr = receiver.as_js_object_ptr();
            if !obj_ptr.is_null() && unsafe { (*obj_ptr).is_proxy_obj() } {
                return self.dispatch_member_op_full(op, rd, a, b);
            }
        }
        match op {
            OpCode::MEMBER_INC => self.dispatch_member_inc(rd, a, b),
            OpCode::MEMBER_DEC => self.dispatch_member_dec(rd, a, b),
            OpCode::DYN_MEMBER_INC => self.dispatch_dyn_member_inc(rd, a, b),
            OpCode::DYN_MEMBER_DEC => self.dispatch_dyn_member_dec(rd, a, b),
            _ => unreachable!("non-member opcode passed to dispatch_member_op"),
        }
    }

    fn member_target(&mut self, rd: usize, b: usize, error_msg: &str) -> Result<(*mut JsObject, u32), VmError> {
        vm_trace!("MEMBER_TARGET rd={} b={}", rd, b);
        let Some(obj_ptr) = self.checked_object_ptr(self.regs[rd], error_msg)? else {
            return Err(String::new().into());
        };
        let prop_name_si = self.property_key_si(self.regs[b])?;
        Ok((obj_ptr, prop_name_si))
    }

    /// 代理接收者全路径读改写：ordinary_get/ordinary_set 已带代理守卫，
    /// 经 get/set trap 路由，不接触 IC 命中路径。
    fn dispatch_member_op_full(&mut self, op: OpCode, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("MEMBER_OP_FULL {:?} rd={} a={} b={}", op, rd, a, b);
        let Some(obj_ptr) = self.checked_object_ptr(self.regs[rd], "MEMBER_OP on non-object")? else {
            return Ok(());
        };
        let receiver = self.regs[rd];
        // 静态操作键在 regs[b]、结果在 regs[a]；动态操作键在 regs[a]、结果在 regs[b]。
        let (key_reg, result_reg) = match op {
            OpCode::DYN_MEMBER_INC | OpCode::DYN_MEMBER_DEC => (a, b),
            _ => (b, a),
        };
        let prop_name_si = self.property_key_si(self.regs[key_reg])?;
        // 静态操作带 IC 扩展字：代理分支不写回 IC（槽恒零），先消费扩展字，
        // 否则派发循环会错位把扩展字当指令。
        if op.has_ic_ext_words() {
            let _ = <Vm as PropOps>::read_ic_slot0(&self.bytecode, &mut self.pc);
        }
        let obj = unsafe { &mut *obj_ptr };
        let prop_val = self.ordinary_get(obj, prop_name_si, receiver)?;
        let new_val = self.member_op_new_value(op, prop_val)?;
        self.ordinary_set(obj, prop_name_si, new_val, receiver, self.current_strict())?;
        self.regs[result_reg] = new_val;
        Ok(())
    }

    /// 代理接收者全路径的新值计算：自增与自减按 ToNumber 口径取旧值。
    fn member_op_new_value(&mut self, op: OpCode, prop_val: JsValue) -> Result<JsValue, VmError> {
        match op {
            OpCode::MEMBER_INC | OpCode::DYN_MEMBER_INC => {
                let n = self.coerce_number_bounded(prop_val)?;
                Ok(JsValue::float(n + 1.0))
            }
            OpCode::MEMBER_DEC | OpCode::DYN_MEMBER_DEC => {
                let n = self.coerce_number_bounded(prop_val)?;
                Ok(JsValue::float(n - 1.0))
            }
            _ => unreachable!("non-member opcode passed to member_op_new_value"),
        }
    }

    fn dispatch_member_inc(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("MEMBER_INC rd={} a={} b={}", rd, a, b);
        let Ok((obj_ptr, prop_name_si)) = self.member_target(rd, b, "MEMBER_INC on non-object") else {
            return Ok(());
        };
        let receiver = self.regs[rd];
        let obj = unsafe { &mut *obj_ptr };
        let (prop_val, ext_pc) = self.read_member_prop(obj, prop_name_si, receiver)?;
        let n = self.coerce_number_bounded(prop_val)?;
        let new_val = JsValue::float(n + 1.0);
        self.set_member_prop(obj, prop_name_si, new_val, receiver, ext_pc)?;
        self.regs[a] = new_val;
        Ok(())
    }

    fn dispatch_member_dec(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("MEMBER_DEC rd={} a={} b={}", rd, a, b);
        let Ok((obj_ptr, prop_name_si)) = self.member_target(rd, b, "MEMBER_DEC on non-object") else {
            return Ok(());
        };
        let receiver = self.regs[rd];
        let obj = unsafe { &mut *obj_ptr };
        let (prop_val, ext_pc) = self.read_member_prop(obj, prop_name_si, receiver)?;
        let n = self.coerce_number_bounded(prop_val)?;
        let new_val = JsValue::float(n - 1.0);
        self.set_member_prop(obj, prop_name_si, new_val, receiver, ext_pc)?;
        self.regs[a] = new_val;
        Ok(())
    }

    fn dispatch_dyn_member_inc(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("DYN_MEMBER_INC rd={} a={} b={}", rd, a, b);
        let Some(obj_ptr) = self.checked_object_ptr(self.regs[rd], "DYN_MEMBER_INC on non-object")? else {
            return Ok(());
        };
        let receiver = self.regs[rd];
        let obj = unsafe { &mut *obj_ptr };
        let prop_name_si = self.property_key_si(self.regs[a])?;
        let prop_val = self.ordinary_get(obj, prop_name_si, receiver)?;
        let n = self.coerce_number_bounded(prop_val)?;
        let new_val = JsValue::float(n + 1.0);
        self.ordinary_set(obj, prop_name_si, new_val, receiver, self.current_strict())?;
        self.regs[b] = new_val;
        Ok(())
    }

    fn dispatch_dyn_member_dec(&mut self, rd: usize, a: usize, b: usize) -> Result<(), VmError> {
        vm_trace!("DYN_MEMBER_DEC rd={} a={} b={}", rd, a, b);
        let Some(obj_ptr) = self.checked_object_ptr(self.regs[rd], "DYN_MEMBER_DEC on non-object")? else {
            return Ok(());
        };
        let receiver = self.regs[rd];
        let obj = unsafe { &mut *obj_ptr };
        let prop_name_si = self.property_key_si(self.regs[a])?;
        let prop_val = self.ordinary_get(obj, prop_name_si, receiver)?;
        let n = self.coerce_number_bounded(prop_val)?;
        let new_val = JsValue::float(n - 1.0);
        self.ordinary_set(obj, prop_name_si, new_val, receiver, self.current_strict())?;
        self.regs[b] = new_val;
        Ok(())
    }
}
