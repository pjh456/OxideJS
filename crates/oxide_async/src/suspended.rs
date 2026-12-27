//! 挂起执行上下文快照的 VM 耦合操作：快照（save_from）与恢复（restore_into）。
//!
//! 结构体本体（`SuspendedFrame` 与 GC 侧的 for_each_value / heap_bytes / Drop）
//! 在 oxide_heap；本模块只做 VM 执行核心的搬入搬出。约定：快照是"值"的容器，
//! 不含调度标志（generator_dispatch/async_*_dispatch/async_context 等仍由各
//! 恢复包装函数管理，避免跨状态机污染）。

use oxide_types::error::VmError;
use oxide_types::value::JsValue;

use crate::vm::Vm;
use crate::PropOps;

pub use oxide_heap::suspended::SuspendedFrame;

/// 从当前 VM 快照：弹出挂起帧，搬入各栈段、迭代器与在途异常/完成。
///
/// # 前提
/// 嵌套 dispatch 已让出，VM 只含当前状态机的执行数据（与现有 snapshot_* 的
/// 语义逐字一致）。`callee` 用于计算 sub_idx。
///
/// # 边界
/// frames 为空返回 Err（挂起点缺帧）。
pub fn save_from(snap: &mut SuspendedFrame, vm: &mut Vm, callee: JsValue) -> Result<(), VmError> {
    let frame = vm.frames.pop().ok_or_else(|| "frame missing on suspend".to_string())?;
    snap.frame = Some(frame);
    // 挂起弹帧不经 restore_frame：帧已弹入状态盒，活动镜像清零（null 空切片）。
    vm.active_upvalues = std::ptr::slice_from_raw_parts(std::ptr::null(), 0);
    *snap.regs = vm.regs;
    snap.pc = vm.pc;
    snap.bytecode = std::mem::take(&mut vm.bytecode);
    snap.sub_idx = if callee.is_object() {
        unsafe { (*callee.as_js_object_ptr()).sub_module_index() }
    } else {
        0
    };
    snap.active_reg_limit = vm.active_reg_limit;
    snap.root_reg_limit = vm.root_reg_limit;
    snap.spill_stack = std::mem::take(&mut vm.spill_stack);
    snap.save_stack = std::mem::take(&mut vm.save_stack);
    snap.cell_stack = std::mem::take(&mut vm.cell_stack);
    snap.try_stack = std::mem::take(&mut vm.try_stack);
    snap.for_in_iters = std::mem::take(&mut vm.iters.for_in_iters);
    snap.for_of_iters = std::mem::take(&mut vm.iters.for_of_iters);
    snap.delegated_iterator = std::mem::take(&mut vm.delegated_iterator);
    snap.saved_bytecode_stack = std::mem::take(&mut vm.saved_bytecode_stack);
    snap.saved_immutables_stack = std::mem::take(&mut vm.saved_immutables_stack);
    snap.exception_value = vm.exception_value.take();
    snap.pending_exception = vm.pending_exception.take();
    snap.pending_error_kind = vm.pending_error_kind.take();
    snap.pending_completion = vm.pending_completion.take();
    snap.pending_async_escape = std::mem::take(&mut vm.pending_async_escape);
    snap.pending_async_dispose = std::mem::take(&mut vm.pending_async_dispose);
    Ok(())
}

/// 恢复进 VM：写回各栈段、在途异常/完成，按 callee 记录的表代际重激活
/// immutables，并把执行键维度（表代际 / flat_id）还原到被恢复模块。
///
/// # 边界
/// - `callee` 须为挂起函数对象值（状态盒 `callee` 槽）：代际按对象创建期
///   记录解析，存活函数对象按代际保活其表，跨 run 恢复命中同一张表。
/// - callee 非对象（gen 0 哨兵）、代际表已被回收或下标越界返回 Err，
///   调用方须按各自路径回滚并报错（保持现有三处行为）。
///
/// # 副作用
/// - `active_table_gen` / `active_flat_id` 还原为被恢复模块的 (代际,
///   flat_id)：恢复体后续发射的标签模板须按本模块 (代际, flat_id) 命中
///   模板缓存——不还原则同顶层连续恢复两代挂起体撞调用方侧同键，静默
///   取回他侧模板对象。
/// - builtin 镜像槽按 A 侧全局对象属性重载：挂起窗口内发生的全局 builtin
///   写在快照里不反映，恢复体继续执行前把槽拉回 A 侧原始存储值，维持
///   「槽 = A 侧原始存储」不变式。
pub fn restore_into(snap: &mut SuspendedFrame, vm: &mut Vm, callee: JsValue) -> Result<(), VmError> {
    vm.regs = *snap.regs;
    vm.pc = snap.pc;
    vm.bytecode = std::mem::take(&mut snap.bytecode);
    let gen = if callee.is_object() {
        // SAFETY: callee 为执行核心产出的函数对象值，session 生命周期内指针有效。
        unsafe { (*callee.as_js_object_ptr()).table_gen() }
    } else {
        vm.current_gen
    };
    // 平表条目取 Arc 克隆（与调用方共享同一编译产物）：后续 activate_immutables
    // 等 &mut 调用期间不持有对注册表的借用。
    let module = vm.tables.get(&gen).and_then(|t| t.modules.get(snap.sub_idx as usize)).cloned();
    match module {
        Some(m) => vm.activate_immutables(gen, snap.sub_idx as usize, &m),
        None => return Err("suspended state module table is no longer available".into()),
    }
    // 模板缓存键维度随模块恢复：与 activate_immutables 同位还原。
    vm.active_table_gen = gen;
    vm.active_flat_id = snap.sub_idx;
    vm.active_reg_limit = snap.active_reg_limit;
    vm.root_reg_limit = snap.root_reg_limit;
    vm.frames.clear();
    // 帧弹回前取被恢复函数的表，弹回后置回活动镜像（帧空即顶层空切片）。
    let up = snap
        .frame
        .as_ref()
        .map(|f| f.upvalues)
        .unwrap_or(std::ptr::slice_from_raw_parts(std::ptr::null(), 0));
    if let Some(frame) = snap.frame.take() {
        vm.frames.push(frame);
    }
    vm.active_upvalues = up;
    vm.spill_stack = std::mem::take(&mut snap.spill_stack);
    vm.save_stack = std::mem::take(&mut snap.save_stack);
    vm.cell_stack = std::mem::take(&mut snap.cell_stack);
    vm.try_stack = std::mem::take(&mut snap.try_stack);
    vm.iters.for_in_iters = std::mem::take(&mut snap.for_in_iters);
    vm.iters.for_of_iters = std::mem::take(&mut snap.for_of_iters);
    vm.delegated_iterator = std::mem::take(&mut snap.delegated_iterator);
    vm.saved_bytecode_stack = std::mem::take(&mut snap.saved_bytecode_stack);
    vm.saved_immutables_stack = std::mem::take(&mut snap.saved_immutables_stack);
    vm.exception_value = snap.exception_value.take();
    vm.pending_exception = snap.pending_exception.take();
    vm.pending_error_kind = snap.pending_error_kind.take();
    vm.pending_completion = snap.pending_completion.take();
    vm.pending_async_escape = std::mem::take(&mut snap.pending_async_escape);
    vm.pending_async_dispose = std::mem::take(&mut snap.pending_async_dispose);
    // 整段寄存器已被快照替换，与重执行边界同语义：镜像槽按 A 侧属性重载。
    // 外层 native pack 实参区在重载前已被快照覆盖，跳过规则的前提
    // 「实参值只存在于寄存器」在本边界不成立，故 pack_end 传 0。
    vm.reload_active_module_mirror_slots(0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::{CallFrame, Completion, FrameContinuation, Vm};
    fn vm() -> Vm {
        Vm::new()
    }

    fn sentinel_frame(tag: JsValue) -> CallFrame {
        CallFrame {
            return_addr: 7,
            function_name: 1,
            frame_id: 0,
            caller_reg_limit: 2,
            caller_active_reg_limit: 2,
            saved_reg_offset: 3,
            spill_offset: 4,
            arguments_base: 5,
            arguments_count: 6,
            saved_this: tag,
            saved_new_target: tag,
            callee: tag,
            arguments_obj: JsValue::undefined(),
            construct_result_reg: None,
            constructed_this: tag,
            has_constructed_this: true,
            is_derived_constructor: false,
            super_called: false,
            strict: false,
            continuation: FrameContinuation::None,
            upvalues: std::ptr::slice_from_raw_parts(std::ptr::null(), 0),
        }
    }

    #[test]
    fn save_restore_round_trip() {
        let mut machine = vm();
        machine.regs[0] = JsValue::float(42.0);
        machine.pc = 9;
        machine.frames.push(sentinel_frame(JsValue::float(43.0)));
        machine.spill_stack.push(JsValue::float(44.0));
        machine.delegated_iterator = Some(JsValue::float(45.0));
        machine.pending_completion = Some(Completion::Return {
            value: JsValue::float(46.0),
            remaining_finally: 1,
            for_of_count: 0,
            for_in_count: 0,
            dispose_count: 0,
        });

        let mut frame = SuspendedFrame::new_empty();
        save_from(&mut frame, &mut machine, JsValue::undefined()).unwrap();
        assert_eq!(frame.regs[0], JsValue::float(42.0));
        assert_eq!(frame.pc, 9);
        assert_eq!(frame.delegated_iterator, Some(JsValue::float(45.0)));
        assert!(matches!(
            frame.pending_completion,
            Some(Completion::Return { value, remaining_finally: 1, .. }) if value == JsValue::float(46.0)
        ));

        // gen 0 空表占位 + sub_idx = 0 越界：恢复应报错（保持现有三处行为）。
        let mut machine2 = vm();
        let mut frame2 = SuspendedFrame::new_empty();
        frame2.sub_idx = 0;
        let err = restore_into(&mut frame2, &mut machine2, JsValue::undefined());
        assert!(err.is_err());
    }
}
