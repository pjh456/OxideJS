//! 属性操作接口与写路径契约：trait [`PropOps`] 的方法体在本 crate 的五个
//! 模块里实现（`impl PropOps for Vm`），props_api 只定义接口。
//! [`SetContract`] 是写路径三布尔调用契约，随接口放在这里供各模块共用。

use oxide_bytecode::opcode::{Instr, OpCode};
use oxide_types::arguments_map::ArgumentsMapState;
use oxide_types::error::VmError;
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::value::JsValue;

use crate::vm::Vm;

/// 写路径三布尔调用契约：帧化（setter 压帧）、严格性、builtin 入口。
///
/// 按值传递的 Copy 结构体，字段数三；三个入口薄包装各给一个关联构造器，
/// 调用点整体传值，避免三布尔散参。
#[derive(Clone, Copy)]
pub struct SetContract {
    pub use_frame_push: bool,
    pub strict: bool,
    pub builtin: bool,
}

impl SetContract {
    /// 字节码入口（ordinary_set / member 写）：不帧化、非 builtin，严格性由调用点给。
    pub const fn bytecode(strict: bool) -> Self {
        Self {
            use_frame_push: false,
            strict,
            builtin: false,
        }
    }

    /// builtin 入口（ordinary_set_builtin）：不帧化、builtin，严格性由调用点给。
    pub const fn builtin(strict: bool) -> Self {
        Self {
            use_frame_push: false,
            strict,
            builtin: true,
        }
    }

    /// 分发入口（ordinary_set_dispatch / IC 写）：帧化、非 builtin，严格性由调用点给。
    pub const fn dispatch(strict: bool) -> Self {
        Self {
            use_frame_push: true,
            strict,
            builtin: false,
        }
    }
}

/// Vm 属性操作接口：方法体在本 crate（vm_props / props / property /
/// ic_helper / proxy 五模块），分发、GC 钩子与 vmhost 经此调用。
pub trait PropOps {
    // vm_props：ordinary get/set、defineProperty、setter 压帧、代理不变量。
    fn arguments_mapping_alive(&self, state: &ArgumentsMapState) -> bool;
    fn is_top_frame(&self, frame_depth: u32) -> bool;
    fn ordinary_get(&mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue) -> Result<JsValue, VmError>;
    fn ordinary_get_with_target(
        &mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue, target_reg: u8,
    ) -> Result<JsValue, VmError>;
    fn push_bytecode_getter_frame(
        &mut self, getter: JsValue, receiver: JsValue, target_reg: u8,
    ) -> Result<bool, VmError>;
    fn sync_global_builtin_mirror(&mut self, obj: &JsObject, key_si: u32, val: JsValue);
    fn sync_global_builtin_mirror_slot(&mut self, obj: &JsObject, shape_id: u32, slot: u32, depth: u8, val: JsValue);
    fn reload_active_module_mirror_slots(&mut self, pack_end: usize);
    fn reload_builtin_mirror_slots(&mut self, map: &[(String, u32)], pack_end: usize);
    fn ordinary_set(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, strict: bool,
    ) -> Result<(), VmError>;
    fn ordinary_set_builtin(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, strict: bool,
    ) -> Result<(), VmError>;
    fn ordinary_set_dispatch(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, strict: bool,
    ) -> Result<(), VmError>;
    fn proxy_trap_call_failure(&mut self, err: VmError) -> Result<(), VmError>;
    fn proxy_set_via_receiver(
        &mut self, receiver_proxy: &JsObject, prop_name_si: u32, val: JsValue, strict: bool, builtin: bool,
    ) -> Result<bool, VmError>;
    fn call_or_push_setter(
        &mut self, setter: JsValue, receiver: JsValue, val: JsValue, use_frame_push: bool,
    ) -> Result<(), VmError>;
    fn read_member_prop(
        &mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue,
    ) -> Result<(JsValue, usize), VmError>;
    fn proto_chain_ic_get(&mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue) -> Result<JsValue, VmError>;
    fn set_member_prop(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, ext_pc: usize,
    ) -> Result<(), VmError>;
    fn create_named_prop_fast(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, ext_pc: usize,
        contract: SetContract,
    ) -> Result<(), VmError>;
    fn named_prop_create_needs_ordinary_set(&self, obj: &JsObject, prop_name_si: u32) -> bool;
    fn set_or_create_prop_value(&mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue);
    fn define_data_property(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, attributes: PropAttributes,
    ) -> Result<(), VmError>;
    fn define_accessor_property(
        &mut self, obj: &mut JsObject, prop_name_si: u32, get: JsValue, set: JsValue, attributes: PropAttributes,
    ) -> Result<(), VmError>;

    // props：键解析与属性查找。
    fn property_key_si(&mut self, val: JsValue) -> Result<u32, VmError>;
    fn string_key_text(&self, text: &str) -> u32;
    fn string_key_units(&self, units: &[u16]) -> u32;
    fn array_index_from_property_key(&self, prop_name_si: u32) -> Option<u32>;
    fn delete_prop_non_object_base(&mut self, base: JsValue, rd: usize, key_si: u32) -> Result<bool, VmError>;
    fn resolve_property_getter(&self, obj: &JsObject, prop_name_si: u32) -> Option<JsValue>;
    fn resolve_property(&self, obj: &JsObject, prop_name_si: u32) -> Option<JsValue>;
    fn resolve_own_property(&self, obj: &JsObject, prop_name_si: u32) -> Option<JsValue>;
    fn has_property(&mut self, obj: &JsObject, prop_name_si: u32) -> Result<bool, VmError>;
    fn get_own_property_slot(&self, obj: &JsObject, prop_name_si: u32) -> Option<u32>;

    // property：属性字节码分发。
    fn dispatch_property_op(&mut self, op: OpCode, rd: usize, a: usize, b: usize) -> Result<(), VmError>;
    fn dispatch_delete_prop_static(&mut self, rd: usize) -> Result<bool, VmError>;
    fn dispatch_delete_prop_dynamic(&mut self, rd: usize, b: usize) -> Result<bool, VmError>;
    fn dispatch_delete_global_prop_c(&mut self, rd: usize, slot: usize, key_idx: u16) -> Result<(), VmError>;

    // proxy：GC 接线与 trap 派发（无 self 入口，oxide_vm 的 GC 钩子与调用点直接引用）。
    fn proxy_native_edges(obj: &JsObject) -> Vec<JsValue>;
    fn proxy_native_size(obj: &JsObject) -> u64;
    fn drop_proxy_native(obj: &JsObject) -> u64;
    fn call_trap(
        vm: &mut Vm, proxy: &JsObject, trap_name_si: u32, args: &[JsValue],
    ) -> Result<Option<JsValue>, VmError>;
    fn trap_bool_result(result: JsValue, trap_name: &str) -> Result<bool, VmError>;
    fn proxy_apply_call(
        vm: &mut Vm, proxy: &JsObject, this_value: JsValue, args: &[JsValue],
    ) -> Result<JsValue, VmError>;
    fn proxy_construct_trap(
        vm: &mut Vm, proxy: &JsObject, args: &[JsValue], new_target: JsValue,
    ) -> Result<Option<JsValue>, VmError>;

    // ic_helper：IC 字节码流读写。
    fn clear_ic_caches(bytecode: &mut [Instr]);
    fn read_ic_slot0(bytecode: &[Instr], pc: &mut usize) -> (u32, u32, u8);
}
