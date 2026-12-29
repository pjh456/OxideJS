//! 类静态字段/元素 emit：`emit_class_static_elements`。

use crate::class::accessor::BackingKey;
use crate::{CompileCtx, Emitter};
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::{ClassElement, PropertyKey};

impl Emitter {
    /// 按源码顺序发静态字段初始化、静态 accessor 与静态块。
    /// JS 类语义要求两者交织执行（如 `static x = 1; static { this.y = 1 }
    /// static z = this.y + 1` 必须按此顺序），若全部字段先于静态块发出，
    /// `z` 会在 `y` 赋值前读到它。
    pub(crate) fn emit_class_static_elements(
        &self, elements: &[ClassElement], ctor_reg: u32, key_slots: &[Option<u8>],
        accessor_info: &[(usize, BackingKey, String)], ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        let saved_static_this = ctx.static_block_this_reg;
        let saved_class_keys_reg = ctx.class_keys_reg;
        // ctor_reg 是 vreg 号（RegAlloc 期压缩到物理域），直接存 u32，不截断。
        ctx.static_block_this_reg = Some(ctor_reg);
        for (idx, (element, &key_slot)) in elements.iter().zip(key_slots).enumerate() {
            // 每个元素发射前恢复本类键数组：前一元素值里的类表达式会在同帧覆写
            // class_keys_reg，不恢复则后续计算键回退读到内类键数组。
            ctx.class_keys_reg = saved_class_keys_reg;
            match element {
                ClassElement::PropertyDefinition(prop) => {
                    let prop = prop.as_ref();
                    if prop.r#static {
                        if let PropertyKey::PrivateIdentifier(private) = &prop.key {
                            self.emit_private_field_init(
                                Operand::Reg(ctor_reg),
                                private.name.as_str(),
                                prop.value.as_ref(),
                                ctx,
                            )?;
                        } else {
                            // 静态字段在类定义期求值：computed key 从类定义期数组取，其余用常量。
                            let key_reg = if prop.computed {
                                self.emit_class_array_key_reg(key_slot.unwrap_or(0), ctx)?
                            } else {
                                self.emit_class_key_reg(&prop.key, ctx)?
                            };
                            let value_reg = self.emit_field_value(prop.value.as_ref(), ctx)?;
                            ctx.inst(Inst::define_prop(
                                Operand::Reg(ctor_reg),
                                Operand::Reg(value_reg),
                                Operand::Reg(key_reg),
                            ));
                        }
                    }
                }
                ClassElement::AccessorProperty(prop) => {
                    let prop = prop.as_ref();
                    // 实例 accessor 的 get/set 在类定义期定义到 proto，backing 由构造器
                    // 初始化；静态阶段只处理静态形态，否则实例 accessor 泄漏成 ctor 静态访问器。
                    if prop.r#static {
                        if let Some((_, backing, name)) = accessor_info.iter().find(|(i, _, _)| *i == idx) {
                            // 静态 accessor：get/set 定义到 ctor，backing 初始化到 ctor，源码序交织。
                            self.emit_class_accessor(
                                element,
                                Operand::Reg(ctor_reg),
                                key_slot,
                                backing.clone(),
                                name,
                                &[],
                                ctx,
                            )?;
                            self.emit_accessor_backing(Operand::Reg(ctor_reg), element, backing, key_slot, ctx)?;
                        }
                    }
                }
                ClassElement::StaticBlock(block) => {
                    ctx.push_scope();
                    for stmt in &block.body {
                        self.emit_statement(stmt, ctx)?;
                    }
                    ctx.pop_scope();
                }
                _ => {}
            }
        }
        ctx.static_block_this_reg = saved_static_this;
        ctx.class_keys_reg = saved_class_keys_reg;
        Ok(())
    }
}
