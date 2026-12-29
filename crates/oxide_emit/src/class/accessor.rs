//! class auto-accessor 属性 emit：`accessor x = init` 合成 get/set 闭包与 backing 存储。
//!
//! 公开实例与静态形态。backing 用隐藏数据属性 `@@acc_<名字>` 存值：get 读 backing，
//! set 写回 backing。计算键的 backing 键串在类定义期求值并经 cell 捕获，闭包与构造器
//! 以 upvalue 读取。私有 `accessor #x` 保留报错，归阶段 2 的 P2.5。

use crate::{ClassElementHooks, CompileCtx, Emitter, FunctionBodyContext, FunctionFlags, ParamSpec};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::ClassElement;

/// auto-accessor 描述符：writable + configurable，enumerable = false（与类方法同口径）。
const ACCESSOR_ATTRS: u32 = 0b101;

/// backing 隐藏数据属性描述符：writable + configurable，enumerable = false（对 for-in /
/// Object.keys 不可见）。bit0=writable，bit1=enumerable，bit2=configurable。
const BACKING_ATTRS: u32 = 0b101;

/// backing 键来源：非计算键为常量串 `@@acc_<名字>`；计算键为 cell 捕获的键串。
#[derive(Clone)]
pub(crate) enum BackingKey {
    Const(String),
    Cell(String, u8),
}

impl Emitter {
    /// 为一个公开 accessor 元素合成 get/set 闭包并 define 到 home（实例 proto / 静态 ctor）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_class_accessor(
        &self, element: &ClassElement, home_reg: Operand, key_slot: Option<u8>, backing: BackingKey, name: &str,
        self_binding: &[(&str, u32)], ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        let ClassElement::AccessorProperty(acc) = element else { unreachable!() };
        let acc = acc.as_ref();
        let get_reg = self.emit_accessor_fn(true, acc.computed, &backing, name, home_reg, self_binding, ctx)?;
        let set_reg = self.emit_accessor_fn(false, acc.computed, &backing, name, home_reg, self_binding, ctx)?;
        if acc.computed {
            let key_reg = self.emit_class_array_key_reg(key_slot.unwrap_or(0), ctx)?;
            ctx.inst(Inst::define_accessor_attrs_dynamic(
                home_reg,
                Operand::Reg(get_reg),
                Operand::Reg(set_reg),
                key_reg,
                ACCESSOR_ATTRS,
            ));
        } else {
            let key_name = crate::shared::string_pool::pool_key_property(&acc.key)?;
            let key_idx = ctx.add_constant(Constant::String(key_name));
            ctx.inst(Inst::define_accessor_attrs(
                home_reg,
                Operand::Reg(get_reg),
                Operand::Reg(set_reg),
                key_idx as u32,
                ACCESSOR_ATTRS,
            ));
        }
        Ok(())
    }

    /// 合成单个 accessor 函数（get 或 set）：空体编译后改写隐式 RETURN 尾部，
    /// 注入 backing 读写指令。返回闭包寄存器。
    #[allow(clippy::too_many_arguments)]
    fn emit_accessor_fn(
        &self, is_get: bool, computed: bool, backing: &BackingKey, name: &str, home_reg: Operand,
        self_binding: &[(&str, u32)], ctx: &mut CompileCtx,
    ) -> Result<u32, CompileError> {
        let param_specs: Vec<ParamSpec> = if is_get {
            Vec::new()
        } else {
            vec![ParamSpec::Identifier {
                name: "value".to_string(),
                initializer: None,
            }]
        };
        let mut extra_uv: Vec<(String, u8)> = Vec::new();
        if let BackingKey::Cell(cell_name, cell_idx) = backing {
            extra_uv.push((cell_name.clone(), *cell_idx));
        }
        let mut hooks = ClassElementHooks::none();
        hooks.extra_bindings = self_binding;
        hooks.extra_upvalue_names = &extra_uv;
        let mut module = self.compile_function_body(
            &param_specs,
            &[],
            ctx,
            FunctionBodyContext::ClassElement,
            FunctionFlags {
                is_expression_body: false,
                is_generator: false,
                is_async: false,
                own_strict: true,
                name: None,
                is_block_function: false,
            },
            hooks,
        )?;
        // 隐式 RETURN 尾部形态断言：load_const undefined + ret undefined。
        let n = module.insts.len();
        if n < 2 || module.insts[n - 2].op != OpCode::LOAD_CONST || module.insts[n - 1].op != OpCode::RETURN {
            return Err(CompileError::Unsupported {
                detail: "accessor synthetic body unexpected tail".into(),
            });
        }
        let mut next_reg = module.n_registers;
        let mut alloc = || {
            let r = next_reg;
            next_reg += 1;
            r
        };
        // this 装载（接收者：实例 this / 静态 ctor）。
        let this_reg = alloc();
        let load_this = Inst::new(OpCode::LOAD_VAR, Operand::Reg(this_reg), Operand::This, Operand::None);
        // backing 键装载。
        let key_reg = alloc();
        let load_key = match backing {
            BackingKey::Const(s) => {
                let idx = module.constants.len() as u16;
                module.constants.push(Constant::String(s.clone()));
                Inst::load_const(Operand::Reg(key_reg), idx)
            }
            BackingKey::Cell(cell_name, _) => {
                let uv = module.upvalue_captures.iter().position(|u| u.name == *cell_name).ok_or(
                    CompileError::Unsupported {
                        detail: "accessor backing cell upvalue missing".to_string(),
                    },
                )?;
                Inst::new(OpCode::LOAD_UPVALUE, Operand::Reg(key_reg), Operand::Imm(uv as u16), Operand::None)
            }
        };
        if is_get {
            // get：return this[backing]。丢弃尾部 load_const undefined，改写 ret 到结果寄存器。
            module.insts.truncate(n - 2);
            let result_reg = alloc();
            module.insts.push(load_this);
            module.insts.push(load_key);
            module.insts.push(Inst::new(
                OpCode::GET_PROP_DYNAMIC,
                Operand::Reg(this_reg),
                Operand::Reg(key_reg),
                Operand::Reg(result_reg),
            ));
            module.insts.push(Inst::ret(Operand::Reg(result_reg), 0, 0, 0));
        } else {
            // set：this[backing] = value（value 为形参，落在 param_base）。尾部保留（返回 undefined）。
            let value_reg = module.param_layout.base;
            let insert = n - 2;
            module.insts.splice(
                insert..insert,
                [
                    load_this,
                    load_key,
                    Inst::new(
                        OpCode::SET_PROP_DYNAMIC,
                        Operand::Reg(this_reg),
                        Operand::Reg(key_reg),
                        Operand::Reg(value_reg),
                    ),
                ],
            );
        }
        module.n_registers = next_reg;
        let prefix = if is_get { "get " } else { "set " };
        let display = format!("{prefix}{}", if computed { "<computed>" } else { name });
        module.function_name = Some(display);
        module.needs_home_object = true;
        ctx.nested.push(module);
        let reg = ctx.alloc_reg();
        ctx.inst(Inst::create_closure(Operand::Reg(reg), ctx.nested.len() as u16));
        ctx.inst(Inst::new(OpCode::SET_HOME_OBJECT, Operand::Reg(reg), home_reg, Operand::None));
        Ok(reg)
    }

    /// accessor backing 初始化：define_prop(target, init, backing)。实例 target=this，
    /// 静态 target=ctor。计算键 backing 优先经 cell upvalue 读取；当前帧无该 upvalue
    /// （类定义帧 upvalue 表为空）时从类定义期键数组按 slot 取键，拼 `@@acc_` 前缀重建。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_accessor_backing(
        &self, target: Operand, element: &ClassElement, backing: &BackingKey, key_slot: Option<u8>,
        ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        let ClassElement::AccessorProperty(acc) = element else { unreachable!() };
        let acc = acc.as_ref();
        // 先取 backing 键再发初值：初值里的类表达式会在同帧覆写 class_keys_reg，
        // 取键若排在初值之后会读到内类键数组，backing 键错成内类键名。
        let key_reg = match backing {
            BackingKey::Const(s) => {
                let idx = ctx.add_constant(Constant::String(s.clone()));
                let r = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(r), idx));
                r
            }
            BackingKey::Cell(cell_name, _) => {
                match ctx.current_upvalue_captures.iter().position(|u| u.name == *cell_name) {
                    Some(uv) => {
                        let r = ctx.alloc_reg();
                        ctx.inst(Inst::new(
                            OpCode::LOAD_UPVALUE,
                            Operand::Reg(r),
                            Operand::Imm(uv as u16),
                            Operand::None,
                        ));
                        r
                    }
                    None => {
                        let key = self.emit_class_array_key_reg(key_slot.unwrap_or(0), ctx)?;
                        let prefix_idx = ctx.add_constant(Constant::String("@@acc_".to_string()));
                        let prefix_reg = ctx.alloc_reg();
                        ctx.inst(Inst::load_const(Operand::Reg(prefix_reg), prefix_idx));
                        let r = ctx.alloc_reg();
                        ctx.inst(Inst::new(OpCode::ADD, Operand::Reg(r), Operand::Reg(prefix_reg), Operand::Reg(key)));
                        r
                    }
                }
            }
        };
        let value_reg = self.emit_field_value(acc.value.as_ref(), ctx)?;
        ctx.inst(Inst::define_prop_attrs(
            target,
            Operand::Reg(value_reg),
            Operand::Reg(key_reg),
            BACKING_ATTRS,
        ));
        Ok(())
    }
}
