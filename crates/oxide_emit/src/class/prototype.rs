//! 类原型对象构造：`emit_class_prototype` 建立 `Class.prototype` 与属性初始化。

use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;

impl Emitter {
    pub(crate) fn emit_class_prototype(
        &self, ctor_reg: u32, proto_reg: u32, super_reg: Option<u32>, sub_idx: u16, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        ctx.inst(Inst::create_closure(Operand::Reg(ctor_reg), sub_idx));
        // 类原型对象直接分配在 session 层：实例 [[Prototype]] 与 Class.prototype 属性
        // 两个引用须指向同一对象。若分配在 epoch 层，首次逃逸写会将其晋升克隆为
        // session 层的第二个对象，两个引用不再 identity 相同。
        ctx.inst(Inst::new(
            OpCode::NEW_SESSION_OBJECT,
            Operand::Reg(proto_reg),
            Operand::None,
            Operand::None,
        ));
        // 构造器函数对象挂 home object = Class.prototype：实例字段初始化器与构造器体
        // 运行于构造器帧，帧内 super 属性读经 callee.home_object() 取基
        // （GetSuperBase = [[GetPrototypeOf]](Class.prototype) = 父类原型）。直接 eval
        // 帧的 home 经运行期从调用方帧 callee 继承（见 create_dynamic_script）。
        // 须排在 NEW_SESSION_OBJECT 之后：proto_reg 彼时才承载原型对象。
        ctx.inst(Inst::new(
            OpCode::SET_HOME_OBJECT,
            Operand::Reg(ctor_reg),
            Operand::Reg(proto_reg),
            Operand::None,
        ));
        if let Some(super_reg) = super_reg {
            let proto_key_idx = ctx.add_constant(Constant::String("prototype".to_string()));
            let parent_proto_key_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(parent_proto_key_reg), proto_key_idx));
            let parent_proto_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::GET_PROP,
                Operand::Reg(super_reg),
                Operand::Reg(parent_proto_reg),
                Operand::Reg(parent_proto_key_reg),
            ));
            let proto_link_idx = ctx.add_constant(Constant::String("__proto__".to_string()));
            let proto_link_key_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(proto_link_key_reg), proto_link_idx));
            ctx.inst(Inst::new(
                OpCode::SET_PROP,
                Operand::Reg(proto_reg),
                Operand::Reg(parent_proto_reg),
                Operand::Reg(proto_link_key_reg),
            ));
            ctx.inst(Inst::new(
                OpCode::SET_PROP,
                Operand::Reg(ctor_reg),
                Operand::Reg(super_reg),
                Operand::Reg(proto_link_key_reg),
            ));
        }
        let ctor_key_idx = ctx.add_constant(Constant::String("constructor".to_string()));
        let ctor_key_reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(ctor_key_reg), ctor_key_idx));
        // Class.prototype.constructor：writable/configurable，enumerable = false。
        ctx.inst(Inst::define_prop_attrs(
            Operand::Reg(proto_reg),
            Operand::Reg(ctor_reg),
            Operand::Reg(ctor_key_reg),
            0b101,
        ));
        let proto_key_idx = ctx.add_constant(Constant::String("prototype".to_string()));
        let proto_key_reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(proto_key_reg), proto_key_idx));
        // 类构造器 .prototype 属性：writable/enumerable/configurable 全 false（MakeConstructor）。
        ctx.inst(Inst::define_prop_attrs(
            Operand::Reg(ctor_reg),
            Operand::Reg(proto_reg),
            Operand::Reg(proto_key_reg),
            0b000,
        ));
        Ok(())
    }
}
